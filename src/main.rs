#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use std::io::IsTerminal;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use lazeriq::api::{build_router, AppState};
use lazeriq::cli::{run_cli_subcommand, Cli};
use lazeriq::config;
use lazeriq::launcher::{
    bootstrap_packaged_windows_env, handle_existing_instance, open_log_file,
    probe_existing_instance, request_self_restart, should_detach_to_background,
    spawn_detached_self, ExistingInstanceAction,
};
use lazeriq::platform_utils;
use lazeriq::settings;
use lazeriq::tray::{start_tray, TrayCallbacks, TrayLabels};
use tokio::sync::Notify;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

fn init_logging(is_cli_subcommand: bool, foreground: bool) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let use_console = is_cli_subcommand
        || (foreground
            && std::env::var_os("LAZERIQ_DETACHED").is_none()
            && std::io::stderr().is_terminal());

    if !use_console {
        let data_dir = settings::resolve_data_dir();
        if let Some(log_file) = open_log_file(&data_dir) {
            let log_mutex = std::sync::Mutex::new(log_file);
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(log_mutex)
                .try_init();
            return;
        }
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .try_init();
}

fn main() -> ExitCode {
    lazeriq::tune_allocator();

    // Cap Rayon thread pool so high-core CPUs don't spawn 32+ threads and duplicate allocator arenas.
    let rayon_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 4);
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(rayon_threads)
        .build_global();

    // Local single-user web service needs only a small Tokio pool; idle blocking threads expire fast.
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(6)
        .thread_keep_alive(Duration::from_secs(10))
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Failed to initialize Tokio runtime: {err}");
            return ExitCode::from(1);
        }
    };

    rt.block_on(async_main())
}

async fn async_main() -> ExitCode {
    bootstrap_packaged_windows_env();

    let cli = Cli::parse();

    // When started interactively from a console on Linux/Unix, automatically detach into a
    // background session so the user can close the terminal immediately while LAZERIQ + tray keep running.
    if should_detach_to_background(&cli) {
        let data_dir = settings::resolve_data_dir();
        let cfg = settings::get_settings(None);
        let host = cli.host.clone().unwrap_or_else(config::default_host);
        let port = cli.port.filter(|&p| p > 0).unwrap_or(cfg.service.web_port);
        let url = format!("http://{host}:{port}");

        if let Err(err) = spawn_detached_self(&data_dir) {
            eprintln!("Error: {err}");
            return ExitCode::from(1);
        }

        // Wait briefly for the background instance to come online so any immediate errors surface cleanly.
        for _ in 0..30 {
            if probe_existing_instance(&url).await.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        return ExitCode::SUCCESS;
    }

    init_logging(cli.command.is_some(), cli.foreground);
    let state = AppState::from_env();

    // Initialize SQLite schema & lightweight migrations (preserving existing user DB 1-to-1)
    if let Err(e) = state.open_db() {
        error!(
            "Failed to initialize SQLite DB at {:?}: {}",
            state.db_path, e.detail
        );
        return ExitCode::from(1);
    }

    // Handle one-shot CLI subcommands (`lazeriq sync`, `lazeriq analyze`, `lazeriq all`)
    if let Some(ref cmd) = cli.command {
        return match run_cli_subcommand(cmd, &state).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                error!("CLI command failed: {err}");
                eprintln!("Error: {err}");
                ExitCode::from(1)
            }
        };
    }

    let cfg = state.load_settings();
    let host = cli.host.clone().unwrap_or_else(config::default_host);
    let port = cli
        .port
        .filter(|&p| p > 0)
        .unwrap_or(cfg.service.web_port);
    let url = format!("http://{host}:{port}");

    // Single-instance check & seamless self-upgrade (matching backend/launcher.py)
    match handle_existing_instance(&host, port, &url, !cli.should_open_browser(), &state.app_version).await {
        ExistingInstanceAction::AlreadyRunning => return ExitCode::SUCCESS,
        ExistingInstanceAction::PortBusyByOther => return ExitCode::from(1),
        ExistingInstanceAction::StartNew => {}
    }

    let _ = state.autostart.sync_autostart_path_with(None, cfg.service.web_port);

    // Zero-friction: auto-start tosu if enabled in settings and already installed
    if cfg.service.tosu_autostart
        && state.tosu_manager.find_binary().is_some()
        && !state.tosu_manager.is_port_open(None)
    {
        let mgr = Arc::clone(&state.tosu_manager);
        if let Ok(res) = tokio::task::spawn_blocking(move || mgr.start_tosu()).await {
            if res.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                if let Some(err) = res.get("error").and_then(|v| v.as_str()) {
                    warn!("Auto-start tosu failed: {err}");
                    state.push_notice("warn", format!("tosu: {err}"));
                }
            }
        }
    }

    lazeriq::api::maybe_start_upgrade_autosync(&state);
    state.live_monitor.start();

    let bind_str = format!("{host}:{port}");
    let listener = match tokio::net::TcpListener::bind(&bind_str).await {
        Ok(l) => l,
        Err(err) => {
            error!("Failed to bind HTTP server on {bind_str}: {err}");
            state.live_monitor.stop();
            let _ = state.tosu_manager.stop_tosu();
            return ExitCode::from(1);
        }
    };
    let local_addr = match listener.local_addr() {
        Ok(a) => a,
        Err(err) => {
            error!("Failed to read local address: {err}");
            return ExitCode::from(1);
        }
    };
    let live_url = format!("http://{local_addr}");
    info!(
        "LAZERIQ v{} (Rust backend) listening on {} (DB: {:?}, Settings: {:?})",
        state.app_version, live_url, state.db_path, state.settings_path
    );

    let shutdown_notify = Arc::new(Notify::new());

    // System tray icon (Linux D-Bus SNI / Windows Win32 Shell_NotifyIcon)
    let mut tray_handle = if !cli.no_tray {
        let lang = state.active_lang();
        let labels = TrayLabels::build(&state.locales_dir, &lang, &state.app_version, &live_url);

        let open_url = live_url.clone();
        let restart_url = live_url.clone();
        let restart_notify = Arc::clone(&shutdown_notify);
        let quit_notify = Arc::clone(&shutdown_notify);
        let quit_tosu = Arc::clone(&state.tosu_manager);
        let rt_handle = tokio::runtime::Handle::current();

        let callbacks = Arc::new(TrayCallbacks {
            on_open: Arc::new(move || {
                platform_utils::open_url_in_browser(&open_url);
            }),
            on_restart: Arc::new(move || {
                let u = restart_url.clone();
                let n = Arc::clone(&restart_notify);
                rt_handle.spawn(async move {
                    if !request_self_restart(&u).await {
                        n.notify_waiters();
                    }
                });
            }),
            on_quit: Arc::new(move || {
                let _ = quit_tosu.stop_tosu();
                quit_notify.notify_waiters();
            }),
        });

        start_tray(
            &state.frontend_dir,
            &state.project_root,
            labels,
            callbacks,
            Arc::clone(&shutdown_notify),
        )
        .await
    } else {
        None
    };

    // Wait briefly until /api/health responds, then open browser unless --headless
    if cli.should_open_browser() {
        let browser_url = live_url.clone();
        let browser_seen = Arc::clone(&state.browser_seen);
        tokio::spawn(async move {
            let mut ready = false;
            for _ in 0..50 {
                if probe_existing_instance(&browser_url).await.is_some() {
                    ready = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if !ready {
                return;
            }
            // Give an already-open LAZERIQ browser tab ~2.2s to reconnect via WebSocket
            // so restarting the service doesn't spawn duplicate tabs.
            for _ in 0..15 {
                if browser_seen.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            if !browser_seen.load(std::sync::atomic::Ordering::Relaxed) {
                platform_utils::open_url_in_browser(&browser_url);
            }
        });
    }

    let live_mon = Arc::clone(&state.live_monitor);
    let tosu_mgr = Arc::clone(&state.tosu_manager);
    let app = build_router(state);

    // Periodically return freed heap pages back to the OS so RSS stays minimal while idle.
    let trim_shutdown = Arc::clone(&shutdown_notify);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    lazeriq::trim_heap();
                }
                _ = trim_shutdown.notified() => break,
            }
        }
    });

    let srv_res = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(Arc::clone(&shutdown_notify)))
    .await;

    if let Some(ref mut h) = tray_handle {
        h.shutdown();
    }
    live_mon.stop();
    let _ = tosu_mgr.stop_tosu();

    match srv_res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!("HTTP server exited with error: {err}");
            ExitCode::from(1)
        }
    }
}

async fn shutdown_signal(notify: Arc<Notify>) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
        _ = notify.notified() => {},
    }
}
