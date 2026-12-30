//! What Crucible asks of Windows for the program as a whole: not to go to sleep, not to slow the
//! program down, and whether it is the one the person is working in.

// PLATFORM: Windows only. macOS: IOPMAssertionCreateWithName and NSProcessInfo's
//   beginActivityWithOptions; NSWorkspace's frontmostApplication. Linux: a systemd-logind or
//   org.freedesktop.ScreenSaver inhibitor; nothing slows a program down; the window manager is asked.
// Callers use `hold` and `program_in_front` in lib.rs. Everything here ends with the process, whatever
// happens to it, and none of it needs administrator rights or changes a setting.

use std::sync::atomic::{AtomicPtr, Ordering::SeqCst};
use windows_sys::Win32::System::Power::{PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
    PROCESS_POWER_THROTTLING_STATE, POWER_REQUEST_CONTEXT_SIMPLE_STRING, ProcessPowerThrottling, REASON_CONTEXT, REASON_CONTEXT_0, SetProcessInformation,
};

/// The computer does not go to sleep by itself while this is on; the screen still may. A request, not
/// `SetThreadExecutionState`: that belongs to the thread that calls it, and commands run on many.
pub(crate) fn awake(on: bool) {
    static REQUEST: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    let mut handle = REQUEST.load(SeqCst);
    if handle.is_null() {
        if !on {
            return;
        }
        let mut why: Vec<u16> = "Crucible is playing, recording or exporting".encode_utf16().chain(Some(0)).collect();
        let context = REASON_CONTEXT { Version: 0, Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING, Reason: REASON_CONTEXT_0 { SimpleReasonString: why.as_mut_ptr() } };
        // SAFETY: the structure and its text outlive the call, which copies both. The handle is kept for
        // as long as the program runs.
        handle = unsafe { PowerCreateRequest(&context) };
        if handle.is_null() || handle as isize == -1 {
            crucible_diagnostics::info(format!("Windows takes no request to stay awake: {}", std::io::Error::last_os_error()));
            return;
        }
        REQUEST.store(handle, SeqCst);
    }
    // SAFETY: a handle from PowerCreateRequest, never closed.
    let done = unsafe { if on { PowerSetRequest(handle, PowerRequestSystemRequired) } else { PowerClearRequest(handle, PowerRequestSystemRequired) } };
    if done == 0 {
        crucible_diagnostics::info(format!("the request to stay awake could not be {}: {}", if on { "made" } else { "taken back" }, std::io::Error::last_os_error()));
    }
}

/// Windows runs a program whose window is minimised or covered on its slow cores, and lets its timers
/// drift. Not this one while this is on; otherwise as Windows sees fit.
pub(crate) fn full_speed(on: bool) {
    let what = PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
    let state = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: if on { what } else { 0 }, StateMask: 0 };
    // SAFETY: the structure is the one this class of information takes, and is only read.
    let done = unsafe { SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, (&raw const state).cast(), size_of_val(&state) as u32) };
    if done == 0 {
        crucible_diagnostics::info(format!("Windows may slow Crucible down in the background: {}", std::io::Error::last_os_error()));
    }
}

/// Whether the window in front is one of this program's: its own, a plugin's, a file picker.
pub(crate) fn in_front() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut owner = 0u32;
    // SAFETY: plain questions. With no window in front the handle is null, and nothing is filled in.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut owner);
        owner == GetCurrentProcessId()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read back from Windows itself: the program is not slowed down while it is held, and is Windows'
    /// business again afterwards.
    #[test]
    fn full_speed_is_asked_for_and_given_back() {
        use windows_sys::Win32::System::Threading::GetProcessInformation;
        let now = || {
            let mut s = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: 0, StateMask: 0 };
            // SAFETY: as in `full_speed`; this one is written to.
            let done = unsafe { GetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, (&raw mut s).cast(), size_of_val(&s) as u32) };
            (done != 0, s.ControlMask, s.StateMask)
        };
        let one = crate::hold(crate::Need::FullSpeed);
        let two = crate::hold(crate::Need::FullSpeed);
        drop(one);
        assert_eq!(now(), (true, PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, 0), "one still holds it");
        drop(two);
        assert_eq!(now(), (true, 0, 0));
        // This can only be asked for and taken back here: reading it needs administrator rights.
        drop(crate::hold(crate::Need::Awake));
        let _ = in_front(); // whatever is in front while the tests run
    }
}
