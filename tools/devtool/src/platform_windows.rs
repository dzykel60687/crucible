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
        ("size-window", ["--pid", pid, size @ ..]) => size_main_window(pid.parse().map_err(|_| format!("'{pid}' is not a process id"))?, size),
        ("close-window", [title]) => close_window(title),
        ("press", [title, answer]) => press(title, answer),
        ("place", ["--pid", pid]) => place(pid.parse().map_err(|_| format!("'{pid}' is not a process id"))?),
        ("wheel", ["--pid", pid, at @ ..]) => wheel(pid.parse().map_err(|_| format!("'{pid}' is not a process id"))?, at),
        ("answer-picker", [title, text]) => answer_picker(title, text),
        ("hidden", [program, args @ ..]) => hidden(program, args),
        ("window", [title]) => window(title, false),
        ("window", [title, "--minimize"]) => window(title, true),
        ("window", [title, "--space"]) => space(title),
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

/// The space bar in a window, as Windows would deliver it. Not the keyboard: the person's own keys are
/// left alone.
fn space(title: &str) -> Result<u8, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{WM_KEYDOWN, WM_KEYUP};
    let t = wide(title);
    // SAFETY: a terminated name; messages to a window, which fail if it is gone.
    unsafe {
        let h = FindWindowW(std::ptr::null(), t.as_ptr());
        if h.is_null() {
            println!("no such window");
            return Ok(1);
        }
        PostMessageW(h, WM_KEYDOWN, 0x20, 1);
        PostMessageW(h, WM_KEYUP, 0x20, 0xC000_0001);
    }
    println!("pressed");
    Ok(0)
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

/// Wait up to a minute for the system's own question (a message box) with this title, and press one
/// of its buttons. Prints what it asked.
fn press(title: &str, answer: &str) -> Result<u8, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetDlgItemTextW, WM_COMMAND};
    let id = match answer {
        "yes" => 6,
        "no" => 7,
        "cancel" => 2,
        other => return Err(format!("'{other}' is not yes, no or cancel")),
    };
    let (class, t) = (wide("#32770"), wide(title));
    for _ in 0..300 {
        // SAFETY: both names are terminated UTF-16 strings.
        let h = unsafe { FindWindowW(class.as_ptr(), t.as_ptr()) };
        if !h.is_null() {
            std::thread::sleep(Duration::from_millis(300));
            let mut text = [0u16; 1000];
            // SAFETY: plain calls on a window handle; the buffer's size is given. 0xFFFF is the text of a
            // message box, whatever language Windows is in.
            let n = unsafe { GetDlgItemTextW(h, 0xFFFF, text.as_mut_ptr(), text.len() as i32) } as usize;
            unsafe { PostMessageW(h, WM_COMMAND, id, 0) };
            println!("pressed {answer}: {}", String::from_utf16_lossy(&text[..n]).replace(['\r', '\n'], " "));
            return Ok(0);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("no such question");
    Ok(1)
}

/// Where a program's main window is: "x y width height", and "maximized" or "minimized".
fn place(pid: u32) -> Result<u8, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsZoomed};
    let h = main_window(pid).ok_or("it has no window")?;
    let mut r = windows_sys::Win32::Foundation::RECT::default();
    // SAFETY: plain calls on a window handle; `r` is written by the first.
    unsafe {
        GetWindowRect(h, &mut r);
        println!("{} {} {} {}{}", r.left, r.top, r.right - r.left, r.bottom - r.top, if IsZoomed(h) != 0 { " maximized" } else if IsIconic(h) != 0 { " minimized" } else { "" });
    }
    Ok(0)
}

/// Turn the wheel over a point of the page as Windows itself tells the web view of it. The debugging
/// port cannot stand in for that: it hands the page the pixels it is given, and how many a notch is
/// depends on the interface size and on Windows' own setting. Touches neither the mouse nor another
/// window.
fn wheel(pid: u32, at: &[&str]) -> Result<u8, String> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, WM_MOUSEWHEEL};
    let n: Vec<i32> = at.iter().map(|s| s.parse().map_err(|_| format!("'{s}' is not a number"))).collect::<Result<_, _>>()?;
    let [x, y, delta] = n[..] else { return Err("wheel: x, y and how far".into()) };
    let mut h = main_window(pid).ok_or("it has no window")?;
    let mut p = POINT { x, y };
    let class = wide("Chrome_WidgetWin_1");
    // SAFETY: plain calls on window handles, and a terminated name. The web view's own window lies in a
    // few others; what lies in that one hands it the wheel a second time.
    unsafe {
        ClientToScreen(h, &mut p);
        loop {
            let own = FindWindowExW(h, std::ptr::null_mut(), class.as_ptr(), std::ptr::null());
            if !own.is_null() {
                h = own;
                break;
            }
            h = FindWindowExW(h, std::ptr::null_mut(), std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return Err("it has no web view".into());
            }
        }
        PostMessageW(h, WM_MOUSEWHEEL, ((delta as u32) << 16) as usize, ((p.y as u32) << 16 | (p.x as u32 & 0xFFFF)) as LPARAM);
    }
    println!("turned");
    Ok(0)
}

/// Run a program on a desktop of its own that is never shown, and end with its exit code. Its windows,
/// and those of whatever it starts, are real ones and work as usual, but nobody at the computer sees
/// them or loses the keyboard to them (his word, 2026-12-28: "your app is being a little intrusive").
/// Everything it started ends with it, also when this is stopped.
fn hidden(program: &str, args: &[&str]) -> Result<u8, String> {
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject};
    use windows_sys::Win32::System::StationsAndDesktops::CreateDesktopW;
    use windows_sys::Win32::System::Threading::{CREATE_SUSPENDED, CreateProcessW, GetExitCodeProcess, INFINITE, PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject};
    const GENERIC_ALL: u32 = 0x1000_0000;
    let failed = |what: &str| format!("{what}: {}", std::io::Error::last_os_error());
    let name = wide(&format!("crucible-tests-{}", std::process::id()));
    // SAFETY: a terminated name, defaults for the rest. It goes when the last program on it ends.
    if unsafe { CreateDesktopW(name.as_ptr(), std::ptr::null(), std::ptr::null(), 0, GENERIC_ALL, std::ptr::null()) }.is_null() {
        return Err(failed("a second desktop could not be made"));
    }
    // SAFETY: zero is right for every field left out; the sizes are the types' own.
    let (mut info, mut process): (STARTUPINFOW, PROCESS_INFORMATION) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    info.cb = size_of::<STARTUPINFOW>() as u32;
    info.lpDesktop = name.as_ptr().cast_mut();
    let quoted = |a: &str| if a.is_empty() || a.contains([' ', '\t', '"']) { format!("\"{}\"", a.replace('"', "\\\"")) } else { a.to_string() };
    let mut line = wide(&std::iter::once(program).chain(args.iter().copied()).map(quoted).collect::<Vec<_>>().join(" "));
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
        // Its output goes where ours goes: a console program gets our console, and our handles if they are files.
        if CreateProcessW(std::ptr::null(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 1, CREATE_SUSPENDED, std::ptr::null(), std::ptr::null(), &info, &mut process) == 0 {
            return Err(failed(program));
        }
        AssignProcessToJobObject(job, process.hProcess);
        ResumeThread(process.hThread);
        WaitForSingleObject(process.hProcess, INFINITE);
        let mut code = 1;
        GetExitCodeProcess(process.hProcess, &mut code);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        CloseHandle(job); // and with it whatever is still running
        Ok(code.min(255) as u8)
    }
}

/// Work Windows' own file window the way a person does who types the path: wait for it, put the text
/// into its name box, press its button. No mouse and no focus, so whoever uses the computer
/// notices only a window that comes and goes. A question it asks (a file that is there already) is
/// answered with its first button. Says what happened to it.
fn answer_picker(title: &str, text: &str) -> Result<u8, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{BM_CLICK, EnumChildWindows, GetClassNameW, GetDlgCtrlID, GetDlgItem, GetParent, IDOK, IsWindow, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COMMAND, WM_GETTEXTLENGTH, WM_SETTEXT};
    let class = |h: HWND| {
        let mut b = [0u16; 64];
        // SAFETY: the buffer's own length is given.
        let n = unsafe { GetClassNameW(h, b.as_mut_ptr(), b.len() as i32) };
        String::from_utf16_lossy(&b[..n.max(0) as usize])
    };
    unsafe extern "system" fn each(h: HWND, data: LPARAM) -> i32 {
        // SAFETY: `data` is the vector below, alive for the whole of EnumChildWindows.
        unsafe { &mut *(data as *mut Vec<HWND>) }.push(h);
        1
    }
    // The name box: 1148 (Open), 1152 (a folder) and 1001 (Save as) have been its numbers since Vista;
    // the box itself is an Edit in it, or it is one.
    let name_box = |dialog: HWND| {
        let mut all: Vec<HWND> = Vec::new();
        // SAFETY: as above.
        unsafe { EnumChildWindows(dialog, Some(each), &mut all as *mut Vec<HWND> as LPARAM) };
        all.into_iter().filter(|h| class(*h) == "Edit" && unsafe { IsWindowVisible(*h) } != 0).find(|h| {
            let mut at = *h;
            while !at.is_null() && at != dialog {
                if [1148, 1152, 1001].contains(&unsafe { GetDlgCtrlID(at) }) {
                    return true;
                }
                at = unsafe { GetParent(at) };
            }
            false
        })
    };
    let (t, words, dialog_class) = (wide(title), wide(text), wide("#32770"));
    let since = Instant::now();
    let (dialog, edit) = loop {
        // SAFETY: terminated UTF-16 strings.
        let h = unsafe { FindWindowW(dialog_class.as_ptr(), t.as_ptr()) };
        if !h.is_null()
            && unsafe { IsWindowVisible(h) } != 0
            && let Some(edit) = name_box(h)
        {
            break (h, edit);
        }
        if since.elapsed() > Duration::from_secs(15) {
            println!("{}", if h.is_null() { "not found" } else { "it has no box for a name" });
            return Ok(1);
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    std::thread::sleep(Duration::from_millis(500)); // it fills itself in while it opens
    let mut done = 0;
    // SAFETY: the text outlives the call; a window that hangs is given up after two seconds.
    unsafe { SendMessageTimeoutW(edit, WM_SETTEXT, 0, words.as_ptr() as LPARAM, SMTO_ABORTIFHUNG, 2000, &mut done) };
    std::thread::sleep(Duration::from_millis(200));
    let mut length = 0;
    unsafe { SendMessageTimeoutW(edit, WM_GETTEXTLENGTH, 0, 0, SMTO_ABORTIFHUNG, 2000, &mut length) };
    println!("typed {length} characters");
    // Its button is clicked, not told: a folder window goes into the folder on a bare OK.
    let press = || unsafe {
        let button = GetDlgItem(dialog, IDOK);
        if button.is_null() { PostMessageW(dialog, WM_COMMAND, IDOK as usize, 0) } else { PostMessageW(button, BM_CLICK, 0, 0) }
    };
    press();
    // A question over it, owned by it: "Replace?", "not found".
    for i in 0..60 {
        std::thread::sleep(Duration::from_millis(100));
        if i == 20 {
            press(); // it went into the folder all the same: now it takes it
        }
        if unsafe { IsWindow(dialog) } == 0 || unsafe { IsWindowVisible(dialog) } == 0 {
            println!("closed");
            return Ok(0);
        }
        if let Some(asks) = owned_by(dialog) {
            println!("it asked");
            std::thread::sleep(Duration::from_millis(300));
            // Yes, or OK. It is a task dialog, whose buttons are pressed by TDM_CLICK_BUTTON.
            const TDM_CLICK_BUTTON: u32 = 0x0400 + 102;
            for button in [6, IDOK as usize] {
                unsafe { PostMessageW(asks, TDM_CLICK_BUTTON, button, 0) };
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    }
    println!("still open");
    unsafe { PostMessageW(dialog, WM_CLOSE, 0, 0) };
    Ok(1)
}

/// A visible top-level window that belongs to this one.
fn owned_by(owner: HWND) -> Option<HWND> {
    struct Find {
        owner: HWND,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(h: HWND, data: LPARAM) -> i32 {
        // SAFETY: `data` is the `Find` below, alive for the whole of EnumWindows.
        let f = unsafe { &mut *(data as *mut Find) };
        if unsafe { GetWindow(h, GW_OWNER) } == f.owner && unsafe { IsWindowVisible(h) } != 0 {
            f.found = Some(h);
            return 0;
        }
        1
    }
    let mut f = Find { owner, found: None };
    // SAFETY: the callback only reads its own `Find`.
    unsafe { EnumWindows(Some(each), &mut f as *mut Find as LPARAM) };
    f.found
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

/// A program's main window: the first visible top-level window of the process that has a title and
/// no owner. Only that one: the web view inside Crucible's window has windows of its own, and
/// closing those broke it (2026-11-29).
fn main_window(pid: u32) -> Option<HWND> {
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
    f.found
}

/// Make a program's main window so many pixels wide and high, as a drag of its corner does, or
/// maximise it. Says how big it is then: it has a smallest size, and the screen a largest.
fn size_main_window(pid: u32, size: &[&str]) -> Result<u8, String> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, SW_MAXIMIZE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos, ShowWindow};
    let Some(h) = main_window(pid) else {
        println!("no main window");
        return Ok(1);
    };
    let n = |s: &str| s.parse::<i32>().map_err(|_| format!("'{s}' is not a number"));
    match size {
        // SAFETY: plain calls on a window handle; a stale one only makes them fail.
        ["maximize"] => drop(unsafe { ShowWindow(h, SW_MAXIMIZE) }),
        [w, high] => {
            let (w, high) = (n(w)?, n(high)?);
            unsafe {
                ShowWindow(h, SW_SHOWNOACTIVATE);
                SetWindowPos(h, std::ptr::null_mut(), 0, 0, w, high, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        _ => return Err("size-window: a width and a height, or maximize".into()),
    }
    std::thread::sleep(Duration::from_millis(200));
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetWindowRect(h, &mut r) };
    println!("{}x{}", r.right - r.left, r.bottom - r.top);
    Ok(0)
}

/// Ask a program's main window to close, as its title bar's X does.
fn close_main_window(pid: u32) -> Result<u8, String> {
    match main_window(pid) {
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
