use std::env;
use std::fs;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use crate::platform_utils::{open_url_in_browser, terminate_pid, IS_WINDOWS};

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

pub async fn handle_existing_instance(
    host: &str,
    port: u16,
    url: &str,
    headless: bool,
    app_version: &str,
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

    let same_ver = !run_ver.is_empty() && run_ver == this_ver;
    let same_bin =
        (this_ident.is_empty() && run_ident.is_empty()) || (!this_ident.is_empty() && run_ident == this_ident);

    if same_ver && same_bin {
        if !headless {
            open_url_in_browser(url);
        }
        println!("LAZERIQ ({this_ver}) is already running at {url}");
        return ExistingInstanceAction::AlreadyRunning;
    }

    let shown_run = if run_ver.is_empty() { "legacy" } else { run_ver };
    println!("Updating running LAZERIQ instance ({shown_run} -> {this_ver})...");
    let _ = request_graceful_shutdown(url, run_pid, host, port).await;
    ExistingInstanceAction::StartNew
}

/// Request server restart via localhost HTTP API (used by system tray Restart action).
pub async fn request_self_restart(url: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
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
