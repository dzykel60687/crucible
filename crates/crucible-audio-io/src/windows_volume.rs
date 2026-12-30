//! Windows' own volume and mute of an audio device: read, never set.

// PLATFORM: Windows only (IAudioEndpointVolume). macOS: kAudioDevicePropertyVolumeScalar and
//   kAudioDevicePropertyMute (CoreAudio). Linux: the node's volume and mute in PipeWire.
// The `wasapi` crate does not have this interface and hands out the device's COM pointer for it. The
// two calls are made through that, so that this crate does not need the `windows` crate itself.
// The interface's setters are left out below on purpose: nobody can call one by mistake.

use std::ffi::c_void;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Volume {
    pub muted: bool,
    /// 0 to 1, as Windows' slider shows it.
    pub level: f32,
    /// The device turns its sound down itself. Otherwise Windows does, and only for programs that share
    /// the device: in exclusive mode neither slider nor mute does anything.
    pub in_hardware: bool,
}

type Get<T> = unsafe extern "system" fn(*mut c_void, *mut T) -> i32;

/// IMMDevice, as far as it is needed.
#[repr(C)]
struct DeviceCalls {
    unknown: [usize; 3],
    activate: unsafe extern "system" fn(*mut c_void, *const Guid, u32, *const c_void, *mut *mut c_void) -> i32,
}

/// IAudioEndpointVolume (endpointvolume.h), in the order of its methods.
#[repr(C)]
struct VolumeCalls {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    _notify_and_set: [usize; 6],
    get_level: Get<f32>,
    _channels_and_set_mute: [usize; 5],
    get_mute: Get<i32>,
    _steps: [usize; 3],
    query_hardware: Get<u32>,
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);
const VOLUME: Guid = Guid(0x5cdf_2c82, 0x841e, 0x4546, [0x97, 0x22, 0x0c, 0xf7, 0x40, 0x78, 0x22, 0x9a]);
const CLSCTX_ALL: u32 = 23;
/// ENDPOINT_HARDWARE_SUPPORT_VOLUME.
const HARDWARE_VOLUME: u32 = 1;

/// `None` if Windows will not say. Call on the thread that has the device.
pub(crate) fn of(device: &wasapi::Device) -> Option<Volume> {
    // SAFETY: an IMMDevice is one COM pointer and nothing else; it is only looked at here, while
    // `device` keeps it alive.
    let raw: *mut c_void = unsafe { std::mem::transmute_copy(device.as_immdevice()) };
    let mut it: *mut c_void = std::ptr::null_mut();
    // SAFETY: COM's calling rules: the first word of an object is its table of methods, laid out as
    // above. Every out-pointer is valid, and the interface is released before this returns.
    unsafe {
        let device = *raw.cast::<*const DeviceCalls>();
        if ((*device).activate)(raw, &VOLUME, CLSCTX_ALL, std::ptr::null(), &mut it) < 0 || it.is_null() {
            return None;
        }
        let calls = *it.cast::<*const VolumeCalls>();
        let (mut level, mut muted, mut hardware) = (0.0f32, 0i32, 0u32);
        let fine = ((*calls).get_level)(it, &mut level) >= 0 && ((*calls).get_mute)(it, &mut muted) >= 0 && ((*calls).query_hardware)(it, &mut hardware) >= 0;
        ((*calls).release)(it);
        fine.then_some(Volume { muted: muted != 0, level, in_hardware: hardware & HARDWARE_VOLUME != 0 })
    }
}
