pub mod analytics;
pub mod api;
pub mod assets;
pub mod autostart;
pub mod cli;
pub mod coach_engine;
pub mod config;
pub mod db;
pub mod desktop;
pub mod farm_engine;
pub mod i18n;
pub mod launcher;
pub mod live_monitor;
pub mod osu_geometry;
pub mod platform_utils;
pub mod pp_mods;
pub mod replay_analyzer;
pub mod replay_scene;
pub mod settings;
pub mod similar_engine;
pub mod skillset_tagger;
pub mod skin_manager;
pub mod sync;
pub mod tosu_manager;
pub mod tray;

/// Configure allocator parameters early in `main()` before worker threads start.
/// On Linux glibc this prevents per-thread 64 MB malloc arena bloat on high-core CPUs.
pub fn tune_allocator() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        // Limit glibc malloc arenas so background/blocking threads share a tiny arena pool.
        libc::mallopt(libc::M_ARENA_MAX, 2);
        // Route >= 128 KB temporary buffers (decoded images, JSON, .osu files) through mmap
        // so pages are immediately unmapped back to the OS on drop.
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 128 * 1024);
    }
}

/// Ask the allocator to return unused free heap pages back to the OS.
pub fn trim_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
}
