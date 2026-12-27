use std::time::Instant;

use clap::{Parser, Subcommand};
use serde_json::json;

use crate::api::AppState;
use crate::replay_analyzer;
use crate::settings;
use crate::sync;

#[derive(Debug, Parser)]
#[command(
    name = "lazeriq",
    version = env!("LAZERIQ_BUILD_VERSION"),
    about = "LAZERIQ — osu!lazer Coach & Real-Time Analytics"
)]
pub struct Cli {
    /// Start minimized in system tray without opening the UI window on startup
    #[arg(long, visible_alias = "no-browser", global = true)]
    pub headless: bool,

    /// Explicitly open the UI on startup (default unless --headless is passed)
    #[arg(long, global = true)]
    pub open: bool,

    /// Open LAZERIQ in the default web browser instead of the native desktop window
    #[arg(long, global = true)]
    pub browser: bool,

    /// Enable WebView developer tools (F12 / Inspect) in the desktop window
    #[arg(long, global = true)]
    pub devtools: bool,

    /// Desktop window engine on Linux: auto (Chromium app-window for native 144-360Hz GPU, else WebKitGTK), chromium, or webview
    #[arg(long, default_value = "auto", global = true)]
    pub engine: String,

    /// Disable WebKitGTK DMABUF/GPU acceleration on Linux (safe render fallback)
    #[arg(long, global = true)]
    pub software_gl: bool,

    /// Disable system tray icon
    #[arg(long, global = true)]
    pub no_tray: bool,

    /// Stay attached to the current terminal instead of detaching to background
    #[arg(short = 'f', long, global = true)]
    pub foreground: bool,

    /// Host address to bind HTTP server (default: OSU_COACH_HOST or 127.0.0.1)
    #[arg(long, global = true)]
    pub host: Option<String>,

    /// Port to bind HTTP server (default: settings.service.web_port)
    #[arg(long, global = true)]
    pub port: Option<u16>,

    /// Legacy compatibility flag (Windows console mode)
    #[arg(long, hide = true, global = true)]
    pub console: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Commands {
    /// Synchronize beatmaps, scores, collections and sessions from osu!lazer client.realm
    Sync {
        /// Skip fetching online profile/top-100
        #[arg(long)]
        no_online: bool,
    },
    /// Analyze pending local .osr replays and rebuild sessions
    Analyze {
        /// Limit number of replays to analyze
        #[arg(long)]
        limit: Option<usize>,

        /// Parallel workers for replay analysis (rayon uses available CPUs)
        #[arg(long)]
        workers: Option<usize>,
    },
    /// Run both sync and replay analysis sequentially
    All {
        /// Skip fetching online profile/top-100
        #[arg(long)]
        no_online: bool,

        /// Limit number of replays to analyze
        #[arg(long)]
        limit: Option<usize>,

        /// Parallel workers for replay analysis
        #[arg(long)]
        workers: Option<usize>,
    },
}

impl Cli {
    /// True when the UI (desktop window or browser tab) should auto-open on startup.
    pub fn should_open_browser(&self) -> bool {
        if self.open {
            return true;
        }
        !self.headless
    }

    /// Semantic alias for `should_open_browser` in desktop mode.
    pub fn should_show_ui_on_start(&self) -> bool {
        self.should_open_browser()
    }

    /// True when LAZERIQ should host its native desktop window runtime (`tao` + `wry`)
    /// instead of running as a pure browser/headless HTTP daemon.
    pub fn should_use_desktop_mode(&self, gui_available: bool) -> bool {
        if self.command.is_some() || self.browser || !gui_available {
            return false;
        }
        // `--headless --no-tray` is used for CI smoke tests and pure background servers: skip GUI init completely.
        if self.headless && self.no_tray && !self.open {
            return false;
        }
        true
    }

    /// True when WebView DevTools should be enabled.
    pub fn enable_devtools(&self) -> bool {
        self.devtools || cfg!(debug_assertions)
    }
}

pub async fn run_cli_subcommand(cmd: &Commands, state: &AppState) -> Result<(), String> {
    let cfg = state.load_settings();
    let realm_path = settings::get_client_realm_path_from(&cfg);
    let files_dir = settings::get_osu_files_dir_from(&cfg);
    let lang = state.active_lang();

    let (do_sync, do_analyze, no_online, limit) = match cmd {
        Commands::Sync { no_online } => (true, false, *no_online, None),
        Commands::Analyze { limit, workers: _ } => (false, true, false, *limit),
        Commands::All {
            no_online,
            limit,
            workers: _,
        } => (true, true, *no_online, *limit),
    };

    if do_sync {
        let t0 = Instant::now();
        let res = sync::sync_from_realm(
            &state.db_path,
            &state.realm_bridge_bin,
            &realm_path,
            &files_dir,
            cfg.profile.user_id,
            cfg.profile.online_sync,
            Some(!no_online),
            cfg.live.session_gap_minutes,
            Some(&lang),
        )
        .await?;
        println!(
            "[sync] done in {:.2}s: {}",
            t0.elapsed().as_secs_f64(),
            json!(res)
        );
    }

    if do_analyze {
        let t0 = Instant::now();
        let db_path = state.db_path.clone();
        let gap_min = cfg.live.session_gap_minutes;
        let (rep, sess_cnt) = tokio::task::spawn_blocking(move || -> Result<(serde_json::Value, usize), String> {
            let conn = crate::db::get_conn(Some(&db_path)).map_err(|e| e.to_string())?;
            crate::db::init_db(&conn).map_err(|e| e.to_string())?;
            let rep = replay_analyzer::analyze_pending_replays(&conn, &files_dir, limit)
                .map_err(|e| e.to_string())?;
            let sess = sync::rebuild_sessions(&conn, gap_min).map_err(|e| e.to_string())?;
            Ok((rep, sess))
        })
        .await
        .map_err(|e| e.to_string())??;
        println!(
            "[analyze] done in {:.2}s: {}, sessions={}",
            t0.elapsed().as_secs_f64(),
            rep,
            sess_cnt
        );
    }

    Ok(())
}
