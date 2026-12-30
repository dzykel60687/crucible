//! Counts how often each device came or went, so that a keyboard that was away for a moment is known
//! to be another connection: its port has the same id before and after.

// PLATFORM: Windows only (CM_Register_Notification: no window, no administrator rights).
//   macOS: MIDIClientCreate's notification callback (kMIDIMsgObjectAdded, kMIDIMsgObjectRemoved).
//   Linux: the ALSA sequencer's announce port (SND_SEQ_EVENT_PORT_START and _EXIT).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex, Once};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL, CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER,
    CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES, CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification, CR_SUCCESS, HCMNOTIFICATION,
};

/// By the device's path in small letters, which is what WinMM gives as a port's id.
static SEEN: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Mutex::default);

/// Windows calls this on a thread of its own.
unsafe extern "system" fn noticed(_: HCMNOTIFICATION, _: *const c_void, action: CM_NOTIFY_ACTION, data: *const CM_NOTIFY_EVENT_DATA, size: u32) -> u32 {
    if action != CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL && action != CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL {
        return 0;
    }
    // SAFETY: for these two actions the data holds the device's path, as UTF-16 that ends with a zero
    // and never reaches beyond the `size` bytes the structure has in all.
    let path = unsafe {
        let first = &raw const (*data).u.DeviceInterface.SymbolicLink;
        let room = (data as usize + size as usize).saturating_sub(first as usize) / 2;
        let all = std::slice::from_raw_parts(first.cast::<u16>(), room);
        String::from_utf16_lossy(&all[..all.iter().position(|c| *c == 0).unwrap_or(room)])
    };
    *SEEN.lock().unwrap_or_else(|p| p.into_inner()).entry(path.to_lowercase()).or_default() += 1;
    0 // ERROR_SUCCESS
}

/// How often the device with this path has come or gone since the program first asked.
pub fn of(path: &str) -> u64 {
    static LISTEN: Once = Once::new();
    LISTEN.call_once(|| {
        let mut filter = CM_NOTIFY_FILTER { cbSize: size_of::<CM_NOTIFY_FILTER>() as u32, Flags: CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES, FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, ..Default::default() };
        filter.Reserved = 0;
        let mut handle: HCMNOTIFICATION = Default::default();
        // SAFETY: the filter is only read during the call, and the callback is a function that stays for
        // as long as the program runs, as the registration does.
        let answer = unsafe { CM_Register_Notification(&filter, std::ptr::null(), Some(noticed), &mut handle) };
        if answer != CR_SUCCESS {
            crucible_diagnostics::info(format!("a keyboard that is unplugged for less than two seconds will not be noticed: Windows answered {answer}"));
        }
    });
    SEEN.lock().unwrap_or_else(|p| p.into_inner()).get(&path.to_lowercase()).copied().unwrap_or(0)
}
