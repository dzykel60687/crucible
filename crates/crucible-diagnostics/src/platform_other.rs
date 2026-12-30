// PLATFORM: macOS and Linux placeholder. The Windows version is platform_windows.rs.
//   Still to do when the ports start: a native crash handler via sigaction for SIGSEGV, SIGBUS,
//   SIGILL, SIGFPE and SIGABRT, naming the faulting image with dladdr. Until then a plugin
//   crash on these systems ends the process with only the panic hook and the shell's report.
//   Ledger row: docs/03-platform-notes.md, "Crash capture".

use std::fs::File;
use std::path::PathBuf;

pub fn install_crash_handler(_log: Option<File>, _dump: Option<PathBuf>) {}

/// A command for a helper program that must not show a window of its own. Nothing special is
/// needed here: only Windows opens a console window for a console program started by a GUI one.
pub fn quiet_command(exe: &std::path::Path) -> std::process::Command {
    std::process::Command::new(exe)
}

/// Nothing is refused here because another program has it open.
pub fn is_held(_: &std::io::Error) -> bool {
    false
}

/// Still to do: `flock`, so that a second program finds out that the first still writes into it.
pub fn create_log(path: &std::path::Path) -> std::io::Result<File> {
    File::create(path)
}

pub fn blocked_hint(_: &std::io::Error) -> Option<&'static str> {
    None
}

/// Still to do for macOS: `SF_DATALESS` in `st_flags` (iCloud, OneDrive).
pub fn only_online(_: &std::path::Path) -> bool {
    false
}

#[doc(hidden)]
pub fn hold_for_test(path: &std::path::Path) -> std::io::Result<File> {
    File::open(path)
}

#[doc(hidden)]
pub fn link_for_test(folder: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(folder, link)
}

/// Whether this program has more rights than the person's file manager: only on Windows does that
/// stop files from being dragged in.
pub fn as_administrator() -> bool {
    false
}

/// Every length is shown.
pub const LONGEST_SHOWN: usize = usize::MAX;

pub fn showable(path: &std::path::Path) -> Option<PathBuf> {
    path.is_absolute().then(|| path.to_path_buf())
}

/// Still to do: macOS `open -R`, Linux `ShowItems` of org.freedesktop.FileManager1 (D-Bus).
pub fn show_in_folder(_: &std::path::Path) -> Result<(), String> {
    Err("not on this system yet".into())
}

/// Nothing to allow: X11 and macOS let a program raise its own window (Wayland wants a token; to do).
pub fn let_in_front(_process: u32) {}

pub fn exception_name(_code: u32) -> Option<&'static str> {
    None
}

/// Describe how a child process ended.
pub fn describe_exit(status: &std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            let name = match sig {
                4 => " (illegal instruction)",
                6 => " (abort)",
                7 | 10 => " (bus error)",
                8 => " (floating-point error)",
                9 => " (killed)",
                11 => " (segmentation fault: bad memory access)",
                _ => "",
            };
            return format!("killed by signal {sig}{name}");
        }
    }
    match status.code() {
        Some(c) => format!("exit code {c}"),
        None => "no exit code".into(),
    }
}

/// These systems show no error boxes of their own.
pub fn no_error_boxes(_child: bool) {}

/// Still to do: `libc::_exit`, which needs no clean-up of a plugin's.
pub fn end_now(code: i32) -> ! {
    std::process::exit(code)
}
