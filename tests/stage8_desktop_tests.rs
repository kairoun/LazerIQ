use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use clap::Parser;
use http_body_util::BodyExt;
use lazeriq::api::{build_router, AppState};
use lazeriq::cli::Cli;
use lazeriq::desktop::{
    build_chromium_app_args, clamp_window_state, has_fatal_gpu_surface_error, is_local_app_url,
    load_window_state, resolve_linux_chromium_engine, save_window_state_to_disk,
    seed_chromium_app_profile, ChromiumLaunchTier, DesktopEvent, DesktopHandle, MonitorRect,
    WindowState, DEFAULT_WIN_HEIGHT, DEFAULT_WIN_WIDTH, MIN_WIN_HEIGHT, MIN_WIN_WIDTH,
};
use lazeriq::launcher::{
    handle_existing_instance_with_mode, request_focus_existing_window, ExistingInstanceAction,
};
use lazeriq::settings;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tower::ServiceExt;

async fn send_req(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    let req_body = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(builder.body(req_body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, bytes)
}

#[test]
fn test_desktop_cli_flags_and_mode_resolution() {
    // Default invocation uses desktop mode when GUI session is available
    let c0 = Cli::try_parse_from(["lazeriq"]).unwrap();
    assert!(!c0.browser);
    assert!(!c0.devtools);
    assert!(!c0.software_gl);
    assert!(c0.should_show_ui_on_start());
    assert!(c0.should_use_desktop_mode(true));
    assert!(!c0.should_use_desktop_mode(false));

    // --browser forces legacy browser mode even with GUI available
    let c_browser = Cli::try_parse_from(["lazeriq", "--browser"]).unwrap();
    assert!(c_browser.browser);
    assert!(c_browser.should_show_ui_on_start());
    assert!(!c_browser.should_use_desktop_mode(true));

    // --headless WITH tray (OS Autostart) keeps desktop EventLoop ready (WebView unloaded until tray click)
    let c_auto = Cli::try_parse_from(["lazeriq", "--headless"]).unwrap();
    assert!(!c_auto.should_show_ui_on_start());
    assert!(c_auto.should_use_desktop_mode(true));
    assert!(!c_auto.should_use_desktop_mode(false));

    // --headless --no-tray (CI smoke test / pure daemon) skips GUI init completely
    let c_ci = Cli::try_parse_from(["lazeriq", "--headless", "--no-tray"]).unwrap();
    assert!(!c_ci.should_show_ui_on_start());
    assert!(!c_ci.should_use_desktop_mode(true));

    // --devtools and --software-gl flags parse cleanly
    let c_dev = Cli::try_parse_from(["lazeriq", "--devtools", "--software-gl"]).unwrap();
    assert!(c_dev.devtools);
    assert!(c_dev.enable_devtools());
    assert!(c_dev.software_gl);
    assert!(c_dev.should_use_desktop_mode(true));

    // Subcommands never launch desktop GUI
    let c_sync = Cli::try_parse_from(["lazeriq", "sync"]).unwrap();
    assert!(!c_sync.should_use_desktop_mode(true));
}

#[test]
fn test_window_state_persistence_and_multimonitor_clamping() {
    let tmp = TempDir::new().unwrap();
    let def = load_window_state(tmp.path());
    assert_eq!(def.width, DEFAULT_WIN_WIDTH);
    assert_eq!(def.height, DEFAULT_WIN_HEIGHT);
    assert!(!def.maximized);

    let saved = WindowState {
        width: 1600.0,
        height: 920.0,
        x: Some(120),
        y: Some(80),
        maximized: true,
    };
    save_window_state_to_disk(tmp.path(), &saved);
    let reloaded = load_window_state(tmp.path());
    assert_eq!(reloaded, saved);

    // Primary 1920x1080 monitor keeps valid coordinates
    let monitors = [MonitorRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    }];
    let ok = clamp_window_state(&reloaded, &monitors);
    assert_eq!(ok.x, Some(120));
    assert_eq!(ok.y, Some(80));
    assert_eq!(ok.width, 1600.0);
    assert_eq!(ok.height, 920.0);

    // Disconnected 2nd monitor off-screen coords are reset to None so OS centers window cleanly
    let offscreen = WindowState {
        width: 400.0, // below min
        height: 300.0,
        x: Some(3200),
        y: Some(200),
        maximized: false,
    };
    let clamped = clamp_window_state(&offscreen, &monitors);
    assert_eq!(clamped.width, MIN_WIN_WIDTH);
    assert_eq!(clamped.height, MIN_WIN_HEIGHT);
    assert_eq!(clamped.x, None);
    assert_eq!(clamped.y, None);
}

#[test]
fn test_local_app_url_navigation_guard() {
    let origin = "http://127.0.0.1:8765";
    assert!(is_local_app_url("http://127.0.0.1:8765", origin));
    assert!(is_local_app_url("http://127.0.0.1:8765/", origin));
    assert!(is_local_app_url("http://127.0.0.1:8765/?tab=live", origin));
    assert!(is_local_app_url("http://localhost:8765/api/health", origin));
    assert!(is_local_app_url("about:blank", origin));

    // External URLs or different ports must be rejected so they open in OS browser
    assert!(!is_local_app_url("https://osu.ppy.sh/beatmapsets/1234", origin));
    assert!(!is_local_app_url("https://github.com/kairoun/LazerIQ", origin));
    assert!(!is_local_app_url("http://127.0.0.1:9999/", origin));
    assert!(!is_local_app_url("http://127.0.0.1:87650/", origin));
}

#[test]
fn test_close_to_tray_setting_defaults_and_backward_compat() {
    let tmp = TempDir::new().unwrap();
    let cfg_path = tmp.path().join("settings.json");
    let db_path = tmp.path().join("osu_coach.db");

    // Legacy settings.json without `close_to_tray` field must default to true
    std::fs::write(
        &cfg_path,
        r#"{"service":{"web_port":8765,"tosu_port":24050,"tosu_autostart":true}}"#,
    )
    .unwrap();
    let loaded = settings::get_settings_with_db(Some(&cfg_path), Some(&db_path));
    assert!(loaded.service.close_to_tray);

    // Updating close_to_tray to false persists cleanly
    let updated = settings::save_settings_with_db(
        &json!({ "service": { "close_to_tray": false } }),
        Some(&cfg_path),
        Some(&db_path),
    );
    assert!(!updated.service.close_to_tray);
    let reloaded = settings::get_settings_with_db(Some(&cfg_path), Some(&db_path));
    assert!(!reloaded.service.close_to_tray);
}

#[tokio::test]
async fn test_focus_endpoint_and_single_instance_desktop_handoff() {
    let tmp = TempDir::new().unwrap();
    let events: Arc<Mutex<Vec<DesktopEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_sink = Arc::clone(&events);
    let handle = Arc::new(DesktopHandle::for_test(
        false,
        Arc::new(move |ev| {
            ev_sink.lock().push(ev);
        }),
    ));

    let mut state = AppState::for_test(tmp.path());
    state.desktop = Some(Arc::clone(&handle));
    let _conn = state.open_db().unwrap();
    let app_ver = state.app_version.clone();
    let app = build_router(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    let srv = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    // 1. /api/health reports desktop_mode: true
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let health: Value = client
        .get(format!("{url}/api/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["desktop_mode"], true);

    // 2. Direct /api/system/focus request dispatches ShowWindow
    assert!(request_focus_existing_window(&url).await);
    assert_eq!(*events.lock(), vec![DesktopEvent::ShowWindow]);
    assert!(handle.is_window_visible());

    // 3. Second instance launch (non-headless, desktop mode) focuses existing window instead of opening browser
    events.lock().clear();
    let action = handle_existing_instance_with_mode(
        "127.0.0.1",
        addr.port(),
        &url,
        false,
        &app_ver,
        false,
    )
    .await;
    assert_eq!(action, ExistingInstanceAction::AlreadyRunning);
    assert_eq!(*events.lock(), vec![DesktopEvent::ShowWindow]);

    srv.abort();
}

#[tokio::test]
async fn test_offline_fonts_and_index_have_no_google_cdn() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let _conn = state.open_db().unwrap();
    let app = build_router(state);

    // index.html no longer depends on fonts.googleapis.com and disables Chrome translate bubble
    let (st, html_bytes) = send_req(&app, Method::GET, "/", None).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8(html_bytes).unwrap();
    assert!(!html.contains("fonts.googleapis.com"));
    assert!(!html.contains("fonts.gstatic.com"));
    assert!(html.contains(r#"name="google" content="notranslate""#));

    // Bundled woff2 font files are served cleanly via /static/assets/fonts/
    for font in [
        "/static/assets/fonts/manrope-latin.woff2",
        "/static/assets/fonts/manrope-cyrillic.woff2",
        "/static/assets/fonts/onest-latin.woff2",
        "/static/assets/fonts/onest-cyrillic.woff2",
    ] {
        let (fst, bytes) = send_req(&app, Method::GET, font, None).await;
        assert_eq!(fst, StatusCode::OK, "Missing bundled font {font}");
        assert!(bytes.len() > 2000, "Font {font} unexpectedly small");
        assert_eq!(&bytes[..4], b"wOF2", "Invalid WOFF2 header for {font}");
    }
}

#[test]
fn test_chromium_profile_seeding_and_engine_selection() {
    let tmp = TempDir::new().unwrap();
    let prof = tmp.path().join("desktop_profile");
    seed_chromium_app_profile(&prof);

    assert!(prof.join("First Run").is_file());
    let prefs_txt = std::fs::read_to_string(prof.join("Default").join("Preferences")).unwrap();
    let prefs: Value = serde_json::from_str(&prefs_txt).unwrap();
    assert_eq!(prefs["translate"]["enabled"], false);
    assert_eq!(prefs["download"]["prompt_for_download"], true);
    assert_eq!(prefs["browser"]["custom_chrome_frame"], false);
    assert_eq!(prefs["profile"]["password_manager_enabled"], false);

    // Explicit webview engine always disables Chromium host
    assert!(resolve_linux_chromium_engine("webview").is_none());
}

#[tokio::test]
async fn test_native_calibration_export_endpoint_requires_loopback() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let _conn = state.open_db().unwrap();
    let app = build_router(state);

    let remote_addr: std::net::SocketAddr = "203.0.113.10:54321".parse().unwrap();
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/api/skillsets/calibration/export-native")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(remote_addr));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[test]
fn test_chromium_args_are_distro_safe_and_gpu_watchdog_detects_surface_loss() {
    let prof = std::path::Path::new("/tmp/lazeriq_test_profile");
    let normal = build_chromium_app_args(
        "http://127.0.0.1:8765/?desktop=1",
        prof,
        ChromiumLaunchTier::Normal,
        false,
    );
    let joined = normal.join(" ");
    assert!(joined.contains("--ozone-platform-hint=auto"));
    // Guard against risky GPU/IPC flags that break Wayland/Mesa/VM/Snap distros
    assert!(!joined.contains("--in-process-gpu"));
    assert!(!joined.contains("--use-angle"));
    assert!(!joined.contains("--disable-software-rasterizer"));
    assert!(!joined.contains("NetworkServiceInProcess"));
    assert!(!joined.contains("--disable-gpu"));

    let x11_tier = build_chromium_app_args(
        "http://127.0.0.1:8765/?desktop=1",
        prof,
        ChromiumLaunchTier::ForceX11,
        false,
    );
    assert!(x11_tier.iter().any(|a| a == "--ozone-platform=x11"));

    let sw_tier = build_chromium_app_args(
        "http://127.0.0.1:8765/?desktop=1",
        prof,
        ChromiumLaunchTier::SoftwareGpu,
        false,
    );
    assert!(sw_tier.iter().any(|a| a == "--disable-gpu"));

    // Benign D-Bus portal warnings must never trigger watchdog recovery
    let benign_log = "\
[1:1] ERROR:dbus/object_proxy.cc:572 Failed to call method: org.freedesktop.portal.Secret\n\
[1:1] ERROR:dbus/object_proxy.cc:572 Failed to call method: org.freedesktop.portal.GlobalShortcuts\n";
    assert!(!has_fatal_gpu_surface_error(benign_log));

    // Repeated SkSurface / MakeCurrent context loss must trigger automatic safe recovery
    let broken_log = "\
[1:2] ERROR:shared_image_representation.cc:452 Unable to initialize SkSurface\n\
[1:2] ERROR:raster_decoder.cc:1119 RasterDecoderImpl: Context lost during MakeCurrent.\n\
[1:2] ERROR:shared_context_state.cc:1004 Failed to make current since context is marked as lost\n";
    assert!(has_fatal_gpu_surface_error(broken_log));
}
