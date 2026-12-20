use std::path::Path;

use clap::Parser;
use lazeriq::api::{build_router, AppState};
use lazeriq::cli::{Cli, Commands};
use lazeriq::config;
use lazeriq::launcher::{
    handle_existing_instance, probe_existing_instance, ExistingInstanceAction,
};
use lazeriq::tray::{load_tray_rgba, rgba_to_argb32_be, TrayLabels};
use tempfile::TempDir;
use tokio::net::TcpListener;

#[test]
fn test_cli_argument_parsing_and_subcommands() {
    // Default invocation opens browser & enables tray
    let c0 = Cli::try_parse_from(["lazeriq"]).unwrap();
    assert!(!c0.headless);
    assert!(!c0.no_tray);
    assert!(c0.should_open_browser());
    assert!(c0.command.is_none());

    // --headless and --no-browser alias disable browser auto-open
    let c1 = Cli::try_parse_from(["lazeriq", "--headless", "--no-tray", "--port", "9123"]).unwrap();
    assert!(c1.headless);
    assert!(c1.no_tray);
    assert_eq!(c1.port, Some(9123));
    assert!(!c1.should_open_browser());

    let c2 = Cli::try_parse_from(["lazeriq", "--no-browser", "--host", "0.0.0.0"]).unwrap();
    assert!(c2.headless);
    assert_eq!(c2.host.as_deref(), Some("0.0.0.0"));
    assert!(!c2.should_open_browser());

    // Subcommands matching backend/cli.py
    let c_sync = Cli::try_parse_from(["lazeriq", "sync", "--no-online"]).unwrap();
    assert_eq!(
        c_sync.command,
        Some(Commands::Sync { no_online: true })
    );

    let c_an = Cli::try_parse_from(["lazeriq", "analyze", "--limit", "25", "--workers", "4"]).unwrap();
    assert_eq!(
        c_an.command,
        Some(Commands::Analyze {
            limit: Some(25),
            workers: Some(4)
        })
    );

    let c_all = Cli::try_parse_from(["lazeriq", "all", "--no-online", "--limit", "10"]).unwrap();
    assert_eq!(
        c_all.command,
        Some(Commands::All {
            no_online: true,
            limit: Some(10),
            workers: None
        })
    );
}

#[test]
fn test_tray_icon_loading_argb_conversion_and_localized_labels() {
    let root = config::project_root();
    let frontend = root.join("frontend");
    let locales = root.join("locales");

    // Loads embedded/disk logo.png cleanly
    let (w, h, rgba) = load_tray_rgba(&frontend, &root, 32);
    assert!(w > 0 && w <= 32);
    assert!(h > 0 && h <= 32);
    assert_eq!(rgba.len(), (w * h * 4) as usize);

    // Programmatic fallback works when dirs don't exist
    let bogus = Path::new("/nonexistent_lazeriq_dir_for_test");
    let (fw, fh, frgba) = load_tray_rgba(bogus, bogus, 32);
    assert_eq!((fw, fh), (32, 32));
    assert_eq!(frgba.len(), 32 * 32 * 4);

    // RGBA -> ARGB32 big-endian channel order
    let argb = rgba_to_argb32_be(&[10, 20, 30, 255, 1, 2, 3, 128]);
    assert_eq!(argb, vec![255, 10, 20, 30, 128, 1, 2, 3]);

    // Localized tray labels for EN and RU
    let en_labels = TrayLabels::build(&locales, "en", "3.1.0", "http://127.0.0.1:8755");
    let ru_labels = TrayLabels::build(&locales, "ru", "3.1.0", "http://127.0.0.1:8755");
    assert_eq!(en_labels.header, "LAZERIQ (3.1.0)");
    assert!(!en_labels.open.is_empty());
    assert!(!en_labels.quit.is_empty());
    assert!(!ru_labels.open.is_empty());
    assert_ne!(en_labels.quit, ru_labels.quit);
}

#[tokio::test]
async fn test_single_instance_probe_and_detection() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let _conn = state.open_db().unwrap();
    let app_ver = state.app_version.clone();
    let app = build_router(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Give server a moment to accept connections
    let health = probe_existing_instance(&url).await;
    assert!(health.is_some());
    assert_eq!(health.unwrap()["status"], "ok");

    // Same version & headless=true -> AlreadyRunning without launching browser
    let action = handle_existing_instance("127.0.0.1", addr.port(), &url, true, &app_ver).await;
    assert_eq!(action, ExistingInstanceAction::AlreadyRunning);

    srv.abort();
}
