use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, Path as AxumPath, Query, Request as AxumRequest, State,
};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::analytics;
use crate::assets;
use crate::autostart::AutostartManager;
use crate::coach_engine;
use crate::config;
use crate::db;
use crate::farm_engine;
use crate::i18n;
use crate::live_monitor::LiveMonitor;
use crate::platform_utils::{
    clean_subprocess_env, configure_detached_command, shell_open_target, IS_WINDOWS,
};
use crate::replay_analyzer;
use crate::replay_scene;
use crate::settings::{self, Settings};
use crate::similar_engine;
use crate::skillset_tagger;
use crate::skin_manager;
use crate::sync;
use crate::tosu_manager::{self, TosuManager};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncState {
    pub running: bool,
    pub stage: String,
    pub last_run: Option<String>,
    pub last_result: Option<Value>,
    pub error: Option<String>,
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            running: false,
            stage: "idle".to_string(),
            last_run: None,
            last_result: None,
            error: None,
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub project_root: PathBuf,
    pub frontend_dir: PathBuf,
    pub locales_dir: PathBuf,
    pub settings_path: PathBuf,
    pub db_path: PathBuf,
    pub realm_bridge_bin: PathBuf,
    pub app_version: String,
    pub autostart: AutostartManager,
    pub tosu_manager: Arc<TosuManager>,
    pub live_monitor: Arc<LiveMonitor>,
    pub sync_state: Arc<Mutex<SyncState>>,
    pub preview_info_cache: Arc<Mutex<HashMap<String, Value>>>,
    pub notices: Arc<Mutex<Vec<Value>>>,
    pub browser_seen: Arc<AtomicBool>,
    pub allow_process_exit: bool,
    pub desktop: Option<Arc<crate::desktop::DesktopHandle>>,
    pub shutdown_notify: Option<Arc<tokio::sync::Notify>>,
}

impl AppState {
    pub fn from_env() -> Self {
        let project_root = config::project_root();
        let frontend_dir = project_root.join("frontend");
        let locales_dir = project_root.join("locales");
        let data_dir = settings::resolve_data_dir();
        let settings_path = settings::default_settings_path();
        let db_path = settings::default_db_path();
        let realm_bridge_bin = config::resolve_realm_bridge(&project_root);
        let app_version = config::read_app_version(&project_root);
        let autostart = AutostartManager::default();
        let tosu_dir = tosu_manager::resolve_tosu_dir(&project_root);
        let tosu_mgr = Arc::new(TosuManager::new(
            project_root.clone(),
            data_dir,
            tosu_dir,
            settings_path.clone(),
            db_path.clone(),
            locales_dir.clone(),
            autostart.clone(),
        ));
        let live_mon = Arc::new(LiveMonitor::new(
            Arc::clone(&tosu_mgr),
            db_path.clone(),
            settings_path.clone(),
            locales_dir.clone(),
            realm_bridge_bin.clone(),
        ));
        let mon_weak = Arc::downgrade(&live_mon);
        tosu_mgr.set_on_progress(Arc::new(move |_st| {
            if let Some(m) = mon_weak.upgrade() {
                m.broadcast_now();
            }
        }));
        Self {
            project_root,
            frontend_dir,
            locales_dir,
            settings_path,
            db_path,
            realm_bridge_bin,
            app_version,
            autostart,
            tosu_manager: tosu_mgr,
            live_monitor: live_mon,
            sync_state: Arc::new(Mutex::new(SyncState::default())),
            preview_info_cache: Arc::new(Mutex::new(HashMap::new())),
            notices: Arc::new(Mutex::new(Vec::new())),
            browser_seen: Arc::new(AtomicBool::new(false)),
            allow_process_exit: true,
            desktop: None,
            shutdown_notify: None,
        }
    }

    pub fn for_test(data_dir: &Path) -> Self {
        let project_root = config::project_root();
        let frontend_dir = project_root.join("frontend");
        let locales_dir = project_root.join("locales");
        let settings_path = data_dir.join("settings.json");
        let db_path = data_dir.join("osu_coach.db");
        let realm_bridge_bin = config::resolve_realm_bridge(&project_root);
        let app_version = config::read_app_version(&project_root);
        let mut autostart = AutostartManager::default();
        autostart.xdg_autostart_dir = data_dir.join("xdg_autostart");
        autostart.data_dir = data_dir.to_path_buf();

        let tosu_dir = data_dir.join("tosu");
        let tosu_mgr = Arc::new(TosuManager::new(
            project_root.clone(),
            data_dir.to_path_buf(),
            tosu_dir,
            settings_path.clone(),
            db_path.clone(),
            locales_dir.clone(),
            autostart.clone(),
        ));
        let live_mon = Arc::new(LiveMonitor::new(
            Arc::clone(&tosu_mgr),
            db_path.clone(),
            settings_path.clone(),
            locales_dir.clone(),
            realm_bridge_bin.clone(),
        ));
        let mon_weak = Arc::downgrade(&live_mon);
        tosu_mgr.set_on_progress(Arc::new(move |_st| {
            if let Some(m) = mon_weak.upgrade() {
                m.broadcast_now();
            }
        }));

        Self {
            project_root,
            frontend_dir,
            locales_dir,
            settings_path,
            db_path,
            realm_bridge_bin,
            app_version,
            autostart,
            tosu_manager: tosu_mgr,
            live_monitor: live_mon,
            sync_state: Arc::new(Mutex::new(SyncState::default())),
            preview_info_cache: Arc::new(Mutex::new(HashMap::new())),
            notices: Arc::new(Mutex::new(Vec::new())),
            browser_seen: Arc::new(AtomicBool::new(false)),
            allow_process_exit: false,
            desktop: None,
            shutdown_notify: None,
        }
    }

    pub fn push_notice(&self, level: &str, message: impl Into<String>) {
        static NOTICE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NOTICE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut q = self.notices.lock();
        q.push(json!({
            "id": id,
            "level": level,
            "message": message.into(),
        }));
        if q.len() > 20 {
            let drain = q.len() - 20;
            q.drain(0..drain);
        }
    }

    pub fn open_db(&self) -> Result<Connection, ApiError> {
        let conn = db::get_conn(Some(&self.db_path))
            .map_err(|e| ApiError::internal(format!("SQLite open failed: {e}")))?;
        db::init_db(&conn)
            .map_err(|e| ApiError::internal(format!("SQLite init failed: {e}")))?;
        Ok(conn)
    }

    pub fn load_settings(&self) -> Settings {
        settings::get_settings_with_db(Some(&self.settings_path), Some(&self.db_path))
    }

    pub fn save_settings(&self, patch: &Value) -> Settings {
        settings::save_settings_with_db(patch, Some(&self.settings_path), Some(&self.db_path))
    }

    pub fn reset_settings(&self) -> Settings {
        settings::reset_settings_with_db(Some(&self.settings_path), Some(&self.db_path))
    }

    pub fn active_lang(&self) -> String {
        let cfg = self.load_settings();
        i18n::get_active_language_for(&cfg)
    }

    pub fn coach_context(&self) -> coach_engine::CoachContext {
        let cfg = self.load_settings();
        self.coach_context_for(&cfg)
    }

    pub fn coach_context_for(&self, cfg: &Settings) -> coach_engine::CoachContext {
        coach_engine::CoachContext {
            workout: cfg.workout.clone(),
            farm: cfg.farm.clone(),
            osu_files_dir: settings::get_osu_files_dir_from(cfg),
            realm_path: settings::get_client_realm_path_from(cfg),
            realm_bridge_bin: self.realm_bridge_bin.clone(),
            locales_dir: self.locales_dir.clone(),
            lang: i18n::get_active_language_for(cfg),
            override_osu_running: None,
        }
    }

    pub fn calibration_path(&self) -> PathBuf {
        self.settings_path
            .parent()
            .unwrap_or_else(|| Path::new("data"))
            .join("tagger_calibration.json")
    }

    pub fn skin_context(&self) -> skin_manager::SkinContext {
        let cfg = self.load_settings();
        self.skin_context_for(&cfg)
    }

    pub fn skin_context_for(&self, cfg: &Settings) -> skin_manager::SkinContext {
        let data_dir = self
            .settings_path
            .parent()
            .unwrap_or_else(|| Path::new("data"));
        skin_manager::SkinContext {
            custom_skins_dir: data_dir.join("skins"),
            skins_cache_path: data_dir.join("skins_cache.json"),
            realm_path: settings::get_client_realm_path_from(cfg),
            osu_files_dir: settings::get_osu_files_dir_from(cfg),
            realm_bridge_bin: self.realm_bridge_bin.clone(),
            locales_dir: self.locales_dir.clone(),
            lang: i18n::get_active_language_for(cfg),
        }
    }

    pub fn t(&self, key: &str, args: &[(&str, &str)]) -> String {
        let lang = self.active_lang();
        let bundle = i18n::get_bundle_in(&self.locales_dir, Some(&lang));
        let tmpl = if let Some(v) = bundle.get(key) {
            v.clone()
        } else {
            i18n::get_bundle_in(&self.locales_dir, Some("en"))
                .get(key)
                .cloned()
                .unwrap_or_else(|| key.to_string())
        };
        i18n::format_safe_template(&tmpl, args)
    }
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub detail: String,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, detail)
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }

    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, detail)
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, detail)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "detail": self.detail }))).into_response()
    }
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(serve_index))
        .route("/static/{*path}", get(serve_static))
        .route("/api/health", get(api_health))
        .route("/api/i18n", get(api_get_i18n))
        // Settings & environment
        .route("/api/settings", get(api_get_settings).put(api_put_settings))
        .route("/api/settings/reset", post(api_reset_settings))
        .route("/api/settings/autodetect", post(api_autodetect_paths))
        .route("/api/settings/check-profile", post(api_check_profile))
        .route("/api/maintenance/tag-skillsets", post(api_tag_skillsets))
        .route(
            "/api/skillsets/calibration",
            get(api_get_skillset_calibration).delete(api_reset_skillset_calibration),
        )
        .route("/api/skillsets/correct", post(api_correct_skillset_tag))
        .route(
            "/api/skillsets/calibration/export",
            get(api_export_skillset_calibration),
        )
        .route(
            "/api/skillsets/calibration/export-native",
            post(api_export_skillset_calibration_native),
        )
        .route(
            "/api/maintenance/reanalyze-replays",
            post(api_reanalyze_replays),
        )
        // Onboarding & mascot
        .route("/api/onboarding/status", get(api_onboarding_status))
        .route("/api/onboarding/complete", post(api_onboarding_complete))
        .route("/api/onboarding/reset", post(api_onboarding_reset))
        .route("/api/mascot/assets", get(api_mascot_assets))
        // System & autostart
        .route(
            "/api/system/autostart",
            get(api_get_autostart).post(api_set_autostart),
        )
        .route("/api/system/focus", post(api_system_focus))
        .route("/api/system/shutdown", post(api_system_shutdown))
        .route("/api/system/restart", post(api_system_restart))
        // Local beatmap media & open-in-game
        .route("/api/bg/{md5}", get(api_beatmap_bg))
        .route("/api/audio/{md5}/preview-info", get(api_beatmap_preview_info))
        .route("/api/audio/{md5}", get(api_beatmap_audio))
        .route(
            "/api/open-in-game/score/{score_id}",
            post(api_open_score_in_game),
        )
        .route(
            "/api/open-in-game/beatmap/{md5}",
            post(api_open_beatmap_in_game),
        )
        // Sync status
        .route("/api/sync/status", get(api_sync_status))
        .route("/api/sync", post(api_trigger_sync))
        // Scores, replays, scenes & skins (Stage 3B)
        .route("/api/scores", get(api_scores))
        .route("/api/scores/{score_id}/replay", get(api_score_replay))
        .route("/api/scores/{score_id}/scene", get(api_score_scene))
        .route("/api/skins", get(api_list_skins))
        .route(
            "/api/skins/import",
            post(api_import_skin).layer(DefaultBodyLimit::max(260 * 1024 * 1024)),
        )
        .route("/api/skins/{skin_id}/config", get(api_skin_config))
        .route("/api/skins/{skin_id}/asset/{*asset_key}", get(api_skin_asset))
        // Analytics: overview, trends & sessions (Stage 4A)
        .route("/api/overview", get(api_overview))
        .route("/api/trends", get(api_trends))
        .route("/api/sessions", get(api_sessions))
        .route("/api/sessions/{session_id}", get(api_session_detail))
        // Personal Coach: weekly, debrief, workouts, feedback & realm export (Stage 4B)
        .route("/api/coach/status", get(api_coach_status))
        .route("/api/coach/goals", get(api_coach_goals))
        .route("/api/coach/weekly", get(api_coach_weekly))
        .route("/api/coach/debrief", get(api_coach_debrief))
        .route("/api/coach/workout", get(api_coach_workout))
        .route(
            "/api/coach/export-collection",
            post(api_coach_export_collection),
        )
        .route(
            "/api/coach/workout/feedback",
            post(api_coach_workout_feedback),
        )
        .route(
            "/api/coach/workout/expand",
            post(api_coach_workout_expand),
        )
        // PP Farm recommendations, feedback & expansion (Stage 4C)
        .route("/api/farm/recommendations", get(api_farm_recommendations))
        .route("/api/farm/feedback", post(api_farm_feedback))
        .route("/api/farm/expand", post(api_farm_expand))
        // Similar beatmaps finder
        .route("/api/similar/search", get(api_similar_search))
        .route("/api/similar/recent", get(api_similar_recent))
        .route("/api/similar/find", get(api_similar_find))
        // Live monitor & tosu management (Stage 5)
        .route("/api/live/status", get(api_live_status))
        .route("/api/live/attempts", delete(api_clear_live_attempts))
        .route("/api/tosu/status", get(api_tosu_status))
        .route("/api/tosu/install", post(api_tosu_install))
        .route("/api/tosu/start", post(api_tosu_start))
        .route("/api/tosu/stop", post(api_tosu_stop))
        .route("/api/tosu/grant-memory", post(api_tosu_grant_memory))
        .route("/ws/live", get(ws_live))
        .with_state(state)
}

// ---------------- STATIC & INDEX.HTML ----------------

fn render_fresh_index_html(frontend_dir: &Path) -> Result<String, ApiError> {
    let (bytes, _) = assets::read_frontend_file(frontend_dir, "index.html")
        .ok_or_else(|| ApiError::not_found("frontend/index.html not found"))?;
    let html = String::from_utf8(bytes)
        .map_err(|e| ApiError::internal(format!("Invalid UTF-8 in index.html: {e}")))?;

    static ASSET_RE: OnceLock<Regex> = OnceLock::new();
    let re = ASSET_RE.get_or_init(|| Regex::new(r#"(["'])(/static/[^"']+\.(?:js|css))(["'])"#).unwrap());

    let stamped = re.replace_all(&html, |caps: &regex::Captures<'_>| {
        let q1 = &caps[1];
        let url_path = &caps[2];
        let q2 = &caps[3];
        if q1 != q2 {
            return caps[0].to_string();
        }
        let rel = url_path.trim_start_matches("/static/");
        let ver = assets::frontend_asset_version(frontend_dir, rel);
        format!("{q1}{url_path}?v={ver}{q2}")
    });

    Ok(stamped.into_owned())
}

async fn serve_index(State(state): State<AppState>) -> Result<Response, ApiError> {
    let body = render_fresh_index_html(&state.frontend_dir)?;
    Ok((
        [(
            header::CACHE_CONTROL,
            "no-store, no-cache, must-revalidate",
        )],
        Html(body),
    )
        .into_response())
}

async fn serve_static(
    State(state): State<AppState>,
    AxumPath(path): AxumPath<String>,
) -> Result<Response, ApiError> {
    let Some((bytes, _)) = assets::read_frontend_file(&state.frontend_dir, &path) else {
        return Err(ApiError::not_found("Static asset not found"));
    };

    let mime = mime_guess::from_path(&path).first_or_octet_stream();
    let low = path.to_lowercase();
    let cache_ctrl = if low.ends_with(".js") || low.ends_with(".css") || low.ends_with(".html") {
        "no-cache, must-revalidate"
    } else {
        "public, max-age=3600"
    };

    Ok((
        [
            (header::CONTENT_TYPE, mime.as_ref()),
            (header::CACHE_CONTROL, cache_ctrl),
        ],
        bytes,
    )
        .into_response())
}

// ---------------- HEALTH & SYSTEM ----------------

async fn api_health(State(state): State<AppState>) -> Json<Value> {
    let raw_app = env::var("APPIMAGE").unwrap_or_default();
    let real_app = if raw_app.is_empty() {
        String::new()
    } else {
        fs::canonicalize(&raw_app)
            .unwrap_or_else(|_| PathBuf::from(&raw_app))
            .to_string_lossy()
            .into_owned()
    };

    let raw_win = env::var("LAZERIQ_LAUNCHER_EXE").unwrap_or_default();
    let real_win = if raw_win.is_empty() {
        String::new()
    } else {
        fs::canonicalize(&raw_win)
            .unwrap_or_else(|_| PathBuf::from(&raw_win))
            .to_string_lossy()
            .into_owned()
    };

    let sync = state.sync_state.lock().clone();
    let notices = state.notices.lock().clone();
    let exe_mtime = crate::launcher::current_exe_mtime();

    Json(json!({
        "status": "ok",
        "stage": 3,
        "platform": if IS_WINDOWS { "windows" } else { "linux" },
        "desktop_mode": state.desktop.is_some(),
        "app_version": state.app_version,
        "appimage": real_app,
        "launcher_exe": real_win,
        "exe_mtime": exe_mtime,
        "pid": std::process::id(),
        "sync": sync,
        "notices": notices,
        "tosu_connected": state.live_monitor.is_tosu_connected(),
    }))
}

#[derive(Debug, Deserialize)]
struct AutostartRequest {
    enabled: bool,
}

async fn api_get_autostart(State(state): State<AppState>) -> Json<Value> {
    Json(serde_json::to_value(state.autostart.get_autostart_status()).unwrap_or_else(|_| json!({})))
}

async fn api_set_autostart(
    State(state): State<AppState>,
    Json(req): Json<AutostartRequest>,
) -> Json<Value> {
    let port = state.load_settings().service.web_port;
    Json(state.autostart.set_autostart_with(req.enabled, None, port))
}

async fn api_system_focus(
    State(state): State<AppState>,
    req: AxumRequest,
) -> Result<Json<Value>, ApiError> {
    if let Some(ConnectInfo(addr)) = req.extensions().get::<ConnectInfo<SocketAddr>>() {
        if !addr.ip().is_loopback() {
            return Err(ApiError::forbidden("Forbidden"));
        }
    }

    if let Some(ref desktop) = state.desktop {
        let ok = desktop.show_window();
        Ok(Json(json!({ "ok": ok, "mode": "desktop" })))
    } else {
        Ok(Json(json!({ "ok": false, "mode": "web" })))
    }
}

async fn api_system_shutdown(
    State(state): State<AppState>,
    req: AxumRequest,
) -> Result<Json<Value>, ApiError> {
    if let Some(ConnectInfo(addr)) = req.extensions().get::<ConnectInfo<SocketAddr>>() {
        if !addr.ip().is_loopback() {
            return Err(ApiError::forbidden("Forbidden"));
        }
    }

    if state.allow_process_exit && env::var_os("PYTEST_CURRENT_TEST").is_none() {
        let tosu_mgr = Arc::clone(&state.tosu_manager);
        let live_mon = Arc::clone(&state.live_monitor);
        let desktop = state.desktop.clone();
        let shutdown = state.shutdown_notify.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            live_mon.stop();
            let _ = tokio::task::spawn_blocking(move || tosu_mgr.stop_tosu_managed()).await;
            if let Some(ref d) = desktop {
                d.quit();
            }
            if let Some(ref n) = shutdown {
                n.notify_waiters();
            }
            tokio::time::sleep(Duration::from_millis(1200)).await;
            std::process::exit(0);
        });
    }

    Ok(Json(json!({ "ok": true })))
}

async fn api_system_restart(State(state): State<AppState>) -> Json<Value> {
    let reopen_window = state
        .desktop
        .as_ref()
        .map(|d| d.is_window_visible())
        .unwrap_or(false);
    let launch_ui_flag = if reopen_window { "--open" } else { "--headless" };

    if IS_WINDOWS {
        let exe = env::var("LAZERIQ_LAUNCHER_EXE")
            .ok()
            .filter(|p| Path::new(p).is_file())
            .map(PathBuf::from)
            .or_else(|| env::current_exe().ok());

        if state.allow_process_exit {
            if let Some(bin) = exe {
                let tosu_mgr = Arc::clone(&state.tosu_manager);
                let live_mon = Arc::clone(&state.live_monitor);
                let desktop = state.desktop.clone();
                let shutdown = state.shutdown_notify.clone();
                let flag = launch_ui_flag.to_string();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    live_mon.stop();
                    let _ = tokio::task::spawn_blocking(move || tosu_mgr.stop_tosu_managed()).await;
                    let mut cmd = Command::new(bin);
                    cmd.arg(&flag)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    configure_detached_command(&mut cmd);
                    let _ = cmd.spawn();
                    if let Some(ref d) = desktop {
                        d.quit();
                    }
                    if let Some(ref n) = shutdown {
                        n.notify_waiters();
                    }
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    std::process::exit(0);
                });
            }
        }
        return Json(json!({
            "ok": true,
            "service": "windows",
            "reopen_window": reopen_window,
            "message": state.t("be.api.restarting_win", &[]),
        }));
    }

    if let Some(appimage_path) = env::var("APPIMAGE").ok().filter(|p| Path::new(p).is_file()) {
        if state.allow_process_exit {
            let tosu_mgr = Arc::clone(&state.tosu_manager);
            let live_mon = Arc::clone(&state.live_monitor);
            let desktop = state.desktop.clone();
            let shutdown = state.shutdown_notify.clone();
            let flag = launch_ui_flag.to_string();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                live_mon.stop();
                let _ = tokio::task::spawn_blocking(move || tosu_mgr.stop_tosu_managed()).await;
                let quoted = shlex::try_quote(&appimage_path)
                    .map(|c| c.into_owned())
                    .unwrap_or(appimage_path);
                let mut cmd = Command::new("bash");
                cmd.args([
                    "-c",
                    &format!("sleep 0.6 && exec {quoted} {flag} --foreground"),
                ])
                .env_clear()
                .envs(clean_subprocess_env(None))
                .env("LAZERIQ_DETACHED", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
                configure_detached_command(&mut cmd);
                let _ = cmd.spawn();
                if let Some(ref d) = desktop {
                    d.quit();
                }
                if let Some(ref n) = shutdown {
                    n.notify_waiters();
                }
                tokio::time::sleep(Duration::from_millis(600)).await;
                std::process::exit(0);
            });
        }
        return Json(json!({
            "ok": true,
            "service": "appimage",
            "reopen_window": reopen_window,
            "message": state.t("be.api.restarting_appimage", &[]),
        }));
    }

    if let Ok(exe_path) = env::current_exe() {
        if exe_path.is_file() {
            if state.allow_process_exit {
                let tosu_mgr = Arc::clone(&state.tosu_manager);
                let live_mon = Arc::clone(&state.live_monitor);
                let desktop = state.desktop.clone();
                let shutdown = state.shutdown_notify.clone();
                let port = state.load_settings().service.web_port;
                let exe_str = exe_path.to_string_lossy().into_owned();
                let flag = launch_ui_flag.to_string();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    live_mon.stop();
                    let _ = tokio::task::spawn_blocking(move || tosu_mgr.stop_tosu_managed()).await;
                    let quoted = shlex::try_quote(&exe_str)
                        .map(|c| c.into_owned())
                        .unwrap_or(exe_str);
                    let mut cmd = Command::new("bash");
                    cmd.args([
                        "-c",
                        &format!("sleep 0.6 && exec {quoted} {flag} --foreground --port {port}"),
                    ])
                    .env("LAZERIQ_DETACHED", "1")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                    configure_detached_command(&mut cmd);
                    let _ = cmd.spawn();
                    if let Some(ref d) = desktop {
                        d.quit();
                    }
                    if let Some(ref n) = shutdown {
                        n.notify_waiters();
                    }
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    std::process::exit(0);
                });
            }
            return Json(json!({
                "ok": true,
                "service": "native",
                "reopen_window": reopen_window,
                "message": state.t("be.api.restarting_svc", &[]),
            }));
        }
    }

    Json(json!({
        "ok": false,
        "error": state.t("be.api.restart_manual", &[]),
    }))
}

// ---------------- INTERNATIONALIZATION ----------------

#[derive(Debug, Deserialize)]
struct I18nQuery {
    lang: Option<String>,
}

async fn api_get_i18n(
    State(state): State<AppState>,
    Query(q): Query<I18nQuery>,
) -> Response {
    let cfg = state.load_settings();
    let info = i18n::get_locale_info_for(&cfg);
    let requested = q
        .lang
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let target = match requested {
        Some(code) if i18n::is_supported_language(&code) => code,
        _ => info.active.clone(),
    };

    let bundle = i18n::get_bundle_in(&state.locales_dir, Some(&target));
    let payload = json!({
        "lang": target,
        "configured": info.configured,
        "detected": info.detected,
        "strings": *bundle,
        "info": info,
    });

    (
        [(
            header::CACHE_CONTROL,
            "no-store, no-cache, must-revalidate",
        )],
        Json(payload),
    )
        .into_response()
}

// ---------------- ONBOARDING & MASCOT ----------------

async fn api_onboarding_status(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let cfg = state.load_settings();
    let env_info = settings::validate_environment(&cfg);
    let conn = state.open_db()?;

    let bm_cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM beatmaps", [], |r| r.get(0))
        .unwrap_or(0);
    let sc_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM scores WHERE source = 'local'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let tag_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM collections WHERE name LIKE '*%' AND LOWER(name) NOT LIKE '*coach/%'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);

    Ok(Json(json!({
        "completed": cfg.onboarding.completed,
        "version": cfg.onboarding.version,
        "profile": cfg.profile,
        "paths": cfg.paths,
        "env": env_info,
        "stats": {
            "beatmaps": bm_cnt,
            "scores": sc_cnt,
            "skillset_tags": tag_cnt,
        }
    })))
}

async fn api_onboarding_complete(State(state): State<AppState>) -> Json<Value> {
    let updated = state.save_settings(&json!({
        "onboarding": { "completed": true, "version": 1 }
    }));
    Json(json!({ "ok": true, "onboarding": updated.onboarding }))
}

async fn api_onboarding_reset(State(state): State<AppState>) -> Json<Value> {
    let updated = state.save_settings(&json!({
        "onboarding": { "completed": false, "version": 1 }
    }));
    Json(json!({ "ok": true, "onboarding": updated.onboarding }))
}

async fn api_mascot_assets(State(state): State<AppState>) -> Json<Value> {
    let assets_map = assets::detect_mascot_assets(&state.frontend_dir);
    Json(json!({
        "name": state.t("ob.speaker_name", &[]),
        "assets": assets_map,
    }))
}

// ---------------- SETTINGS ----------------

#[derive(Debug, Deserialize)]
struct ProfileCheckRequest {
    query: String,
}

async fn api_get_settings(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let cfg = state.load_settings();
    let env_info = settings::validate_environment(&cfg);
    let conn = state.open_db()?;

    let mut stmt = conn
        .prepare("SELECT name, map_count, is_coach_tag FROM collections WHERE name LIKE '*%' AND LOWER(name) NOT LIKE '*coach/%' ORDER BY map_count DESC")
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let cols_iter = stmt
        .query_map([], |r| {
            let name: String = r.get(0)?;
            let map_count: Option<i64> = r.get(1)?;
            let is_coach_tag: Option<i64> = r.get(2)?;
            Ok(json!({
                "name": name,
                "map_count": map_count.unwrap_or(0),
                "is_coach_tag": is_coach_tag.unwrap_or(0) != 0,
            }))
        })
        .map_err(|e| ApiError::internal(e.to_string()))?;

    let mut cols = Vec::new();
    for c in cols_iter {
        cols.push(c.map_err(|e| ApiError::internal(e.to_string()))?);
    }

    let bm_cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM beatmaps", [], |r| r.get(0))
        .unwrap_or(0);
    let sc_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM scores WHERE source = 'local'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let ra_cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM replay_analysis", [], |r| r.get(0))
        .unwrap_or(0);

    Ok(Json(json!({
        "settings": cfg,
        "env": env_info,
        "i18n": i18n::get_locale_info_for(&cfg),
        "collections": cols,
        "skins": skin_manager::list_all_skins(&state.skin_context_for(&cfg), false),
        "autostart": state.autostart.get_autostart_status(),
        "tosu": state.tosu_manager.get_status(),
        "stats": {
            "beatmaps": bm_cnt,
            "scores": sc_cnt,
            "analyzed_replays": ra_cnt,
        }
    })))
}

async fn api_put_settings(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Json<Value> {
    let before = state.load_settings();
    let updated = state.save_settings(&payload);

    let language_changed = before.ui.language != updated.ui.language;
    if language_changed {
        i18n::invalidate_cache();
        state.live_monitor.refresh_peak_window();
    }

    let mut rebuilt_sessions: Value = Value::Null;
    if before.live.session_gap_minutes != updated.live.session_gap_minutes {
        if let Ok(conn) = state.open_db() {
            if let Ok(cnt) = sync::rebuild_sessions(&conn, updated.live.session_gap_minutes) {
                rebuilt_sessions = json!(cnt);
            }
        }
    }

    let workout_filters_changed = before.workout.ar_min != updated.workout.ar_min
        || before.workout.ar_max != updated.workout.ar_max
        || before.workout.cs_min != updated.workout.cs_min
        || before.workout.cs_max != updated.workout.cs_max
        || before.workout.bpm_min != updated.workout.bpm_min
        || before.workout.bpm_max != updated.workout.bpm_max
        || before.workout.len_min_sec != updated.workout.len_min_sec
        || before.workout.len_max_sec != updated.workout.len_max_sec
        || before.workout.sr_offset != updated.workout.sr_offset
        || before.workout.fresh_days != updated.workout.fresh_days
        || before.workout.excluded_collections != updated.workout.excluded_collections;

    let farm_filters_changed = before.farm != updated.farm
        || before.workout.excluded_collections != updated.workout.excluded_collections;

    let port_changed = before.service.web_port != updated.service.web_port;
    if port_changed && state.autostart.get_autostart_status().enabled {
        let _ = state
            .autostart
            .set_autostart_with(true, None, updated.service.web_port);
    }

    let tosu_port_changed = before.service.tosu_port != updated.service.tosu_port;

    Json(json!({
        "ok": true,
        "settings": updated,
        "env": settings::validate_environment(&updated),
        "i18n": i18n::get_locale_info_for(&updated),
        "language_changed": language_changed,
        "rebuilt_sessions": rebuilt_sessions,
        "workout_filters_changed": workout_filters_changed,
        "farm_filters_changed": farm_filters_changed,
        "restart_recommended": port_changed || tosu_port_changed,
    }))
}

async fn api_reset_settings(State(state): State<AppState>) -> Json<Value> {
    let fresh = state.reset_settings();
    let env_info = settings::validate_environment(&fresh);
    Json(json!({
        "ok": true,
        "settings": fresh,
        "env": env_info,
    }))
}

async fn api_autodetect_paths(State(state): State<AppState>) -> Json<Value> {
    let osu_dir = settings::detect_osu_dir();
    let launcher = settings::detect_osu_launcher();
    let mut probe = state.load_settings();
    probe.paths.osu_dir = osu_dir.clone();
    probe.paths.osu_launcher = launcher.clone();
    let env_info = settings::validate_environment(&probe);

    Json(json!({
        "ok": true,
        "osu_dir": osu_dir,
        "osu_launcher": launcher,
        "env": env_info,
    }))
}

async fn api_check_profile(
    State(state): State<AppState>,
    Json(req): Json<ProfileCheckRequest>,
) -> Json<Value> {
    let lang = state.active_lang();
    Json(settings::resolve_osu_profile(&req.query, Some(&lang)).await)
}

// ---------------- BEATMAP MEDIA & AUDIO PREVIEW ----------------

fn lazer_hashed_file_path(files_dir: &Path, hash: &str) -> Option<PathBuf> {
    if hash.len() < 2 {
        return None;
    }
    let c1 = &hash[..1];
    let c2 = &hash[..2];
    Some(files_dir.join(c1).join(c2).join(hash))
}

pub fn read_osu_preview_time_ms(osu_path: &Path) -> Option<i64> {
    let file = fs::File::open(osu_path).ok()?;
    let reader = BufReader::new(file);
    let mut in_general = false;
    for (idx, line_res) in reader.lines().enumerate() {
        if idx > 80 {
            break;
        }
        let Ok(raw) = line_res else {
            continue;
        };
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        if s.starts_with('[') && s.ends_with(']') {
            if in_general {
                break;
            }
            in_general = s == "[General]";
            continue;
        }
        if in_general {
            if let Some(rest) = s.strip_prefix("PreviewTime:") {
                if let Ok(val_f) = rest.trim().parse::<f64>() {
                    let val = val_f as i64;
                    return if val >= 0 { Some(val) } else { None };
                }
            }
        }
    }
    None
}

async fn api_beatmap_preview_info(
    State(state): State<AppState>,
    AxumPath(md5): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    if let Some(cached) = state.preview_info_cache.lock().get(&md5).cloned() {
        return Ok(Json(cached));
    }

    let conn = state.open_db()?;
    let row: Option<(String, String, f64)> = conn
        .query_row(
            "SELECT hash, audio_hash, length_ms FROM beatmaps WHERE md5 = ?",
            [&md5],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                ))
            },
        )
        .optional()
        .map_err(|e| ApiError::internal(e.to_string()))?;

    let Some((osu_hash, audio_hash, length_ms_f)) = row else {
        return Ok(Json(json!({ "has_audio": false, "preview_ms": 0, "length_ms": 0 })));
    };
    let cfg = state.load_settings();
    let files_dir = settings::get_osu_files_dir_from(&cfg);
    let Some(audio_path) = lazer_hashed_file_path(&files_dir, &audio_hash) else {
        return Ok(Json(json!({ "has_audio": false, "preview_ms": 0, "length_ms": 0 })));
    };
    if !audio_path.exists() {
        return Ok(Json(json!({ "has_audio": false, "preview_ms": 0, "length_ms": 0 })));
    }

    let length_ms = length_ms_f.round() as i64;
    let preview_ms = lazer_hashed_file_path(&files_dir, &osu_hash)
        .filter(|p| p.exists())
        .and_then(|p| read_osu_preview_time_ms(&p))
        .unwrap_or_else(|| {
            if length_ms > 0 {
                (length_ms as f64 * 0.4) as i64
            } else {
                0
            }
        })
        .max(0);

    let info = json!({
        "has_audio": true,
        "preview_ms": preview_ms,
        "length_ms": length_ms,
    });
    let mut cache = state.preview_info_cache.lock();
    if cache.len() > 512 {
        cache.clear();
    }
    cache.insert(md5, info.clone());
    Ok(Json(info))
}

fn parse_byte_range(range_hdr: &str, total_len: u64) -> Option<(u64, u64)> {
    let spec = range_hdr.trim().strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 || total_len == 0 {
            return None;
        }
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if end_s.is_empty() {
        total_len - 1
    } else {
        end_s.parse::<u64>().ok()?.min(total_len - 1)
    };
    if start <= end {
        Some((start, end))
    } else {
        None
    }
}

async fn api_beatmap_audio(
    State(state): State<AppState>,
    AxumPath(md5): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let conn = state.open_db()?;
    let audio_hash: Option<String> = conn
        .query_row(
            "SELECT audio_hash FROM beatmaps WHERE md5 = ?",
            [&md5],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(|e| ApiError::internal(e.to_string()))?
        .flatten();

    let Some(ah) = audio_hash.filter(|s| s.len() >= 2) else {
        return Err(ApiError::not_found("Audio not found"));
    };
    let cfg = state.load_settings();
    let files_dir = settings::get_osu_files_dir_from(&cfg);
    let path = lazer_hashed_file_path(&files_dir, &ah)
        .ok_or_else(|| ApiError::not_found("Audio not found"))?;
    if !path.exists() {
        return Err(ApiError::not_found("Audio file missing"));
    }

    let mut file = fs::File::open(&path).map_err(|e| ApiError::internal(e.to_string()))?;
    let total_len = file
        .metadata()
        .map_err(|e| ApiError::internal(e.to_string()))?
        .len();

    let mut head = [0u8; 12];
    let n_head = file.read(&mut head).unwrap_or(0);
    let head_slice = &head[..n_head];
    let media = if head_slice.starts_with(b"OggS") {
        "audio/ogg"
    } else if head_slice.starts_with(b"RIFF") {
        "audio/wav"
    } else {
        "audio/mpeg"
    };

    if let Some(range_val) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Some((start, end)) = parse_byte_range(range_val, total_len) {
            let chunk_len = (end - start + 1) as usize;
            file.seek(SeekFrom::Start(start))
                .map_err(|e| ApiError::internal(e.to_string()))?;
            let mut buf = vec![0u8; chunk_len];
            file.read_exact(&mut buf)
                .map_err(|e| ApiError::internal(e.to_string()))?;

            return Ok(Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_TYPE, media)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CACHE_CONTROL, "public, max-age=604800")
                .header(header::CONTENT_LENGTH, chunk_len.to_string())
                .header(
                    header::CONTENT_RANGE,
                    format!("bytes {start}-{end}/{total_len}"),
                )
                .body(Body::from(buf))
                .unwrap());
        }
    }

    file.seek(SeekFrom::Start(0))
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let mut all_bytes = Vec::with_capacity(total_len as usize);
    file.read_to_end(&mut all_bytes)
        .map_err(|e| ApiError::internal(e.to_string()))?;

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, media)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "public, max-age=604800")
        .header(header::CONTENT_LENGTH, all_bytes.len().to_string())
        .body(Body::from(all_bytes))
        .unwrap())
}

#[derive(Debug, Deserialize, Default)]
struct BgQuery {
    w: Option<u32>,
}

fn normalize_bg_width(w: Option<u32>) -> Option<u32> {
    let req = w?;
    if req == 0 || req > 1600 {
        return None;
    }
    if req <= 220 {
        Some(160)
    } else if req <= 640 {
        Some(512)
    } else {
        Some(1280)
    }
}

fn load_or_create_bg_thumb(
    src_path: &Path,
    cache_dir: &Path,
    bg_hash: &str,
    max_w: u32,
) -> Option<Vec<u8>> {
    let safe_hash: String = bg_hash
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if safe_hash.is_empty() {
        return None;
    }
    let cache_path = cache_dir.join(format!("{safe_hash}_{max_w}.jpg"));
    if let Ok(cached) = fs::read(&cache_path) {
        if !cached.is_empty() {
            return Some(cached);
        }
    }

    let raw = fs::read(src_path).ok()?;
    let img = image::load_from_memory(&raw).ok()?;
    let resized = if img.width() > max_w || img.height() > max_w {
        img.resize(max_w, max_w, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgb = resized.to_rgb8();
    let mut out = Vec::with_capacity(32 * 1024);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
    enc.encode_image(&rgb).ok()?;

    let _ = fs::create_dir_all(cache_dir);
    let tmp_name = format!(
        "{safe_hash}_{max_w}.{}.{:?}.tmp",
        std::process::id(),
        std::thread::current().id()
    )
    .replace(['(', ')', ' '], "_");
    let tmp_path = cache_dir.join(tmp_name);
    if fs::write(&tmp_path, &out).is_ok() {
        if fs::rename(&tmp_path, &cache_path).is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
    }
    Some(out)
}

async fn api_beatmap_bg(
    State(state): State<AppState>,
    AxumPath(md5): AxumPath<String>,
    Query(q): Query<BgQuery>,
) -> Result<Response, ApiError> {
    let conn = state.open_db()?;
    let bg_hash: Option<String> = conn
        .query_row("SELECT bg_hash FROM beatmaps WHERE md5 = ?", [&md5], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()
        .map_err(|e| ApiError::internal(e.to_string()))?
        .flatten();

    let Some(bh) = bg_hash.filter(|s| s.len() >= 2) else {
        return Err(ApiError::not_found("Background not found"));
    };
    let cfg = state.load_settings();
    let files_dir = settings::get_osu_files_dir_from(&cfg);
    let path = lazer_hashed_file_path(&files_dir, &bh)
        .ok_or_else(|| ApiError::not_found("Background not found"))?;
    if !path.exists() {
        return Err(ApiError::not_found("Background file missing"));
    }

    if let Some(bucket) = normalize_bg_width(q.w) {
        let cache_dir = state
            .db_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("bg_thumbs");
        let path_clone = path.clone();
        let bh_clone = bh.clone();
        let thumb = tokio::task::spawn_blocking(move || {
            let out = load_or_create_bg_thumb(&path_clone, &cache_dir, &bh_clone, bucket);
            crate::trim_heap();
            out
        })
        .await
        .ok()
        .flatten();

        if let Some(bytes) = thumb {
            return Ok((
                [
                    (header::CONTENT_TYPE, "image/jpeg"),
                    (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                ],
                bytes,
            )
                .into_response());
        }
    }

    let bytes = fs::read(&path).map_err(|e| ApiError::internal(e.to_string()))?;
    let media = if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/jpeg"
    };

    Ok((
        [
            (header::CONTENT_TYPE, media),
            (header::CACHE_CONTROL, "public, max-age=604800"),
        ],
        bytes,
    )
        .into_response())
}

// ---------------- OPEN IN GAME ----------------

fn launch_osu_lazer(state: &AppState, arg: &str) -> Result<(), ApiError> {
    let cfg = state.load_settings();
    let cmd_str = settings::get_osu_launcher_from(&cfg);

    if IS_WINDOWS {
        if cmd_str.trim().is_empty() || cmd_str.trim().eq_ignore_ascii_case("auto") {
            shell_open_target(arg).map_err(|e| ApiError::internal(e.to_string()))?;
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(250));
                crate::platform_utils::focus_osu_window();
            });
            return Ok(());
        }
        let (extra_env, argv, resolved) = settings::parse_launcher_command(&cmd_str);
        if let Some(res) = resolved.as_deref() {
            if res != "auto" && !argv.is_empty() {
                let mut cmd = Command::new(&argv[0]);
                cmd.args(&argv[1..])
                    .arg(arg)
                    .env_clear()
                    .envs(clean_subprocess_env(Some(&extra_env)))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                configure_detached_command(&mut cmd);
                cmd.spawn().map_err(|e| ApiError::internal(e.to_string()))?;
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(250));
                    crate::platform_utils::focus_osu_window();
                });
                return Ok(());
            }
        }
        shell_open_target(arg).map_err(|e| ApiError::internal(e.to_string()))?;
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(250));
            crate::platform_utils::focus_osu_window();
        });
        return Ok(());
    }

    let (mut extra_env, mut argv, mut resolved) = settings::parse_launcher_command(&cmd_str);
    if resolved.is_none() {
        let detected = settings::detect_osu_launcher();
        let (det_env, det_argv, det_resolved) = settings::parse_launcher_command(&detected);
        if det_resolved.is_some() {
            extra_env = det_env;
            argv = det_argv;
            resolved = det_resolved;
        }
    }

    if resolved.is_none() || argv.is_empty() {
        let shown = argv
            .first()
            .cloned()
            .unwrap_or_else(|| if cmd_str.is_empty() { "osu-lazer".to_string() } else { cmd_str });
        return Err(ApiError::internal(
            state.t("be.api.launcher_not_found", &[("cmd", &shown)]),
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(&argv[0]) {
            if meta.permissions().mode() & 0o111 == 0 {
                return Err(ApiError::internal(format!(
                    "File is not executable (chmod +x needed): {}",
                    argv[0]
                )));
            }
        }
    }

    tracing::info!(
        exe = %argv[0],
        args = ?&argv[1..],
        target = %arg,
        extra_env = ?extra_env,
        "Launching osu!lazer"
    );

    // Redirect stderr to a small temp file (never a pipe, avoiding SIGPIPE on long-lived AppImage)
    // so if the launcher exits immediately we can surface the exact reason instead of silent failure.
    let err_log_path = env::temp_dir().join("lazeriq_osu_launch.stderr");
    let stderr_stdio = fs::File::create(&err_log_path)
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .arg(arg)
        .env_clear()
        .envs(clean_subprocess_env(Some(&extra_env)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr_stdio);
    configure_detached_command(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| ApiError::internal(e.to_string()))?;

    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(40));
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    let err_buf = fs::read_to_string(&err_log_path).unwrap_or_default();
                    let msg = err_buf
                        .lines()
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("process exited immediately")
                        .trim()
                        .to_string();
                    tracing::warn!(exe = %argv[0], code = ?status.code(), stderr = %msg, "osu!lazer launcher failed");
                    return Err(ApiError::internal(format!(
                        "osu!lazer exited ({}): {}",
                        status.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into()),
                        msg
                    )));
                }
                // Exit code 0 right away is normal when forwarding `osu://` or `.osr` to an already-running instance.
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(200));
                    crate::platform_utils::focus_osu_window();
                });
                return Ok(());
            }
            Ok(None) => continue,
            Err(_) => break,
        }
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(200));
        crate::platform_utils::focus_osu_window();
    });
    Ok(())
}

async fn api_open_score_in_game(
    State(state): State<AppState>,
    AxumPath(score_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let conn = state.open_db()?;
    let row: Option<(String, Option<String>, i64)> = conn
        .query_row(
            "SELECT s.score_id, s.replay_hash, COALESCE(b.online_id, s.bm_online_id, 0) AS online_id
             FROM scores s
             LEFT JOIN beatmaps b ON b.md5 = s.md5
             WHERE s.score_id = ?",
            [&score_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| ApiError::internal(e.to_string()))?;

    let Some((sid, replay_hash, online_id)) = row else {
        return Err(ApiError::not_found("Score not found"));
    };

    if let Some(rh) = replay_hash.filter(|s| s.len() >= 2) {
        let cfg = state.load_settings();
        let files_dir = settings::get_osu_files_dir_from(&cfg);
        if let Some(src) = lazer_hashed_file_path(&files_dir, &rh) {
            if src.exists() {
                #[cfg(unix)]
                let uid = unsafe { libc::getuid() };
                #[cfg(not(unix))]
                let uid = 0u32;

                let tmp_dir = env::temp_dir().join(format!("lazeriq_open_{uid}"));
                let _ = fs::create_dir_all(&tmp_dir);
                let dst = tmp_dir.join(format!("{sid}.osr"));
                if !dst.exists() {
                    let _ = fs::copy(&src, &dst);
                }
                let target = dst.to_string_lossy().into_owned();
                launch_osu_lazer(&state, &target)?;
                return Ok(Json(json!({
                    "ok": true,
                    "mode": "replay",
                    "target": target,
                })));
            }
        }
    }

    if online_id > 0 {
        let url = format!("osu://b/{online_id}");
        launch_osu_lazer(&state, &url)?;
        return Ok(Json(json!({
            "ok": true,
            "mode": "beatmap_uri",
            "target": url,
        })));
    }

    Err(ApiError::not_found(
        "No replay file or online beatmap ID available",
    ))
}

async fn api_open_beatmap_in_game(
    State(state): State<AppState>,
    AxumPath(md5): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let conn = state.open_db()?;
    let row: Option<(i64, i64)> = conn
        .query_row(
            "SELECT COALESCE(online_id, 0), COALESCE(set_online_id, 0) FROM beatmaps WHERE md5 = ?",
            [&md5],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| ApiError::internal(e.to_string()))?;

    let Some((oid, sid)) = row else {
        return Err(ApiError::not_found("Beatmap not found"));
    };

    let url = if oid > 0 {
        format!("osu://b/{oid}")
    } else if sid > 0 {
        format!("osu://s/{sid}")
    } else {
        return Err(ApiError::bad_request(state.t("be.api.no_online_id", &[])));
    };

    launch_osu_lazer(&state, &url)?;
    Ok(Json(json!({
        "ok": true,
        "mode": "beatmap_uri",
        "target": url,
    })))
}

// ---------------- SYNC & MAINTENANCE ----------------

#[derive(Debug, Deserialize)]
struct TagSkillsetsRequest {
    #[serde(default)]
    overwrite: bool,
}

async fn api_tag_skillsets(
    State(state): State<AppState>,
    Json(req): Json<TagSkillsetsRequest>,
) -> Result<Json<Value>, ApiError> {
    let cfg = state.load_settings();
    let files_dir = settings::get_osu_files_dir_from(&cfg);
    let lang = state.active_lang();
    let db_path = state.db_path.clone();
    let cal_path = state.calibration_path();
    let overwrite = req.overwrite;

    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        let out = skillset_tagger::tag_beatmaps_locally_with_calibration(
            &conn,
            &files_dir,
            Some(&cal_path),
            Some(&lang),
            overwrite,
        )
        .map_err(|e| e.to_string());
        drop(conn);
        crate::trim_heap();
        out
    })
    .await
    .map_err(|e| ApiError::internal(format!("Tagger task failed: {e}")))?
    .map_err(ApiError::internal)?;

    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct CalibrationQuery {
    #[serde(default)]
    md5: Option<String>,
}

async fn api_get_skillset_calibration(
    State(state): State<AppState>,
    Query(q): Query<CalibrationQuery>,
) -> Result<Json<Value>, ApiError> {
    let conn = state.open_db()?;
    let cal_path = state.calibration_path();
    Ok(Json(skillset_tagger::get_calibration_summary(
        &conn,
        &cal_path,
        q.md5.as_deref(),
    )))
}

#[derive(Debug, Deserialize)]
struct CorrectSkillsetRequest {
    md5: String,
    tags: Vec<String>,
}

async fn api_correct_skillset_tag(
    State(state): State<AppState>,
    Json(req): Json<CorrectSkillsetRequest>,
) -> Result<Json<Value>, ApiError> {
    let cfg = state.load_settings();
    let files_dir = settings::get_osu_files_dir_from(&cfg);
    let lang = state.active_lang();
    let db_path = state.db_path.clone();
    let cal_path = state.calibration_path();
    let md5 = req.md5;
    let tags = req.tags;

    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        skillset_tagger::record_correction(&conn, &files_dir, &cal_path, &md5, &tags, Some(&lang))
    })
    .await
    .map_err(|e| ApiError::internal(format!("Calibration task failed: {e}")))?
    .map_err(ApiError::bad_request)?;

    Ok(Json(res))
}

async fn api_reset_skillset_calibration(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let cfg = state.load_settings();
    let files_dir = settings::get_osu_files_dir_from(&cfg);
    let lang = state.active_lang();
    let db_path = state.db_path.clone();
    let cal_path = state.calibration_path();

    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        skillset_tagger::reset_calibration(&conn, &files_dir, &cal_path, Some(&lang))
    })
    .await
    .map_err(|e| ApiError::internal(format!("Calibration reset failed: {e}")))?
    .map_err(ApiError::internal)?;

    Ok(Json(res))
}

async fn api_export_skillset_calibration(State(state): State<AppState>) -> Response {
    let cal_path = state.calibration_path();
    let cal = skillset_tagger::load_calibration(&cal_path);
    let body = serde_json::to_string_pretty(&cal).unwrap_or_else(|_| "{}".to_string());
    (
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"lazeriq_tagger_calibration.json\"",
            ),
        ],
        body,
    )
        .into_response()
}

async fn api_export_skillset_calibration_native(
    State(state): State<AppState>,
    req: AxumRequest,
) -> Result<Json<Value>, ApiError> {
    if let Some(ConnectInfo(addr)) = req.extensions().get::<ConnectInfo<SocketAddr>>() {
        if !addr.ip().is_loopback() {
            return Err(ApiError::forbidden("Forbidden"));
        }
    }

    let cal_path = state.calibration_path();
    let cal = skillset_tagger::load_calibration(&cal_path);
    let body = serde_json::to_string_pretty(&cal).unwrap_or_else(|_| "{}".to_string());

    let chosen = tokio::task::spawn_blocking(|| {
        crate::desktop::pick_save_file_native("lazeriq_tagger_calibration.json", None)
    })
    .await
    .map_err(|e| ApiError::internal(format!("Save dialog task failed: {e}")))?;

    let Some(dst) = chosen else {
        return Ok(Json(json!({ "ok": false, "cancelled": true })));
    };

    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&dst, body)
        .map_err(|e| ApiError::internal(format!("Failed to write export file: {e}")))?;

    let filename = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "lazeriq_tagger_calibration.json".to_string());

    Ok(Json(json!({
        "ok": true,
        "path": dst.to_string_lossy(),
        "filename": filename,
    })))
}

async fn api_reanalyze_replays(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let cfg = state.load_settings();
    let files_dir = settings::get_osu_files_dir_from(&cfg);
    let gap_min = cfg.live.session_gap_minutes;
    let db_path = state.db_path.clone();

    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM replay_analysis", [])
            .map_err(|e| e.to_string())?;
        let rep_res = replay_analyzer::analyze_pending_replays(&conn, &files_dir, None)
            .map_err(|e| e.to_string())?;
        let sess_cnt = sync::rebuild_sessions(&conn, gap_min).map_err(|e| e.to_string())?;
        Ok(json!({
            "ok": true,
            "replays": rep_res,
            "sessions_rebuilt": sess_cnt,
        }))
    })
    .await
    .map_err(|e| ApiError::internal(format!("Reanalyze task failed: {e}")))?
    .map_err(ApiError::internal)?;

    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct SyncQuery {
    #[serde(default = "default_true")]
    fetch_online: bool,
}

fn default_true() -> bool {
    true
}

async fn run_sync_job(state: AppState, fetch_online: bool) {
    {
        let mut st = state.sync_state.lock();
        st.stage = "syncing_realm".to_string();
    }

    let cfg = state.load_settings();
    let realm_path = settings::get_client_realm_path_from(&cfg);
    let files_dir = settings::get_osu_files_dir_from(&cfg);
    let lang = state.active_lang();

    let sync_result = sync::sync_from_realm(
        &state.db_path,
        &state.realm_bridge_bin,
        &realm_path,
        &files_dir,
        cfg.profile.user_id,
        cfg.profile.online_sync,
        Some(fetch_online),
        cfg.live.session_gap_minutes,
        Some(&lang),
    )
    .await;

    match sync_result {
        Ok(mut sync_res) => {
            {
                let mut st = state.sync_state.lock();
                st.stage = "analyzing_replays".to_string();
            }
            let db_path = state.db_path.clone();
            let files_dir_rep = files_dir.clone();
            let gap_min = cfg.live.session_gap_minutes;
            let state_for_stage = state.clone();

            let post_res = tokio::task::spawn_blocking(move || -> Result<(Value, usize), String> {
                let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
                let rep_res =
                    replay_analyzer::analyze_pending_replays(&conn, &files_dir_rep, None)
                        .map_err(|e| e.to_string())?;
                {
                    let mut st = state_for_stage.sync_state.lock();
                    st.stage = "rebuilding_sessions".to_string();
                }
                let sess_cnt =
                    sync::rebuild_sessions(&conn, gap_min).map_err(|e| e.to_string())?;
                Ok((rep_res, sess_cnt))
            })
            .await;

            let mut st = state.sync_state.lock();
            match post_res {
                Ok(Ok((rep_res, sess_cnt))) => {
                    if let Some(obj) = sync_res.as_object_mut() {
                        obj.insert("sessions_rebuilt".to_string(), json!(sess_cnt));
                    }
                    st.last_result = Some(json!({
                        "sync": sync_res,
                        "replays": rep_res,
                    }));
                    st.error = None;
                }
                Ok(Err(err)) => {
                    st.error = Some(err);
                }
                Err(err) => {
                    st.error = Some(format!("Replay analysis task panicked: {err}"));
                }
            }
            st.running = false;
            st.stage = "idle".to_string();
            st.last_run = Some(chrono::Utc::now().to_rfc3339());
        }
        Err(err) => {
            let mut st = state.sync_state.lock();
            st.error = Some(err);
            st.running = false;
            st.stage = "idle".to_string();
            st.last_run = Some(chrono::Utc::now().to_rfc3339());
        }
    }
}

pub fn maybe_start_upgrade_autosync(state: &AppState) {
    if !state.allow_process_exit || env::var_os("PYTEST_CURRENT_TEST").is_some() {
        return;
    }
    let cfg = state.load_settings();
    let realm_path = settings::get_client_realm_path_from(&cfg);
    let Ok(conn) = state.open_db() else {
        return;
    };
    let bm_cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM beatmaps", [], |r| r.get(0))
        .unwrap_or(0);
    let ranked_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM beatmaps WHERE status IN (1, 2)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let tag_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM collections WHERE is_coach_tag = 1 AND LOWER(name) NOT LIKE '*coach/%'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let needs_realm_sync = bm_cnt == 0 || (bm_cnt > 0 && ranked_cnt == 0);
    let needs_local_retag = bm_cnt > 0 && (tag_cnt == 0 || skillset_tagger::needs_retag(&conn));

    if needs_realm_sync {
        if !realm_path.exists() {
            return;
        }
        let mut st = state.sync_state.lock();
        if !st.running {
            st.running = true;
            st.stage = "starting".to_string();
            st.error = None;
            drop(st);
            let bg_state = state.clone();
            tokio::spawn(async move {
                run_sync_job(bg_state, false).await;
            });
        }
    } else if needs_local_retag {
        // Local retag does not touch `client.realm`, so tagger version upgrades succeed
        // immediately even while osu!lazer is running and locking its Realm file.
        let mut st = state.sync_state.lock();
        if !st.running {
            st.running = true;
            st.stage = "tagging_skillsets".to_string();
            st.error = None;
            drop(st);
            let bg_state = state.clone();
            let files_dir = settings::get_osu_files_dir_from(&cfg);
            let db_path = state.db_path.clone();
            let cal_path = state.calibration_path();
            let lang = state.active_lang();
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
                    let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
                    db::init_db(&conn).map_err(|e| e.to_string())?;
                    let out = skillset_tagger::tag_beatmaps_locally_with_calibration(
                        &conn,
                        &files_dir,
                        Some(&cal_path),
                        Some(&lang),
                        true,
                    )
                    .map_err(|e| e.to_string());
                    drop(conn);
                    crate::trim_heap();
                    out
                })
                .await;
                let mut st = bg_state.sync_state.lock();
                match res {
                    Ok(Ok(tag_out)) => {
                        st.last_result = Some(json!({ "retag": tag_out }));
                        st.error = None;
                    }
                    Ok(Err(err)) => {
                        st.error = Some(err);
                    }
                    Err(err) => {
                        st.error = Some(format!("Retag task panicked: {err}"));
                    }
                }
                st.running = false;
                st.stage = "idle".to_string();
                st.last_run = Some(chrono::Utc::now().to_rfc3339());
            });
        }
    }
}

async fn api_sync_status(State(state): State<AppState>) -> Json<Value> {
    let st = state.sync_state.lock().clone();
    Json(serde_json::to_value(st).unwrap_or_else(|_| json!({})))
}

async fn api_trigger_sync(
    State(state): State<AppState>,
    Query(q): Query<SyncQuery>,
) -> Json<Value> {
    let mut st = state.sync_state.lock();
    if st.running {
        return Json(json!({ "started": false, "state": st.clone() }));
    }
    st.running = true;
    st.stage = "starting".to_string();
    st.error = None;
    let snap = st.clone();
    drop(st);

    let bg_state = state.clone();
    let fetch_online = q.fetch_online;
    tokio::spawn(async move {
        run_sync_job(bg_state, fetch_online).await;
    });

    Json(json!({ "started": true, "state": snap }))
}

// ---------------- SCORES, REPLAYS, SCENE & SKINS (STAGE 3B) ----------------

#[derive(Debug, Deserialize)]
struct ScoresQuery {
    #[serde(default)]
    collection: Option<String>,
    #[serde(default)]
    search: Option<String>,
    #[serde(default = "default_scores_sort")]
    sort: String,
    #[serde(default = "default_scores_limit")]
    limit: i64,
    #[serde(default)]
    only_analyzed: bool,
    #[serde(default)]
    range_days: i64,
    #[serde(default)]
    date_from: Option<String>,
    #[serde(default)]
    date_to: Option<String>,
}

fn default_scores_sort() -> String {
    "date".to_string()
}

fn default_scores_limit() -> i64 {
    80
}

async fn api_scores(
    State(state): State<AppState>,
    Query(q): Query<ScoresQuery>,
) -> Result<Json<Value>, ApiError> {
    if !(1..=300).contains(&q.limit) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "limit must be between 1 and 300",
        ));
    }
    if !(0..=3650).contains(&q.range_days) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "range_days must be between 0 and 3650",
        ));
    }

    let conn = state.open_db()?;
    let query = analytics::ScoresListQuery {
        collection: q.collection.filter(|s| !s.is_empty()),
        search: q.search.filter(|s| !s.is_empty()),
        sort: q.sort,
        limit: q.limit,
        only_analyzed: q.only_analyzed,
        range_days: q.range_days,
        date_from: q.date_from.filter(|s| !s.is_empty()),
        date_to: q.date_to.filter(|s| !s.is_empty()),
    };
    let scores = analytics::get_scores_list(&conn, &query).map_err(ApiError::internal)?;
    Ok(Json(json!({ "scores": scores })))
}

async fn api_score_replay(
    State(state): State<AppState>,
    AxumPath(score_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let conn = state.open_db()?;
    let res = analytics::get_score_replay_detail(&conn, &score_id).map_err(ApiError::internal)?;
    match res {
        Some(v) => Ok(Json(v)),
        None => Err(ApiError::not_found("Score not found")),
    }
}

async fn api_score_scene(
    State(state): State<AppState>,
    AxumPath(score_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let cfg = state.load_settings();
    let files_dir = settings::get_osu_files_dir_from(&cfg);
    let db_path = state.db_path.clone();

    let res = tokio::task::spawn_blocking(move || -> Result<Option<Value>, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        replay_scene::build_score_scene(&conn, &files_dir, &score_id)
    })
    .await
    .map_err(|e| ApiError::internal(format!("Scene builder task failed: {e}")))?
    .map_err(ApiError::internal)?;

    match res {
        Some(v) => Ok(Json(v)),
        None => Err(ApiError::not_found(
            "Replay or beatmap file not found for this score",
        )),
    }
}

#[derive(Debug, Deserialize)]
struct SkinsListQuery {
    #[serde(default)]
    refresh: bool,
}

async fn api_list_skins(
    State(state): State<AppState>,
    Query(q): Query<SkinsListQuery>,
) -> Result<Json<Value>, ApiError> {
    let ctx = state.skin_context();
    let refresh = q.refresh;
    let skins = tokio::task::spawn_blocking(move || skin_manager::list_all_skins(&ctx, refresh))
        .await
        .map_err(|e| ApiError::internal(format!("Skins list task failed: {e}")))?;
    Ok(Json(json!({ "skins": skins })))
}

#[derive(Debug, Deserialize)]
struct ImportSkinQuery {
    #[serde(default = "default_import_skin_filename")]
    filename: String,
}

fn default_import_skin_filename() -> String {
    "custom_skin.osk".to_string()
}

async fn api_import_skin(
    State(state): State<AppState>,
    Query(q): Query<ImportSkinQuery>,
    headers: HeaderMap,
    raw: Bytes,
) -> Result<Json<Value>, ApiError> {
    let fname = headers
        .get("x-skin-filename")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .map(|s| {
            urlencoding::decode(s)
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| s.to_string())
        })
        .unwrap_or(q.filename);

    let ctx = state.skin_context();
    let res = tokio::task::spawn_blocking(move || {
        skin_manager::import_osk_bytes(&ctx, &fname, &raw)
    })
    .await
    .map_err(|e| ApiError::internal(format!("Skin import task failed: {e}")))?;
    Ok(Json(res))
}

async fn api_skin_config(
    State(state): State<AppState>,
    AxumPath(skin_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let ctx = state.skin_context();
    let cfg = tokio::task::spawn_blocking(move || skin_manager::get_skin_config(&ctx, &skin_id))
        .await
        .map_err(|e| ApiError::internal(format!("Skin config task failed: {e}")))?;
    Ok(Json(
        serde_json::to_value(cfg).map_err(|e| ApiError::internal(e.to_string()))?,
    ))
}

async fn api_skin_asset(
    State(state): State<AppState>,
    AxumPath((skin_id, asset_key)): AxumPath<(String, String)>,
) -> Result<Response, ApiError> {
    let ctx = state.skin_context();
    let key_clone = asset_key.clone();
    let path_opt = tokio::task::spawn_blocking(move || {
        skin_manager::resolve_skin_asset_path(&ctx, &skin_id, &key_clone)
    })
    .await
    .map_err(|e| ApiError::internal(format!("Skin asset lookup failed: {e}")))?;

    let Some(p) = path_opt.filter(|p| p.exists()) else {
        return Err(ApiError::not_found("Skin asset not found"));
    };

    let low = asset_key.to_ascii_lowercase();
    let media = if low.ends_with(".png") {
        "image/png"
    } else if low.ends_with(".jpg") || low.ends_with(".jpeg") {
        "image/jpeg"
    } else if low.ends_with(".wav") {
        "audio/wav"
    } else if low.ends_with(".ogg") {
        "audio/ogg"
    } else if low.ends_with(".mp3") {
        "audio/mpeg"
    } else {
        "application/octet-stream"
    };

    let bytes = fs::read(&p).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok((
        [
            (header::CONTENT_TYPE, media),
            (header::CACHE_CONTROL, "public, max-age=604800"),
        ],
        bytes,
    )
        .into_response())
}

// ---------------- ANALYTICS: OVERVIEW, TRENDS & SESSIONS (STAGE 4A) ----------------

#[derive(Debug, Deserialize)]
struct OverviewQuery {
    #[serde(default = "default_overview_range_days")]
    range_days: i64,
    #[serde(default)]
    date_from: Option<String>,
    #[serde(default)]
    date_to: Option<String>,
}

fn default_overview_range_days() -> i64 {
    90
}

async fn api_overview(
    State(state): State<AppState>,
    Query(q): Query<OverviewQuery>,
) -> Result<Json<Value>, ApiError> {
    if !(0..=3650).contains(&q.range_days) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "range_days must be between 0 and 3650",
        ));
    }
    let conn = state.open_db()?;
    let lang = state.active_lang();
    let tr = analytics::AnalyticsI18n {
        locales_dir: &state.locales_dir,
        lang: &lang,
    };
    let res = analytics::get_overview(
        &conn,
        q.range_days,
        q.date_from.as_deref().filter(|s| !s.is_empty()),
        q.date_to.as_deref().filter(|s| !s.is_empty()),
        &tr,
    )
    .map_err(ApiError::internal)?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct TrendsQuery {
    #[serde(default = "default_trends_range_days")]
    range_days: i64,
    #[serde(default = "default_trends_group_by")]
    group_by: String,
    #[serde(default)]
    collection: Option<String>,
    #[serde(default)]
    date_from: Option<String>,
    #[serde(default)]
    date_to: Option<String>,
}

fn default_trends_range_days() -> i64 {
    180
}

fn default_trends_group_by() -> String {
    "week".to_string()
}

async fn api_trends(
    State(state): State<AppState>,
    Query(q): Query<TrendsQuery>,
) -> Result<Json<Value>, ApiError> {
    if !(0..=3650).contains(&q.range_days) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "range_days must be between 0 and 3650",
        ));
    }
    if !matches!(q.group_by.as_str(), "day" | "week" | "month") {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "group_by must be one of: day, week, month",
        ));
    }
    let conn = state.open_db()?;
    let res = analytics::get_trends(
        &conn,
        q.range_days,
        &q.group_by,
        q.collection.as_deref().filter(|s| !s.is_empty()),
        q.date_from.as_deref().filter(|s| !s.is_empty()),
        q.date_to.as_deref().filter(|s| !s.is_empty()),
    )
    .map_err(ApiError::internal)?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct SessionsQuery {
    #[serde(default = "default_sessions_limit")]
    limit: i64,
    #[serde(default)]
    range_days: i64,
    #[serde(default)]
    date_from: Option<String>,
    #[serde(default)]
    date_to: Option<String>,
}

fn default_sessions_limit() -> i64 {
    80
}

async fn api_sessions(
    State(state): State<AppState>,
    Query(q): Query<SessionsQuery>,
) -> Result<Json<Value>, ApiError> {
    if !(1..=500).contains(&q.limit) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "limit must be between 1 and 500",
        ));
    }
    if !(0..=3650).contains(&q.range_days) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "range_days must be between 0 and 3650",
        ));
    }
    let conn = state.open_db()?;
    let sessions = analytics::get_sessions_list(
        &conn,
        q.limit,
        q.range_days,
        q.date_from.as_deref().filter(|s| !s.is_empty()),
        q.date_to.as_deref().filter(|s| !s.is_empty()),
    )
    .map_err(ApiError::internal)?;
    Ok(Json(json!({ "sessions": sessions })))
}

async fn api_session_detail(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<i64>,
) -> Result<Json<Value>, ApiError> {
    let conn = state.open_db()?;
    let res = analytics::get_session_detail(&conn, session_id).map_err(ApiError::internal)?;
    match res {
        Some(v) => Ok(Json(v)),
        None => Err(ApiError::not_found("Session not found")),
    }
}

// ---------------- PERSONAL COACH (STAGE 4B) ----------------

async fn api_coach_status(State(state): State<AppState>) -> Json<Value> {
    let ctx = state.coach_context();
    Json(json!({
        "osu_running": ctx.is_osu_running(),
        "goals": coach_engine::get_workout_goals_list(&ctx),
    }))
}

async fn api_coach_goals(State(state): State<AppState>) -> Json<Value> {
    let ctx = state.coach_context();
    let available_skillsets = state
        .open_db()
        .map(|conn| coach_engine::list_available_coach_skillsets(&conn, &ctx))
        .unwrap_or_default();
    Json(json!({
        "goals": coach_engine::get_workout_goals_list(&ctx),
        "available_skillsets": available_skillsets,
    }))
}

#[derive(Debug, Deserialize)]
struct CoachWeeklyQuery {
    #[serde(default = "default_weekly_days")]
    days: i64,
}

fn default_weekly_days() -> i64 {
    7
}

async fn api_coach_weekly(
    State(state): State<AppState>,
    Query(q): Query<CoachWeeklyQuery>,
) -> Result<Json<Value>, ApiError> {
    if !(3..=60).contains(&q.days) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "days must be between 3 and 60",
        ));
    }
    let conn = state.open_db()?;
    let ctx = state.coach_context();
    let res = coach_engine::build_weekly_report(&conn, q.days, &ctx).map_err(ApiError::internal)?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct CoachDebriefQuery {
    #[serde(default)]
    session_id: Option<i64>,
}

async fn api_coach_debrief(
    State(state): State<AppState>,
    Query(q): Query<CoachDebriefQuery>,
) -> Result<Json<Value>, ApiError> {
    let conn = state.open_db()?;
    let ctx = state.coach_context();
    let res = coach_engine::build_session_debrief(&conn, q.session_id, &ctx)
        .map_err(ApiError::internal)?;
    match res {
        Some(v) => Ok(Json(v)),
        None => Err(ApiError::not_found(state.t("be.api.no_sessions", &[]))),
    }
}

#[derive(Debug, Deserialize)]
struct CoachWorkoutQuery {
    #[serde(default = "default_workout_goal")]
    goal: String,
    #[serde(default = "default_workout_duration")]
    duration_min: i64,
    #[serde(default = "default_mods_nm")]
    mods: String,
    #[serde(default)]
    refresh: bool,
    #[serde(default)]
    seed: Option<u64>,
}

fn default_workout_goal() -> String {
    "auto".to_string()
}

fn default_workout_duration() -> i64 {
    45
}

fn default_mods_nm() -> String {
    "NM".to_string()
}

async fn api_coach_workout(
    State(state): State<AppState>,
    Query(q): Query<CoachWorkoutQuery>,
) -> Result<Json<Value>, ApiError> {
    if !(20..=120).contains(&q.duration_min) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "duration_min must be between 20 and 120",
        ));
    }
    let db_path = state.db_path.clone();
    let ctx = state.coach_context();
    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        coach_engine::get_or_create_workout(
            &conn,
            &q.goal,
            q.duration_min,
            q.refresh,
            q.seed,
            &q.mods,
            &ctx,
        )
    })
    .await
    .map_err(|e| ApiError::internal(format!("Workout task failed: {e}")))?
    .map_err(ApiError::internal)?;
    Ok(Json(res))
}

async fn api_coach_export_collection(
    State(state): State<AppState>,
    Json(req): Json<coach_engine::ExportCollectionRequest>,
) -> Result<Json<Value>, ApiError> {
    let ctx = state.coach_context();
    let res = tokio::task::spawn_blocking(move || {
        let cname = req.collection_name.trim();
        let name_opt = if cname.is_empty() { None } else { Some(cname) };
        coach_engine::export_collection_to_realm(&req.md5s, name_opt, None, &ctx)
    })
    .await
    .map_err(|e| ApiError::internal(format!("Export task failed: {e}")))?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct WorkoutFeedbackRequest {
    md5: String,
    #[serde(default = "default_workout_goal")]
    goal: String,
    #[serde(default = "default_workout_duration")]
    duration_min: i64,
    vote: i64,
    #[serde(default)]
    collection: String,
    #[serde(default = "default_mods_nm")]
    mods: String,
}

async fn api_coach_workout_feedback(
    State(state): State<AppState>,
    Json(req): Json<WorkoutFeedbackRequest>,
) -> Result<Json<Value>, ApiError> {
    let db_path = state.db_path.clone();
    let ctx = state.coach_context();
    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        coach_engine::record_workout_feedback(
            &conn,
            &req.md5,
            &req.goal,
            req.duration_min,
            req.vote,
            &req.collection,
            &req.mods,
            &ctx,
        )
    })
    .await
    .map_err(|e| ApiError::internal(format!("Workout feedback task failed: {e}")))?
    .map_err(ApiError::internal)?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct WorkoutExpandRequest {
    #[serde(default = "default_workout_goal")]
    goal: String,
    #[serde(default = "default_workout_duration")]
    duration_min: i64,
    #[serde(default)]
    phase_id: Option<String>,
    #[serde(default = "default_expand_count")]
    count: i64,
    #[serde(default = "default_mods_nm")]
    mods: String,
}

fn default_expand_count() -> i64 {
    2
}

async fn api_coach_workout_expand(
    State(state): State<AppState>,
    Json(req): Json<WorkoutExpandRequest>,
) -> Result<Json<Value>, ApiError> {
    let db_path = state.db_path.clone();
    let ctx = state.coach_context();
    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        coach_engine::expand_workout_pool(
            &conn,
            &req.goal,
            req.duration_min,
            req.phase_id.as_deref(),
            req.count,
            &req.mods,
            &ctx,
        )
    })
    .await
    .map_err(|e| ApiError::internal(format!("Workout expand task failed: {e}")))?
    .map_err(ApiError::internal)?;
    Ok(Json(res))
}

// ---------------- PP FARM RECOMMENDATIONS (STAGE 4C) ----------------

#[derive(Debug, Deserialize)]
struct FarmRecsQuery {
    #[serde(default = "default_mods_nm")]
    mods: String,
    #[serde(default = "default_workout_goal")]
    skillset: String,
    #[serde(default)]
    refresh: bool,
    #[serde(default)]
    seed: Option<u64>,
}

async fn api_farm_recommendations(
    State(state): State<AppState>,
    Query(q): Query<FarmRecsQuery>,
) -> Result<Json<Value>, ApiError> {
    let db_path = state.db_path.clone();
    let ctx = state.coach_context();
    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        farm_engine::get_or_create_farm(&conn, &q.mods, q.refresh, q.seed, &q.skillset, &ctx)
    })
    .await
    .map_err(|e| ApiError::internal(format!("Farm recommendations task failed: {e}")))?
    .map_err(ApiError::internal)?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct FarmFeedbackRequest {
    md5: String,
    vote: i64,
    #[serde(default)]
    collection: String,
    #[serde(default = "default_mods_nm")]
    mods: String,
    #[serde(default = "default_workout_goal")]
    skillset: String,
}

async fn api_farm_feedback(
    State(state): State<AppState>,
    Json(req): Json<FarmFeedbackRequest>,
) -> Result<Json<Value>, ApiError> {
    let db_path = state.db_path.clone();
    let ctx = state.coach_context();
    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        farm_engine::record_farm_feedback(
            &conn,
            &req.md5,
            req.vote,
            &req.collection,
            &req.mods,
            &req.skillset,
            &ctx,
        )
    })
    .await
    .map_err(|e| ApiError::internal(format!("Farm feedback task failed: {e}")))?
    .map_err(ApiError::internal)?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct FarmExpandRequest {
    #[serde(default = "default_mods_nm")]
    mods: String,
    #[serde(default)]
    section_id: Option<String>,
    #[serde(default = "default_expand_count")]
    count: i64,
    #[serde(default = "default_workout_goal")]
    skillset: String,
}

async fn api_farm_expand(
    State(state): State<AppState>,
    Json(req): Json<FarmExpandRequest>,
) -> Result<Json<Value>, ApiError> {
    let db_path = state.db_path.clone();
    let ctx = state.coach_context();
    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        farm_engine::expand_farm_pool(
            &conn,
            &req.mods,
            req.section_id.as_deref(),
            req.count,
            &req.skillset,
            &ctx,
        )
    })
    .await
    .map_err(|e| ApiError::internal(format!("Farm expand task failed: {e}")))?
    .map_err(ApiError::internal)?;
    Ok(Json(res))
}

// ---------------- SIMILAR BEATMAPS FINDER ----------------

#[derive(Debug, Deserialize)]
struct SimilarSearchQuery {
    #[serde(default)]
    q: String,
    #[serde(default = "default_similar_search_limit")]
    limit: usize,
}

fn default_similar_search_limit() -> usize {
    20
}

async fn api_similar_search(
    State(state): State<AppState>,
    Query(q): Query<SimilarSearchQuery>,
) -> Result<Json<Value>, ApiError> {
    let conn = state.open_db()?;
    let res = similar_engine::search_beatmaps(&conn, &q.q, q.limit).map_err(ApiError::internal)?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct SimilarRecentQuery {
    #[serde(default = "default_similar_recent_limit")]
    limit: usize,
}

fn default_similar_recent_limit() -> usize {
    8
}

async fn api_similar_recent(
    State(state): State<AppState>,
    Query(q): Query<SimilarRecentQuery>,
) -> Result<Json<Value>, ApiError> {
    let conn = state.open_db()?;
    let res = similar_engine::recent_played_beatmaps(&conn, q.limit).map_err(ApiError::internal)?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct SimilarFindQuery {
    md5: String,
    #[serde(default = "default_mods_nm")]
    seed_mods: String,
    #[serde(default = "default_mods_nm")]
    target_mods: String,
    #[serde(default = "default_similar_sr_mode")]
    sr_mode: String,
    #[serde(default)]
    ranked_only: bool,
    #[serde(default)]
    same_mapper: bool,
    #[serde(default)]
    exclude_played: bool,
    #[serde(default = "default_similar_find_limit")]
    limit: usize,
    #[serde(default)]
    offset: usize,
}

fn default_similar_sr_mode() -> String {
    "exact".to_string()
}

fn default_similar_find_limit() -> usize {
    18
}

async fn api_similar_find(
    State(state): State<AppState>,
    Query(q): Query<SimilarFindQuery>,
) -> Result<Json<Value>, ApiError> {
    let db_path = state.db_path.clone();
    let ctx = state.coach_context();
    let req = similar_engine::SimilarQuery {
        md5: q.md5,
        seed_mods: q.seed_mods,
        target_mods: q.target_mods,
        sr_mode: q.sr_mode,
        ranked_only: q.ranked_only,
        same_mapper: q.same_mapper,
        exclude_played: q.exclude_played,
        limit: q.limit,
        offset: q.offset,
    };
    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
        db::init_db(&conn).map_err(|e| e.to_string())?;
        let out = similar_engine::find_similar_beatmaps(&conn, &req, &ctx);
        drop(conn);
        crate::trim_heap();
        out
    })
    .await
    .map_err(|e| ApiError::internal(format!("Similar maps task failed: {e}")))?
    .map_err(ApiError::bad_request)?;
    Ok(Json(res))
}

// ---------------- LIVE MONITOR, TOSU & WEBSOCKET (STAGE 5) ----------------

async fn api_live_status(State(state): State<AppState>) -> Json<Value> {
    let mon = Arc::clone(&state.live_monitor);
    let snap = tokio::task::spawn_blocking(move || mon.get_snapshot())
        .await
        .unwrap_or_else(|_| state.live_monitor.get_snapshot());
    Json(snap)
}

async fn api_clear_live_attempts(State(state): State<AppState>) -> Json<Value> {
    let deleted = state.live_monitor.clear_attempts();
    Json(json!({ "ok": true, "deleted": deleted }))
}

async fn api_tosu_status(State(state): State<AppState>) -> Json<Value> {
    let mgr = Arc::clone(&state.tosu_manager);
    let st = tokio::task::spawn_blocking(move || mgr.get_status())
        .await
        .unwrap_or_else(|_| state.tosu_manager.get_status());
    Json(st)
}

async fn api_tosu_install(State(state): State<AppState>) -> Json<Value> {
    Json(state.tosu_manager.start_install())
}

async fn api_tosu_start(State(state): State<AppState>) -> Json<Value> {
    let mgr = Arc::clone(&state.tosu_manager);
    let out = tokio::task::spawn_blocking(move || {
        let mut res = mgr.start_tosu();
        let st = mgr.get_status();
        if let Some(obj) = res.as_object_mut() {
            obj.insert("status".to_string(), st);
        }
        res
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() }));
    Json(out)
}

async fn api_tosu_stop(State(state): State<AppState>) -> Json<Value> {
    let mgr = Arc::clone(&state.tosu_manager);
    let out = tokio::task::spawn_blocking(move || {
        let mut res = mgr.stop_tosu();
        let st = mgr.get_status();
        if let Some(obj) = res.as_object_mut() {
            obj.insert("status".to_string(), st);
        }
        res
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() }));
    Json(out)
}

async fn api_tosu_grant_memory(State(state): State<AppState>) -> Json<Value> {
    let mgr = Arc::clone(&state.tosu_manager);
    let out = tokio::task::spawn_blocking(move || {
        let mut res = mgr.grant_memory_permission();
        let st = mgr.get_status();
        if let Some(obj) = res.as_object_mut() {
            obj.insert("status".to_string(), st);
        }
        res
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() }));
    Json(out)
}

async fn ws_live(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    state.browser_seen.store(true, Ordering::Relaxed);
    ws.on_upgrade(move |socket| handle_live_ws(socket, state))
}

async fn handle_live_ws(mut socket: WebSocket, state: AppState) {
    let mut rx = state.live_monitor.subscribe_ws();
    let initial = {
        let mon = Arc::clone(&state.live_monitor);
        tokio::task::spawn_blocking(move || mon.get_snapshot().to_string())
            .await
            .unwrap_or_else(|_| state.live_monitor.get_snapshot().to_string())
    };
    if socket.send(Message::Text(initial.into())).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            bcast = rx.recv() => {
                match bcast {
                    Ok(payload) => {
                        if socket.send(Message::Text(payload.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Ping(p))) => {
                        if socket.send(Message::Pong(p)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
}
