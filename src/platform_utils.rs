use std::collections::HashMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const IS_WINDOWS: bool = cfg!(target_os = "windows");

pub const NON_LAZER_LINUX_TOKENS: &[&str] = &[
    "osu-coach",
    "lazeriq",
    "realmbridge",
    "wine",
    "winello",
    "stable",
    "osu!.exe",
    "start.exe",
    "osu-handler",
    "proton",
    "lutris",
    "bottles",
];

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

pub fn home_dir() -> PathBuf {
    if let Some(h) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(h);
    }
    if let Some(up) = env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        return PathBuf::from(up);
    }
    if let (Some(drive), Some(path)) = (env::var_os("HOMEDRIVE"), env::var_os("HOMEPATH")) {
        let mut p = PathBuf::from(drive);
        p.push(path);
        return p;
    }
    PathBuf::from(".")
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        return home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    PathBuf::from(raw)
}

pub fn expand_tilde_str(raw: &str) -> String {
    if raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\") {
        return expand_tilde(raw).to_string_lossy().into_owned();
    }
    raw.to_string()
}

pub fn configure_hidden_command(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

pub fn configure_detached_command(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Start a brand-new session (setsid) so closing the launching terminal never sends SIGHUP.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                // Close all inherited file descriptors >= 3 (such as AppImage FUSE keepalive pipes)
                // so the parent AppImage runtime can unmount and exit cleanly after detaching.
                #[cfg(target_os = "linux")]
                {
                    let res = libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0u32);
                    if res != 0 {
                        let max_fd = libc::sysconf(libc::_SC_OPEN_MAX);
                        let limit = if max_fd > 0 && max_fd < 4096 {
                            max_fd as i32
                        } else {
                            1024
                        };
                        for fd in 3..limit {
                            libc::close(fd);
                        }
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let max_fd = libc::sysconf(libc::_SC_OPEN_MAX);
                    let limit = if max_fd > 0 && max_fd < 4096 {
                        max_fd as i32
                    } else {
                        1024
                    };
                    for fd in 3..limit {
                        libc::close(fd);
                    }
                }
                Ok(())
            });
        }
    }
}

/// Pure helper for stripping AppImage / bundled runtime variables from an environment map.
pub fn clean_env_map(
    mut env_map: HashMap<String, String>,
    is_windows: bool,
    extra_env: Option<&HashMap<String, String>>,
) -> HashMap<String, String> {
    let appdir = env_map.get("APPDIR").cloned().unwrap_or_default();
    for key in [
        "APPIMAGE",
        "APPDIR",
        "ARGV0",
        "OWD",
        "PYTHONHOME",
        "PYTHONPATH",
        "PYTHONDONTWRITEBYTECODE",
    ] {
        env_map.remove(key);
    }
    if !is_windows && !appdir.is_empty() {
        for list_var in ["LD_LIBRARY_PATH", "PATH", "XDG_DATA_DIRS", "QT_PLUGIN_PATH", "GSETTINGS_SCHEMA_DIR", "GI_TYPELIB_PATH"] {
            if let Some(val) = env_map.get(list_var).cloned() {
                let kept: Vec<&str> = val
                    .split(':')
                    .filter(|p| !p.is_empty() && !p.starts_with(&appdir))
                    .collect();
                if kept.is_empty() {
                    env_map.remove(list_var);
                } else {
                    env_map.insert(list_var.to_string(), kept.join(":"));
                }
            }
        }
        for single_var in ["DOTNET_ROOT", "DOTNET_BUNDLE_EXTRACT_BASE_DIR", "GTK_PATH"] {
            if env_map
                .get(single_var)
                .is_some_and(|v| v.starts_with(&appdir))
            {
                env_map.remove(single_var);
            }
        }
    }
    if let Some(extra) = extra_env {
        for (k, v) in extra {
            env_map.insert(k.clone(), v.clone());
        }
    }
    env_map
}

/// Strip bundled AppImage/runtime variables before launching external binaries.
pub fn clean_subprocess_env(extra_env: Option<&HashMap<String, String>>) -> HashMap<String, String> {
    let current: HashMap<String, String> = env::vars().collect();
    clean_env_map(current, IS_WINDOWS, extra_env)
}

/// Copy a file even if another process (e.g. osu!lazer on Windows) holds it open with shared read/write/delete access.
pub fn copy_file_share_read(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(not(windows))]
    {
        fs::copy(src, dst)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_ALL: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004;
        match fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_ALL)
            .open(src)
        {
            Ok(mut reader) => {
                let mut writer = fs::File::create(dst)?;
                io::copy(&mut reader, &mut writer)?;
                Ok(())
            }
            Err(_) => {
                fs::copy(src, dst)?;
                Ok(())
            }
        }
    }
}

/// Safely detect whether osu!lazer is currently running (Linux `/proc` or Windows PowerShell / `tasklist`).
pub fn is_osu_lazer_running() -> bool {
    if IS_WINDOWS {
        if let Some(ps) = which::which("powershell")
            .ok()
            .or_else(|| which::which("pwsh").ok())
        {
            let mut cmd = Command::new(ps);
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-Process -Name 'osu!' -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Path) -join \"`n\"",
            ]);
            configure_hidden_command(&mut cmd);
            if let Ok(out) = cmd.output() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let paths: Vec<String> = stdout
                    .lines()
                    .map(|ln| ln.trim().to_lowercase())
                    .filter(|ln| !ln.is_empty())
                    .collect();
                if !paths.is_empty() {
                    return paths.iter().any(|p| p.contains("lazer"));
                }
            }
        }

        let mut cmd = Command::new("tasklist");
        cmd.args(["/FI", "IMAGENAME eq osu!.exe", "/FO", "CSV", "/NH"]);
        configure_hidden_command(&mut cmd);
        if let Ok(out) = cmd.output() {
            let stdout = String::from_utf8_lossy(&out.stdout).to_lowercase();
            return stdout.contains("osu!.exe");
        }
        return false;
    }

    let proc_root = Path::new("/proc");
    let Ok(entries) = fs::read_dir(proc_root) else {
        return false;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        if !name_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(raw) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        let cmd_text: String = raw
            .into_iter()
            .map(|b| if b == 0 { b' ' } else { b })
            .collect::<Vec<u8>>()
            .as_slice()
            .iter()
            .map(|&b| b as char)
            .collect::<String>()
            .to_lowercase();

        if NON_LAZER_LINUX_TOKENS.iter().any(|bad| cmd_text.contains(bad)) {
            continue;
        }
        if cmd_text.contains("osu.appimage")
            || cmd_text.contains("osu-lazer")
            || cmd_text.contains("/osu!")
            || cmd_text.trim_start().starts_with("osu!")
        {
            return true;
        }
    }
    false
}

/// Open URL or local URI/file in the user's default browser / OS Shell handler cleanly.
pub fn open_url_in_browser(url: &str) {
    if IS_WINDOWS {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_hidden_command(&mut cmd);
        let _ = cmd.spawn();
        return;
    }

    if let Ok(xdg) = which::which("xdg-open") {
        let mut cmd = Command::new(xdg);
        cmd.arg(url)
            .env_clear()
            .envs(clean_subprocess_env(None))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_detached_command(&mut cmd);
        if let Ok(mut child) = cmd.spawn() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// Open a URI or file with the native Windows Shell (`ShellExecuteW`) or cross-platform fallback.
pub fn shell_open_target(target: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let op: Vec<u16> = std::ffi::OsStr::new("open")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let file: Vec<u16> = std::ffi::OsStr::new(target)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `op` and `file` are valid NUL-terminated UTF-16 buffers outliving the call.
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if rc as isize <= 32 {
            return Err(io::Error::other(format!("ShellExecuteW failed with code {}", rc as isize)));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        open_url_in_browser(target);
        Ok(())
    }
}

/// Terminate a local process cleanly across Linux and Windows.
pub fn terminate_pid(pid: u32, force: bool) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T"]);
        if force {
            cmd.arg("/F");
        }
        configure_hidden_command(&mut cmd);
        cmd.output().map(|o| o.status.success()).unwrap_or(false)
    }
    #[cfg(unix)]
    {
        let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
        // SAFETY: Sending SIGTERM/SIGKILL to a non-zero PID via POSIX kill(2).
        let rc = unsafe { libc::kill(pid as i32, sig) };
        if rc == 0 {
            return true;
        }
        io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

/// Best-effort raise/focus an already-running `osu!lazer` window to the foreground.
pub fn focus_osu_window() {
    #[cfg(target_os = "windows")]
    {
        let script = r#"
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class OsuFocus {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr hWnd, int nCmdShow);
}
"@
$p = Get-Process | Where-Object { $_.ProcessName -match '^osu!?$' -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if ($p) {
    [OsuFocus]::ShowWindowAsync($p.MainWindowHandle, 9) | Out-Null
    [OsuFocus]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
}
"#;
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        configure_hidden_command(&mut cmd);
        let _ = cmd.status();
    }

    #[cfg(target_os = "linux")]
    {
        // 1. Native pure-Rust X11 EWMH _NET_ACTIVE_WINDOW (works on XFCE, GNOME X11, KDE X11,
        // Cinnamon, MATE, i3, XWayland without requiring wmctrl or xdotool installed).
        if focus_osu_window_x11() {
            return;
        }

        let env_map = clean_subprocess_env(None);
        let try_cmd = |bin: &str, args: &[&str]| -> bool {
            Command::new(bin)
                .args(args)
                .env_clear()
                .envs(&env_map)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        };

        if env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
            && (try_cmd("hyprctl", &["dispatch", "focuswindow", "class:^(?i)osu!?$"])
                || try_cmd("hyprctl", &["dispatch", "focuswindow", "title:^osu!$"]))
        {
            return;
        }
        if env::var_os("SWAYSOCK").is_some()
            && (try_cmd("swaymsg", &["[app_id=\"osu!\"] focus"])
                || try_cmd("swaymsg", &["[title=\"^osu!$\"] focus"]))
        {
            return;
        }
        if try_cmd("kdotool", &["search", "--name", "osu!", "windowactivate"]) {
            return;
        }
        if try_cmd("wmctrl", &["-a", "osu!"]) {
            return;
        }
        let _ = try_cmd("xdotool", &["search", "--name", "^osu!$", "windowactivate"]);
    }
}

#[cfg(target_os = "linux")]
fn focus_osu_window_x11() -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, EventMask, StackMode,
        CLIENT_MESSAGE_EVENT,
    };

    let Ok((conn, screen_num)) = x11rb::connect(None) else {
        return false;
    };
    let root = conn.setup().roots[screen_num].root;

    let Some(atom_client_list) = conn
        .intern_atom(false, b"_NET_CLIENT_LIST")
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return false;
    };
    let Some(atom_active_win) = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return false;
    };
    let Some(atom_wm_name) = conn
        .intern_atom(false, b"_NET_WM_NAME")
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return false;
    };
    let Some(atom_utf8) = conn
        .intern_atom(false, b"UTF8_STRING")
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return false;
    };

    let Some(prop) = conn
        .get_property(false, root, atom_client_list.atom, AtomEnum::WINDOW, 0, 1024)
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return false;
    };

    let Some(windows) = prop.value32() else {
        return false;
    };

    let mut target_win: Option<u32> = None;
    for win in windows {
        let mut matched = false;

        // Check _NET_WM_NAME (UTF-8)
        if let Some(r) = conn
            .get_property(false, win, atom_wm_name.atom, atom_utf8.atom, 0, 256)
            .ok()
            .and_then(|c| c.reply().ok())
        {
            if let Ok(title) = std::str::from_utf8(&r.value) {
                let low = title.trim().to_lowercase();
                if low == "osu!" || low.starts_with("osu! ") || low.starts_with("osu!lazer") {
                    matched = true;
                }
            }
        }

        // Fallback: check legacy WM_NAME and WM_CLASS
        if !matched {
            if let Some(r) = conn
                .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
                .ok()
                .and_then(|c| c.reply().ok())
            {
                let low = String::from_utf8_lossy(&r.value).to_lowercase();
                if low.split('\0').any(|s| s == "osu!" || s == "osu-lazer" || s == "osu") {
                    matched = true;
                }
            }
        }

        if matched {
            target_win = Some(win);
            break;
        }
    }

    let Some(win) = target_win else {
        return false;
    };

    // source_indication = 2 (pager / explicit user action) bypasses xfwm4/KWin focus-stealing prevention
    let ev = ClientMessageEvent {
        response_type: CLIENT_MESSAGE_EVENT,
        format: 32,
        sequence: 0,
        window: win,
        type_: atom_active_win.atom,
        data: [2u32, x11rb::CURRENT_TIME, 0, 0, 0].into(),
    };
    let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    let _ = conn.send_event(false, root, mask, ev);
    let _ = conn.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
    conn.flush().is_ok()
}

/// Best-effort raise/focus an existing LAZERIQ desktop window on Linux (Wayland / X11 EWMH).
#[cfg(target_os = "linux")]
pub fn focus_lazeriq_window() -> bool {
    let is_wayland = env::var_os("WAYLAND_DISPLAY")
        .filter(|v| !v.is_empty())
        .is_some();

    let env_map = clean_subprocess_env(None);
    let try_cmd = |bin: &str, args: &[&str]| -> bool {
        Command::new(bin)
            .args(args)
            .env_clear()
            .envs(&env_map)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };

    if is_wayland {
        if env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
            && try_cmd("hyprctl", &["dispatch", "focuswindow", "class:^(?i)lazeriq$"])
        {
            return true;
        }
        if env::var_os("SWAYSOCK").is_some()
            && try_cmd("swaymsg", &["[app_id=\"lazeriq\"] focus"])
        {
            return true;
        }
        if try_cmd("kdotool", &["search", "--class", "lazeriq", "windowactivate"]) {
            return true;
        }
    }

    if focus_lazeriq_window_x11() {
        return true;
    }

    if !is_wayland {
        if env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
            && try_cmd("hyprctl", &["dispatch", "focuswindow", "class:^(?i)lazeriq$"])
        {
            return true;
        }
        if env::var_os("SWAYSOCK").is_some()
            && try_cmd("swaymsg", &["[app_id=\"lazeriq\"] focus"])
        {
            return true;
        }
        if try_cmd("kdotool", &["search", "--class", "lazeriq", "windowactivate"]) {
            return true;
        }
    }
    if try_cmd("wmctrl", &["-x", "-a", "lazeriq"]) {
        return true;
    }
    try_cmd("xdotool", &["search", "--classname", "lazeriq", "windowactivate"])
}

#[cfg(target_os = "linux")]
fn find_lazeriq_x11_window(
    conn: &impl x11rb::connection::Connection,
    root: u32,
) -> Option<u32> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

    let atom_client_list = conn
        .intern_atom(false, b"_NET_CLIENT_LIST")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let prop = conn
        .get_property(false, root, atom_client_list, AtomEnum::WINDOW, 0, 1024)
        .ok()?
        .reply()
        .ok()?;
    let windows = prop.value32()?;

    for win in windows {
        if let Some(r) = conn
            .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
            .ok()
            .and_then(|c| c.reply().ok())
        {
            let low = String::from_utf8_lossy(&r.value).to_lowercase();
            if low.split('\0').any(|s| s == "lazeriq") {
                return Some(win);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn focus_lazeriq_window_x11() -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        ClientMessageEvent, ConfigureWindowAux, ConnectionExt, EventMask, StackMode,
        CLIENT_MESSAGE_EVENT,
    };

    let Ok((conn, screen_num)) = x11rb::connect(None) else {
        return false;
    };
    let root = conn.setup().roots[screen_num].root;
    let Some(win) = find_lazeriq_x11_window(&conn, root) else {
        return false;
    };
    let Some(atom_active_win) = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return false;
    };
    let ev = ClientMessageEvent {
        response_type: CLIENT_MESSAGE_EVENT,
        format: 32,
        sequence: 0,
        window: win,
        type_: atom_active_win.atom,
        data: [2u32, x11rb::CURRENT_TIME, 0, 0, 0].into(),
    };
    let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    let _ = conn.send_event(false, root, mask, ev);
    let _ = conn.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
    conn.flush().is_ok()
}

/// Apply `_NET_WM_ICON` (32x32 + 64x64 ARGB) directly onto the LAZERIQ X11 window so the
/// taskbar and titlebar always display the crisp LAZERIQ icon (even without a .desktop file).
#[cfg(target_os = "linux")]
pub fn set_lazeriq_x11_window_icon(icons_rgba: &[(u32, u32, Vec<u8>)]) -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    let Ok((conn, screen_num)) = x11rb::connect(None) else {
        return false;
    };
    let root = conn.setup().roots[screen_num].root;
    let Some(win) = find_lazeriq_x11_window(&conn, root) else {
        return false;
    };
    let Some(atom_wm_icon) = conn
        .intern_atom(false, b"_NET_WM_ICON")
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return false;
    };

    let mut data: Vec<u32> = Vec::new();
    for (w, h, rgba) in icons_rgba {
        data.push(*w);
        data.push(*h);
        for px in rgba.chunks_exact(4) {
            let argb = ((px[3] as u32) << 24)
                | ((px[0] as u32) << 16)
                | ((px[1] as u32) << 8)
                | (px[2] as u32);
            data.push(argb);
        }
    }
    if data.is_empty() {
        return false;
    }

    let ok = conn
        .change_property32(
            PropMode::REPLACE,
            win,
            atom_wm_icon.atom,
            AtomEnum::CARDINAL,
            &data,
        )
        .is_ok();
    ok && conn.flush().is_ok()
}
