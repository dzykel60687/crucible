// PLATFORM: Windows only (user32 window calls, kernel32 thread and process calls).
//   macOS: close a window through AppleScript; suspend a thread with thread_suspend on the task
//   port; memory from `footprint`. Linux: xdotool or a portal call; SIGSTOP to the thread
//   (tgkill); memory from /proc/<pid>/smaps_rollup. Test tools only, never shipped.
//
// The GUI test's helpers (tools/gui-test.ts) and the memory measurement in
// docs/01-vision-and-priorities.md.

use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, LocalFree};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2};
use windows_sys::Win32::System::Threading::{GetThreadDescription, OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread, SuspendThread, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME};
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, FindWindowW, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};

pub fn run(cmd: &str, args: &[&str]) -> Result<u8, String> {
    match (cmd, args) {
        ("close-window", ["--pid", pid]) => close_main_window(pid.parse().map_err(|_| format!("'{pid}' is not a process id"))?),
        ("close-window", [title]) => close_window(title),
        ("window", [title]) => window(title, false),
        ("window", [title, "--minimize"]) => window(title, true),
        ("freeze-thread", [pid, name, seconds, freeze, every]) => {
            let n = |s: &str| s.parse::<u64>().map_err(|_| format!("'{s}' is not a number"));
            freeze_thread(n(pid)? as u32, name, n(seconds)?, n(freeze)?, n(every)?)
        }
        ("memory", [exe]) => memory(exe, 10),
        ("memory", [exe, seconds]) => memory(exe, seconds.parse().map_err(|_| format!("'{seconds}' is not a number"))?),
        _ => Err(format!("{cmd}: wrong arguments (devtool with none lists them)")),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Wait up to ten seconds for a top-level window with this exact title, ask it to close the way
/// its own X does, and say "closed" or "not found". Proves that Browse shows the real picker.
fn close_window(title: &str) -> Result<u8, String> {
    let t = wide(title);
    for _ in 0..50 {
        // SAFETY: a null class means any class; the title is a terminated UTF-16 string.
        let h = unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) };
        if !h.is_null() {
            std::thread::sleep(Duration::from_millis(400)); // let it finish opening, so the close is not lost
            // SAFETY: plain calls on a window handle; a stale one only makes them fail.
            let owned = unsafe { !GetWindow(h, GW_OWNER).is_null() };
            unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
            println!("{}", if owned { "closed (it had an owner)" } else { "closed" });
            return Ok(0);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("not found");
    Ok(1)
}

/// Say whether a window with this exact title is there, minimised, and has a minimise button;
/// with `minimize`, minimise it first, as its minimise button (or Win+Down) would.
fn window(title: &str, minimize: bool) -> Result<u8, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_STYLE, GetWindowLongPtrW, IsIconic, SW_MINIMIZE, ShowWindow, WS_MINIMIZEBOX};
    let t = wide(title);
    // SAFETY: as in `close_window`.
    let h = unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) };
    if h.is_null() {
        println!("not found");
        return Ok(1);
    }
    if minimize {
        unsafe { ShowWindow(h, SW_MINIMIZE) };
        std::thread::sleep(Duration::from_millis(300));
    }
    let style = unsafe { GetWindowLongPtrW(h, GWL_STYLE) };
    let has_box = style & WS_MINIMIZEBOX as isize != 0;
    let iconic = unsafe { IsIconic(h) } != 0;
    println!("minimized={} minimize-box={}", if iconic { "yes" } else { "no" }, if has_box { "yes" } else { "no" });
    Ok(0)
}

/// Ask a program's main window to close, as its title bar's X does: the first visible top-level
/// window of the process that has a title and no owner. Only that one: the web view inside
/// Crucible's window has windows of its own, and closing those broke it (2026-11-29).
fn close_main_window(pid: u32) -> Result<u8, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextLengthW;
    struct Find {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(h: HWND, data: LPARAM) -> i32 {
        // SAFETY: `data` is the `Find` below, alive for the whole of EnumWindows.
        let f = unsafe { &mut *(data as *mut Find) };
        let mut owner = 0u32;
        unsafe { GetWindowThreadProcessId(h, &mut owner) };
        if owner == f.pid && unsafe { IsWindowVisible(h) } != 0 && unsafe { GetWindow(h, GW_OWNER) }.is_null() && unsafe { GetWindowTextLengthW(h) } > 0 {
            f.found = Some(h);
            return 0; // found: stop looking
        }
        1
    }
    let mut f = Find { pid, found: None };
    // SAFETY: the callback only reads its own `Find`.
    unsafe { EnumWindows(Some(each), &mut f as *mut Find as LPARAM) };
    match f.found {
        Some(h) => {
            unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
            println!("asked the main window to close");
            Ok(0)
        }
        None => {
            println!("no main window");
            Ok(1)
        }
    }
}

/// A Toolhelp snapshot, closed when dropped.
struct Snapshot(HANDLE);
impl Snapshot {
    fn new(what: u32) -> Result<Snapshot, String> {
        // SAFETY: 0 = all processes.
        let h = unsafe { CreateToolhelp32Snapshot(what, 0) };
        if h == INVALID_HANDLE_VALUE { Err("no process snapshot".into()) } else { Ok(Snapshot(h)) }
    }
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Every thread of a process: (thread id).
fn threads(pid: u32) -> Result<Vec<u32>, String> {
    let s = Snapshot::new(TH32CS_SNAPTHREAD)?;
    let mut e = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    let mut out = Vec::new();
    // SAFETY: `e` is sized as the API asks.
    let mut ok = unsafe { Thread32First(s.0, &mut e) };
    while ok != 0 {
        if e.th32OwnerProcessID == pid {
            out.push(e.th32ThreadID);
        }
        ok = unsafe { Thread32Next(s.0, &mut e) };
    }
    Ok(out)
}

fn thread_name(h: HANDLE) -> String {
    let mut p: *mut u16 = std::ptr::null_mut();
    // SAFETY: the API allocates the string; it is freed below.
    if unsafe { GetThreadDescription(h, &mut p) } < 0 || p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) });
    unsafe { LocalFree(p.cast()) };
    name
}

/// Fault injection: freeze one named thread of a running program again and again, so the
/// playback queue runs dry and dropouts keep coming. Tests the window against the worst case
/// without needing a slow computer.
fn freeze_thread(pid: u32, name: &str, seconds: u64, freeze: u64, every: u64) -> Result<u8, String> {
    let mut found: HANDLE = std::ptr::null_mut();
    for tid in threads(pid)? {
        // SAFETY: plain open; a thread that has ended gives a null handle.
        let h = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION, 0, tid) };
        if h.is_null() {
            continue;
        }
        if thread_name(h) == name {
            found = h;
            break;
        }
        unsafe { CloseHandle(h) };
    }
    if found.is_null() {
        println!("no thread named '{name}' in process {pid}");
        return Ok(2);
    }
    let (end, mut n) = (Instant::now() + Duration::from_secs(seconds), 0);
    while Instant::now() < end {
        // SAFETY: the handle has suspend and resume rights; every suspend is resumed.
        unsafe { SuspendThread(found) };
        std::thread::sleep(Duration::from_millis(freeze));
        unsafe { ResumeThread(found) };
        n += 1;
        std::thread::sleep(Duration::from_millis(every.saturating_sub(freeze)));
    }
    unsafe { CloseHandle(found) };
    println!("froze the thread '{name}' {n} times");
    Ok(0)
}

/// Start a program, wait, and sum the private working set (the number Task Manager shows, and
/// the unit of the memory budget in docs/01-vision-and-priorities.md) over it and every process
/// it started: the window's WebView2 browser, GPU, renderer and utility processes.
fn memory(exe: &str, seconds: u64) -> Result<u8, String> {
    let mut child = std::process::Command::new(exe).spawn().map_err(|e| format!("{exe}: {e}"))?;
    std::thread::sleep(Duration::from_secs(seconds));
    let s = Snapshot::new(TH32CS_SNAPPROCESS)?;
    let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut all = Vec::new();
    // SAFETY: `e` is sized as the API asks.
    let mut ok = unsafe { Process32FirstW(s.0, &mut e) };
    while ok != 0 {
        let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
        all.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
        ok = unsafe { Process32NextW(s.0, &mut e) };
    }
    let mut tree = vec![child.id()];
    let mut grew = true;
    while grew {
        grew = false;
        for (id, parent, _) in &all {
            if tree.contains(parent) && !tree.contains(id) {
                tree.push(*id);
                grew = true;
            }
        }
    }
    let mut rows = Vec::new();
    for id in &tree {
        // SAFETY: query rights only; a process that has ended gives a null handle.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, *id) };
        if h.is_null() {
            continue;
        }
        let mut c = PROCESS_MEMORY_COUNTERS_EX2 { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32, ..Default::default() };
        let ok = unsafe { K32GetProcessMemoryInfo(h, (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX2).cast(), c.cb) };
        unsafe { CloseHandle(h) };
        if ok != 0 {
            let name = all.iter().find(|p| p.0 == *id).map_or(String::new(), |p| p.2.clone());
            rows.push((name, *id, c.PrivateWorkingSetSize as f64 / 1_048_576.0, c.PrivateUsage as f64 / 1_048_576.0));
        }
    }
    rows.sort_by(|a, b| b.2.total_cmp(&a.2));
    println!("{:<28} {:>7} {:>12} {:>11}", "process", "id", "TaskMgr MB", "commit MB");
    for (name, id, ws, commit) in &rows {
        println!("{name:<28} {id:>7} {ws:>12.1} {commit:>11.1}");
    }
    let (ws, commit): (f64, f64) = rows.iter().fold((0.0, 0.0), |a, r| (a.0 + r.2, a.1 + r.3));
    println!("Total: {ws:.0} MB as Task Manager counts it (private working set), {commit:.0} MB committed, {} processes", rows.len());
    let _ = child.kill();
    Ok(0)
}
