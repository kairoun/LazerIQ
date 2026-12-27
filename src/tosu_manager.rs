use std::env;
use std::fs::{self, File};
use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::autostart::AutostartManager;
use crate::i18n;
use crate::platform_utils::{
    clean_subprocess_env, configure_detached_command, configure_hidden_command, expand_tilde,
    home_dir, terminate_pid, IS_WINDOWS,
};
use crate::pp_mods::round1;
use crate::settings;

pub const GITHUB_LATEST_API: &str = "https://api.github.com/repos/tosuapp/tosu/releases/latest";

pub fn resolve_tosu_dir(project_root: &Path) -> PathBuf {
    if let Ok(env_dir) = env::var("OSU_COACH_BIN_DIR").or_else(|_| env::var("LAZERIQ_BIN_DIR")) {
        if !env_dir.trim().is_empty() {
            return expand_tilde(env_dir.trim()).join("tosu");
        }
    }
    if env::var_os("APPIMAGE").is_some() {
        let xdg_data = env::var("XDG_DATA_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join(".local").join("share"));
        return xdg_data.join("lazeriq").join("bin").join("tosu");
    }
    if IS_WINDOWS && env::var("LAZERIQ_PACKAGED").as_deref() == Ok("1") {
        let local_app = env::var("LOCALAPPDATA")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"));
        return local_app.join("LAZERIQ").join("bin").join("tosu");
    }
    project_root.join("bin").join("tosu")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TosuInstallState {
    pub active: bool,
    pub stage: String, // idle | fetching | downloading | extracting | verifying | done | error
    pub percent: f64,
    pub downloaded_mb: f64,
    pub total_mb: f64,
    pub speed_mb_s: f64,
    pub version: String,
    pub message: String,
    pub error: Option<String>,
}

impl Default for TosuInstallState {
    fn default() -> Self {
        Self {
            active: false,
            stage: "idle".to_string(),
            percent: 0.0,
            downloaded_mb: 0.0,
            total_mb: 0.0,
            speed_mb_s: 0.0,
            version: String::new(),
            message: String::new(),
            error: None,
        }
    }
}

pub type ProgressCallback = Arc<dyn Fn(TosuInstallState) + Send + Sync>;

pub struct TosuManager {
    pub project_root: PathBuf,
    pub data_dir: PathBuf,
    pub tosu_dir: PathBuf,
    pub settings_path: PathBuf,
    pub db_path: PathBuf,
    pub locales_dir: PathBuf,
    pub autostart: AutostartManager,
    proc_lock: Mutex<Option<Child>>,
    #[cfg(windows)]
    win_job: Mutex<Option<isize>>,
    install_state: Mutex<TosuInstallState>,
    on_progress: Mutex<Option<ProgressCallback>>,
}

impl TosuManager {
    pub fn new(
        project_root: PathBuf,
        data_dir: PathBuf,
        tosu_dir: PathBuf,
        settings_path: PathBuf,
        db_path: PathBuf,
        locales_dir: PathBuf,
        autostart: AutostartManager,
    ) -> Self {
        Self {
            project_root,
            data_dir,
            tosu_dir,
            settings_path,
            db_path,
            locales_dir,
            autostart,
            proc_lock: Mutex::new(None),
            #[cfg(windows)]
            win_job: Mutex::new(None),
            install_state: Mutex::new(TosuInstallState::default()),
            on_progress: Mutex::new(None),
        }
    }

    pub fn pid_file_path(&self) -> PathBuf {
        self.data_dir.join("tosu.pid")
    }

    fn write_pid_file(&self, pid: u32) {
        let _ = fs::create_dir_all(&self.data_dir);
        let _ = fs::write(self.pid_file_path(), format!("{pid}\n"));
    }

    fn read_pid_file(&self) -> Option<u32> {
        fs::read_to_string(self.pid_file_path())
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&p| p > 0)
    }

    fn clear_pid_file(&self) {
        let _ = fs::remove_file(self.pid_file_path());
    }

    pub fn set_on_progress(&self, cb: ProgressCallback) {
        *self.on_progress.lock() = Some(cb);
    }

    pub fn get_tosu_port(&self) -> u16 {
        let cfg = settings::get_settings_with_db(Some(&self.settings_path), Some(&self.db_path));
        cfg.service.tosu_port
    }

    fn t(&self, key: &str, args: &[(&str, &str)]) -> String {
        let cfg = settings::get_settings_with_db(Some(&self.settings_path), Some(&self.db_path));
        let lang = i18n::get_active_language_for(&cfg);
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

    fn is_executable_file(path: &Path) -> bool {
        if !path.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(path)
                .map(|m| (m.permissions().mode() & 0o111) != 0)
                .unwrap_or(false)
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    fn find_file_recursive(dir: &Path, filename: &str) -> Option<PathBuf> {
        let Ok(entries) = fs::read_dir(dir) else {
            return None;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                if p.file_name().and_then(|n| n.to_str()) == Some(filename) {
                    return Some(p);
                }
            } else if p.is_dir() {
                if let Some(found) = Self::find_file_recursive(&p, filename) {
                    return Some(found);
                }
            }
        }
        None
    }

    pub fn find_binary(&self) -> Option<PathBuf> {
        let exe_name = if IS_WINDOWS { "tosu.exe" } else { "tosu" };
        let candidates = [
            self.tosu_dir.join(exe_name),
            self.project_root.join("bin").join("tosu-bin"),
            home_dir().join(".local").join("bin").join(exe_name),
        ];
        for c in candidates {
            if Self::is_executable_file(&c) {
                return Some(c);
            }
        }
        if let Ok(found) = which::which(exe_name).or_else(|_| which::which("tosu")) {
            return Some(found);
        }
        if self.tosu_dir.exists() {
            if let Some(found) = Self::find_file_recursive(&self.tosu_dir, exe_name) {
                return Some(found);
            }
        }
        None
    }

    pub fn get_ptrace_scope(&self) -> i64 {
        if IS_WINDOWS {
            return 0;
        }
        fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope")
            .ok()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0)
    }

    pub fn has_ptrace_cap(&self, binary: Option<&Path>) -> bool {
        if IS_WINDOWS {
            return true;
        }
        let Some(bin) = binary else {
            return false;
        };
        if !bin.exists() {
            return false;
        }
        let getcap_bin = which::which("getcap")
            .ok()
            .unwrap_or_else(|| PathBuf::from("/usr/sbin/getcap"));
        if !getcap_bin.exists() {
            return false;
        }
        Command::new(getcap_bin)
            .arg(bin)
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).contains("cap_sys_ptrace"))
            .unwrap_or(false)
    }

    pub fn is_port_open(&self, port: Option<u16>) -> bool {
        let p = port.unwrap_or_else(|| self.get_tosu_port());
        let addr: SocketAddr = ([127, 0, 0, 1], p).into();
        TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
    }

    pub fn is_managed_running(&self) -> bool {
        {
            let mut guard = self.proc_lock.lock();
            if let Some(child) = guard.as_mut() {
                if matches!(child.try_wait(), Ok(None)) {
                    return true;
                }
            }
        }
        if let Some(pid) = self.read_pid_file() {
            if is_tosu_pid_alive(pid, self.find_binary().as_deref(), &self.tosu_dir, true) {
                return true;
            }
        }
        false
    }

    pub fn get_installed_version(&self) -> String {
        let meta = self.tosu_dir.join("version.txt");
        if meta.exists() {
            fs::read_to_string(meta)
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        } else {
            String::new()
        }
    }

    pub fn get_install_state(&self) -> TosuInstallState {
        self.install_state.lock().clone()
    }

    pub fn get_status(&self) -> Value {
        let binary = self.find_binary();
        let installed = binary.is_some();
        let port = self.get_tosu_port();
        let port_open = self.is_port_open(Some(port));
        let managed = self.is_managed_running();
        let ptrace_scope = self.get_ptrace_scope();
        let has_cap = if installed {
            self.has_ptrace_cap(binary.as_deref())
        } else {
            false
        };
        let needs_mem_perm = installed && ptrace_scope >= 1 && !has_cap;

        json!({
            "installed": installed,
            "binary_path": binary.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "version": self.get_installed_version(),
            "running": port_open || managed,
            "managed_by_coach": managed,
            "ws_reachable": port_open,
            "ws_url": format!("ws://127.0.0.1:{port}/websocket/v2"),
            "ptrace_scope": ptrace_scope,
            "has_ptrace_cap": has_cap,
            "needs_memory_permission": needs_mem_perm,
            "pkexec_available": which::which("pkexec").is_ok(),
            "install": self.get_install_state(),
            "autostart": self.autostart.get_autostart_status(),
        })
    }

    fn emit_progress(&self) {
        let state = self.install_state.lock().clone();
        let cb = self.on_progress.lock().clone();
        if let Some(f) = cb {
            f(state);
        }
    }

    fn write_clean_tosu_env(&self, target_dir: &Path) {
        let port = self.get_tosu_port();
        let env_content = format!(
            "DEBUG_LOG=false\n\
             CALCULATE_PP=true\n\
             ENABLE_KEY_OVERLAY=false\n\
             POLL_RATE=100\n\
             PRECISE_DATA_POLL_RATE=100\n\
             SHOW_MP_COMMANDS=false\n\
             SERVER_IP=127.0.0.1\n\
             SERVER_PORT={port}\n\
             STATIC_FOLDER_PATH=./static\n\
             ENABLE_AUTOUPDATE=false\n\
             OPEN_DASHBOARD_ON_STARTUP=false\n"
        );
        let local_env = target_dir.join("tosu.env");
        if !local_env.exists() {
            let _ = fs::write(&local_env, &env_content);
        }

        if IS_WINDOWS {
            return;
        }

        let xdg_cfg_root = env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join(".config"));
        let xdg_cfg = xdg_cfg_root.join("tosu").join("tosu.env");
        if let Some(parent) = xdg_cfg.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if xdg_cfg.exists() {
            if let Ok(mut txt) = fs::read_to_string(&xdg_cfg) {
                if txt.contains("OPEN_DASHBOARD_ON_STARTUP=true") {
                    txt = txt.replace(
                        "OPEN_DASHBOARD_ON_STARTUP=true",
                        "OPEN_DASHBOARD_ON_STARTUP=false",
                    );
                } else if !txt.contains("OPEN_DASHBOARD_ON_STARTUP=") {
                    txt = format!("{}\nOPEN_DASHBOARD_ON_STARTUP=false\n", txt.trim_end());
                }
                if txt.contains("ENABLE_AUTOUPDATE=true") {
                    txt = txt.replace("ENABLE_AUTOUPDATE=true", "ENABLE_AUTOUPDATE=false");
                }
                let _ = fs::write(&xdg_cfg, txt);
            }
        } else {
            let _ = fs::write(&xdg_cfg, &env_content);
        }
    }

    pub fn start_install(self: &Arc<Self>) -> Value {
        {
            let mut st = self.install_state.lock();
            if st.active {
                return json!({ "started": false, "install": st.clone() });
            }
            let os_label = if IS_WINDOWS { "Windows" } else { "Linux" };
            *st = TosuInstallState {
                active: true,
                stage: "fetching".to_string(),
                percent: 4.0,
                downloaded_mb: 0.0,
                total_mb: 0.0,
                speed_mb_s: 0.0,
                version: String::new(),
                message: self.t("be.tosu.searching", &[("os", os_label)]),
                error: None,
            };
        }
        self.emit_progress();

        let this = Arc::clone(self);
        tokio::spawn(async move {
            this.install_worker().await;
        });

        json!({ "started": true, "install": self.get_install_state() })
    }

    async fn install_worker(self: Arc<Self>) {
        let res = self.install_worker_inner().await;
        if let Err(err) = res {
            {
                let mut st = self.install_state.lock();
                st.active = false;
                st.stage = "error".to_string();
                st.message = self.t("be.tosu.install_failed", &[]);
                st.error = Some(err);
            }
            self.emit_progress();
        }
    }

    async fn install_worker_inner(&self) -> Result<(), String> {
        let client = reqwest::Client::builder()
            .user_agent("osu-coach/2.0")
            .connect_timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| e.to_string())?;

        let release: Value = client
            .get(GITHUB_LATEST_API)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;

        let tag = release
            .get("tag_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("latest")
            .to_string();
        let target_os = if IS_WINDOWS { "windows" } else { "linux" };
        let os_asset = release
            .get("assets")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter().find(|a| {
                    let name = a
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_lowercase();
                    name.contains(target_os) && name.ends_with(".zip")
                })
            })
            .ok_or_else(|| self.t("be.tosu.no_archive", &[("os", target_os)]))?;

        let dl_url = os_asset
            .get("browser_download_url")
            .and_then(Value::as_str)
            .ok_or_else(|| "Missing browser_download_url in release asset".to_string())?
            .to_string();
        let mut total_bytes = os_asset
            .get("size")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mut total_mb = if total_bytes > 0 {
            round1(total_bytes as f64 / (1024.0 * 1024.0))
        } else {
            0.0
        };

        {
            let mut st = self.install_state.lock();
            st.stage = "downloading".to_string();
            st.version = tag.clone();
            st.percent = 12.0;
            st.total_mb = total_mb;
            let mb_s = format!("{total_mb}");
            st.message = self.t("be.tosu.downloading", &[("tag", &tag), ("mb", &mb_s)]);
        }
        self.emit_progress();

        fs::create_dir_all(&self.tosu_dir).map_err(|e| e.to_string())?;
        let zip_path = self.tosu_dir.join(format!("tosu-{target_os}.zip"));

        let resp = client
            .get(&dl_url)
            .timeout(Duration::from_secs(180))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?;

        if total_bytes == 0 {
            if let Some(cl) = resp.content_length() {
                total_bytes = cl;
                total_mb = round1(total_bytes as f64 / (1024.0 * 1024.0));
            }
        }

        let mut out_file = File::create(&zip_path).map_err(|e| e.to_string())?;
        let mut stream = resp.bytes_stream();
        let t_start = Instant::now();
        let mut last_emit = t_start;
        let mut downloaded: u64 = 0;

        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|e| e.to_string())?;
            out_file.write_all(&chunk).map_err(|e| e.to_string())?;
            downloaded += chunk.len() as u64;
            let now = Instant::now();
            if now.duration_since(last_emit) >= Duration::from_millis(120) {
                let elapsed = now.duration_since(t_start).as_secs_f64().max(0.05);
                let dl_mb_raw = downloaded as f64 / (1024.0 * 1024.0);
                let speed = dl_mb_raw / elapsed;
                let frac = if total_bytes > 0 {
                    (downloaded as f64 / total_bytes as f64).min(1.0)
                } else {
                    0.5
                };
                let pct = 12.0 + frac * 66.0;
                {
                    let mut st = self.install_state.lock();
                    st.percent = round1(pct);
                    st.downloaded_mb = round1(dl_mb_raw);
                    st.total_mb = total_mb;
                    st.speed_mb_s = round1(speed);
                    let done_s = format!("{dl_mb_raw:.1}");
                    let tot_s = format!("{total_mb:.1}");
                    let spd_s = format!("{speed:.1}");
                    st.message = self.t(
                        "be.tosu.dl_progress",
                        &[
                            ("tag", &tag),
                            ("done", &done_s),
                            ("total", &tot_s),
                            ("speed", &spd_s),
                        ],
                    );
                }
                self.emit_progress();
                last_emit = now;
            }
        }
        drop(out_file);

        {
            let mut st = self.install_state.lock();
            st.stage = "extracting".to_string();
            st.percent = 82.0;
            st.downloaded_mb = round1(downloaded as f64 / (1024.0 * 1024.0));
            st.message = self.t("be.tosu.extracting", &[]);
        }
        self.emit_progress();

        // Stop existing managed process before overwriting
        self.stop_tosu();

        let extract_dir = self.tosu_dir.clone();
        let zp = zip_path.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let f = File::open(&zp).map_err(|e| e.to_string())?;
            let mut archive = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
                let Some(rel) = entry.enclosed_name() else {
                    continue;
                };
                let out_path = extract_dir.join(rel);
                if entry.is_dir() {
                    fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
                } else {
                    if let Some(parent) = out_path.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    let mut dst = File::create(&out_path).map_err(|e| e.to_string())?;
                    io::copy(&mut entry, &mut dst).map_err(|e| e.to_string())?;
                }
            }
            let _ = fs::remove_file(&zp);
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())??;

        let exe_name = if IS_WINDOWS { "tosu.exe" } else { "tosu" };
        let bin_path = Self::find_file_recursive(&self.tosu_dir, exe_name)
            .ok_or_else(|| self.t("be.tosu.no_exe", &[("exe", exe_name)]))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = fs::metadata(&bin_path).map_err(|e| e.to_string())?;
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o111);
            fs::set_permissions(&bin_path, perms).map_err(|e| e.to_string())?;
        }

        if let Some(parent) = bin_path.parent() {
            self.write_clean_tosu_env(parent);
        }
        let _ = fs::write(self.tosu_dir.join("version.txt"), &tag);

        {
            let mut st = self.install_state.lock();
            st.stage = "verifying".to_string();
            st.percent = 94.0;
            st.message = self.t("be.tosu.verifying", &[]);
        }
        self.emit_progress();
        tokio::time::sleep(Duration::from_millis(250)).await;

        {
            let mut st = self.install_state.lock();
            st.active = false;
            st.stage = "done".to_string();
            st.percent = 100.0;
            st.message = self.t("be.tosu.installed_ok", &[("tag", &tag)]);
            st.error = None;
        }
        self.emit_progress();
        Ok(())
    }

    pub fn grant_memory_permission(&self) -> Value {
        if IS_WINDOWS {
            return json!({ "ok": true, "has_ptrace_cap": true });
        }
        let Some(binary) = self.find_binary() else {
            return json!({ "ok": false, "error": self.t("be.tosu.install_first", &[]) });
        };
        let Ok(pkexec) = which::which("pkexec") else {
            let bin_s = binary.to_string_lossy().into_owned();
            return json!({
                "ok": false,
                "error": self.t("be.tosu.no_pkexec", &[("binary", &bin_s)]),
            });
        };
        let setcap = which::which("setcap")
            .ok()
            .unwrap_or_else(|| PathBuf::from("/usr/sbin/setcap"));

        let mut cmd = Command::new(pkexec);
        cmd.arg(setcap).arg("cap_sys_ptrace=eip").arg(&binary);
        configure_hidden_command(&mut cmd);

        match cmd.output() {
            Ok(out) => {
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    let msg = if !stderr.is_empty() {
                        stderr
                    } else if !stdout.is_empty() {
                        stdout
                    } else {
                        self.t("be.tosu.cancelled", &[])
                    };
                    return json!({ "ok": false, "error": msg });
                }
                let ok = self.has_ptrace_cap(Some(&binary));
                if ok && self.is_managed_running() {
                    self.stop_tosu();
                    self.start_tosu();
                }
                json!({ "ok": ok, "has_ptrace_cap": ok })
            }
            Err(err) => json!({ "ok": false, "error": err.to_string() }),
        }
    }

    pub fn start_tosu(&self) -> Value {
        let Some(binary) = self.find_binary() else {
            return json!({ "ok": false, "error": self.t("be.tosu.not_installed", &[]) });
        };
        if self.is_port_open(None) {
            return json!({ "ok": true, "already_running": true });
        }

        let spawned_pid = {
            let mut guard = self.proc_lock.lock();
            if let Some(child) = guard.as_mut() {
                if matches!(child.try_wait(), Ok(None)) {
                    return json!({ "ok": true, "already_running": true });
                }
            }
            if let Some(parent) = binary.parent() {
                self.write_clean_tosu_env(parent);
            }
            let _ = fs::create_dir_all(&self.data_dir);
            let log_path = self.data_dir.join("tosu.log");
            let log_file = match File::create(&log_path) {
                Ok(f) => f,
                Err(e) => return json!({ "ok": false, "error": e.to_string() }),
            };
            let log_err = log_file.try_clone().unwrap_or_else(|_| {
                File::create(&log_path).expect("reopen tosu.log")
            });

            let mut cmd = Command::new(&binary);
            if let Some(parent) = binary.parent() {
                cmd.current_dir(parent);
            }
            cmd.env_clear()
                .envs(clean_subprocess_env(None))
                .stdin(Stdio::null())
                .stdout(Stdio::from(log_file))
                .stderr(Stdio::from(log_err));
            configure_detached_command(&mut cmd);
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::process::CommandExt;
                let parent_pid = std::process::id() as libc::pid_t;
                // Best-effort kernel parent-death signal (active when binary has no AT_SECURE file caps).
                unsafe {
                    cmd.pre_exec(move || {
                        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                        if libc::getppid() != parent_pid {
                            libc::_exit(0);
                        }
                        Ok(())
                    });
                }
            }

            match cmd.spawn() {
                Ok(child) => {
                    let pid = child.id();
                    #[cfg(windows)]
                    self.attach_windows_kill_on_close_job(&child);
                    self.write_pid_file(pid);
                    *guard = Some(child);
                    pid
                }
                Err(e) => return json!({ "ok": false, "error": e.to_string() }),
            }
        };

        for _ in 0..25 {
            if self.is_port_open(None) {
                return json!({ "ok": true, "pid": spawned_pid });
            }
            {
                let mut guard = self.proc_lock.lock();
                if let Some(child) = guard.as_mut() {
                    if let Ok(Some(status)) = child.try_wait() {
                        let code_s = status
                            .code()
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "unknown".to_string());
                        return json!({
                            "ok": false,
                            "error": self.t("be.tosu.exited", &[("code", &code_s)]),
                        });
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }

        json!({ "ok": true, "pid": spawned_pid, "note": "starting" })
    }

    #[cfg(windows)]
    fn attach_windows_kill_on_close_job(&self, child: &Child) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        let mut job_guard = self.win_job.lock();
        let job_handle: HANDLE = if let Some(raw) = *job_guard {
            raw as HANDLE
        } else {
            let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if h.is_null() {
                return;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                unsafe {
                    CloseHandle(h);
                }
                return;
            }
            *job_guard = Some(h as isize);
            h
        };

        unsafe {
            let _ = AssignProcessToJobObject(job_handle, child.as_raw_handle() as HANDLE);
        }
    }

    /// Stop LAZERIQ-managed `tosu` (used on shutdown/restart: child handle, tracked `tosu.pid`,
    /// or orphaned process running LAZERIQ's own `tosu` binary).
    pub fn stop_tosu_managed(&self) -> Value {
        self.stop_tosu_inner(false)
    }

    /// Explicitly stop `tosu` from UI / API (stops managed `tosu` AND any local user-owned `tosu`
    /// still holding `tosu_port` so the Settings / Live "Stop" button always works reliably).
    pub fn stop_tosu(&self) -> Value {
        self.stop_tosu_inner(true)
    }

    fn stop_tosu_inner(&self, allow_any_local_tosu_on_port: bool) -> Value {
        let mut handled_pids: Vec<u32> = Vec::new();

        // 1. Direct Child handle spawned by this LAZERIQ instance
        {
            let mut guard = self.proc_lock.lock();
            if let Some(mut child) = guard.take() {
                let pid = child.id();
                handled_pids.push(pid);
                if matches!(child.try_wait(), Ok(None)) {
                    let _ = terminate_pid(pid, false);
                    let deadline = Instant::now() + Duration::from_millis(2500);
                    let mut exited = false;
                    while Instant::now() < deadline {
                        if !matches!(child.try_wait(), Ok(None)) {
                            exited = true;
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(80));
                    }
                    if !exited {
                        let _ = terminate_pid(pid, true);
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                }
            }
        }

        let managed_bin = self.find_binary();

        // 2. Tracked PID from `<data_dir>/tosu.pid` (covers orphaned tosu from a previous crash/kill)
        if let Some(pid) = self.read_pid_file() {
            if !handled_pids.contains(&pid)
                && is_tosu_pid_alive(pid, managed_bin.as_deref(), &self.tosu_dir, true)
            {
                terminate_and_wait_pid(pid);
                handled_pids.push(pid);
            }
        }
        self.clear_pid_file();

        // 3. Managed binary process scan (covers LAZERIQ's `bin/tosu/tosu` even if orphaned before
        //    PID tracking or before port bind) + optional fallback for any user-owned local `tosu`
        //    still holding `tosu_port` on explicit UI Stop.
        let port = self.get_tosu_port();
        let mut target_pids = find_local_tosu_pids(
            managed_bin.as_deref(),
            &self.tosu_dir,
            &self.project_root,
            false,
        );
        if target_pids.is_empty() && allow_any_local_tosu_on_port && self.is_port_open(Some(port)) {
            target_pids = find_local_tosu_pids(
                managed_bin.as_deref(),
                &self.tosu_dir,
                &self.project_root,
                true,
            );
        }
        for pid in target_pids {
            if !handled_pids.contains(&pid) {
                terminate_and_wait_pid(pid);
                handled_pids.push(pid);
            }
        }

        // Wait briefly for the TCP socket to close so immediate UI status refresh sees running=false
        let port_deadline = Instant::now() + Duration::from_millis(1200);
        while Instant::now() < port_deadline && self.is_port_open(Some(port)) {
            std::thread::sleep(Duration::from_millis(80));
        }

        let still_running = self.is_managed_running()
            || (allow_any_local_tosu_on_port && self.is_port_open(Some(port)));
        if still_running {
            json!({
                "ok": false,
                "error": "tosu is still running",
            })
        } else {
            json!({ "ok": true })
        }
    }
}

impl Drop for TosuManager {
    fn drop(&mut self) {
        if let Some(mut child) = self.proc_lock.lock().take() {
            if matches!(child.try_wait(), Ok(None)) {
                let pid = child.id();
                let _ = terminate_pid(pid, false);
                let deadline = Instant::now() + Duration::from_millis(1200);
                while Instant::now() < deadline {
                    if !matches!(child.try_wait(), Ok(None)) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(60));
                }
                if matches!(child.try_wait(), Ok(None)) {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            self.clear_pid_file();
        }
        #[cfg(windows)]
        {
            if let Some(raw) = self.win_job.lock().take() {
                unsafe {
                    let _ = windows_sys::Win32::Foundation::CloseHandle(
                        raw as windows_sys::Win32::Foundation::HANDLE,
                    );
                }
            }
        }
    }
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        #[cfg(target_os = "linux")]
        {
            if let Ok(st) = fs::read_to_string(format!("/proc/{pid}/status")) {
                if st.lines().any(|ln| ln.starts_with("State:\tZ") || ln.starts_with("State:\tX")) {
                    return false;
                }
            }
        }
        let rc = unsafe { libc::kill(pid as i32, 0) };
        if rc == 0 {
            return true;
        }
        io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE as u32
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

fn terminate_and_wait_pid(pid: u32) {
    if !is_pid_alive(pid) {
        return;
    }
    let _ = terminate_pid(pid, false);
    let deadline = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < deadline {
        if !is_pid_alive(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    if is_pid_alive(pid) {
        let _ = terminate_pid(pid, true);
        let kill_deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < kill_deadline && is_pid_alive(pid) {
            std::thread::sleep(Duration::from_millis(60));
        }
    }
}

fn argv0_matches_tosu(
    argv0: &str,
    managed_bin: Option<&Path>,
    tosu_dir: &Path,
    project_root: &Path,
    allow_any_tosu_basename: bool,
) -> bool {
    let trimmed = argv0.trim();
    if trimmed.is_empty() {
        return false;
    }
    let p = Path::new(trimmed);
    let base = p
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_tosu_name = matches!(base.as_str(), "tosu" | "tosu-bin" | "tosu.exe");
    if !is_tosu_name {
        return false;
    }
    if allow_any_tosu_basename {
        return true;
    }

    let canon = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if let Some(bin) = managed_bin {
        let bin_canon = fs::canonicalize(bin).unwrap_or_else(|_| bin.to_path_buf());
        if p == bin || canon == bin_canon {
            return true;
        }
    }
    let tosu_dir_canon = fs::canonicalize(tosu_dir).unwrap_or_else(|_| tosu_dir.to_path_buf());
    if p.starts_with(tosu_dir) || canon.starts_with(&tosu_dir_canon) {
        return true;
    }
    let proj_bin_tosu = project_root.join("bin").join("tosu");
    let proj_canon = fs::canonicalize(&proj_bin_tosu).unwrap_or(proj_bin_tosu);
    if p.starts_with(&proj_canon) || canon.starts_with(&proj_canon) {
        return true;
    }
    false
}

fn is_tosu_pid_alive(
    pid: u32,
    managed_bin: Option<&Path>,
    tosu_dir: &Path,
    allow_any_tosu_basename: bool,
) -> bool {
    if !is_pid_alive(pid) {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(raw) = fs::read(format!("/proc/{pid}/cmdline")) {
            let argv0 = raw
                .split(|&b| b == 0)
                .next()
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .unwrap_or_default();
            return argv0_matches_tosu(
                &argv0,
                managed_bin,
                tosu_dir,
                Path::new(""),
                allow_any_tosu_basename,
            );
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (managed_bin, tosu_dir, allow_any_tosu_basename);
        true
    }
}

fn find_local_tosu_pids(
    managed_bin: Option<&Path>,
    tosu_dir: &Path,
    project_root: &Path,
    allow_any_tosu_basename: bool,
) -> Vec<u32> {
    let self_pid = std::process::id();
    let mut out = Vec::new();

    #[cfg(target_os = "linux")]
    {
        let my_uid = unsafe { libc::getuid() };
        let Ok(entries) = fs::read_dir("/proc") else {
            return out;
        };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Ok(pid) = name.parse::<u32>() else {
                continue;
            };
            if pid == 0 || pid == self_pid {
                continue;
            }
            // Only consider processes owned by the current user (read from /proc/<pid>/status).
            let status_path = entry.path().join("status");
            if let Ok(st) = fs::read_to_string(&status_path) {
                let uid_ok = st.lines().find_map(|ln| {
                    let rest = ln.strip_prefix("Uid:")?;
                    let real_uid = rest.split_whitespace().next()?.parse::<u32>().ok()?;
                    Some(real_uid == my_uid)
                });
                if uid_ok != Some(true) {
                    continue;
                }
            }
            // Note: /proc/<pid>/exe returns EACCES when tosu has cap_sys_ptrace=eip (AT_SECURE=1),
            // whereas /proc/<pid>/cmdline remains readable for same-user processes.
            let Ok(raw_cmd) = fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            let argv0 = raw_cmd
                .split(|&b| b == 0)
                .next()
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .unwrap_or_default();
            if argv0_matches_tosu(
                &argv0,
                managed_bin,
                tosu_dir,
                project_root,
                allow_any_tosu_basename,
            ) {
                out.push(pid);
            }
        }
    }

    #[cfg(windows)]
    {
        if let Some(ps) = which::which("powershell")
            .ok()
            .or_else(|| which::which("pwsh").ok())
        {
            let mut cmd = Command::new(ps);
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_Process -Filter \"Name='tosu.exe'\" | ForEach-Object { \"$($_.ProcessId)|$($_.ExecutablePath)\" }",
            ]);
            configure_hidden_command(&mut cmd);
            if let Ok(res) = cmd.output() {
                for line in String::from_utf8_lossy(&res.stdout).lines() {
                    let Some((pid_s, exe_s)) = line.trim().split_once('|') else {
                        continue;
                    };
                    let Ok(pid) = pid_s.trim().parse::<u32>() else {
                        continue;
                    };
                    if pid == 0 || pid == self_pid {
                        continue;
                    }
                    let exe_or_name = if exe_s.trim().is_empty() {
                        "tosu.exe"
                    } else {
                        exe_s.trim()
                    };
                    if argv0_matches_tosu(
                        exe_or_name,
                        managed_bin,
                        tosu_dir,
                        project_root,
                        allow_any_tosu_basename,
                    ) {
                        out.push(pid);
                    }
                }
            }
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (self_pid, managed_bin, tosu_dir, project_root, allow_any_tosu_basename);
    }

    out
}
