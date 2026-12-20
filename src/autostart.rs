use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config;
use crate::platform_utils::{clean_subprocess_env, configure_hidden_command, home_dir, IS_WINDOWS};
use crate::settings;

pub const SYSTEMD_SERVICE_NAME: &str = "osu-coach.service";
pub const XDG_AUTOSTART_NAME: &str = "lazeriq.desktop";
pub const WIN_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
pub const WIN_RUN_VALUE: &str = "LAZERIQ";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutostartStatus {
    pub available: bool,
    pub backend: String,
    pub installed: bool,
    pub enabled: bool,
    pub active: bool,
    pub service_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AutostartManager {
    pub is_windows: bool,
    pub xdg_autostart_dir: PathBuf,
    pub systemd_user_dir: PathBuf,
    pub data_dir: PathBuf,
    pub project_root: PathBuf,
    /// When false in isolated unit tests, skips invoking real `systemctl --user`.
    pub run_systemctl: bool,
}

impl Default for AutostartManager {
    fn default() -> Self {
        let home = home_dir();
        let xdg_cfg = env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        Self {
            is_windows: IS_WINDOWS,
            xdg_autostart_dir: xdg_cfg.join("autostart"),
            systemd_user_dir: xdg_cfg.join("systemd").join("user"),
            data_dir: settings::resolve_data_dir(),
            project_root: config::project_root(),
            run_systemctl: true,
        }
    }
}

impl AutostartManager {
    pub fn is_xdg_desktop_enabled(path: &Path) -> bool {
        if !path.is_file() {
            return false;
        }
        let Ok(txt) = fs::read_to_string(path) else {
            return false;
        };
        let mut has_exec = false;
        for raw in txt.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let kl = k.trim().to_lowercase();
            let vl = v.trim().to_lowercase();
            if kl == "hidden" && vl == "true" {
                return false;
            }
            if kl == "x-gnome-autostart-enabled" && vl == "false" {
                return false;
            }
            if kl == "exec" && !v.trim().is_empty() {
                has_exec = true;
            }
        }
        has_exec
    }

    fn linux_autostart_command(&self, appimage_override: Option<&str>, web_port: u16) -> (String, String) {
        let appimage_env = env::var("APPIMAGE").ok();
        let appimage = appimage_override
            .or(appimage_env.as_deref())
            .filter(|s| !s.is_empty());

        if let Some(app_path) = appimage {
            let real_app = fs::canonicalize(app_path).unwrap_or_else(|_| PathBuf::from(app_path));
            let work_dir = real_app
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.project_root.to_string_lossy().into_owned());
            return (
                format!("\"{}\" --headless", real_app.to_string_lossy()),
                work_dir,
            );
        }

        let exe = env::current_exe().unwrap_or_else(|_| self.project_root.join("target/release/lazeriq"));
        (
            format!("\"{}\" --headless --port {web_port}", exe.to_string_lossy()),
            self.project_root.to_string_lossy().into_owned(),
        )
    }

    fn ensure_autostart_icon(&self) -> String {
        let _ = fs::create_dir_all(&self.data_dir);
        let dst = self.data_dir.join("lazeriq.png");
        let candidates = [
            self.project_root.join("frontend").join("logo.png"),
            self.project_root.join("packaging").join("lazeriq.png"),
        ];
        for src in candidates {
            if src.is_file() {
                let same_len = fs::metadata(&dst)
                    .ok()
                    .zip(fs::metadata(&src).ok())
                    .map(|(a, b)| a.len() == b.len())
                    .unwrap_or(false);
                if !same_len {
                    let _ = fs::copy(&src, &dst);
                }
                return dst.to_string_lossy().into_owned();
            }
        }
        "lazeriq".to_string()
    }

    fn is_legacy_systemd_autostart_enabled(&self) -> (bool, bool) {
        let service_path = self.systemd_user_dir.join(SYSTEMD_SERVICE_NAME);
        if !service_path.exists() {
            return (false, false);
        }
        if !self.run_systemctl {
            return (true, true);
        }
        let Ok(systemctl) = which::which("systemctl") else {
            return (false, false);
        };
        let env_map = clean_subprocess_env(None);
        let enabled = Command::new(&systemctl)
            .args(["--user", "is-enabled", SYSTEMD_SERVICE_NAME])
            .env_clear()
            .envs(&env_map)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        let active = Command::new(&systemctl)
            .args(["--user", "is-active", SYSTEMD_SERVICE_NAME])
            .env_clear()
            .envs(&env_map)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        (enabled, active)
    }

    fn disable_legacy_systemd_autostart(&self) {
        let service_path = self.systemd_user_dir.join(SYSTEMD_SERVICE_NAME);
        let wants_link = self
            .systemd_user_dir
            .join("default.target.wants")
            .join(SYSTEMD_SERVICE_NAME);
        let had_unit = service_path.exists()
            || wants_link.exists()
            || fs::symlink_metadata(&wants_link).is_ok();
        if !had_unit {
            return;
        }
        if self.run_systemctl {
            if let Ok(systemctl) = which::which("systemctl") {
                let env_map = clean_subprocess_env(None);
                let _ = Command::new(&systemctl)
                    .args(["--user", "disable", SYSTEMD_SERVICE_NAME])
                    .env_clear()
                    .envs(&env_map)
                    .output();
            }
        }
        for p in [&wants_link, &service_path] {
            if p.exists() || fs::symlink_metadata(p).is_ok() {
                let _ = fs::remove_file(p);
            }
        }
        if self.run_systemctl {
            if let Ok(systemctl) = which::which("systemctl") {
                let env_map = clean_subprocess_env(None);
                let _ = Command::new(&systemctl)
                    .args(["--user", "daemon-reload"])
                    .env_clear()
                    .envs(&env_map)
                    .output();
            }
        }
    }

    fn windows_autostart_command(&self) -> String {
        if let Some(exe) = env::var("LAZERIQ_LAUNCHER_EXE")
            .ok()
            .filter(|s| Path::new(s).is_file())
        {
            return format!("\"{exe}\" --headless");
        }
        let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("lazeriq.exe"));
        format!("\"{}\" --headless", exe.to_string_lossy())
    }

    fn get_windows_autostart_status(&self) -> AutostartStatus {
        let mut cmd = Command::new("reg");
        cmd.args(["query", WIN_RUN_KEY, "/v", WIN_RUN_VALUE]);
        configure_hidden_command(&mut cmd);
        let (enabled, command) = match cmd.output() {
            Ok(out) if out.status.success() => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let found_cmd = stdout
                    .lines()
                    .find(|ln| ln.contains(WIN_RUN_VALUE))
                    .and_then(|ln| ln.split("REG_SZ").nth(1))
                    .map(|s| s.trim().to_string());
                (true, found_cmd)
            }
            _ => (false, None),
        };
        AutostartStatus {
            available: true,
            backend: "windows_registry".to_string(),
            installed: enabled,
            enabled,
            active: enabled,
            service_path: format!("{WIN_RUN_KEY}\\{WIN_RUN_VALUE}"),
            command,
        }
    }

    fn set_windows_autostart(&self, enable: bool) -> Value {
        let mut cmd = Command::new("reg");
        if enable {
            let launch_cmd = self.windows_autostart_command();
            cmd.args([
                "add",
                WIN_RUN_KEY,
                "/v",
                WIN_RUN_VALUE,
                "/t",
                "REG_SZ",
                "/d",
                &launch_cmd,
                "/f",
            ]);
        } else {
            cmd.args(["delete", WIN_RUN_KEY, "/v", WIN_RUN_VALUE, "/f"]);
        }
        configure_hidden_command(&mut cmd);
        match cmd.output() {
            Ok(out) if out.status.success() || !enable => {
                json!({ "ok": true, "autostart": self.get_autostart_status() })
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                json!({ "ok": false, "error": err })
            }
            Err(err) => json!({ "ok": false, "error": err.to_string() }),
        }
    }

    pub fn get_autostart_status(&self) -> AutostartStatus {
        if self.is_windows {
            return self.get_windows_autostart_status();
        }
        let desktop_path = self.xdg_autostart_dir.join(XDG_AUTOSTART_NAME);
        let xdg_enabled = Self::is_xdg_desktop_enabled(&desktop_path);
        let (legacy_enabled, legacy_active) = self.is_legacy_systemd_autostart_enabled();
        AutostartStatus {
            available: true,
            backend: "xdg".to_string(),
            installed: desktop_path.exists() || legacy_enabled,
            enabled: xdg_enabled || legacy_enabled,
            active: legacy_active,
            service_path: desktop_path.to_string_lossy().into_owned(),
            command: None,
        }
    }

    pub fn set_autostart_with(
        &self,
        enable: bool,
        appimage_override: Option<&str>,
        web_port: u16,
    ) -> Value {
        if self.is_windows {
            return self.set_windows_autostart(enable);
        }

        self.disable_legacy_systemd_autostart();
        let desktop_path = self.xdg_autostart_dir.join(XDG_AUTOSTART_NAME);

        let res: std::io::Result<()> = (|| {
            if enable {
                fs::create_dir_all(&self.xdg_autostart_dir)?;
                let (exec_line, work_dir) = self.linux_autostart_command(appimage_override, web_port);
                let icon_val = self.ensure_autostart_icon();
                let entry = format!(
                    "[Desktop Entry]\n\
                     Type=Application\n\
                     Version=1.0\n\
                     Name=LAZERIQ\n\
                     Comment=osu!lazer Coach & Real-Time Analytics\n\
                     Exec={exec_line}\n\
                     Path={work_dir}\n\
                     Icon={icon_val}\n\
                     Terminal=false\n\
                     StartupNotify=false\n\
                     Hidden=false\n\
                     X-GNOME-Autostart-enabled=true\n"
                );
                fs::write(&desktop_path, entry)?;
            } else if desktop_path.exists() || fs::symlink_metadata(&desktop_path).is_ok() {
                fs::remove_file(&desktop_path)?;
            }
            Ok(())
        })();

        match res {
            Ok(()) => json!({ "ok": true, "autostart": self.get_autostart_status() }),
            Err(err) => json!({ "ok": false, "error": err.to_string() }),
        }
    }

    pub fn set_autostart(&self, enable: bool) -> Value {
        let port = settings::get_settings(None).service.web_port;
        self.set_autostart_with(enable, None, port)
    }

    pub fn sync_autostart_path_with(
        &self,
        appimage_override: Option<&str>,
        web_port: u16,
    ) -> bool {
        if self.is_windows {
            let st = self.get_windows_autostart_status();
            if !st.enabled {
                return false;
            }
            let expected = self.windows_autostart_command();
            if st.command.as_deref() == Some(expected.as_str()) {
                return false;
            }
            return self
                .set_windows_autostart(TrueOrFalse::True.as_bool())
                .get("ok")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }

        let desktop_path = self.xdg_autostart_dir.join(XDG_AUTOSTART_NAME);
        let xdg_enabled = Self::is_xdg_desktop_enabled(&desktop_path);
        let (legacy_enabled, _) = self.is_legacy_systemd_autostart_enabled();

        if legacy_enabled && !xdg_enabled {
            return self
                .set_autostart_with(true, appimage_override, web_port)
                .get("ok")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }
        if !xdg_enabled {
            return false;
        }

        let (expected_exec, _) = self.linux_autostart_command(appimage_override, web_port);
        let expected_line = format!("Exec={expected_exec}");
        if let Ok(txt) = fs::read_to_string(&desktop_path) {
            if txt.lines().any(|ln| ln.trim() == expected_line) && !legacy_enabled {
                return false;
            }
        }
        self.set_autostart_with(true, appimage_override, web_port)
            .get("ok")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn sync_autostart_path(&self) -> bool {
        let port = settings::get_settings(None).service.web_port;
        self.sync_autostart_path_with(None, port)
    }
}

enum TrueOrFalse {
    True,
}
impl TrueOrFalse {
    fn as_bool(self) -> bool {
        match self {
            TrueOrFalse::True => true,
        }
    }
}
