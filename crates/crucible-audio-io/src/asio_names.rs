//! What an ASIO driver calls its inputs ("In 1", "Loopback 2", "ADAT 5"), for the input menu
//! (Dzyan, 2026-12-22: "detect the physical input name on an input"), and which drivers there are.
//!
//! cpal knows these names and does not pass them on (its issue 879; a change meant for cpal 0.19 is
//! open, and this file goes when that ships). The ASIO SDK is already in the program through cpal, so
//! its own call is made here, on the driver cpal has loaded. Nothing can tell what is plugged in.

// PLATFORM: Windows with ASIO only. macOS: kAudioObjectPropertyElementName of each input channel
// (CoreAudio). Linux: the port names of JACK or PipeWire. Without either there are no names.

use std::ffi::{c_char, c_long};

/// `ASIOChannelInfo` (third-party/asiosdk/common/asio.h).
#[repr(C)]
struct ChannelInfo {
    channel: c_long,
    is_input: c_long,
    is_active: c_long,
    group: c_long,
    sample_type: c_long,
    name: [c_char; 32],
}
const _: () = assert!(size_of::<ChannelInfo>() == 52);

unsafe extern "C" {
    // The SDK is C++, so this is the function's C++ name.
    #[link_name = "\u{1}?ASIOGetChannelInfo@@YAJPEAUASIOChannelInfo@@@Z"]
    fn asio_get_channel_info(info: *mut ChannelInfo) -> c_long;
    // asio-sys's own C function around the SDK's driver list.
    fn get_driver_names(names: *mut *mut c_char, most: c_long) -> c_long;
}

/// The installed ASIO drivers, by the names and in the order cpal has them: the SDK reads both from
/// the registry (HKLM\SOFTWARE\ASIO) and loads none. cpal lists them by loading every one in turn, and
/// until 2026-12-28 so did Crucible, at every look at the Audio page: a stray one that crashes or
/// hangs took it along.
pub(crate) fn driver_names() -> Vec<String> {
    const MOST: usize = 100;
    // On a thread of its own: the SDK sets COM up on the one that asks, its own way.
    std::thread::spawn(|| {
        let mut names = vec![[0 as c_char; 32]; MOST];
        let mut at: Vec<*mut c_char> = names.iter_mut().map(|n| n.as_mut_ptr()).collect();
        // SAFETY: `MOST` places of 32 characters each, which is what the SDK is written for (and what
        // asio-sys gives it); it fills in as many as it returns.
        let n = unsafe { get_driver_names(at.as_mut_ptr(), MOST as c_long) };
        names[..(n.max(0) as usize).min(MOST)].iter().map(text).collect()
    })
    .join()
    .unwrap_or_default()
}

/// `ASE_OK` and `ASE_SUCCESS`: drivers answer with either.
const FINE: [c_long; 2] = [0, 0x3f48_47a0];

/// The loaded driver's names for its first `n` inputs, or nothing if it does not give one for each.
///
/// Call only on the thread that has just opened a stream of that driver: the stream keeps the driver
/// loaded, and nobody else asks it anything meanwhile. Never from its callback.
pub(crate) fn input_names(n: usize) -> Vec<String> {
    (0..n)
        .map(|k| {
            let mut info = ChannelInfo { channel: k as c_long, is_input: 1, is_active: 0, group: 0, sample_type: 0, name: [0; 32] };
            // SAFETY: the SDK's own structure, checked for its size above, and the call only fills it
            // in. With no driver loaded the SDK answers "not present" itself.
            let answer = unsafe { asio_get_channel_info(&mut info) };
            FINE.contains(&answer).then(|| text(&info.name)).filter(|t| !t.is_empty())
        })
        .collect::<Option<_>>()
        .unwrap_or_default()
}

/// A driver's text: up to the first zero, or all of it if there is none.
fn text(name: &[c_char; 32]) -> String {
    let bytes: Vec<u8> = name.iter().map(|c| *c as u8).take_while(|b| *b != 0).collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SDK's function is really the one called: with no driver loaded it says so.
    #[test]
    fn no_driver_no_names() {
        let _ = driver_names(); // whatever is installed here: it is asked, and nothing is loaded
        assert!(input_names(2).is_empty());
        assert!(input_names(0).is_empty());
    }

    #[test]
    fn a_name_without_an_end_is_taken_as_it_is() {
        let mut n = [0 as c_char; 32];
        for (d, s) in n.iter_mut().zip(b" Loopback 1 ") {
            *d = *s as c_char;
        }
        assert_eq!(text(&n), "Loopback 1");
        assert_eq!(text(&[b'x' as c_char; 32]), "x".repeat(32));
        assert_eq!(text(&[0; 32]), "");
    }
}
