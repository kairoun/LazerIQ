use std::env;
use std::net::SocketAddr;

use lazeriq::api::{build_router, AppState};
use lazeriq::config;
use lazeriq::platform_utils;
use tracing::info;
use tracing_subscriber::EnvFilter;

struct CliOptions {
    host: Option<String>,
    port: Option<u16>,
    open_browser: bool,
}

fn parse_cli_args() -> CliOptions {
    let mut host = None;
    let mut port = None;
    let mut open_browser = false;

    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" => {
                if let Some(v) = args.get(i + 1) {
                    host = Some(v.clone());
                    i += 1;
                }
            }
            "--port" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<u16>().ok()) {
                    port = Some(v);
                    i += 1;
                }
            }
            "--open" => {
                open_browser = true;
            }
            "--headless" | "--no-browser" => {
                open_browser = false;
            }
            _ => {}
        }
        i += 1;
    }

    CliOptions {
        host,
        port,
        open_browser,
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = parse_cli_args();
    let state = AppState::from_env();

    // Initialize SQLite schema & lightweight migrations (preserving existing user DB 1-to-1)
    {
        let _conn = state
            .open_db()
            .map_err(|e| format!("Failed to initialize SQLite DB at {:?}: {}", state.db_path, e.detail))?;
    }

    let cfg = state.load_settings();
    let _ = state.autostart.sync_autostart_path_with(None, cfg.service.web_port);
    lazeriq::api::maybe_start_upgrade_autosync(&state);

    let host = cli.host.unwrap_or_else(config::default_host);
    let port = cli.port.unwrap_or(cfg.service.web_port);
    let bind_str = format!("{host}:{port}");
    let listener = tokio::net::TcpListener::bind(&bind_str).await?;
    let local_addr = listener.local_addr()?;

    let url = format!("http://{local_addr}");
    info!(
        "LAZERIQ v{} (Rust backend) listening on {} (DB: {:?}, Settings: {:?})",
        state.app_version, url, state.db_path, state.settings_path
    );

    if cli.open_browser {
        platform_utils::open_url_in_browser(&url);
    }

    let app = build_router(state);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;

    Ok(())
}

async fn shutdown_signal() {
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
