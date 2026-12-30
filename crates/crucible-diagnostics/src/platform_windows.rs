// PLATFORM: Windows. Native crash capture, exit-status decoding, and what Windows says about files.
//   How: SetUnhandledExceptionFilter catches an exception nothing else handled (a plugin's
//   access violation, an uncaught C++ exception), names the module it happened in, writes a
//   minidump with MiniDumpWriteDump (dbghelp.dll, part of Windows) and lets the process end.
//   macOS equivalent: sigaction for SIGSEGV, SIGBUS, SIGILL, SIGFPE and SIGABRT, or a Mach
//     exception port; dladdr names the faulting image; dumps need an out-of-process helper.
//   Linux equivalent: sigaction for the same signals and dladdr; minidumps via a
//     breakpad-compatible writer if ever needed.
//   Ledger row: docs/03-platform-notes.md, "Crash capture".
// And two small questions about this program: administrator rights, and who may come to the front
// (ledger rows "Started as administrator" and "One window per person"). And a file shown in Explorer.
//
// Limits: a plugin may install its own filter and replace this one. A "fast fail"
// (exception 0xC0000409, which Rust's abort uses) skips filters entirely, so Rust-side failures
// are caught by the panic hook in session.rs instead.

use std::fs::File;
use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{HANDLE, HMODULE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION, MiniDumpWithIndirectlyReferencedMemory, MiniDumpWithThreadInfo,
    MiniDumpWithUnloadedModules, MiniDumpWriteDump, SetUnhandledExceptionFilter,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId};

struct Target {
    /// The session log (a second handle to it, so the handler never waits on a lock).
    log: Option<File>,
    dump: Option<PathBuf>,
}

static TARGET: OnceLock<Target> = OnceLock::new();
static IN_HANDLER: AtomicBool = AtomicBool::new(false);

/// No error box of Windows' own ("Bad Image", "there is no disk in the drive"): the error comes back to
/// the program, which says it in its own words. A box waits for a click, and held up a plugin scan
/// for a minute each (2026-12-28). Programs started from here inherit it. In a `child` that asks one
/// plugin, nor the box about a crash: the crash is reported to who started it.
/// macOS and Linux show no such boxes. Ledger row: "No error boxes".
pub fn no_error_boxes(child: bool) {
    use windows_sys::Win32::System::Diagnostics::Debug::{GetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode};
    // SAFETY: plain calls about this process alone.
    unsafe { SetErrorMode(GetErrorMode() | SEM_FAILCRITICALERRORS | if child { SEM_NOGPFAULTERRORBOX } else { 0 }) };
}

/// End this program here and now, without the clean-up that Windows and every loaded DLL would do
/// first: a plugin can hang in that too, and the program stays on, unseen. Everything that matters has
/// been written by then. macOS and Linux: `_exit`.
pub fn end_now(code: i32) -> ! {
    // SAFETY: this process ends in the call.
    unsafe { windows_sys::Win32::System::Threading::TerminateProcess(GetCurrentProcess(), code as u32) };
    std::process::abort()
}

/// Install the handler. `log`: where to describe the crash (also always stderr).
/// `dump`: where to write a minidump. Only the first call takes effect.
pub fn install_crash_handler(log: Option<File>, dump: Option<PathBuf>) {
    if TARGET.set(Target { log, dump }).is_ok() {
        // SAFETY: registering a valid `extern "system"` function as the top-level filter.
        unsafe {
            SetUnhandledExceptionFilter(Some(filter));
        }
    }
}

const EXCEPTION_EXECUTE_HANDLER: i32 = 1;

unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
    // A crash inside this handler must not loop.
    if IN_HANDLER.swap(true, Ordering::SeqCst) {
        return EXCEPTION_EXECUTE_HANDLER;
    }
    let Some(t) = TARGET.get() else { return EXCEPTION_EXECUTE_HANDLER };
    if info.is_null() {
        emit(t, "CRASH E9001 native exception with no details");
        return EXCEPTION_EXECUTE_HANDLER;
    }
    // SAFETY: Windows passes valid exception pointers to a top-level filter; checked non-null.
    let rec = unsafe { &*(*info).ExceptionRecord };
    let code = rec.ExceptionCode as u32;
    let addr = rec.ExceptionAddress as usize;

    let mut msg = format!(
        "CRASH E9001 The program crashed | native exception {code:#010X}: {}",
        exception_name(code).unwrap_or("unknown exception")
    );
    if code == 0xC000_0005 && rec.NumberParameters >= 2 {
        let op = match rec.ExceptionInformation[0] {
            0 => "reading",
            1 => "writing",
            8 => "executing",
            _ => "accessing",
        };
        msg.push_str(&format!(" ({op} address {:#x})", rec.ExceptionInformation[1]));
    }
    msg.push_str(&format!("\n  crashed in : {}", module_at(addr)));
    let thread = std::thread::current();
    // SAFETY: plain Win32 query with no arguments.
    let tid = unsafe { GetCurrentThreadId() };
    msg.push_str(&format!("\n  thread     : {} (id {tid})", thread.name().unwrap_or("unnamed")));
    emit(t, &msg);

    if let Some(dump) = &t.dump {
        match write_dump(dump, info) {
            Ok(()) => emit(t, &format!("  dump file  : {}", dump.display())),
            Err(e) => emit(t, &format!("  dump file  : could not be written: {e}")),
        }
    }
    emit(t, &format!("  help       : {}", crate::Code::NativeCrash.help()));
    // Best effort: symbols exist for Crucible's own code, plugins show as module + offset.
    let trace = std::backtrace::Backtrace::force_capture();
    emit(t, &format!("  stack (newest first, best effort):\n{trace}"));
    EXCEPTION_EXECUTE_HANDLER
}

fn emit(t: &Target, text: &str) {
    let line = format!("{} {text}\n", chrono::Local::now().format("%H:%M:%S%.3f"));
    if let Some(f) = &t.log {
        let mut f: &File = f;
        let _ = f.write_all(line.as_bytes());
    }
    let _ = std::io::stderr().write_all(line.as_bytes());
}

/// "C:\path\Plugin.vst3 + 0x1a2b3c" for an address inside a loaded module.
fn module_at(addr: usize) -> String {
    let mut module: HMODULE = std::ptr::null_mut();
    // SAFETY: FROM_ADDRESS treats the name argument as an address to look up; UNCHANGED_REFCOUNT
    // means nothing needs releasing.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            addr as *const u16,
            &mut module,
        )
    };
    if ok == 0 || module.is_null() {
        return format!("{addr:#x} (not inside any loaded module)");
    }
    let mut buf = [0u16; 1024];
    // SAFETY: buffer and its length are correct.
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let name = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    format!("{name} + {:#x}", addr.wrapping_sub(module as usize))
}

fn write_dump(path: &Path, info: *const EXCEPTION_POINTERS) -> Result<(), String> {
    let file = File::create(path).map_err(|e| e.to_string())?;
    let mei = MINIDUMP_EXCEPTION_INFORMATION {
        // SAFETY: plain Win32 query.
        ThreadId: unsafe { GetCurrentThreadId() },
        ExceptionPointers: info as *mut _,
        ClientPointers: 0,
    };
    let kind = MiniDumpWithThreadInfo | MiniDumpWithUnloadedModules | MiniDumpWithIndirectlyReferencedMemory;
    // SAFETY: valid process handle and id, an open writable file handle, and exception
    // information that lives for the duration of the call.
    let ok = unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            file.as_raw_handle() as HANDLE,
            kind,
            &mei,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok == 0 { Err(std::io::Error::last_os_error().to_string()) } else { Ok(()) }
}

// Declared here: windows-sys has them behind two more of its features.
#[link(name = "advapi32")]
unsafe extern "system" {
    fn GetTokenInformation(token: HANDLE, class: i32, into: *mut core::ffi::c_void, size: u32, needed: *mut u32) -> i32;
}
#[link(name = "user32")]
unsafe extern "system" {
    fn AllowSetForegroundWindow(process: u32) -> i32;
}

/// Whether this program was started with "Run as administrator", above the rights Explorer has:
/// Windows then lets no file be dragged in from it. Not on a PC with that split switched off, where
/// Explorer has the same rights.
pub fn as_administrator() -> bool {
    const THIS_PROCESS: HANDLE = -4isize as HANDLE; // GetCurrentProcessToken()
    const ELEVATION_TYPE: i32 = 18; // TokenElevationType
    const FULL: i32 = 2; // TokenElevationTypeFull
    let (mut kind, mut needed) = (0i32, 0u32);
    // SAFETY: the token is the documented constant for this process, and `kind` is the four bytes asked for.
    let ok = unsafe { GetTokenInformation(THIS_PROCESS, ELEVATION_TYPE, (&raw mut kind).cast(), 4, &mut needed) };
    ok != 0 && kind == FULL
}

/// Let the program `process` bring its own window to the front, which Windows allows only to the
/// program in use: this one, just started by the person.
pub fn let_in_front(process: u32) {
    // SAFETY: a plain call; for a process that is gone it only fails.
    unsafe { AllowSetForegroundWindow(process) };
}

/// Explorer takes no longer paths, in characters.
pub const LONGEST_SHOWN: usize = 259;

/// The path as Explorer takes it, if it is a full one: from a drive's letter or a share on. Without the
/// `\\?\` other programs put in front; and never a device (`\\.\`).
pub fn showable(path: &Path) -> Option<PathBuf> {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(p)) = path.components().next().filter(|_| path.is_absolute()) else { return None };
    let rest = path.components().skip(1).collect::<PathBuf>();
    let front = match p.kind() {
        Prefix::Disk(d) | Prefix::VerbatimDisk(d) => format!("{}:", char::from(d)),
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => format!(r"\\{}\{}", server.to_string_lossy(), share.to_string_lossy()),
        _ => return None,
    };
    let mut whole = std::ffi::OsString::from(front);
    whole.push(rest);
    Some(whole.into())
}

/// Have Explorer open the folder `item` is in, with the item marked. A call for the shell and no command
/// line, so nothing in a name means anything to it and nothing can be started by it. It wants a thread of
/// its own (COM), and can take as long as Explorer does.
/// macOS: `open -R`; Linux: `ShowItems` of org.freedesktop.FileManager1. Ledger row: "Show in Explorer".
pub fn show_in_folder(item: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
    let wide: Vec<u16> = item.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` ends in a zero and outlives the call; the item list is freed once; and COM is let go of
    // on the thread that took it, only if it was taken.
    let result = unsafe {
        let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let list = ILCreateFromPathW(wide.as_ptr());
        let r = if list.is_null() { 0x8007_0002_u32.cast_signed() } else { SHOpenFolderAndSelectItems(list, 0, std::ptr::null(), 0) };
        if !list.is_null() {
            ILFree(list);
        }
        if com >= 0 {
            CoUninitialize();
        }
        r
    };
    if result >= 0 { Ok(()) } else { Err(std::io::Error::from_raw_os_error(result).to_string()) }
}

/// Plain-English names for the Windows exception and exit codes that matter here.
pub fn exception_name(code: u32) -> Option<&'static str> {
    Some(match code {
        0xC000_0005 => "access violation (bad memory access)",
        0xC000_0006 => "in-page error (a file on disk or the network could not be read)",
        0xC000_0017 => "out of memory",
        0xC000_001D => "illegal instruction (code built for a newer CPU?)",
        0xC000_008E => "floating-point divide by zero",
        0xC000_0090 => "invalid floating-point operation",
        0xC000_0094 => "integer divide by zero",
        0xC000_0095 => "integer overflow",
        0xC000_0096 => "privileged instruction",
        0xC000_00FD => "stack overflow",
        0xC000_0135 => "a required DLL was not found",
        0xC000_0139 => "a required function was missing from a DLL",
        0xC000_0142 => "a DLL failed to initialise",
        0xC000_013A => "stopped by Ctrl+C or the console window closing",
        0xC000_0374 => "heap corruption",
        0xC000_0409 => "deliberate fast exit (Rust abort, or a security check found memory corruption)",
        0xE06D_7363 => "unhandled C++ exception",
        0x8000_0003 => "breakpoint (a debug check in the code)",
        0x4001_0004 => "terminated by a debugger or another program",
        _ => return None,
    })
}

/// A command for a helper program that must not show a window of its own.
///
/// A console program started by a GUI program gets a console window, which would flash on
/// screen. CREATE_NO_WINDOW starts it without one; its output is still readable through pipes.
/// macOS and Linux need nothing (platform_other.rs). Ledger row: "Hidden helper process".
pub fn quiet_command(exe: &Path) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut c = std::process::Command::new(exe);
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

/// Whether a file was refused because another program has it open just now: ERROR_ACCESS_DENIED (what a
/// rename over a file in use gives), ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION. macOS and Linux
/// refuse nothing for that reason. Ledger row: "Files in use, files only online".
pub fn is_held(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// A session's log. While it is open others may read it, but not move or delete it: a second Crucible finds
/// out that way that the first one still writes into it. macOS and Linux: `flock`, when the ports start.
pub fn create_log(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const READ_AND_WRITE: u32 = 1 | 2; // FILE_SHARE_READ, FILE_SHARE_WRITE, not FILE_SHARE_DELETE
    std::fs::OpenOptions::new().create(true).write(true).truncate(true).share_mode(READ_AND_WRITE).open(path)
}

/// What else it may be when Windows refuses to make a new file in a folder that is there. Its
/// protection against ransomware answers "access is denied" or even "file not found".
pub fn blocked_hint(e: &std::io::Error) -> Option<&'static str> {
    matches!(e.raw_os_error(), Some(2 | 5)).then_some(
        "If you can put files there yourself, Windows may be keeping Crucible out: Windows Security, Virus & threat protection, Ransomware protection, Allow an app through Controlled folder access",
    )
}

/// Whether a file's name is here and its content is not: OneDrive and the like fetch it when it is
/// first read. Asking does not fetch it. macOS: `SF_DATALESS` in `st_flags`; Linux has no such thing.
pub fn only_online(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0)
}

/// For tests: a file as a program has it that shares nothing, until this is dropped.
#[doc(hidden)]
pub fn hold_for_test(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).share_mode(0).open(path)
}

/// For tests: a second path to a folder, as a share has with a letter and without. (A junction, which needs
/// no administrator rights, as a symbolic link would.)
#[doc(hidden)]
pub fn link_for_test(folder: &Path, link: &Path) -> std::io::Result<()> {
    let made = quiet_command(Path::new("cmd")).args(["/d", "/c", "mklink", "/J"]).arg(link).arg(folder).output()?;
    if made.status.success() { Ok(()) } else { Err(std::io::Error::other(String::from_utf8_lossy(&made.stderr).into_owned())) }
}

/// Describe how a child process ended, decoding Windows exception codes.
pub fn describe_exit(status: &std::process::ExitStatus) -> String {
    match status.code() {
        Some(c) => {
            let u = c as u32;
            match exception_name(u) {
                Some(n) => format!("exit code {u:#010X}: {n}"),
                None if u >= 0xC000_0000 => format!("exit code {u:#010X} (a Windows error status)"),
                None => format!("exit code {c}"),
            }
        }
        None => "no exit code".into(),
    }
}

#[cfg(test)]
mod tests {
    //! The crash path is tested by re-running this test binary as a child that installs the
    //! handler and then raises an access violation.

    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::RaiseException;

    const HELPER_ENV: &str = "RUST_DAW_CRASH_HELPER";

    #[test]
    #[ignore = "child-process helper, run by crash_is_logged_and_dumped"]
    fn helper_crash() {
        let Some(dir) = std::env::var_os(HELPER_ENV) else { return };
        let dir = PathBuf::from(dir);
        let log = File::create(dir.join("crash.txt")).unwrap();
        install_crash_handler(Some(log), Some(dir.join("crash.dmp")));
        let args = [1usize, 0x10];
        // SAFETY: raising a non-continuable exception on purpose; the filter ends the process.
        unsafe { RaiseException(0xC000_0005, 1, 2, args.as_ptr()) };
    }

    #[test]
    fn only_full_paths_are_shown() {
        let shown = |p: &str| showable(Path::new(p)).map(|p| p.to_string_lossy().into_owned());
        for (given, takes) in [
            (r#"C:\Songs\Take 1, "best" & 100%.wav"#, Some(r#"C:\Songs\Take 1, "best" & 100%.wav"#)),
            ("c:/Songs/a.wav", Some(r"C:\Songs\a.wav")),
            (r"\\?\C:\Songs\a.wav", Some(r"C:\Songs\a.wav")),
            (r"\\server\share\a.wav", Some(r"\\server\share\a.wav")),
            (r"\\?\UNC\server\share\a.wav", Some(r"\\server\share\a.wav")),
            (r"\\.\PhysicalDrive0", None),
            (r"\\.\C:\a.wav", None),
            (r"\\?\Volume{0}\a.wav", None),
            ("C:a.wav", None),
            (r"\Songs\a.wav", None),
            ("a.wav", None),
            ("shell:startup", None),
            ("https://example.org", None),
            ("", None),
        ] {
            assert_eq!(shown(given).as_deref(), takes, "{given}");
        }
        // Nothing is opened for what is not there.
        assert!(show_in_folder(Path::new(r"C:\no such folder\at all.wav")).is_err());
    }

    /// The mark of a file that is only online can be set on an ordinary file.
    #[test]
    fn a_file_that_is_only_online_is_told_apart() {
        let dir = crate::test_folder("only-online");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("take.wav");
        std::fs::write(&file, "x").unwrap();
        assert!(!only_online(&file) && !only_online(&dir) && !only_online(&dir.join("none")));
        let mark = std::process::Command::new("attrib").arg("+O").arg(&file).status().unwrap();
        assert!(mark.success() && only_online(&file));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_running_programs_log_is_left_alone() {
        let dir = crate::test_folder("logs");
        std::fs::create_dir_all(&dir).unwrap();
        let open = |text: &str| {
            let (mut f, path) = crate::session::open_log_in(&dir, "app").unwrap();
            f.write_all(text.as_bytes()).unwrap();
            (f, path.file_name().unwrap().to_str().unwrap().to_string())
        };
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        let (first, name) = open("the first, which hangs");
        assert_eq!(name, "app.log");
        let second = open("second");
        let third = open("third");
        assert_eq!((second.1.as_str(), third.1.as_str(), read("app.log").as_str()), ("app-2.log", "app-3.log", "the first, which hangs"));
        drop((first, second, third));
        let next = open("next");
        assert_eq!((next.1.as_str(), read("app.previous.log").as_str(), read("app-2.log").as_str()), ("app.log", "the first, which hangs", "second"));
        drop(next);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crash_is_logged_and_dumped() {
        let dir = crate::test_folder("crash-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["platform::tests::helper_crash", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
            .env(HELPER_ENV, &dir)
            .output()
            .unwrap();

        assert_eq!(out.status.code().map(|c| c as u32), Some(0xC000_0005), "{out:?}");
        assert!(describe_exit(&out.status).contains("access violation"));
        let log = std::fs::read_to_string(dir.join("crash.txt")).unwrap();
        assert!(log.contains("CRASH E9001"), "{log}");
        assert!(log.contains("writing address 0x10"), "{log}");
        assert!(log.contains("crashed in : ") && log.to_lowercase().contains(".dll"), "{log}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("CRASH E9001"));
        let dump = std::fs::metadata(dir.join("crash.dmp")).unwrap();
        assert!(dump.len() > 1000, "dump is {} bytes", dump.len());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
