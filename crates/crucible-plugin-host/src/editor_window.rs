//! A plugin's own window, as the program's main window sees it.

// PLATFORM: SEAM 2, Windows today. The window itself is made by the host library (vst3-host's
// `PluginWindow`), as a top-level window that belongs to nobody. Here it is given an owner, the
// program's main window, which on Windows is what makes a window float above another one, stay
// out of the taskbar and minimise with it: how every other audio program shows a plugin. Its own
// minimise button is taken away: minimised alone, an owned window shrinks to a stub at the bottom
// of the screen that clicking the instrument did not bring back (Dzyan, 2026-11-29). It goes and
// comes back with Crucible's window instead.
//   macOS: `NSWindow.addChildWindow(_:ordered:)` on the main window, or a floating panel level.
//   Linux/X11: set `WM_TRANSIENT_FOR` to the main window.
// Until those are written a plugin's window on those systems is an ordinary separate window.

/// Make every plugin window on this thread that has no owner yet float above `owner`, the main
/// window's native handle, without a minimise button of its own. Call it on the thread that
/// opened the plugin's window, straight after. Returns the windows it took.
#[cfg(windows)]
pub fn float_above(owner: isize) -> Vec<isize> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::core::BOOL;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GW_OWNER, GWL_STYLE, GWLP_HWNDPARENT, GetClassNameW, GetWindow, GetWindowLongPtrW, SW_HIDE, SW_SHOW, SetWindowLongPtrW, ShowWindow, WS_MINIMIZEBOX};

    /// The class vst3-host registers for the windows it makes (its `window.rs`).
    const CLASS: &str = "VST3PluginWindow";

    struct Job {
        owner: isize,
        taken: Vec<isize>,
    }

    unsafe extern "system" fn each(window: HWND, job: LPARAM) -> BOOL {
        // SAFETY: `job` is the `Job` passed to EnumThreadWindows below, alive for the whole call;
        // `window` is a live window of this thread, handed over by the system.
        unsafe {
            let job = &mut *(job as *mut Job);
            let mut name = [0u16; 64];
            let n = GetClassNameW(window, name.as_mut_ptr(), name.len() as i32).max(0) as usize;
            if String::from_utf16_lossy(&name[..n]) == CLASS && GetWindow(window, GW_OWNER).is_null() {
                // An owner given to a window that is already showing takes effect in the taskbar
                // only when the window is shown again.
                ShowWindow(window, SW_HIDE);
                SetWindowLongPtrW(window, GWLP_HWNDPARENT, job.owner);
                SetWindowLongPtrW(window, GWL_STYLE, GetWindowLongPtrW(window, GWL_STYLE) & !(WS_MINIMIZEBOX as isize));
                ShowWindow(window, SW_SHOW);
                job.taken.push(window as isize);
            }
        }
        1
    }

    let mut job = Job { owner, taken: Vec::new() };
    // SAFETY: `each` matches the callback's signature and `job` outlives the call.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(each), &mut job as *mut Job as LPARAM) };
    job.taken
}

/// Bring a plugin's window back and in front: restored if it was minimised, then raised.
#[cfg(windows)]
pub fn bring_forward(window: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{BringWindowToTop, IsIconic, IsWindow, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow};
    let w = window as windows_sys::Win32::Foundation::HWND;
    // SAFETY: plain calls on a window handle; one that is gone only makes them fail.
    unsafe {
        if IsWindow(w) == 0 {
            return;
        }
        ShowWindow(w, if IsIconic(w) != 0 { SW_RESTORE } else { SW_SHOW });
        BringWindowToTop(w);
        SetForegroundWindow(w);
    }
}

#[cfg(not(windows))]
pub fn float_above(_owner: isize) -> Vec<isize> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn bring_forward(_window: isize) {}
