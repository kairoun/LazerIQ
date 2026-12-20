use std::env;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use image::imageops::FilterType;
use image::{ImageFormat, Rgba, RgbaImage};
use tokio::sync::Notify;

use crate::assets;
use crate::i18n;
use crate::platform_utils::IS_WINDOWS;

#[derive(Debug, Clone)]
pub struct TrayLabels {
    pub header: String,
    pub open: String,
    pub restart: String,
    pub quit: String,
    pub tooltip_title: String,
    pub tooltip_body: String,
}

impl TrayLabels {
    pub fn build(locales_dir: &Path, lang: &str, version: &str, url: &str) -> Self {
        let bundle = i18n::get_bundle_in(locales_dir, Some(lang));
        let en = i18n::get_bundle_in(locales_dir, Some("en"));
        let get = |k: &str, fallback: &str| -> String {
            bundle
                .get(k)
                .or_else(|| en.get(k))
                .cloned()
                .unwrap_or_else(|| fallback.to_string())
        };
        Self {
            header: format!("LAZERIQ ({version})"),
            open: get("tray.open", "Open LAZERIQ"),
            restart: get("tray.restart", "Restart"),
            quit: get("tray.quit", "Quit"),
            tooltip_title: "LAZERIQ".to_string(),
            tooltip_body: format!("osu!lazer Coach ({version}) — {url}"),
        }
    }
}

pub struct TrayCallbacks {
    pub on_open: Arc<dyn Fn() + Send + Sync>,
    pub on_restart: Arc<dyn Fn() + Send + Sync>,
    pub on_quit: Arc<dyn Fn() + Send + Sync>,
}

/// Quick pre-check whether a desktop session is available for a system tray icon.
pub fn can_run_tray() -> bool {
    if env::var("LAZERIQ_NO_TRAY").as_deref() == Ok("1") || env::var_os("PYTEST_CURRENT_TEST").is_some()
    {
        return false;
    }
    if IS_WINDOWS {
        return true;
    }
    if env::var_os("DISPLAY").is_some()
        || env::var_os("WAYLAND_DISPLAY").is_some()
        || env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
    {
        return true;
    }
    #[cfg(unix)]
    {
        // SAFETY: POSIX getuid(2) is always safe and infallible.
        let uid = unsafe { libc::getuid() };
        if Path::new(&format!("/run/user/{uid}/bus")).exists() {
            return true;
        }
    }
    false
}

/// Load LAZERIQ tray icon (embedded/disk PNG) resized to `size`, with a crisp programmatic fallback.
pub fn load_tray_rgba(frontend_dir: &Path, project_root: &Path, size: u32) -> (u32, u32, Vec<u8>) {
    let mut raw_bytes: Option<Vec<u8>> = assets::read_frontend_file(frontend_dir, "logo.png")
        .map(|(b, _)| b);

    if raw_bytes.is_none() {
        let pkg_png = project_root.join("packaging").join("lazeriq.png");
        if pkg_png.is_file() {
            raw_bytes = fs::read(pkg_png).ok();
        }
    }

    if let Some(bytes) = raw_bytes {
        if let Ok(img) = image::load_from_memory_with_format(&bytes, ImageFormat::Png)
            .or_else(|_| image::load_from_memory(&bytes))
        {
            let resized = img.resize(size, size, FilterType::Lanczos3).to_rgba8();
            let (w, h) = resized.dimensions();
            return (w, h, resized.into_raw());
        }
    }

    // Crisp programmatic fallback emblem (LAZERIQ pink/violet rings)
    let mut img = RgbaImage::from_pixel(size, size, Rgba([24, 20, 32, 255]));
    let cx = (size as f32 - 1.0) / 2.0;
    let cy = (size as f32 - 1.0) / 2.0;
    let outer_r = (size as f32) * 0.40;
    let inner_r = (size as f32) * 0.17;
    let outer_w = ((size as f32) / 12.0).max(2.0);
    let inner_w = ((size as f32) / 16.0).max(1.5);

    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            if (d - outer_r).abs() <= outer_w * 0.5 {
                img.put_pixel(x, y, Rgba([255, 102, 171, 255]));
            } else if (d - inner_r).abs() <= inner_w * 0.5 {
                img.put_pixel(x, y, Rgba([140, 110, 255, 255]));
            }
        }
    }
    (size, size, img.into_raw())
}

/// Convert RGBA8 pixel buffer into Freedesktop/KDE SNI IconPixmap ARGB32 big-endian bytes.
pub fn rgba_to_argb32_be(rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; rgba.len()];
    for (src, dst) in rgba.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        dst[0] = src[3]; // A
        dst[1] = src[0]; // R
        dst[2] = src[1]; // G
        dst[3] = src[2]; // B
    }
    out
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use super::*;
    use ksni::menu::{MenuItem, StandardItem};
    use ksni::{Category, Icon, ToolTip, Tray, TrayMethods};
    use tracing::info;

    pub(super) struct LazerSniTray {
        labels: TrayLabels,
        icons: Vec<Icon>,
        callbacks: Arc<TrayCallbacks>,
        shutdown: Arc<Notify>,
    }

    impl Tray for LazerSniTray {
        fn id(&self) -> String {
            "lazeriq".to_string()
        }

        fn category(&self) -> Category {
            Category::ApplicationStatus
        }

        fn title(&self) -> String {
            self.labels.tooltip_title.clone()
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            self.icons.clone()
        }

        fn tool_tip(&self) -> ToolTip {
            ToolTip {
                icon_name: String::new(),
                icon_pixmap: Vec::new(),
                title: self.labels.tooltip_title.clone(),
                description: self.labels.tooltip_body.clone(),
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            (self.callbacks.on_open)();
        }

        fn secondary_activate(&mut self, _x: i32, _y: i32) {
            (self.callbacks.on_open)();
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            vec![
                StandardItem {
                    label: self.labels.header.clone(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: self.labels.open.clone(),
                    activate: Box::new(|this: &mut Self| {
                        (this.callbacks.on_open)();
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: self.labels.restart.clone(),
                    activate: Box::new(|this: &mut Self| {
                        (this.callbacks.on_restart)();
                        this.shutdown.notify_waiters();
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: self.labels.quit.clone(),
                    activate: Box::new(|this: &mut Self| {
                        (this.callbacks.on_quit)();
                        this.shutdown.notify_waiters();
                    }),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    pub async fn spawn_tray_task(
        frontend_dir: &Path,
        project_root: &Path,
        labels: TrayLabels,
        callbacks: Arc<TrayCallbacks>,
        shutdown: Arc<Notify>,
    ) -> Option<ksni::Handle<LazerSniTray>> {
        let (w32, h32, rgba32) = load_tray_rgba(frontend_dir, project_root, 32);
        let (w64, h64, rgba64) = load_tray_rgba(frontend_dir, project_root, 64);
        let icons = vec![
            Icon {
                width: w32 as i32,
                height: h32 as i32,
                data: rgba_to_argb32_be(&rgba32),
            },
            Icon {
                width: w64 as i32,
                height: h64 as i32,
                data: rgba_to_argb32_be(&rgba64),
            },
        ];

        let tray = LazerSniTray {
            labels,
            icons,
            callbacks,
            shutdown,
        };

        match tray.spawn().await {
            Ok(handle) => {
                info!("System tray icon registered via Linux StatusNotifierItem (D-Bus)");
                Some(handle)
            }
            Err(err) => {
                info!("Linux SNI tray unavailable ({err}); continuing in background.");
                None
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use super::*;
    use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use tracing::info;
    use tray_icon::menu::MenuId;
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_QUIT,
    };

    pub fn spawn_windows_tray_thread(
        frontend_dir: std::path::PathBuf,
        project_root: std::path::PathBuf,
        labels: TrayLabels,
        callbacks: Arc<TrayCallbacks>,
        stop_flag: Arc<AtomicBool>,
    ) {
        std::thread::Builder::new()
            .name("lazeriq-tray".to_string())
            .spawn(move || {
                let (w, h, rgba) = load_tray_rgba(&frontend_dir, &project_root, 64);
                let Ok(icon) = Icon::from_rgba(rgba, w, h) else {
                    info!("Windows tray icon decode failed; continuing headless.");
                    return;
                };

                let menu = Menu::new();
                let header = MenuItem::new(&labels.header, false, None);
                let sep1 = PredefinedMenuItem::separator();
                let open_item = MenuItem::new(&labels.open, true, None);
                let restart_item = MenuItem::new(&labels.restart, true, None);
                let sep2 = PredefinedMenuItem::separator();
                let quit_item = MenuItem::new(&labels.quit, true, None);

                let open_id: MenuId = open_item.id().clone();
                let restart_id: MenuId = restart_item.id().clone();
                let quit_id: MenuId = quit_item.id().clone();

                let _ = menu.append_items(&[
                    &header,
                    &sep1,
                    &open_item,
                    &restart_item,
                    &sep2,
                    &quit_item,
                ]);

                let tray = match TrayIconBuilder::new()
                    .with_menu(Box::new(menu))
                    .with_tooltip(&labels.tooltip_body)
                    .with_icon(icon)
                    .build()
                {
                    Ok(t) => t,
                    Err(err) => {
                        info!("Windows system tray unavailable ({err}); continuing headless.");
                        return;
                    }
                };
                info!("System tray icon created via Windows Shell_NotifyIcon");

                let menu_rx = MenuEvent::receiver();
                let tray_rx = TrayIconEvent::receiver();
                let mut msg: MSG = unsafe { std::mem::zeroed() };

                while !stop_flag.load(Ordering::SeqCst) {
                    unsafe {
                        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                            if msg.message == WM_QUIT {
                                stop_flag.store(true, Ordering::SeqCst);
                                break;
                            }
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    while let Ok(ev) = menu_rx.try_recv() {
                        if ev.id == open_id {
                            (callbacks.on_open)();
                        } else if ev.id == restart_id {
                            (callbacks.on_restart)();
                            stop_flag.store(true, Ordering::SeqCst);
                        } else if ev.id == quit_id {
                            (callbacks.on_quit)();
                            stop_flag.store(true, Ordering::SeqCst);
                        }
                    }

                    while let Ok(ev) = tray_rx.try_recv() {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = ev
                        {
                            (callbacks.on_open)();
                        } else if let TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        } = ev
                        {
                            (callbacks.on_open)();
                        }
                    }

                    std::thread::sleep(Duration::from_millis(40));
                }

                drop(tray);
            })
            .ok();
    }
}

/// Platform handle keeping the tray icon alive until shutdown.
pub struct TrayHandle {
    #[cfg(target_os = "linux")]
    _linux_handle: Option<Box<dyn std::any::Any + Send + Sync>>,
    #[cfg(target_os = "windows")]
    win_stop: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl TrayHandle {
    pub fn shutdown(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self._linux_handle = None;
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(flag) = self.win_stop.take() {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Start the cross-platform system tray icon if a desktop session is available.
pub async fn start_tray(
    frontend_dir: &Path,
    project_root: &Path,
    labels: TrayLabels,
    callbacks: Arc<TrayCallbacks>,
    shutdown: Arc<Notify>,
) -> Option<TrayHandle> {
    if !can_run_tray() {
        return None;
    }

    #[cfg(target_os = "linux")]
    {
        let h = linux_impl::spawn_tray_task(frontend_dir, project_root, labels, callbacks, shutdown)
            .await?;
        Some(TrayHandle {
            _linux_handle: Some(Box::new(h)),
        })
    }

    #[cfg(target_os = "windows")]
    {
        let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let notify_clone = Arc::clone(&shutdown);
        let cb_wrapped = Arc::new(TrayCallbacks {
            on_open: Arc::clone(&callbacks.on_open),
            on_restart: {
                let f = Arc::clone(&callbacks.on_restart);
                let n = Arc::clone(&notify_clone);
                Arc::new(move || {
                    f();
                    n.notify_waiters();
                })
            },
            on_quit: {
                let f = Arc::clone(&callbacks.on_quit);
                let n = Arc::clone(&notify_clone);
                Arc::new(move || {
                    f();
                    n.notify_waiters();
                })
            },
        });
        windows_impl::spawn_windows_tray_thread(
            frontend_dir.to_path_buf(),
            project_root.to_path_buf(),
            labels,
            cb_wrapped,
            stop_clone,
        );
        Some(TrayHandle {
            win_stop: Some(stop_flag),
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (frontend_dir, project_root, labels, callbacks, shutdown);
        None
    }
}
