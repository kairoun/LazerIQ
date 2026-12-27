use std::env;
use std::fs::{self, OpenOptions};
use std::io::IsTerminal;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::Value;

use crate::cli::Cli;
use crate::platform_utils::{
    clean_subprocess_env, configure_detached_command, open_url_in_browser, terminate_pid,
    IS_WINDOWS,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExistingInstanceAction {
    /// Port is free (or old version was shut down cleanly) -> proceed to bind & start server.
    StartNew,
    /// Same LAZERIQ version & binary is already running -> browser opened if not headless, exit 0.
    AlreadyRunning,
    /// Port is occupied by a non-LAZERIQ process -> exit 1.
    PortBusyByOther,
}

/// On packaged Windows installations (replacing legacy C# LazerIQLauncher.exe),
/// ensure writable LOCALAPPDATA paths and adjacent RealmBridge.exe are advertised via env.
pub fn bootstrap_packaged_windows_env() {
    if !IS_WINDOWS {
        return;
    }
    let Ok(exe_path) = env::current_exe() else {
        return;
    };
    let Some(exe_dir) = exe_path.parent() else {
        return;
    };
    let adjacent_bridge = exe_dir.join("realm_bridge").join("RealmBridge.exe");
    if adjacent_bridge.is_file() {
        // Running as a standalone packaged Windows installation
        if env::var_os("LAZERIQ_PACKAGED").is_none() {
            env::set_var("LAZERIQ_PACKAGED", "1");
        }
        if env::var_os("LAZERIQ_LAUNCHER_EXE").is_none() {
            env::set_var("LAZERIQ_LAUNCHER_EXE", &exe_path);
        }
        if env::var_os("LAZERIQ_REALM_BRIDGE").is_none() {
            env::set_var("LAZERIQ_REALM_BRIDGE", &adjacent_bridge);
        }
        if let Ok(local_app) = env::var("LOCALAPPDATA") {
            if !local_app.is_empty() {
                if env::var_os("LAZERIQ_DATA_DIR").is_none() {
                    let data_dir = PathBuf::from(&local_app).join("LAZERIQ").join("data");
                    let _ = fs::create_dir_all(&data_dir);
                    env::set_var("LAZERIQ_DATA_DIR", data_dir);
                }
                if env::var_os("LAZERIQ_BIN_DIR").is_none() {
                    let bin_dir = PathBuf::from(&local_app).join("LAZERIQ").join("bin");
                    env::set_var("LAZERIQ_BIN_DIR", bin_dir);
                }
            }
        }
    }
}

pub fn port_is_open(host: &str, port: u16) -> bool {
    let target = format!("{host}:{port}");
    let Ok(mut addrs) = target.to_socket_addrs() else {
        let fallback: SocketAddr = ([127, 0, 0, 1], port).into();
        return TcpStream::connect_timeout(&fallback, Duration::from_millis(250)).is_ok();
    };
    if let Some(addr) = addrs.next() {
        TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
    } else {
        false
    }
}

pub async fn probe_existing_instance(url: &str) -> Option<Value> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(1))
        .build()
        .ok()?;
    let resp = client.get(format!("{url}/api/health")).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let data: Value = resp.json().await.ok()?;
    if data.get("status").and_then(Value::as_str) == Some("ok") {
        Some(data)
    } else {
        None
    }
}

pub async fn request_graceful_shutdown(url: &str, old_pid: u32, host: &str, port: u16) -> bool {
    let shutdown_sent = if let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(1500))
        .build()
    {
        client
            .post(format!("{url}/api/system/shutdown"))
            .send()
            .await
            .is_ok()
    } else {
        false
    };

    if !shutdown_sent && old_pid > 0 {
        terminate_pid(old_pid, false);
    }

    for _ in 0..25 {
        if !port_is_open(host, port) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    if old_pid > 0 {
        terminate_pid(old_pid, true);
        for _ in 0..10 {
            if !port_is_open(host, port) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    !port_is_open(host, port)
}

pub fn current_exe_mtime() -> u64 {
    let target = env::var("APPIMAGE")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::current_exe().ok());
    target
        .and_then(|p| fs::metadata(p).ok())
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn current_identity(app_version: &str) -> (String, String) {
    let raw_app = env::var("APPIMAGE").unwrap_or_default();
    let raw_win = env::var("LAZERIQ_LAUNCHER_EXE").unwrap_or_default();
    let ident = if !raw_app.is_empty() {
        fs::canonicalize(&raw_app)
            .unwrap_or_else(|_| PathBuf::from(&raw_app))
            .to_string_lossy()
            .into_owned()
    } else if !raw_win.is_empty() {
        fs::canonicalize(&raw_win)
            .unwrap_or_else(|_| PathBuf::from(&raw_win))
            .to_string_lossy()
            .into_owned()
    } else {
        String::new()
    };
    (ident, app_version.to_string())
}

/// Ask an already-running LAZERIQ desktop instance to reveal and focus its native window.
/// Returns `true` when a desktop window handled the request (so no browser tab should be opened).
pub async fn request_focus_existing_window(url: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(1200))
        .build()
    else {
        return false;
    };
    let Ok(resp) = client
        .post(format!("{url}/api/system/focus"))
        .send()
        .await
    else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    resp.json::<Value>()
        .await
        .ok()
        .map(|v| {
            v.get("ok").and_then(Value::as_bool) == Some(true)
                && v.get("mode").and_then(Value::as_str) == Some("desktop")
        })
        .unwrap_or(false)
}

pub async fn handle_existing_instance(
    host: &str,
    port: u16,
    url: &str,
    headless: bool,
    app_version: &str,
) -> ExistingInstanceAction {
    handle_existing_instance_with_mode(host, port, url, headless, app_version, false).await
}

pub async fn handle_existing_instance_with_mode(
    host: &str,
    port: u16,
    url: &str,
    headless: bool,
    app_version: &str,
    force_browser: bool,
) -> ExistingInstanceAction {
    if !port_is_open(host, port) {
        return ExistingInstanceAction::StartNew;
    }

    let Some(info) = probe_existing_instance(url).await else {
        eprintln!("Port {port} is already in use by another application.");
        return ExistingInstanceAction::PortBusyByOther;
    };

    let (this_ident, this_ver) = current_identity(app_version);
    let run_ident = info
        .get("appimage")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            info.get("launcher_exe")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("");
    let run_ver = info
        .get("app_version")
        .and_then(Value::as_str)
        .unwrap_or("");
    let run_pid = info.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
    let run_mtime = info.get("exe_mtime").and_then(Value::as_u64).unwrap_or(0);
    let this_mtime = current_exe_mtime();

    let same_ver = !run_ver.is_empty() && run_ver == this_ver;
    let same_bin =
        (this_ident.is_empty() && run_ident.is_empty()) || (!this_ident.is_empty() && run_ident == this_ident);
    let same_build = this_mtime == 0 || run_mtime == this_mtime;

    if same_ver && same_bin && same_build {
        if !headless {
            if force_browser || !request_focus_existing_window(url).await {
                open_url_in_browser(url);
            }
        }
        println!("LAZERIQ ({this_ver}) is already running at {url}");
        return ExistingInstanceAction::AlreadyRunning;
    }

    let shown_run = if run_ver.is_empty() { "legacy" } else { run_ver };
    println!("Updating running LAZERIQ instance ({shown_run} -> {this_ver})...");
    let _ = request_graceful_shutdown(url, run_pid, host, port).await;
    ExistingInstanceAction::StartNew
}

/// Open `<data_dir>/lazeriq.log` for append (truncating if it exceeds 5 MB).
pub fn open_log_file(data_dir: &Path) -> Option<fs::File> {
    let _ = fs::create_dir_all(data_dir);
    let log_path = data_dir.join("lazeriq.log");
    let too_big = fs::metadata(&log_path)
        .map(|m| m.len() > 5 * 1024 * 1024)
        .unwrap_or(false);
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(too_big)
        .append(!too_big)
        .open(&log_path)
        .ok()
}

/// On Unix, auto-detach into a background session when started interactively from a terminal
/// (so closing the terminal never kills LAZERIQ or its tray icon).
pub fn should_detach_to_background(cli: &Cli) -> bool {
    #[cfg(unix)]
    {
        if cli.command.is_some() || cli.foreground || env::var_os("LAZERIQ_DETACHED").is_some() {
            return false;
        }
        std::io::stdin().is_terminal() || std::io::stdout().is_terminal()
    }
    #[cfg(not(unix))]
    {
        let _ = cli;
        false
    }
}

/// Re-launch the current LAZERIQ binary (or AppImage) in a detached session with logs routed to `lazeriq.log`.
pub fn spawn_detached_self(data_dir: &Path) -> Result<(), String> {
    let appimage_path = env::var("APPIMAGE")
        .ok()
        .filter(|p| !p.is_empty() && Path::new(p).is_file());

    let mut cmd = if let Some(ref app) = appimage_path {
        let mut c = Command::new(app);
        c.env_clear()
            .envs(clean_subprocess_env(None))
            .env("LAZERIQ_DETACHED", "1");
        c
    } else {
        let exe = env::current_exe().map_err(|e| format!("Failed to resolve executable: {e}"))?;
        let mut c = Command::new(exe);
        c.env("LAZERIQ_DETACHED", "1");
        c
    };

    cmd.arg("--foreground");
    for arg in env::args_os().skip(1) {
        if arg != "--foreground" && arg != "-f" {
            cmd.arg(arg);
        }
    }

    cmd.stdin(Stdio::null());
    if let Some(log_out) = open_log_file(data_dir) {
        if let Ok(log_err) = log_out.try_clone() {
            cmd.stdout(Stdio::from(log_out)).stderr(Stdio::from(log_err));
        } else {
            cmd.stdout(Stdio::from(log_out)).stderr(Stdio::null());
        }
    } else {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    }

    configure_detached_command(&mut cmd);
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to spawn detached LAZERIQ process: {e}"))
}

/// Request server restart via localhost HTTP API (used by system tray Restart action).
pub async fn request_self_restart(url: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
    else {
        return false;
    };
    let Ok(resp) = client
        .post(format!("{url}/api/system/restart"))
        .send()
        .await
    else {
        return false;
    };
    resp.json::<Value>()
        .await
        .ok()
        .and_then(|v| v.get("ok").and_then(Value::as_bool))
        .unwrap_or(false)
}
