//! Diagnostics: error codes, the session log, crash capture and system facts.
//!
//! Goal: when something goes wrong on a machine no developer can see, the person at that
//! machine sends one log file, and it says what happened, where, on which build and on what
//! system. `crucible report` bundles the recent logs into one file to send.
//!
//! Real-time rule: nothing here may be called from the audio callback. Library log records
//! from threads marked with [`mark_realtime_thread`] are dropped, not written.
//!
//! Portability: this is a seam crate for one thing only, native crash capture, which lives in
//! `platform_windows.rs` and `platform_other.rs`. Everything else is portable.

pub mod codes;
mod session;
mod system;

#[cfg(windows)]
#[path = "platform_windows.rs"]
mod platform;
#[cfg(not(windows))]
#[path = "platform_other.rs"]
mod platform;

pub use codes::{Code, CodeExt, DawError, Severity, find_code};
pub use platform::{describe_exit, exception_name, quiet_command};
pub use session::{
    clock_before, dropped_realtime_records, error, data_dir, event, everything, file_stamp, finish, info, log_dirs, log_path, mark_realtime_thread, note, raw, report_dir,
    set_verbose, source, start, start_child, warn,
};
pub use system::{ProcessWatch, exe_fingerprint, process_memory_mb, system_summary};

/// For the tests of every crate: where one of them keeps its files. Not there yet, and another place
/// in every run. A test cannot always clean up after itself (the file of a loaded plugin is locked
/// until the program ends), so each run removes what runs of more than an hour ago left behind;
/// until 2026-12-23 nothing did, and there were 4,500 folders.
#[doc(hidden)]
pub fn test_folder(name: &str) -> std::path::PathBuf {
    static MINE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let mine = MINE.get_or_init(|| {
        let all = std::env::temp_dir().join("crucible-tests");
        for old in std::fs::read_dir(&all).into_iter().flatten().flatten() {
            let age = old.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if age.is_some_and(|a| a.as_secs() > 3600) {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
        all.join(std::process::id().to_string())
    });
    let dir = mine.join(name);
    let _ = std::fs::remove_dir_all(&dir);
    dir
}
