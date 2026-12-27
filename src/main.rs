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
use lazeriq::desktop::{self, DesktopConfig, DesktopHandle};
use lazeriq::launcher::{
    bootstrap_packaged_windows_env, handle_existing_instance_with_mode, open_log_file,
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

    bootstrap_packaged_windows_env();

    let cli = Cli::parse();

    // Local single-user service needs only a small Tokio pool; idle blocking threads expire fast.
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

    // When started interactively from a console on Linux/Unix, detach BEFORE any GUI/GTK init
    // so the user can close the terminal immediately while the desktop window & tray keep running.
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

        rt.block_on(async {
            for _ in 0..30 {
                if probe_existing_instance(&url).await.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        });
        return ExitCode::SUCCESS;
    }

    init_logging(cli.command.is_some(), cli.foreground);
    let mut state = AppState::from_env();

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
        return rt.block_on(async {
            match run_cli_subcommand(cmd, &state).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    error!("CLI command failed: {err}");
                    eprintln!("Error: {err}");
                    ExitCode::from(1)
                }
            }
        });
    }

    let cfg = state.load_settings();
    let host = cli.host.clone().unwrap_or_else(config::default_host);
    let port = cli
        .port
        .filter(|&p| p > 0)
        .unwrap_or(cfg.service.web_port);
    let url = format!("http://{host}:{port}");

    // Single-instance check, desktop focus handoff & seamless self-upgrade
    let existing_action = rt.block_on(handle_existing_instance_with_mode(
        &host,
        port,
        &url,
        !cli.should_show_ui_on_start(),
        &state.app_version,
        cli.browser,
    ));
    match existing_action {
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
        let state_ref = &state;
        rt.block_on(async move {
            if let Ok(res) = tokio::task::spawn_blocking(move || mgr.start_tosu()).await {
                if res.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                    if let Some(err) = res.get("error").and_then(|v| v.as_str()) {
                        warn!("Auto-start tosu failed: {err}");
                        state_ref.push_notice("warn", format!("tosu: {err}"));
                    }
                }
            }
        });
    }

    let bind_str = format!("{host}:{port}");
    let listener = match rt.block_on(tokio::net::TcpListener::bind(&bind_str)) {
        Ok(l) => l,
        Err(err) => {
            error!("Failed to bind HTTP server on {bind_str}: {err}");
            let _ = state.tosu_manager.stop_tosu_managed();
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

    let use_desktop = cli.should_use_desktop_mode(desktop::has_gui_session());
    let shutdown_notify = Arc::new(Notify::new());
    state.shutdown_notify = Some(Arc::clone(&shutdown_notify));

    if !use_desktop {
        // Pure headless / CI / legacy `--browser` server mode (zero GTK/WebView initialization)
        rt.block_on(async {
            lazeriq::api::maybe_start_upgrade_autosync(&state);
            state.live_monitor.start();
            info!(
                "LAZERIQ v{} (web/headless mode) listening on {} (DB: {:?}, Settings: {:?})",
                state.app_version.trim_start_matches('v'),
                live_url,
                state.db_path,
                state.settings_path
            );

            let mut tray_handle = if !cli.no_tray {
                let lang = state.active_lang();
                let labels =
                    TrayLabels::build(&state.locales_dir, &lang, &state.app_version, &live_url);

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
                        let _ = quit_tosu.stop_tosu_managed();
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

            if cli.should_show_ui_on_start() {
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

            spawn_heap_trimmer(Arc::clone(&shutdown_notify));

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
            let _ = tosu_mgr.stop_tosu_managed();

            match srv_res {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    error!("HTTP server exited with error: {err}");
                    ExitCode::from(1)
                }
            }
        })
    } else {
        // Native cross-platform desktop mode:
        // - Windows/macOS: embedded `tao + wry` (WebView2 / WKWebView, native 144–360 Hz GPU)
        // - Linux: Chromium standalone app-window when available (native 144–360 Hz GPU & ~25 MB tray RAM),
        //   automatically falling back to embedded `tao + wry` WebKitGTK (with NVIDIA DMABUF auto-fix).
        #[cfg(target_os = "linux")]
        let linux_chromium = desktop::resolve_linux_chromium_engine(&cli.engine);
        #[cfg(not(target_os = "linux"))]
        let linux_chromium: Option<std::path::PathBuf> = None;

        let (desktop_handle, tao_event_loop, chromium_rx) = if linux_chromium.is_some() {
            let (tx, rx) = std::sync::mpsc::channel();
            (Arc::new(DesktopHandle::from_channel(tx)), None, Some(rx))
        } else {
            desktop::prepare_desktop_env(cli.software_gl);
            let event_loop = desktop::create_event_loop();
            let handle = Arc::new(DesktopHandle::from_proxy(event_loop.create_proxy()));
            (handle, Some(event_loop), None)
        };
        state.desktop = Some(Arc::clone(&desktop_handle));

        let data_dir = state
            .settings_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(settings::resolve_data_dir);
        let frontend_dir = state.frontend_dir.clone();
        let project_root = state.project_root.clone();
        let settings_path_for_close = state.settings_path.clone();
        let db_path_for_close = state.db_path.clone();
        let live_mon = Arc::clone(&state.live_monitor);
        let tosu_mgr = Arc::clone(&state.tosu_manager);

        let mut tray_handle = rt.block_on(async {
            lazeriq::api::maybe_start_upgrade_autosync(&state);
            state.live_monitor.start();
            info!(
                "LAZERIQ v{} (desktop mode) listening on {} (DB: {:?}, Settings: {:?})",
                state.app_version.trim_start_matches('v'),
                live_url,
                state.db_path,
                state.settings_path
            );

            if !cli.no_tray {
                let lang = state.active_lang();
                let labels =
                    TrayLabels::build(&state.locales_dir, &lang, &state.app_version, &live_url);

                let open_desktop = Arc::clone(&desktop_handle);
                let restart_url = live_url.clone();
                let restart_desktop = Arc::clone(&desktop_handle);
                let restart_notify = Arc::clone(&shutdown_notify);
                let quit_desktop = Arc::clone(&desktop_handle);
                let quit_notify = Arc::clone(&shutdown_notify);
                let quit_tosu = Arc::clone(&state.tosu_manager);
                let rt_handle = tokio::runtime::Handle::current();

                let callbacks = Arc::new(TrayCallbacks {
                    on_open: Arc::new(move || {
                        open_desktop.show_window();
                    }),
                    on_restart: Arc::new(move || {
                        let u = restart_url.clone();
                        let d = Arc::clone(&restart_desktop);
                        let n = Arc::clone(&restart_notify);
                        rt_handle.spawn(async move {
                            if !request_self_restart(&u).await {
                                d.quit();
                                n.notify_waiters();
                            }
                        });
                    }),
                    on_quit: Arc::new(move || {
                        quit_desktop.quit();
                        quit_notify.notify_waiters();
                        let _ = quit_tosu.stop_tosu_managed();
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
            }
        });

        let tray_enabled = tray_handle.is_some();
        let app = build_router(state);

        // Background HTTP/WS server + heap trimmer + OS termination signal bridge
        let srv_shutdown = Arc::clone(&shutdown_notify);
        let srv_handle = rt.spawn(async move {
            let res = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(srv_shutdown.notified_owned())
            .await;
            if let Err(err) = res {
                error!("HTTP server exited with error: {err}");
            }
        });

        let trim_shutdown = Arc::clone(&shutdown_notify);
        rt.spawn(async move {
            spawn_heap_trimmer(trim_shutdown);
        });

        let sig_shutdown = Arc::clone(&shutdown_notify);
        let sig_desktop = Arc::clone(&desktop_handle);
        rt.spawn(async move {
            os_termination_signal().await;
            sig_desktop.quit();
            sig_shutdown.notify_waiters();
        });

        let desktop_cfg = DesktopConfig {
            live_url,
            data_dir,
            frontend_dir,
            project_root,
            start_hidden: !cli.should_show_ui_on_start(),
            tray_enabled,
            enable_devtools: cli.enable_devtools(),
            software_gl: cli.software_gl,
            close_to_tray_check: Arc::new(move || {
                settings::get_settings_with_db(
                    Some(&settings_path_for_close),
                    Some(&db_path_for_close),
                )
                .service
                .close_to_tray
            }),
            shutdown_notify: Arc::clone(&shutdown_notify),
        };

        // Blocks main thread until user quits (close button with close_to_tray=false, tray Quit, or signal).
        #[cfg(target_os = "linux")]
        if let (Some(bin), Some(rx)) = (linux_chromium, chromium_rx) {
            desktop::run_linux_chromium_host(bin, rx, desktop_handle, desktop_cfg, cli.devtools);
        } else if let Some(event_loop) = tao_event_loop {
            desktop::run_event_loop(event_loop, desktop_handle, desktop_cfg);
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = (linux_chromium, chromium_rx);
            if let Some(event_loop) = tao_event_loop {
                desktop::run_event_loop(event_loop, desktop_handle, desktop_cfg);
            }
        }

        // Clean shutdown after EventLoop exits
        shutdown_notify.notify_waiters();
        if let Some(ref mut h) = tray_handle {
            h.shutdown();
        }
        live_mon.stop();
        let _ = tosu_mgr.stop_tosu_managed();
        let _ = rt.block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(2), srv_handle).await;
        });

        ExitCode::SUCCESS
    }
}

fn spawn_heap_trimmer(trim_shutdown: Arc<Notify>) {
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
}

async fn os_termination_signal() {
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
    }
}

async fn shutdown_signal(notify: Arc<Notify>) {
    tokio::select! {
        _ = os_termination_signal() => {},
        _ = notify.notified() => {},
    }
}
