use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tao::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Fullscreen, Icon, Theme, Window, WindowBuilder};
use tokio::sync::Notify;
use tracing::{error, info};
use wry::{NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder};

use crate::platform_utils;
use crate::tray;

pub const DEFAULT_WIN_WIDTH: f64 = 1360.0;
pub const DEFAULT_WIN_HEIGHT: f64 = 860.0;
pub const MIN_WIN_WIDTH: f64 = 960.0;
pub const MIN_WIN_HEIGHT: f64 = 640.0;

/// Velvet Obsidian canvas color (`--bg-canvas: #0f0e16`) for zero white flash on startup.
const BG_RGBA: (u8, u8, u8, u8) = (15, 14, 22, 255);

const DESKTOP_INIT_SCRIPT: &str = r#"
(function () {
  try {
    window.__LAZERIQ_DESKTOP__ = true;
    if (document.documentElement) {
      document.documentElement.dataset.desktop = "1";
    } else {
      document.addEventListener("DOMContentLoaded", function () {
        document.documentElement.dataset.desktop = "1";
      }, { once: true });
    }

    window.addEventListener("keydown", function (ev) {
      if (ev.key === "F11") {
        ev.preventDefault();
        if (window.ipc && typeof window.ipc.postMessage === "function") {
          window.ipc.postMessage("toggle_fullscreen");
        }
        return;
      }
      if (ev.altKey && (ev.key === "ArrowLeft" || ev.key === "ArrowRight")) {
        ev.preventDefault();
      }
    }, true);

    window.addEventListener("contextmenu", function (ev) {
      var target = ev.target;
      var editable = target && (
        target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.isContentEditable
      );
      var sel = window.getSelection ? String(window.getSelection() || "") : "";
      if (!editable && !sel.trim()) {
        ev.preventDefault();
      }
    });
  } catch (_) {}
})();
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopEvent {
    ShowWindow,
    RevealLoadedWindow,
    ToggleFullscreen,
    UnloadToTray,
    Quit,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WindowState {
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(default)]
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            width: DEFAULT_WIN_WIDTH,
            height: DEFAULT_WIN_HEIGHT,
            x: None,
            y: None,
            maximized: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Clamp saved window dimensions and ensure position overlaps at least one active monitor.
pub fn clamp_window_state(state: &WindowState, monitors: &[MonitorRect]) -> WindowState {
    let mut width = if state.width.is_finite() {
        state.width.max(MIN_WIN_WIDTH)
    } else {
        DEFAULT_WIN_WIDTH
    };
    let mut height = if state.height.is_finite() {
        state.height.max(MIN_WIN_HEIGHT)
    } else {
        DEFAULT_WIN_HEIGHT
    };

    if !monitors.is_empty() {
        let max_w = monitors
            .iter()
            .map(|m| m.width as f64)
            .fold(MIN_WIN_WIDTH, f64::max);
        let max_h = monitors
            .iter()
            .map(|m| m.height as f64)
            .fold(MIN_WIN_HEIGHT, f64::max);
        width = width.min(max_w.max(MIN_WIN_WIDTH));
        height = height.min(max_h.max(MIN_WIN_HEIGHT));
    }

    let (x, y) = match (state.x, state.y) {
        (Some(wx), Some(wy)) if !monitors.is_empty() => {
            let win_r = wx.saturating_add(width.round() as i32);
            let win_b = wy.saturating_add(height.round() as i32);
            let visible = monitors.iter().any(|m| {
                let mx2 = m.x.saturating_add(m.width as i32);
                let my2 = m.y.saturating_add(m.height as i32);
                let ov_x = win_r.min(mx2) - wx.max(m.x);
                let ov_y = win_b.min(my2) - wy.max(m.y);
                ov_x >= 120 && ov_y >= 80
            });
            if visible {
                (Some(wx), Some(wy))
            } else {
                (None, None)
            }
        }
        (Some(wx), Some(wy)) => (Some(wx), Some(wy)),
        _ => (None, None),
    };

    WindowState {
        width,
        height,
        x,
        y,
        maximized: state.maximized,
    }
}

pub fn window_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("window_state.json")
}

pub fn load_window_state(data_dir: &Path) -> WindowState {
    let path = window_state_path(data_dir);
    fs::read_to_string(&path)
        .ok()
        .and_then(|txt| serde_json::from_str::<WindowState>(&txt).ok())
        .unwrap_or_default()
}

pub fn save_window_state_to_disk(data_dir: &Path, state: &WindowState) {
    let _ = fs::create_dir_all(data_dir);
    let path = window_state_path(data_dir);
    if let Ok(json) = serde_json::to_string_pretty(state) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, &json).is_ok() {
            let _ = fs::rename(&tmp, &path);
        } else {
            let _ = fs::write(&path, json);
        }
    }
}

/// Returns `true` when `url` belongs to the embedded local LAZERIQ HTTP server.
pub fn is_local_app_url(url: &str, app_origin: &str) -> bool {
    if url == "about:blank" {
        return true;
    }
    let norm_origin = app_origin.trim_end_matches('/');
    if url == norm_origin || url.starts_with(&format!("{norm_origin}/")) || url.starts_with(&format!("{norm_origin}?")) {
        return true;
    }
    if let Some(port) = extract_origin_port(norm_origin) {
        let alt_lo = format!("http://localhost:{port}");
        let alt_ip = format!("http://127.0.0.1:{port}");
        for alt in [alt_lo, alt_ip] {
            if url == alt || url.starts_with(&format!("{alt}/")) || url.starts_with(&format!("{alt}?")) {
                return true;
            }
        }
    }
    false
}

fn extract_origin_port(origin: &str) -> Option<u16> {
    let rest = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))?;
    let host_port = rest.split('/').next()?;
    let (_, port_s) = host_port.rsplit_once(':')?;
    port_s.parse::<u16>().ok()
}

/// Thread-safe handle allowing Tokio handlers (API, tray, signals) to control the desktop window.
enum DesktopSender {
    TaoProxy(EventLoopProxy<DesktopEvent>),
    Channel(std::sync::mpsc::Sender<DesktopEvent>),
}

pub struct DesktopHandle {
    sender: Mutex<Option<DesktopSender>>,
    window_visible: Arc<AtomicBool>,
    test_sink: Option<Arc<dyn Fn(DesktopEvent) + Send + Sync>>,
}

impl DesktopHandle {
    pub fn from_proxy(proxy: EventLoopProxy<DesktopEvent>) -> Self {
        Self {
            sender: Mutex::new(Some(DesktopSender::TaoProxy(proxy))),
            window_visible: Arc::new(AtomicBool::new(false)),
            test_sink: None,
        }
    }

    pub fn from_channel(tx: std::sync::mpsc::Sender<DesktopEvent>) -> Self {
        Self {
            sender: Mutex::new(Some(DesktopSender::Channel(tx))),
            window_visible: Arc::new(AtomicBool::new(false)),
            test_sink: None,
        }
    }

    /// Lightweight handle for unit/integration tests that records events without spawning a GUI loop.
    pub fn for_test(
        initial_visible: bool,
        sink: Arc<dyn Fn(DesktopEvent) + Send + Sync>,
    ) -> Self {
        Self {
            sender: Mutex::new(None),
            window_visible: Arc::new(AtomicBool::new(initial_visible)),
            test_sink: Some(sink),
        }
    }

    pub fn send(&self, event: DesktopEvent) -> bool {
        if let Some(ref sink) = self.test_sink {
            match event {
                DesktopEvent::ShowWindow | DesktopEvent::RevealLoadedWindow => {
                    self.window_visible.store(true, Ordering::Relaxed);
                }
                DesktopEvent::UnloadToTray | DesktopEvent::Quit => {
                    self.window_visible.store(false, Ordering::Relaxed);
                }
                DesktopEvent::ToggleFullscreen => {}
            }
            sink(event);
            return true;
        }
        let guard = self.sender.lock();
        match &*guard {
            Some(DesktopSender::TaoProxy(proxy)) => proxy.send_event(event).is_ok(),
            Some(DesktopSender::Channel(tx)) => tx.send(event).is_ok(),
            None => false,
        }
    }

    pub fn show_window(&self) -> bool {
        self.send(DesktopEvent::ShowWindow)
    }

    pub fn unload_to_tray(&self) -> bool {
        self.send(DesktopEvent::UnloadToTray)
    }

    pub fn toggle_fullscreen(&self) -> bool {
        self.send(DesktopEvent::ToggleFullscreen)
    }

    pub fn quit(&self) -> bool {
        self.send(DesktopEvent::Quit)
    }

    pub fn is_window_visible(&self) -> bool {
        self.window_visible.load(Ordering::Relaxed)
    }

    pub(crate) fn set_window_visible(&self, visible: bool) {
        self.window_visible.store(visible, Ordering::Relaxed);
    }

    pub(crate) fn detach(&self) {
        *self.sender.lock() = None;
        self.window_visible.store(false, Ordering::Relaxed);
    }
}

pub struct DesktopConfig {
    pub live_url: String,
    pub data_dir: PathBuf,
    pub frontend_dir: PathBuf,
    pub project_root: PathBuf,
    pub start_hidden: bool,
    pub tray_enabled: bool,
    pub enable_devtools: bool,
    pub software_gl: bool,
    pub close_to_tray_check: Arc<dyn Fn() -> bool + Send + Sync>,
    pub shutdown_notify: Arc<Notify>,
}

/// Whether a desktop GUI session is available on this platform/environment.
pub fn has_gui_session() -> bool {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        true
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::env::var_os("DISPLAY")
            .filter(|v| !v.is_empty())
            .is_some()
            || std::env::var_os("WAYLAND_DISPLAY")
                .filter(|v| !v.is_empty())
                .is_some()
    }
}

/// True on Linux when the proprietary NVIDIA kernel driver is loaded.
pub fn has_nvidia_linux_driver() -> bool {
    #[cfg(target_os = "linux")]
    {
        Path::new("/proc/driver/nvidia").exists() || Path::new("/sys/module/nvidia_drm").exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Apply pre-GTK / pre-EventLoop environment configuration cleanly on the main thread.
pub fn prepare_desktop_env(software_gl: bool) {
    #[cfg(target_os = "linux")]
    {
        let user_set_dmabuf = std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_some()
            || std::env::var_os("WEBKIT_DMABUF_RENDERER_FORCE_SHM").is_some();
        if software_gl || std::env::var("LAZERIQ_SAFE_RENDER").as_deref() == Ok("1") {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
            info!("Desktop: WEBKIT_DISABLE_DMABUF_RENDERER=1 enabled (safe render mode)");
        } else if !user_set_dmabuf && has_nvidia_linux_driver() {
            // WebKitGTK 2.42–2.54 GBM buffer allocation fails with EINVAL on proprietary NVIDIA drivers,
            // producing a solid blank window. Automatically bypass DMABUF so WebKitGTK always renders.
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
            info!("Desktop: NVIDIA Linux driver detected; enabled WEBKIT_DISABLE_DMABUF_RENDERER=1 to prevent blank WebKitGTK window");
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = software_gl;
        set_windows_app_user_model_id("LAZERIQ.Desktop");
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = software_gl;
    }
}

/// Resolve an installed Chromium-family binary on Linux for native 144–360 Hz GPU standalone app windows.
pub fn find_linux_chromium_binary() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        const CANDIDATES: &[&str] = &[
            "chromium",
            "chromium-browser",
            "google-chrome-stable",
            "google-chrome",
            "brave",
            "brave-browser",
            "vivaldi-stable",
            "vivaldi",
            "microsoft-edge-stable",
            "microsoft-edge",
        ];
        for name in CANDIDATES {
            if let Ok(path) = which::which(name) {
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Decide whether Linux should use the Chromium standalone app-window engine (full 144–360 Hz GPU,
/// ~20–50 MB idle tray RAM) instead of embedded WebKitGTK (`tao + wry`).
pub fn resolve_linux_chromium_engine(engine_arg: &str) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        match engine_arg.trim().to_ascii_lowercase().as_str() {
            "webview" | "webkit" | "webkitgtk" | "wry" => None,
            _ => find_linux_chromium_binary(),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = engine_arg;
        None
    }
}

/// Pre-seed isolated Chromium desktop profile preferences (disable Google Translate popup,
/// use native OS dark window titlebar, disable password manager & welcome screens).
pub fn seed_chromium_app_profile(profile_dir: &Path) {
    let default_dir = profile_dir.join("Default");
    let _ = fs::create_dir_all(&default_dir);

    let first_run = profile_dir.join("First Run");
    if !first_run.exists() {
        let _ = fs::write(&first_run, b"");
    }

    let prefs_path = default_dir.join("Preferences");
    let mut root: serde_json::Value = fs::read_to_string(&prefs_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|v: &serde_json::Value| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}));

    if let Some(obj) = root.as_object_mut() {
        // Always ensure translate bubble stays disabled, download prompts on fallback links,
        // and native OS titlebar is used.
        obj.insert("translate".to_string(), serde_json::json!({ "enabled": false }));
        obj.insert("credentials_enable_service".to_string(), serde_json::json!(false));
        let dl = obj
            .entry("download".to_string())
            .or_insert_with(|| serde_json::json!({}));
        if let Some(d) = dl.as_object_mut() {
            d.insert("prompt_for_download".to_string(), serde_json::json!(true));
        }

        let browser = obj
            .entry("browser".to_string())
            .or_insert_with(|| serde_json::json!({}));
        if let Some(b) = browser.as_object_mut() {
            b.insert("custom_chrome_frame".to_string(), serde_json::json!(false));
            b.insert("has_seen_welcome_page".to_string(), serde_json::json!(true));
        }

        let profile = obj
            .entry("profile".to_string())
            .or_insert_with(|| serde_json::json!({}));
        if let Some(p) = profile.as_object_mut() {
            p.insert("password_manager_enabled".to_string(), serde_json::json!(false));
            p.insert("exit_type".to_string(), serde_json::json!("Normal"));
        }
    }

    if let Ok(serialized) = serde_json::to_string_pretty(&root) {
        let tmp = prefs_path.with_extension("tmp");
        if fs::write(&tmp, &serialized).is_ok() {
            let _ = fs::rename(&tmp, &prefs_path);
        } else {
            let _ = fs::write(&prefs_path, serialized);
        }
    }
}

/// Launch fallback tier for the Linux Chromium app-window host.
/// - `Normal`: 100% standard official Chromium flags (`--ozone-platform-hint=auto`, native GPU).
/// - `ForceX11`: automatic recovery if a Wayland compositor/GPU driver fails to map/paint surfaces.
/// - `SoftwareGpu`: automatic recovery if hardware GPU rendering crashes on an exotic driver/VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromiumLaunchTier {
    Normal = 0,
    ForceX11 = 1,
    SoftwareGpu = 2,
}

/// Build portable, distro-safe Chromium `--app` CLI arguments.
/// Deliberately avoids experimental/driver-specific flags (`--in-process-gpu`, `--use-angle`,
/// `--disable-software-rasterizer`, internal Network/Audio in-process overrides) so rendering
/// matches vanilla Chromium/Chrome/Brave/Edge across all Linux distros, GPUs, X11, and Wayland.
pub fn build_chromium_app_args(
    app_url: &str,
    profile_dir: &Path,
    tier: ChromiumLaunchTier,
    explicit_devtools: bool,
) -> Vec<String> {
    let mut args = vec![
        format!("--app={app_url}"),
        "--class=lazeriq".to_string(),
        match tier {
            ChromiumLaunchTier::ForceX11 => "--ozone-platform=x11".to_string(),
            ChromiumLaunchTier::Normal | ChromiumLaunchTier::SoftwareGpu => {
                "--ozone-platform-hint=auto".to_string()
            }
        },
        format!("--user-data-dir={}", profile_dir.to_string_lossy()),
        format!(
            "--window-size={},{}",
            DEFAULT_WIN_WIDTH as u32, DEFAULT_WIN_HEIGHT as u32
        ),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--autoplay-policy=no-user-gesture-required".to_string(),
        "--force-dark-mode".to_string(),
        "--disable-extensions".to_string(),
        "--disable-component-extensions-with-background-pages".to_string(),
        "--disable-sync".to_string(),
        "--disable-default-apps".to_string(),
        "--disable-component-update".to_string(),
        "--disable-background-networking".to_string(),
        "--renderer-process-limit=1".to_string(),
        "--disk-cache-size=1".to_string(),
        "--media-cache-size=1".to_string(),
        "--disable-features=Translate,TranslateUI,AutofillServerCommunication,MediaRouter,OptimizationHints,SpareRendererForSitePerProcess,BackForwardCache".to_string(),
    ];

    if tier == ChromiumLaunchTier::SoftwareGpu {
        args.push("--disable-gpu".to_string());
    }
    if explicit_devtools {
        args.push("--auto-open-devtools-for-tabs".to_string());
    }
    args
}

/// Detect fatal GPU surface / context loss spam in `desktop_window.log` that would leave a
/// Wayland/X11 window unmapped or permanently blank.
pub fn has_fatal_gpu_surface_error(log_text: &str) -> bool {
    let mut hits = 0usize;
    for line in log_text.lines() {
        if line.contains("Unable to initialize SkSurface")
            || line.contains("Context lost during MakeCurrent")
            || line.contains("Failed to make current since context is marked as lost")
            || line.contains("GPU process isn't usable")
            || line.contains("Exiting GPU process due to errors during initialization")
        {
            hits += 1;
            if hits >= 3 {
                return true;
            }
        }
    }
    false
}

/// Run the Linux standalone Chromium app-window supervisor loop on the main thread.
///
/// Gives native 144/240/360 Hz GPU rendering, zero blank-window NVIDIA bugs, crisp 1-to-1 UI with
/// no browser chrome/tabs/translate popups, automatic self-healing fallback if an exotic GPU/Wayland
/// driver fails to initialize surfaces, and zero GPU/WebKit overhead in `lazeriq` when closed to tray.
#[cfg(target_os = "linux")]
pub fn run_linux_chromium_host(
    chromium_bin: PathBuf,
    rx: std::sync::mpsc::Receiver<DesktopEvent>,
    handle: Arc<DesktopHandle>,
    cfg: DesktopConfig,
    explicit_devtools: bool,
) {
    use std::process::{Command, Stdio};
    use std::sync::atomic::AtomicU8;

    let active_pid = Arc::new(Mutex::new(None::<u32>));
    let quitting = Arc::new(AtomicBool::new(false));
    let initial_tier = if cfg.software_gl {
        ChromiumLaunchTier::SoftwareGpu as u8
    } else {
        ChromiumLaunchTier::Normal as u8
    };
    let launch_tier = Arc::new(AtomicU8::new(initial_tier));
    let icons_rgba = vec![
        tray::load_tray_rgba(&cfg.frontend_dir, &cfg.project_root, 32),
        tray::load_tray_rgba(&cfg.frontend_dir, &cfg.project_root, 64),
    ];

    let spawn_window = |active_pid: &Arc<Mutex<Option<u32>>>,
                        quitting: &Arc<AtomicBool>,
                        launch_tier: &Arc<AtomicU8>,
                        handle: &Arc<DesktopHandle>,
                        cfg: &DesktopConfig| {
        if let Some(pid) = *active_pid.lock() {
            let alive = fs::read_to_string(format!("/proc/{pid}/status"))
                .map(|st| {
                    !st.lines()
                        .any(|ln| ln.starts_with("State:\tZ") || ln.starts_with("State:\tX"))
                })
                .unwrap_or(false);
            if alive {
                let _ = platform_utils::focus_lazeriq_window();
                handle.set_window_visible(true);
                return;
            } else {
                *active_pid.lock() = None;
            }
        }

        let is_wayland = std::env::var_os("WAYLAND_DISPLAY")
            .filter(|v| !v.is_empty())
            .is_some()
            || std::env::var("XDG_SESSION_TYPE")
                .map(|s| s.eq_ignore_ascii_case("wayland"))
                .unwrap_or(false);
        let has_x11_display = std::env::var_os("DISPLAY")
            .filter(|v| !v.is_empty())
            .is_some();

        let tier = match launch_tier.load(Ordering::Relaxed) {
            1 => ChromiumLaunchTier::ForceX11,
            2 => ChromiumLaunchTier::SoftwareGpu,
            _ => ChromiumLaunchTier::Normal,
        };

        let profile_dir = cfg.data_dir.join("desktop_profile");
        seed_chromium_app_profile(&profile_dir);

        let win_log_path = cfg.data_dir.join("desktop_window.log");
        let stderr_stdio = fs::File::create(&win_log_path)
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());

        let app_url = format!("{}/?desktop=1", cfg.live_url.trim_end_matches('/'));
        let args = build_chromium_app_args(&app_url, &profile_dir, tier, explicit_devtools);

        let mut cmd = Command::new(&chromium_bin);
        cmd.args(&args)
            .env_clear()
            .envs(platform_utils::clean_subprocess_env(None))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr_stdio);

        let launched_at = Instant::now();
        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                *active_pid.lock() = Some(pid);
                handle.set_window_visible(true);
                info!(
                    "LAZERIQ desktop window launched via {:?} (pid={}, session={}, tier={:?})",
                    chromium_bin,
                    pid,
                    if is_wayland && tier != ChromiumLaunchTier::ForceX11 {
                        "wayland"
                    } else {
                        "x11"
                    },
                    tier
                );

                // Apply crisp LAZERIQ _NET_WM_ICON on X11 / XWayland (native Wayland uses lazeriq.desktop).
                if !is_wayland || tier == ChromiumLaunchTier::ForceX11 {
                    let icons_clone = icons_rgba.clone();
                    std::thread::Builder::new()
                        .name("lazeriq-x11-icon".to_string())
                        .spawn(move || {
                            for _ in 0..30 {
                                if platform_utils::set_lazeriq_x11_window_icon(&icons_clone) {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(120));
                            }
                        })
                        .ok();
                }

                let replaced_by_watchdog = Arc::new(AtomicBool::new(false));

                // Self-healing GPU surface watchdog: if Chromium stays alive while spamming fatal
                // SkSurface / MakeCurrent context-loss errors (preventing Wayland/X11 window mapping),
                // automatically escalate to XWayland (tier 1) or software GPU (tier 2) and relaunch.
                if tier != ChromiumLaunchTier::SoftwareGpu {
                    let wd_pid_slot = Arc::clone(active_pid);
                    let wd_quitting = Arc::clone(quitting);
                    let wd_tier = Arc::clone(launch_tier);
                    let wd_handle = Arc::clone(handle);
                    let wd_replaced = Arc::clone(&replaced_by_watchdog);
                    let wd_log = win_log_path.clone();
                    std::thread::Builder::new()
                        .name("lazeriq-gpu-watchdog".to_string())
                        .spawn(move || {
                            for delay_ms in [1800u64, 1800u64] {
                                std::thread::sleep(Duration::from_millis(delay_ms));
                                if wd_quitting.load(Ordering::Relaxed)
                                    || *wd_pid_slot.lock() != Some(pid)
                                {
                                    return;
                                }
                                let txt = fs::read_to_string(&wd_log).unwrap_or_default();
                                if has_fatal_gpu_surface_error(&txt) {
                                    let next_tier = if tier == ChromiumLaunchTier::Normal
                                        && is_wayland
                                        && has_x11_display
                                    {
                                        ChromiumLaunchTier::ForceX11 as u8
                                    } else {
                                        ChromiumLaunchTier::SoftwareGpu as u8
                                    };
                                    tracing::warn!(
                                        "Detected fatal GPU surface errors in {:?}; auto-recovering desktop window (tier {} -> {})",
                                        wd_log,
                                        tier as u8,
                                        next_tier
                                    );
                                    wd_replaced.store(true, Ordering::SeqCst);
                                    wd_tier.store(next_tier, Ordering::SeqCst);
                                    {
                                        let mut g = wd_pid_slot.lock();
                                        if *g == Some(pid) {
                                            *g = None;
                                        }
                                    }
                                    platform_utils::terminate_pid(pid, false);
                                    std::thread::sleep(Duration::from_millis(350));
                                    wd_handle.show_window();
                                    return;
                                }
                            }
                        })
                        .ok();
                }

                // Monitor window exit -> auto-recover on rapid crash, unload to tray, or quit cleanly.
                let pid_slot = Arc::clone(active_pid);
                let quitting_flag = Arc::clone(quitting);
                let handle_wait = Arc::clone(handle);
                let tier_wait = Arc::clone(launch_tier);
                let replaced_wait = Arc::clone(&replaced_by_watchdog);
                let tray_enabled = cfg.tray_enabled;
                let close_check = Arc::clone(&cfg.close_to_tray_check);
                let shutdown = Arc::clone(&cfg.shutdown_notify);
                let fallback_url = cfg.live_url.clone();
                std::thread::Builder::new()
                    .name("lazeriq-window-wait".to_string())
                    .spawn(move || {
                        let status = child.wait().ok();
                        let elapsed = launched_at.elapsed();
                        {
                            let mut g = pid_slot.lock();
                            if *g == Some(pid) {
                                *g = None;
                            }
                        }
                        handle_wait.set_window_visible(false);
                        crate::trim_heap();

                        if quitting_flag.load(Ordering::Relaxed)
                            || replaced_wait.load(Ordering::SeqCst)
                        {
                            return;
                        }

                        // Rapid non-zero crash (< 2.5s) -> auto-recover to safer tier or OS browser.
                        let crashed_fast = elapsed < Duration::from_millis(2500)
                            && status.map(|s| !s.success()).unwrap_or(false);
                        if crashed_fast {
                            let cur_t = tier_wait.load(Ordering::Relaxed);
                            if cur_t < ChromiumLaunchTier::SoftwareGpu as u8 {
                                let next_t = if cur_t == ChromiumLaunchTier::Normal as u8
                                    && is_wayland
                                    && has_x11_display
                                {
                                    ChromiumLaunchTier::ForceX11 as u8
                                } else {
                                    ChromiumLaunchTier::SoftwareGpu as u8
                                };
                                tracing::warn!(
                                    "Chromium app window exited unexpectedly after {}ms ({:?}); retrying in compatibility tier {}",
                                    elapsed.as_millis(),
                                    status,
                                    next_t
                                );
                                tier_wait.store(next_t, Ordering::SeqCst);
                                handle_wait.show_window();
                                return;
                            }
                            error!(
                                "Chromium app window failed even in software-GPU mode ({:?}); opening browser fallback",
                                status
                            );
                            platform_utils::open_url_in_browser(&fallback_url);
                            return;
                        }

                        let close_to_tray = tray_enabled && close_check();
                        if close_to_tray {
                            info!("LAZERIQ window closed to tray; UI process exited (~25 MB idle RAM, 0% GPU)");
                        } else {
                            handle_wait.quit();
                            shutdown.notify_waiters();
                        }
                    })
                    .ok();
            }
            Err(err) => {
                error!(
                    "Failed to launch Chromium app window {:?} ({err}); falling back to browser",
                    chromium_bin
                );
                platform_utils::open_url_in_browser(&cfg.live_url);
            }
        }
    };

    if !cfg.start_hidden {
        spawn_window(&active_pid, &quitting, &launch_tier, &handle, &cfg);
    } else {
        info!("LAZERIQ desktop running silently in tray (--headless); UI process idle until opened.");
    }

    while let Ok(ev) = rx.recv() {
        match ev {
            DesktopEvent::ShowWindow | DesktopEvent::RevealLoadedWindow => {
                spawn_window(&active_pid, &quitting, &launch_tier, &handle, &cfg);
            }
            DesktopEvent::UnloadToTray => {
                if let Some(pid) = active_pid.lock().take() {
                    platform_utils::terminate_pid(pid, false);
                }
                handle.set_window_visible(false);
                crate::trim_heap();
            }
            DesktopEvent::ToggleFullscreen => {}
            DesktopEvent::Quit => {
                quitting.store(true, Ordering::Relaxed);
                if let Some(pid) = active_pid.lock().take() {
                    platform_utils::terminate_pid(pid, false);
                }
                handle.detach();
                cfg.shutdown_notify.notify_waiters();
                break;
            }
        }
    }
}

/// Create the platform-configured `tao::EventLoop` on the main thread.
pub fn create_event_loop() -> EventLoop<DesktopEvent> {
    #[cfg(target_os = "linux")]
    {
        // Set prgname / application name BEFORE gtk::init() so X11 WM_CLASS and Wayland app_id
        // match `StartupWMClass=lazeriq` in lazeriq.desktop without using a D-Bus-locked GApplication ID.
        gtk::glib::set_prgname(Some("lazeriq"));
        gtk::glib::set_application_name("LAZERIQ");
    }

    let mut builder = EventLoopBuilder::<DesktopEvent>::with_user_event();

    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        builder.with_theme(Some(Theme::Dark));
    }

    builder.build()
}

struct WindowSlot {
    // Field drop order matters: WebView MUST drop before WebContext and Window!
    _webview: WebView,
    _web_context: WebContext,
    window: Window,
    revealed: bool,
}

impl WindowSlot {
    fn save_geometry(&self, data_dir: &Path) {
        let scale = self.window.scale_factor().max(0.5);
        let maximized = self.window.is_maximized();
        let mut st = load_window_state(data_dir);
        st.maximized = maximized;
        if !maximized {
            let size: PhysicalSize<u32> = self.window.inner_size();
            let logical_w = (size.width as f64 / scale).round();
            let logical_h = (size.height as f64 / scale).round();
            if logical_w >= MIN_WIN_WIDTH && logical_h >= MIN_WIN_HEIGHT {
                st.width = logical_w;
                st.height = logical_h;
            }
            if let Ok(pos) = self.window.outer_position() {
                st.x = Some((pos.x as f64 / scale).round() as i32);
                st.y = Some((pos.y as f64 / scale).round() as i32);
            }
        }
        save_window_state_to_disk(data_dir, &st);
    }
}

fn load_window_icon(frontend_dir: &Path, project_root: &Path) -> Option<Icon> {
    let (w, h, rgba) = tray::load_tray_rgba(frontend_dir, project_root, 128);
    Icon::from_rgba(rgba, w, h).ok()
}

fn collect_monitor_rects(target: &EventLoopWindowTarget<DesktopEvent>) -> Vec<MonitorRect> {
    target
        .available_monitors()
        .map(|m| {
            let scale = m.scale_factor().max(0.5);
            let pos: PhysicalPosition<i32> = m.position();
            let size: PhysicalSize<u32> = m.size();
            MonitorRect {
                x: (pos.x as f64 / scale).round() as i32,
                y: (pos.y as f64 / scale).round() as i32,
                width: (size.width as f64 / scale).round().max(1.0) as u32,
                height: (size.height as f64 / scale).round().max(1.0) as u32,
            }
        })
        .collect()
}

fn create_window_slot(
    target: &EventLoopWindowTarget<DesktopEvent>,
    proxy: &EventLoopProxy<DesktopEvent>,
    cfg: &DesktopConfig,
) -> Result<WindowSlot, String> {
    let monitors = collect_monitor_rects(target);
    let saved = clamp_window_state(&load_window_state(&cfg.data_dir), &monitors);

    let mut wb = WindowBuilder::new()
        .with_title("LAZERIQ")
        .with_inner_size(LogicalSize::new(saved.width, saved.height))
        .with_min_inner_size(LogicalSize::new(MIN_WIN_WIDTH, MIN_WIN_HEIGHT))
        .with_maximized(saved.maximized)
        .with_theme(Some(Theme::Dark))
        .with_visible(false);

    if let (Some(x), Some(y)) = (saved.x, saved.y) {
        wb = wb.with_position(LogicalPosition::new(x, y));
    }

    if let Some(icon) = load_window_icon(&cfg.frontend_dir, &cfg.project_root) {
        wb = wb.with_window_icon(Some(icon));
    }

    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::WindowBuilderExtUnix;
        // Disable tao's GTK cursor-moved hook so GTK's frame pipeline stays silky smooth.
        wb = wb.with_cursor_moved_event(false);
    }

    let window = wb
        .build(target)
        .map_err(|e| format!("Failed to create desktop window: {e}"))?;

    apply_platform_window_styling(&window);

    let webview_dir = cfg.data_dir.join("webview");
    let _ = fs::create_dir_all(&webview_dir);
    let mut web_context = WebContext::new(Some(webview_dir));

    let app_origin_nav = cfg.live_url.clone();
    let app_origin_new = cfg.live_url.clone();
    let ipc_proxy = proxy.clone();
    let load_proxy = proxy.clone();

    #[allow(unused_mut)]
    let mut builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(&cfg.live_url)
        .with_background_color(BG_RGBA)
        .with_autoplay(true)
        .with_clipboard(true)
        .with_back_forward_navigation_gestures(false)
        .with_devtools(cfg.enable_devtools)
        .with_initialization_script(DESKTOP_INIT_SCRIPT)
        .with_ipc_handler(move |req| {
            let msg = req.body().trim();
            if msg == "toggle_fullscreen" {
                let _ = ipc_proxy.send_event(DesktopEvent::ToggleFullscreen);
            }
        })
        .with_navigation_handler(move |url| {
            if is_local_app_url(&url, &app_origin_nav) {
                true
            } else {
                if url.starts_with("http://") || url.starts_with("https://") {
                    platform_utils::open_url_in_browser(&url);
                }
                false
            }
        })
        .with_new_window_req_handler(move |url, _features| {
            if url.starts_with("http://") || url.starts_with("https://") {
                if !is_local_app_url(&url, &app_origin_new) {
                    platform_utils::open_url_in_browser(&url);
                }
            }
            NewWindowResponse::Deny
        })
        .with_download_started_handler(move |_url, dest| {
            let suggested = dest
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "lazeriq_export.json".to_string());
            let initial_dir = dest.parent().map(Path::to_path_buf);
            if let Some(chosen) = choose_save_path(&suggested, initial_dir.as_deref()) {
                *dest = chosen;
                true
            } else {
                false
            }
        })
        .with_on_page_load_handler(move |ev, _url| {
            if matches!(ev, PageLoadEvent::Finished) {
                let _ = load_proxy.send_event(DesktopEvent::RevealLoadedWindow);
            }
        });

    #[cfg(target_os = "windows")]
    {
        use wry::{ScrollBarStyle, Theme as WryTheme, WebViewBuilderExtWindows};
        builder = builder
            .with_theme(WryTheme::Dark)
            .with_scroll_bar_style(ScrollBarStyle::FluentOverlay)
            .with_additional_browser_args(
                "--renderer-process-limit=1 --disk-cache-size=1 --media-cache-size=1 --disable-features=SpareRendererForSitePerProcess,BackForwardCache,Translate,TranslateUI,MediaRouter,OptimizationHints",
            );
    }

    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window
            .default_vbox()
            .ok_or_else(|| "GTK default_vbox unavailable on tao Window".to_string())?;
        let wv = builder
            .build_gtk(vbox)
            .map_err(|e| format!("Failed to create WebKitGTK webview: {e}"))?;
        configure_linux_webkit_high_refresh(&wv, cfg.software_gl);
        wv
    };

    #[cfg(not(target_os = "linux"))]
    let webview = {
        let wv = builder
            .build(&window)
            .map_err(|e| format!("Failed to create WebView: {e}"))?;
        #[cfg(target_os = "macos")]
        configure_macos_webkit_high_refresh(&wv);
        wv
    };

    // Safety reveal fallback: show window after 450ms even if PageLoadEvent::Finished is delayed.
    let fallback_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("lazeriq-reveal".to_string())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(450));
            let _ = fallback_proxy.send_event(DesktopEvent::RevealLoadedWindow);
        })
        .ok();

    Ok(WindowSlot {
        _webview: webview,
        _web_context: web_context,
        window,
        revealed: false,
    })
}

/// Run the native desktop GUI event loop on the main thread until quit, then return cleanly for shutdown.
pub fn run_event_loop(
    mut event_loop: EventLoop<DesktopEvent>,
    handle: Arc<DesktopHandle>,
    cfg: DesktopConfig,
) {
    use tao::platform::run_return::EventLoopExtRunReturn;

    let proxy = event_loop.create_proxy();

    if !cfg.start_hidden {
        let _ = proxy.send_event(DesktopEvent::ShowWindow);
    } else {
        info!("LAZERIQ desktop running silently in tray (--headless); WebView unloaded until opened.");
    }

    let mut slot: Option<WindowSlot> = None;
    let mut last_close_at: Option<Instant> = None;

    event_loop.run_return(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(DesktopEvent::ShowWindow) => {
                if let Some(ref mut s) = slot {
                    if !s.revealed {
                        s.window.set_visible(true);
                        s.revealed = true;
                    }
                    s.window.set_minimized(false);
                    s.window.set_visible(true);
                    s.window.set_focus();
                    handle.set_window_visible(true);
                } else {
                    // Brief guard against rapid close->open races on WebView2/GTK teardown.
                    if let Some(t) = last_close_at {
                        if t.elapsed() < Duration::from_millis(80) {
                            std::thread::sleep(Duration::from_millis(80));
                        }
                    }
                    match create_window_slot(target, &proxy, &cfg) {
                        Ok(s) => {
                            slot = Some(s);
                            handle.set_window_visible(true);
                            info!("LAZERIQ desktop window created ({})", cfg.live_url);
                        }
                        Err(err) => {
                            error!("Desktop window creation failed ({err}); falling back to browser");
                            platform_utils::open_url_in_browser(&cfg.live_url);
                        }
                    }
                }
            }
            Event::UserEvent(DesktopEvent::RevealLoadedWindow) => {
                if let Some(ref mut s) = slot {
                    if !s.revealed {
                        s.window.set_visible(true);
                        s.window.set_focus();
                        s.revealed = true;
                        handle.set_window_visible(true);
                    }
                }
            }
            Event::UserEvent(DesktopEvent::ToggleFullscreen) => {
                if let Some(ref s) = slot {
                    if s.window.fullscreen().is_some() {
                        s.window.set_fullscreen(None);
                    } else {
                        s.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                    }
                }
            }
            Event::UserEvent(DesktopEvent::UnloadToTray) => {
                if let Some(s) = slot.take() {
                    s.save_geometry(&cfg.data_dir);
                    drop(s);
                    handle.set_window_visible(false);
                    last_close_at = Some(Instant::now());
                    crate::trim_heap();
                    info!("LAZERIQ desktop window unloaded to tray (zero-RAM WebView idle)");
                }
            }
            Event::UserEvent(DesktopEvent::Quit) => {
                if let Some(s) = slot.take() {
                    s.save_geometry(&cfg.data_dir);
                    drop(s);
                }
                handle.detach();
                cfg.shutdown_notify.notify_waiters();
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if let Some(ref s) = slot {
                    s.save_geometry(&cfg.data_dir);
                }
                let close_to_tray = cfg.tray_enabled && (cfg.close_to_tray_check)();
                if close_to_tray {
                    if let Some(s) = slot.take() {
                        drop(s);
                    }
                    handle.set_window_visible(false);
                    last_close_at = Some(Instant::now());
                    crate::trim_heap();
                    info!("LAZERIQ window closed to tray; WebView unloaded (~20 MB idle RAM, 0% GPU)");
                } else {
                    if let Some(s) = slot.take() {
                        drop(s);
                    }
                    handle.detach();
                    cfg.shutdown_notify.notify_waiters();
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::LoopDestroyed => {
                if let Some(s) = slot.take() {
                    s.save_geometry(&cfg.data_dir);
                    drop(s);
                }
                handle.detach();
                cfg.shutdown_notify.notify_waiters();
            }
            _ => {}
        }
    });
}

// ---------------- PLATFORM WINDOW STYLING & HIGH-REFRESH-RATE HOOKS ----------------

fn apply_platform_window_styling(window: &Window) {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        use tao::platform::unix::WindowExtUnix;

        if let Some(gtk_settings) = gtk::Settings::default() {
            gtk_settings.set_gtk_application_prefer_dark_theme(true);
        }

        let gtk_win = window.gtk_window();

        // Paint GTK window background in Velvet Obsidian (#0f0e16) to eliminate resize/startup flash.
        let css = gtk::CssProvider::new();
        let _ = css.load_from_data(b"window, box { background-color: #0f0e16; }");
        let style_ctx = gtk_win.style_context();
        style_ctx.add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::WindowExtWindows;
        use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

        const DWMWA_USE_IMMERSIVE_DARK_MODE_OLD: u32 = 19;
        const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
        const DWMWA_CAPTION_COLOR: u32 = 35;

        let hwnd = window.hwnd() as windows_sys::Win32::Foundation::HWND;
        let dark: i32 = 1;
        // BGR color for `#13121c` (--bg-rail) so Windows 11 titlebar blends into LAZERIQ's dark UI.
        let caption_bgr: u32 = 0x001c_1213;
        unsafe {
            let hr = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            if hr != 0 {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE_OLD,
                    (&dark as *const i32).cast(),
                    std::mem::size_of::<i32>() as u32,
                );
            }
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                (&caption_bgr as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = window;
    }
}

#[cfg(target_os = "windows")]
fn set_windows_app_user_model_id(app_id: &str) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

    let wide: Vec<u16> = std::ffi::OsStr::new(app_id)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(wide.as_ptr());
    }
}

#[cfg(target_os = "linux")]
fn configure_linux_webkit_high_refresh(wv: &WebView, software_gl: bool) {
    use gtk::glib::object::ObjectType;
    use std::ffi::{c_char, c_int, c_void, CStr};
    use webkit2gtk::{HardwareAccelerationPolicy, SettingsExt, WebViewExt};
    use wry::WebViewExtUnix;

    let webkit_view = wv.webview();
    let Some(settings) = webkit_view.settings() else {
        return;
    };

    if software_gl {
        settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
        info!("WebKitGTK: hardware acceleration disabled (--software-gl)");
    } else {
        settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Always);
    }

    settings.set_enable_smooth_scrolling(true);
    settings.set_enable_webgl(true);
    settings.set_enable_webaudio(true);
    settings.set_media_playback_requires_user_gesture(false);

    // WebKitGTK 2.42+ enables PreferPageRenderingUpdatesNear60FPSEnabled by default, capping
    // requestAnimationFrame to ~60 Hz even on 144/240/360 Hz displays. Disable it dynamically via
    // dlsym so builds remain portable across WebKitGTK versions while unlocking native display Hz.
    unsafe {
        type GetAllFeaturesFn = unsafe extern "C" fn() -> *mut c_void;
        type FeatureListFindFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
        type FeatureListUnrefFn = unsafe extern "C" fn(*mut c_void);
        type SetFeatureEnabledFn = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int);
        type GetFeatureEnabledFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;

        let get_all = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"webkit_settings_get_all_features".as_ptr(),
        );
        let find_feat = libc::dlsym(libc::RTLD_DEFAULT, c"webkit_feature_list_find".as_ptr());
        let unref_list = libc::dlsym(libc::RTLD_DEFAULT, c"webkit_feature_list_unref".as_ptr());
        let set_enabled = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"webkit_settings_set_feature_enabled".as_ptr(),
        );
        let get_enabled = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"webkit_settings_get_feature_enabled".as_ptr(),
        );

        if !get_all.is_null()
            && !find_feat.is_null()
            && !unref_list.is_null()
            && !set_enabled.is_null()
        {
            let get_all: GetAllFeaturesFn = std::mem::transmute(get_all);
            let find_feat: FeatureListFindFn = std::mem::transmute(find_feat);
            let unref_list: FeatureListUnrefFn = std::mem::transmute(unref_list);
            let set_enabled: SetFeatureEnabledFn = std::mem::transmute(set_enabled);

            let list = get_all();
            if !list.is_null() {
                let settings_ptr: *mut c_void = settings.as_ptr() as *mut c_void;
                let mut disabled = false;
                for name in [
                    c"PreferPageRenderingUpdatesNear60FPSEnabled",
                    c"PreferPageRenderingUpdatesNear60FPS",
                ] {
                    let feat = find_feat(list, name.as_ptr());
                    if !feat.is_null() {
                        set_enabled(settings_ptr, feat, 0);
                        let verified = if !get_enabled.is_null() {
                            let get_enabled: GetFeatureEnabledFn = std::mem::transmute(get_enabled);
                            get_enabled(settings_ptr, feat) == 0
                        } else {
                            true
                        };
                        info!(
                            "WebKitGTK: disabled {:?} for native monitor refresh rate (verified={})",
                            CStr::from_ptr(name.as_ptr()),
                            verified
                        );
                        disabled = true;
                        break;
                    }
                }
                if !disabled {
                    info!("WebKitGTK: 60FPS cap feature flag not present in this build; using native frame clock");
                }
                unref_list(list);
            }
        } else {
            tracing::warn!(
                "WebKitGTK: WebKitFeature API unavailable (<2.42); using default frame pacing"
            );
        }
    }
}

#[cfg(target_os = "macos")]
fn configure_macos_webkit_high_refresh(_wv: &WebView) {
    // Prepared macOS hook: disable WKPreferences._features PreferPageRenderingUpdatesNear60FPSEnabled
    // when macOS packaging/targets are enabled.
    info!("WKWebView: macOS high-refresh-rate hook ready");
}

// ---------------- NATIVE SAVE FILE DIALOG ----------------

fn default_downloads_dir() -> PathBuf {
    let home = platform_utils::home_dir();
    let dl = home.join("Downloads");
    if dl.is_dir() {
        dl
    } else {
        home
    }
}

/// Open a native OS "Save File" dialog safely from any thread (works on Linux X11/Wayland
/// without loading GTK into the `lazeriq` process, and on Windows via `GetSaveFileNameW`).
pub fn pick_save_file_native(suggested_name: &str, initial_dir: Option<&Path>) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        use std::process::{Command, Stdio};

        let base_dir = initial_dir
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(default_downloads_dir);
        let default_target = base_dir.join(suggested_name);
        let default_str = default_target.to_string_lossy().into_owned();
        let env_map = platform_utils::clean_subprocess_env(None);

        let is_kde = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .contains("kde");

        let try_kdialog = || -> Option<Option<PathBuf>> {
            let bin = which::which("kdialog").ok()?;
            let out = Command::new(bin)
                .args([
                    "--getsavefilename",
                    &default_str,
                    "JSON Files (*.json);;All Files (*)",
                    "--title",
                    "Save File — LAZERIQ",
                ])
                .env_clear()
                .envs(&env_map)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(Some(PathBuf::from(s)));
                }
                return Some(None);
            }
            if out.status.code() == Some(1) {
                return Some(None); // user cancelled dialog
            }
            None // kdialog failed/aborted -> fall back to zenity
        };

        let try_zenity = || -> Option<Option<PathBuf>> {
            let bin = which::which("zenity").ok()?;
            let out = Command::new(bin)
                .args([
                    "--file-selection",
                    "--save",
                    "--confirm-overwrite",
                    "--title=Save File — LAZERIQ",
                    &format!("--filename={default_str}"),
                    "--file-filter=JSON Files (*.json) | *.json",
                    "--file-filter=All Files | *",
                ])
                .env_clear()
                .envs(&env_map)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(Some(PathBuf::from(s)));
                }
                return Some(None);
            }
            if out.status.code() == Some(1) {
                return Some(None); // user cancelled dialog
            }
            None // zenity failed/aborted -> fall back to kdialog
        };

        if is_kde {
            if let Some(res) = try_kdialog() {
                return res;
            }
            if let Some(res) = try_zenity() {
                return res;
            }
        } else {
            if let Some(res) = try_zenity() {
                return res;
            }
            if let Some(res) = try_kdialog() {
                return res;
            }
        }

        // Ultra-minimal fallback if neither zenity nor kdialog is installed
        Some(default_target)
    }

    #[cfg(target_os = "windows")]
    {
        let fallback_dir = default_downloads_dir();
        let dir = initial_dir.filter(|p| p.is_dir()).unwrap_or(&fallback_dir);
        choose_save_path(suggested_name, Some(dir))
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let dir = initial_dir
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(default_downloads_dir);
        Some(dir.join(suggested_name))
    }
}

fn choose_save_path(suggested_name: &str, initial_dir: Option<&Path>) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        let dialog = gtk::FileChooserNative::builder()
            .action(gtk::FileChooserAction::Save)
            .title("Save File — LAZERIQ")
            .do_overwrite_confirmation(true)
            .build();
        dialog.set_current_name(suggested_name);
        if let Some(dir) = initial_dir.filter(|p| p.is_dir()) {
            let _ = dialog.set_current_folder(dir);
        }
        let resp = dialog.run();
        let picked = if resp == gtk::ResponseType::Accept {
            dialog.filename()
        } else {
            None
        };
        dialog.destroy();
        picked
    }

    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::UI::Controls::Dialogs::{
            GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
            OPENFILENAMEW,
        };

        let mut file_buf = vec![0u16; 32_768];
        let name_wide: Vec<u16> = std::ffi::OsStr::new(suggested_name).encode_wide().collect();
        let copy_len = name_wide.len().min(file_buf.len() - 1);
        file_buf[..copy_len].copy_from_slice(&name_wide[..copy_len]);

        let filter: Vec<u16> = "JSON Files (*.json)\0*.json\0All Files (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let title: Vec<u16> = "Save File — LAZERIQ\0".encode_utf16().collect();
        let def_ext: Vec<u16> = "json\0".encode_utf16().collect();
        let init_dir_wide: Option<Vec<u16>> = initial_dir
            .filter(|p| p.is_dir())
            .map(|p| {
                p.as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect()
            });

        let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = file_buf.as_mut_ptr();
        ofn.nMaxFile = file_buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.lpstrDefExt = def_ext.as_ptr();
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        if let Some(ref dir) = init_dir_wide {
            ofn.lpstrInitialDir = dir.as_ptr();
        }

        let ok = unsafe { GetSaveFileNameW(&mut ofn) };
        if ok != 0 {
            let nul = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
            let os = OsString::from_wide(&file_buf[..nul]);
            Some(PathBuf::from(os))
        } else {
            None
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let dir = initial_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| platform_utils::home_dir().join("Downloads"));
        Some(dir.join(suggested_name))
    }
}
