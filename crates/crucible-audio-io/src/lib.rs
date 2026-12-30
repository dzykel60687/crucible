//! SEAM 1: audio devices.
//!
//! Everything that talks to the operating system's audio APIs lives in this crate: it lists the
//! devices, notices changes, and opens outputs and inputs. Callers see plain data types, never
//! cpal, WASAPI or ASIO.

// PLATFORM: portable today. Enumeration goes through cpal, which wraps
//   Windows: WASAPI (and ASIO, when the "asio" cargo feature is enabled)
//   macOS:   CoreAudio
//   Linux:   ALSA, and PulseAudio / PipeWire / JACK behind cpal features
// Windows-specific modules of this crate:
//   - wasapi_exclusive.rs: WASAPI exclusive mode (cpal 0.18.2 only does shared mode, T2).
//   - wasapi_endpoints.rs: the device list with rates and users, and plug detection.
//   - asio_names.rs: which ASIO drivers there are, and what one calls its inputs (D-061).
//   - windows_volume.rs: Windows' own volume and mute of a device, read only.
//   - windows_power.rs: staying awake and at full speed, and which program is in front.
// ASIO streams and shared-mode streams go through cpal (output.rs). The "asio" feature needs
// the ASIO SDK and LLVM at build time, see .cargo/config.toml (D-035).
//
// Errors carry crucible_diagnostics codes (E2xxx), so every failure is searchable in the logs.

use cpal::traits::{DeviceTrait, HostTrait};
use crucible_diagnostics::DawError;
use serde::Serialize;

#[cfg(all(windows, feature = "asio"))]
mod asio_names;
pub mod convert;
pub mod input;
mod output;
mod patience;
#[cfg(feature = "stand-in")]
pub mod stand_in;
#[cfg(windows)]
mod wasapi_endpoints;
#[cfg(windows)]
mod wasapi_exclusive;
#[cfg(windows)]
mod windows_power;
#[cfg(windows)]
mod windows_volume;

pub use input::{Capture, InputInfo};
#[cfg(feature = "stand-in")]
pub use output::open_stand_in;
pub use output::{Driver, Output, OutputRequest, asio_drivers, asio_left_alone, means, open_output, try_asio_again};

/// Raises the calling thread to audio priority until dropped. For threads that feed the audio
/// callback and must not be held up by ordinary work.
pub struct AudioPriority {
    #[cfg(windows)]
    _inner: Option<wasapi_exclusive::ProAudio>,
}

impl AudioPriority {
    pub fn join() -> AudioPriority {
        // PLATFORM: Windows uses MMCSS "Pro Audio". macOS: a time-constraint thread policy
        // (thread_policy_set). Linux: SCHED_FIFO through rtkit. Both still to do; without
        // them this does nothing there.
        AudioPriority {
            #[cfg(windows)]
            _inner: wasapi_exclusive::ProAudio::join(),
        }
    }
}

/// What the program needs of the computer for a while.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Not to go to sleep by itself: the song plays, a take runs, an export is written.
    Awake,
    /// Not to be slowed down behind another window: a device is open, an export is written.
    FullSpeed,
}

/// Asked for until this is dropped. Two that ask for the same are one request.
pub struct Hold(Need);

pub fn hold(need: Need) -> Hold {
    count(need, 1);
    Hold(need)
}

impl Drop for Hold {
    fn drop(&mut self) {
        count(self.0, -1);
    }
}

/// How many hold `need`: so many more than until now.
fn count(need: Need, more: i32) {
    static HELD: std::sync::Mutex<[i32; 2]> = std::sync::Mutex::new([0; 2]);
    let mut held = HELD.lock().unwrap_or_else(|p| p.into_inner());
    let was = held[need as usize];
    held[need as usize] += more;
    if (was > 0) != (was + more > 0) {
        // PLATFORM: see windows_power.rs for what macOS and Linux have. Nothing is asked there yet.
        #[cfg(windows)]
        match need {
            Need::Awake => windows_power::awake(more > 0),
            Need::FullSpeed => windows_power::full_speed(more > 0),
        }
    }
}

/// Whether the person is working in this program now: one of its windows is in front. A window under
/// test (`CRUCIBLE_TEST_QUIET`) is on no screen and counts as in front.
pub fn program_in_front() -> bool {
    if std::env::var_os("CRUCIBLE_TEST_QUIET").is_some() {
        return true;
    }
    #[cfg(windows)]
    return windows_power::in_front();
    #[cfg(not(windows))]
    true // PLATFORM: to do, see windows_power.rs
}

// ---------------------------------------------------------------- exclusive mode
//
// Portable API. Implemented on Windows by `wasapi_exclusive`. On other systems these return
// "not applicable": macOS and Linux have no shared/exclusive split of this kind.

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub enum StreamDirection {
    Output,
    Input,
}

/// What one device accepts in exclusive mode.
#[derive(Debug, Clone, Serialize)]
pub struct ExclusiveDeviceReport {
    pub name: String,
    pub id: Option<String>,
    pub direction: StreamDirection,
    pub native_channels: Option<u16>,
    /// The driver's default processing period, in milliseconds.
    pub default_period_ms: Option<f64>,
    /// The shortest period the driver allows. Roughly the best-case buffer latency.
    pub min_period_ms: Option<f64>,
    /// Sample formats accepted exclusively, each with the rates that work.
    pub formats: Vec<ExclusiveFormat>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExclusiveFormat {
    pub format: String,
    pub sample_rates: Vec<u32>,
}

/// What an exclusive-mode output actually got from the driver.
#[derive(Debug, Clone, Serialize)]
pub struct OpenedOutput {
    pub device: String,
    pub sample_rate: u32,
    pub device_channels: u16,
    /// Sample format sent to the device, e.g. "24-bit int in 32".
    pub format: String,
    pub requested_period_ms: f64,
    /// Frames per driver buffer actually granted.
    pub buffer_frames: u32,
    /// The granted buffer as time. Output latency is at least this.
    pub buffer_ms: f64,
}

/// Running timing statistics for an exclusive-mode stream.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct StreamStats {
    pub wakeups: u64,
    /// Waits where the driver never signalled. Any value above zero means audible dropouts.
    pub timeouts: u64,
    /// Wake-ups more than 1.5 buffer periods after the previous one. A risk of dropouts.
    pub late_wakeups: u64,
    pub worst_gap_ms: f64,
}

/// Result of holding a device exclusively for a few seconds while playing silence.
#[derive(Debug, Clone, Serialize)]
pub struct ExclusiveStreamReport {
    /// `None` when the device could not be opened; see `error`.
    pub output: Option<OpenedOutput>,
    pub seconds: f64,
    pub expected_wakeups: u64,
    pub stats: StreamStats,
    pub error: Option<String>,
}

/// Audio callback for an output stream: fill the interleaved f32 buffer.
/// Runs on the audio thread, so it must follow the real-time rule (docs/02-architecture.md).
pub type OutputCallback = Box<dyn FnMut(&mut [f32]) + Send + 'static>;

/// The callback, kept from taking the audio thread down with it (review 2026-12-03, A2). A
/// panic inside it is caught here: the device gets silence from then on, the callback is not
/// called again (its state may be half-changed), and the stream's `failure` says what happened.
/// The panic hook has already logged the message and the source line. Uncaught, a panic in an
/// ASIO callback unwinds into the driver's C code and ends the program, and an exclusive-mode
/// thread dies with nothing reported. Catching costs nothing until something panics.
///
/// `stop`: the output has been let go, though its driver may not have understood yet, or may never
/// answer (`patience`). From then on a call gets silence, and what the callback plays is left alone.
pub(crate) fn guarded(mut callback: OutputCallback, failure: std::sync::Arc<std::sync::Mutex<Option<DawError>>>, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) -> OutputCallback {
    let mut dead = false;
    Box::new(move |buf: &mut [f32]| {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return buf.fill(0.0);
        }
        if !dead && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(buf))).is_err() {
            dead = true;
            // Once, on the way down: the stream is no longer real-time work.
            let why = "the audio callback panicked (the log names the line), so sound stopped. Press Stop, then send the report file";
            *failure.lock().unwrap_or_else(|p| p.into_inner()) = Some(DawError::new(crucible_diagnostics::Code::StreamStopped, why));
        }
        if dead {
            buf.fill(0.0);
        }
    })
}

/// A running exclusive-mode output stream. Dropping it stops the stream.
pub struct ExclusiveOutput {
    #[cfg(windows)]
    inner: wasapi_exclusive::ExclusiveOutput,
}

impl ExclusiveOutput {
    pub fn info(&self) -> &OpenedOutput {
        #[cfg(windows)]
        {
            self.inner.info()
        }
        #[cfg(not(windows))]
        {
            unreachable!("ExclusiveOutput cannot be constructed on this system")
        }
    }

    pub fn stats(&self) -> StreamStats {
        #[cfg(windows)]
        {
            self.inner.stats()
        }
        #[cfg(not(windows))]
        {
            StreamStats::default()
        }
    }

    /// Things about this device the person should know.
    pub fn notes(&self) -> &[String] {
        #[cfg(windows)]
        {
            self.inner.notes()
        }
        #[cfg(not(windows))]
        {
            &[]
        }
    }

    /// Why the stream stopped by itself, if it did: device unplugged, driver reset, and so on.
    /// `None` while it is running normally.
    pub fn failure(&self) -> Option<DawError> {
        self.failed().lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(crate) fn failed(&self) -> &std::sync::Mutex<Option<DawError>> {
        #[cfg(windows)]
        {
            self.inner.failed()
        }
        #[cfg(not(windows))]
        {
            unreachable!("ExclusiveOutput cannot be constructed on this system")
        }
    }

    /// Stop the stream. Returns the error that ended it early, if any.
    pub fn stop(self) -> Result<(), DawError> {
        #[cfg(windows)]
        {
            self.inner.stop()
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }
}

#[cfg(not(windows))]
fn not_applicable() -> DawError {
    DawError::new(crucible_diagnostics::Code::ExclusiveNotApplicable, "exclusive mode is a Windows concept")
}

/// Open an output device exclusively and start calling `callback` for audio.
///
/// - `device`: part of the device name, or `None` for the Windows default output.
/// - `period_frames`: requested buffer size, or `None` for the driver's minimum.
/// - `src_channels`: channels the callback produces. Extra device channels get silence.
pub fn open_exclusive_output(
    device: Option<String>,
    sample_rate: u32,
    period_frames: Option<u32>,
    src_channels: usize,
    callback: OutputCallback,
) -> Result<ExclusiveOutput, DawError> {
    #[cfg(windows)]
    {
        wasapi_exclusive::open_output(device, sample_rate, period_frames, src_channels, callback)
            .map(|inner| ExclusiveOutput { inner })
    }
    #[cfg(not(windows))]
    {
        let _ = (device, sample_rate, period_frames, src_channels, callback);
        Err(not_applicable())
    }
}

/// One audio device as the operating system lists it: an output (speakers, an interface) or an
/// input (a microphone, a line in).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Endpoint {
    pub name: String,
    pub input: bool,
    /// The system's default device for its direction.
    pub default: bool,
    /// What the system runs the device at when programs share it: sample rate, channels and
    /// bits. On Windows this is the setting under Sound, Advanced. `None` if it would not say.
    pub rate: Option<u32>,
    pub channels: Option<u16>,
    pub bits: Option<u16>,
    /// The system's own mute and volume (0 to 1) of the device; `None` if it will not say. Only read.
    pub muted: Option<bool>,
    pub volume: Option<f32>,
    /// Other programs with sound running on this device right now (Windows only; a program
    /// using an ASIO driver is invisible here).
    pub used_by: Vec<String>,
}

/// The one name in `candidates` that best fits `wanted`, or `None` if none fits or several fit
/// equally well. A device has different names under different drivers: Windows calls an
/// interface "OUT 1-2 (BEHRINGER UMC 202HD 192k)" where its ASIO driver is "UMC ASIO Driver".
/// The very same name comes first, then a plain "contains" match; then the names' distinctive words
/// are compared (generic words such as "audio", "out" or "driver" do not count). No name, no device.
pub fn closest_name<'a>(wanted: &str, candidates: &'a [String]) -> Option<&'a str> {
    let lower = wanted.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    if let Some(same) = candidates.iter().find(|c| c.to_lowercase() == lower) {
        return Some(same);
    }
    let contains: Vec<&String> = candidates.iter().filter(|c| !c.trim().is_empty() && (c.to_lowercase().contains(&lower) || lower.contains(&c.to_lowercase()))).collect();
    if contains.len() == 1 {
        return Some(contains[0]);
    }
    const GENERIC: &[&str] = &[
        "out", "outs", "output", "outputs", "in", "input", "inputs", "audio", "usb", "driver", "drivers", "asio", "wasapi", "speaker", "speakers",
        "headphones", "line", "device", "high", "definition", "the", "and", "for", "digital", "analog", "stereo", "main", "playback", "interface",
    ];
    let words = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 3 && !GENERIC.contains(w) && !w.chars().all(|c| c.is_ascii_digit()))
            .map(str::to_string)
            .collect()
    };
    let want = words(wanted);
    let mut scored: Vec<(usize, &String)> = candidates.iter().map(|c| (words(c).iter().filter(|w| want.contains(w)).count(), c)).filter(|(n, _)| *n > 0).collect();
    scored.sort_by_key(|s| std::cmp::Reverse(s.0));
    match scored.as_slice() {
        [(_, only)] => Some(only),
        [(a, best), (b, _), ..] if a > b => Some(best),
        _ => None,
    }
}

/// Whether two names, perhaps from different drivers, are one interface's.
pub fn same_device(a: &str, b: &str) -> bool {
    closest_name(a, &[b.to_string()]).is_some()
}

/// Which of `names` the choice `wanted` means: the one of exactly that name, else the only one with
/// that in it, else the closest. `what` says which kind of output they are, for the error.
pub(crate) fn pick(wanted: &str, names: &[String], what: &str) -> Result<usize, DawError> {
    use crucible_diagnostics::Code;
    let lower = wanted.trim().to_lowercase();
    if let Some(i) = names.iter().position(|n| n.to_lowercase() == lower) {
        return Ok(i);
    }
    let hits: Vec<usize> = (0..names.len()).filter(|&i| !lower.is_empty() && names[i].to_lowercase().contains(&lower)).collect();
    match hits.as_slice() {
        [one] => Ok(*one),
        // Perhaps the name of the same interface under another driver.
        [] => closest_name(wanted, names).and_then(|c| names.iter().position(|n| n == c)).ok_or_else(|| {
            DawError::new(Code::DeviceNotFound, format!("no {what} output's name contains '{wanted}'. There are: {}", if names.is_empty() { "none".to_string() } else { names.join("; ") }))
        }),
        _ => Err(DawError::new(Code::DeviceAmbiguous, format!("'{wanted}' matches several {what} outputs: {}", hits.iter().map(|&i| names[i].as_str()).collect::<Vec<_>>().join("; ")))),
    }
}

/// Two of the same name (two equal monitors on one graphics card) get "(2)" and so on, in the order
/// the system lists them, so that each can be chosen. Until 2026-12-28 neither could.
pub(crate) fn told_apart(names: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    for n in names {
        let mut one = n.clone();
        for k in 2.. {
            if !out.contains(&one) {
                break;
            }
            one = format!("{n} ({k})");
        }
        out.push(one);
    }
    out
}

/// The device that the system's name for one of its sockets belongs to: "Speakers (Realtek(R) Audio)"
/// is "Realtek(R) Audio", word for word the same for all of them. `None`: the name does not say.
fn adapter(name: &str) -> Option<&str> {
    // Without the number `told_apart` gave it.
    let name = name.strip_suffix(')').and_then(|n| n.rsplit_once(" (")).filter(|(_, k)| !k.is_empty() && k.chars().all(|c| c.is_ascii_digit())).map_or(name, |(n, _)| n);
    let end = name.strip_suffix(')')?.len();
    let mut depth = 1;
    let start = name[..end].char_indices().rev().find(|(_, c)| {
        depth += match c {
            ')' => 1,
            '(' => -1,
            _ => 0,
        };
        depth == 0
    })?.0;
    Some(name[start + 1..end].trim()).filter(|a| !a.is_empty())
}

/// Which of `inputs` belongs to the output named `output`, both as the system names them: one on the
/// same device. Of several (a microphone and "Stereo Mix", a line and a loopback) the default
/// recording device, else the first that is not the output's own sound coming back.
pub(crate) fn input_for(output: &str, inputs: &[String], default: Option<&str>) -> Option<usize> {
    const OWN_SOUND: &[&str] = &["loopback", "loop back", "stereo mix", "what u hear", "wave out", "monitor of"];
    let Some(mine) = adapter(output) else {
        return closest_name(output, inputs).and_then(|n| inputs.iter().position(|i| i == n));
    };
    let same: Vec<usize> = (0..inputs.len()).filter(|&i| adapter(&inputs[i]).is_some_and(|a| a.eq_ignore_ascii_case(mine))).collect();
    let own = |i: usize| OWN_SOUND.iter().any(|w| inputs[i].to_lowercase().contains(w));
    same.iter().find(|&&i| Some(inputs[i].as_str()) == default).or(same.iter().find(|&&i| !own(i))).or(same.first()).copied()
}

#[cfg(test)]
mod name_tests {
    #[test]
    fn an_interface_is_not_the_laptops_own() {
        let umc = "UMC ASIO Driver";
        assert!(super::same_device(umc, "IN 1-2 (BEHRINGER UMC 202HD 192k)") && super::same_device("IN 1-2 (BEHRINGER UMC 202HD 192k)", umc));
        assert!(!super::same_device(umc, "Microphone Array (Realtek(R) Audio)"));
        // Nor when neither name has a word of its own.
        let req = super::OutputRequest { input_of: Some("Microphone (USB Audio Device)".into()), ..Default::default() };
        assert!(super::output::may_hear(&req, "Speakers (High Definition Audio Device)").is_err());
    }

    #[test]
    fn one_interface_under_two_drivers_is_recognised() {
        let asio = vec!["UMC ASIO Driver".to_string(), "ASIO4ALL v2".to_string(), "FL Studio ASIO".to_string()];
        assert_eq!(super::closest_name("OUT 1-2 (BEHRINGER UMC 202HD 192k)", &asio), Some("UMC ASIO Driver"));
        assert_eq!(super::closest_name("Speakers (Realtek(R) Audio)", &asio), None, "nothing in common");
        let wasapi = vec!["Speakers (Realtek(R) Audio)".to_string(), "OUT 1-2 (BEHRINGER UMC 202HD 192k)".to_string()];
        assert_eq!(super::closest_name("UMC ASIO Driver", &wasapi), Some("OUT 1-2 (BEHRINGER UMC 202HD 192k)"));
        assert_eq!(super::closest_name("realtek", &wasapi), Some("Speakers (Realtek(R) Audio)"), "part of a name still works");
        let two = vec!["Lynx AES16e ASIO".to_string(), "Lynx Hilo ASIO".to_string()];
        assert_eq!(super::closest_name("Lynx", &two), None, "two equally good: no guess");
    }

    /// Whole machines by their devices' names (tests/machines.txt): which ASIO driver and which input
    /// belong to each output, or none. And on every one of them each output can be chosen by its name.
    #[test]
    fn the_right_device_is_chosen_on_every_machine() {
        #[derive(Default)]
        struct Machine {
            name: String,
            out: Vec<String>,
            inputs: Vec<String>,
            asio: Vec<String>,
            default: [Option<String>; 2],
            expect: Vec<(String, String, String)>,
        }
        let mut all: Vec<Machine> = Vec::new();
        for line in include_str!("../tests/machines.txt").lines().filter(|l| !l.starts_with('#')) {
            let Some((what, x)) = line.split_once(':').map(|(a, b)| (a, b.trim())) else { continue };
            if what == "machine" {
                all.push(Machine { name: x.into(), ..Machine::default() });
                continue;
            }
            let m = all.last_mut().unwrap();
            let (default, name) = x.strip_prefix('*').map_or((false, x), |n| (true, n));
            match what {
                "out" | "in" => {
                    if default {
                        m.default[usize::from(what == "in")] = Some(name.into());
                    }
                    if what == "out" { &mut m.out } else { &mut m.inputs }.push(name.into());
                }
                "asio" => m.asio.push(name.into()),
                "expect" => {
                    let (out, rest) = x.split_once(" => ").unwrap();
                    let (asio, input) = rest.split_once(" | ").unwrap();
                    m.expect.push((out.into(), asio.into(), input.into()));
                }
                _ => panic!("{line}"),
            }
        }
        assert!(all.len() > 12);
        let or_none = |x: Option<&str>| x.unwrap_or("-").to_string();
        for m in all {
            let (out, inputs) = (super::told_apart(m.out), super::told_apart(m.inputs));
            for (i, o) in out.iter().enumerate().filter(|(_, o)| !o.is_empty()) {
                assert_eq!(super::pick(o, &out, "").unwrap(), i, "{}: {o} chosen by its own name", m.name);
                // And that is what the window is told.
                let req = super::OutputRequest { device: Some(o.clone()), ..Default::default() };
                assert_eq!(super::means(&req, m.default[0].as_deref(), &out, &m.asio, None).0.as_ref(), Some(o), "{}", m.name);
            }
            for (wanted, asio, input) in m.expect {
                let device = (wanted != "default").then(|| wanted.clone());
                let req = super::OutputRequest { device: device.clone(), ..Default::default() };
                let got = super::output::for_asio(&req, m.default[0].as_deref(), &m.asio, false).ok().and_then(|(r, _)| r.device);
                assert_eq!(or_none(got.as_deref()), asio, "{}: the ASIO driver for {wanted}", m.name);
                let told = |driver, alone| super::means(&super::OutputRequest { driver, ..req.clone() }, m.default[0].as_deref(), &out, &m.asio, alone);
                assert_eq!(told(None, None).1, got, "{}: the window is told another driver for {wanted}", m.name);
                assert_eq!(told(None, got.as_deref()).1, None, "{}: one that is left alone is not named", m.name);
                assert_eq!(told(Some(super::Driver::Exclusive), None).1, None, "{}: no ASIO asked for", m.name);
                assert!(device.is_some() || told(None, None).0 == m.default[0], "{}", m.name);
                // Its inputs without ASIO: of the output that Windows would open.
                let Some(name) = device.map_or(m.default[0].clone(), |d| super::pick(&d, &out, "").ok().map(|i| out[i].clone())) else { continue };
                let got = super::input_for(&name, &inputs, m.default[1].as_deref()).map(|i| inputs[i].as_str());
                assert_eq!(or_none(got), input, "{}: the input beside {wanted}", m.name);
                // And it is still that output's when the device is opened again.
                if got.is_some() {
                    let req = super::OutputRequest { input_of: Some(input), ..Default::default() };
                    assert!(super::output::may_hear(&req, &name).is_ok(), "{}: heard once and then refused beside {wanted}", m.name);
                }
            }
        }
    }

    /// A chosen output that is not connected is not named, and a machine's only ASIO driver is used whatever
    /// its name if it is asked for outright, also after it took Crucible down: Play says why it will not do.
    #[test]
    fn what_a_choice_means_is_told() {
        let here = ["Speakers (Realtek(R) Audio)".to_string()];
        let stray = ["ASIO4ALL v2".to_string()];
        let told = |driver, device: Option<&str>| super::means(&super::OutputRequest { driver, device: device.map(String::from), ..Default::default() }, Some(&here[0]), &here, &stray, Some(&stray[0]));
        assert_eq!(told(None, Some("OUT 1-2 (BEHRINGER UMC 202HD 192k)")), (None, None), "not connected");
        assert_eq!(told(Some(super::Driver::Asio), Some(&here[0])).1.as_deref(), Some("ASIO4ALL v2"), "the only one there is");
        assert_eq!(told(Some(super::Driver::Asio), None).1, None);
        assert_eq!(super::means(&Default::default(), None, &[], &stray, None), (None, None));
    }

    #[test]
    fn no_name_means_no_device() {
        let some = vec!["Speakers (Realtek(R) Audio)".to_string(), String::new()];
        assert_eq!(super::closest_name("", &some), None);
        assert!(super::pick("", &some[..1], "").is_err());
        assert!(!super::same_device("", "Speakers"));
        assert_eq!(super::told_apart(["X", "X", "X (2)", "X"].map(String::from).to_vec()), ["X", "X (2)", "X (2) (2)", "X (3)"]);
        let long = "a".repeat(300);
        assert_eq!(super::closest_name(&long, std::slice::from_ref(&long)), Some(long.as_str()));
    }
}

/// The name of the system's default output, as `endpoints` lists it.
pub(crate) fn default_output() -> Option<String> {
    #[cfg(windows)]
    return wasapi_endpoints::default_output().ok().flatten();
    #[cfg(not(windows))]
    cpal::default_host().default_output_device().and_then(|d| Some(d.description().ok()?.name().to_string()))
}

/// Every active audio device: quick, opens nothing, safe to call while audio runs.
pub fn endpoints() -> Result<Vec<Endpoint>, DawError> {
    #[cfg(windows)]
    {
        wasapi_endpoints::list()
    }
    #[cfg(not(windows))]
    {
        // PLATFORM: names and defaults through cpal until the ports add rates and listeners.
        let host = cpal::default_host();
        let (out, inp) = (host.default_output_device().and_then(|d| d.id().ok()), host.default_input_device().and_then(|d| d.id().ok()));
        let devices = host.devices().map_err(|e| DawError::new(crucible_diagnostics::Code::AudioDriverError, e.to_string()))?;
        let mut list = Vec::new();
        for d in devices {
            let name = d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| "<unnamed device>".to_string());
            let id = d.id().ok();
            for (input, default) in [(false, &out), (true, &inp)] {
                let has = if input { d.default_input_config().is_ok() } else { d.default_output_config().is_ok() };
                if has {
                    list.push(Endpoint { name: name.clone(), input, default: id.is_some() && id == *default, rate: None, channels: None, bits: None, muted: None, volume: None, used_by: Vec::new() });
                }
            }
        }
        Ok(list)
    }
}

/// Notices when devices are plugged in, unplugged, enabled, disabled, made the default, or have
/// a setting such as their sample rate changed. Ask `changes()` now and then: when the number
/// has moved, list the devices again.
pub struct DeviceWatch {
    #[cfg(windows)]
    inner: wasapi_endpoints::Watch,
}

impl DeviceWatch {
    pub fn start() -> DeviceWatch {
        DeviceWatch {
            #[cfg(windows)]
            inner: wasapi_endpoints::Watch::start(),
        }
    }

    /// How many changes the system has reported since `start`. Always 0 where there is no
    /// listener yet (macOS, Linux): list again on a timer there.
    pub fn changes(&self) -> u64 {
        #[cfg(windows)]
        {
            self.inner.changes()
        }
        #[cfg(not(windows))]
        {
            0
        }
    }
}

/// List exclusive-mode capabilities of every device. Only queries drivers; opens nothing.
pub fn exclusive_capabilities() -> Result<Vec<ExclusiveDeviceReport>, DawError> {
    #[cfg(windows)]
    {
        wasapi_exclusive::probe_all()
    }
    #[cfg(not(windows))]
    {
        Err(not_applicable())
    }
}

/// Hold an output device exclusively and play silence, measuring timing.
/// `device`: part of the device name, or `None` for the default output.
pub fn exclusive_stream_test(device: Option<String>, sample_rate: u32, seconds: f64) -> Result<ExclusiveStreamReport, DawError> {
    #[cfg(windows)]
    {
        Ok(wasapi_exclusive::stream_test(device, sample_rate, seconds))
    }
    #[cfg(not(windows))]
    {
        let _ = (device, sample_rate, seconds);
        Err(not_applicable())
    }
}

/// Sample rates worth reporting. A device's supported ranges are checked against these.
const COMMON_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];

/// Every audio host (driver API) cpal can see on this machine, with its devices.
#[derive(Debug, Clone, Serialize)]
pub struct AudioReport {
    pub hosts: Vec<HostReport>,
    /// Facts about what this build can and cannot do, for the diagnostic log.
    pub build_notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostReport {
    /// Driver API name as cpal reports it, e.g. "WASAPI" or "ASIO".
    pub host: String,
    pub devices: Vec<DeviceReport>,
    /// Set when the host exists but its devices could not be listed.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceReport {
    pub name: String,
    /// Stable identifier, used later to remember a device per machine.
    pub id: Option<String>,
    pub manufacturer: Option<String>,
    pub driver: Option<String>,
    pub is_default_output: bool,
    pub is_default_input: bool,
    pub output: Option<DirectionReport>,
    pub input: Option<DirectionReport>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DirectionReport {
    pub default_sample_rate: Option<u32>,
    pub default_channels: Option<u16>,
    pub default_format: Option<String>,
    /// Which of the common sample rates the device advertises.
    pub common_rates: Vec<u32>,
    pub max_channels: u16,
    /// Driver buffer size range in frames, when the driver reports one.
    pub buffer_frames: Option<(u32, u32)>,
    /// Set when the device was listed but its formats could not be read.
    pub error: Option<String>,
}

/// List every audio host and device visible to this build.
///
/// Never panics on a misbehaving driver: failures are recorded in the report.
pub fn enumerate() -> AudioReport {
    let mut hosts = Vec::new();
    for host_id in cpal::available_hosts() {
        let name = host_id.name().to_string();
        let host = match cpal::host_from_id(host_id) {
            Ok(h) => h,
            Err(e) => {
                hosts.push(HostReport { host: name, devices: vec![], error: Some(e.to_string()) });
                continue;
            }
        };
        hosts.push(report_host(name, &host));
    }
    AudioReport { hosts, build_notes: build_notes() }
}

fn report_host(name: String, host: &cpal::Host) -> HostReport {
    let default_out = host.default_output_device().and_then(|d| d.id().ok());
    let default_in = host.default_input_device().and_then(|d| d.id().ok());

    let devices = match host.devices() {
        Ok(d) => d,
        Err(e) => return HostReport { host: name, devices: vec![], error: Some(e.to_string()) },
    };

    let mut out = Vec::new();
    for device in devices {
        let id = device.id().ok();
        let desc = device.description().ok();
        let display_name = desc
            .as_ref()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|| "<unnamed device>".to_string());

        out.push(DeviceReport {
            name: display_name,
            id: id.as_ref().map(|i| i.to_string()),
            manufacturer: desc.as_ref().and_then(|d| d.manufacturer()).map(str::to_string),
            driver: desc.as_ref().and_then(|d| d.driver()).map(str::to_string),
            is_default_output: id.is_some() && id == default_out,
            is_default_input: id.is_some() && id == default_in,
            output: direction(&device, Direction::Output),
            input: direction(&device, Direction::Input),
        });
    }
    HostReport { host: name, devices: out, error: None }
}

#[derive(Clone, Copy)]
enum Direction {
    Output,
    Input,
}

/// Returns `None` when the device has no channels in that direction.
fn direction(device: &cpal::Device, dir: Direction) -> Option<DirectionReport> {
    let ranges: Result<Vec<cpal::SupportedStreamConfigRange>, String> = match dir {
        Direction::Output => device.supported_output_configs().map(|i| i.collect()),
        Direction::Input => device.supported_input_configs().map(|i| i.collect()),
    }
    .map_err(|e| e.to_string());

    let default = match dir {
        Direction::Output => device.default_output_config(),
        Direction::Input => device.default_input_config(),
    }
    .ok();

    let ranges = match ranges {
        Ok(r) => r,
        Err(e) => {
            // A device with no channels in this direction is normal, not an error.
            return default.map(|d| DirectionReport {
                default_sample_rate: Some(d.sample_rate()),
                default_channels: Some(d.channels()),
                default_format: Some(d.sample_format().to_string()),
                common_rates: vec![],
                max_channels: d.channels(),
                buffer_frames: None,
                error: Some(e),
            });
        }
    };

    if ranges.is_empty() && default.is_none() {
        return None;
    }

    let mut common_rates: Vec<u32> = COMMON_RATES
        .iter()
        .copied()
        .filter(|r| ranges.iter().any(|c| c.min_sample_rate() <= *r && *r <= c.max_sample_rate()))
        .collect();
    common_rates.dedup();

    let max_channels = ranges.iter().map(|c| c.channels()).max().unwrap_or(0);

    let buffer_frames = ranges.iter().find_map(|c| match c.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => Some((*min, *max)),
        cpal::SupportedBufferSize::Unknown => None,
    });

    Some(DirectionReport {
        default_sample_rate: default.as_ref().map(|d| d.sample_rate()),
        default_channels: default.as_ref().map(|d| d.channels()),
        default_format: default.as_ref().map(|d| d.sample_format().to_string()),
        common_rates,
        max_channels,
        buffer_frames,
        error: None,
    })
}

fn build_notes() -> Vec<String> {
    let mut notes = Vec::new();
    // PLATFORM: these notes describe the Windows build. Extend per platform when ports start.
    if cfg!(target_os = "windows") {
        notes.push(
            "WASAPI devices above are listed in shared mode. See the EXCLUSIVE MODE section for \
             what each device accepts when the app takes it over."
                .to_string(),
        );
        notes.push(
            "In shared mode Windows resamples to the device's fixed mix rate (the 'default' \
             rate). The WASAPI 'rates' list shows what Windows accepts, not what the hardware \
             runs at."
                .to_string(),
        );
        notes.push(
            if cfg!(feature = "asio") {
                "ASIO is compiled into this build. Installed ASIO drivers are listed under host \
                 ASIO; \"0 devices\" there means no ASIO driver is installed on this machine. The \
                 same hardware also appears through WASAPI."
            } else {
                "ASIO is not compiled into this build, so ASIO drivers are not listed. Their \
                 devices still appear through WASAPI."
            }
            .to_string(),
        );
    }
    notes
}

#[cfg(test)]
mod hardware_tests {
    //! Need a real output device that allows exclusive mode. Not run by default.
    //! Run with: cargo test -p crucible-audio-io -- --ignored
    //! Device is picked by the RUST_DAW_TEST_DEVICE environment variable (part of its name),
    //! or the Windows default output. Plays silence only.

    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    #[ignore = "needs an audio device that allows exclusive mode"]
    fn exclusive_output_calls_back_steadily() {
        let device = std::env::var("RUST_DAW_TEST_DEVICE").ok();
        let calls = Arc::new(AtomicU64::new(0));
        let frames = Arc::new(AtomicU64::new(0));
        let (c, f) = (calls.clone(), frames.clone());
        let out = open_exclusive_output(
            device,
            48_000,
            None,
            2,
            Box::new(move |buf: &mut [f32]| {
                c.fetch_add(1, Ordering::Relaxed);
                f.fetch_add((buf.len() / 2) as u64, Ordering::Relaxed);
                buf.fill(0.0);
            }),
        )
        .expect("open exclusive output");
        let info = out.info().clone();
        std::thread::sleep(std::time::Duration::from_secs(2));
        let stats = out.stats();
        out.stop().expect("stream ended cleanly");

        let produced = frames.load(Ordering::Relaxed) as f64;
        println!("{info:?}\n{stats:?}\ncallbacks {} frames {produced}", calls.load(Ordering::Relaxed));
        assert_eq!(stats.timeouts, 0, "driver stopped signalling");
        // Two seconds of audio at 48 kHz, within 10 percent.
        assert!((86_400.0..=105_600.0).contains(&produced), "produced {produced} frames in 2 s");
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    /// A2: a panicking callback gives silence, is never called again, and is reported.
    #[test]
    fn a_panicking_callback_is_caught_reported_and_silenced() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let (failure, stop) = (Arc::new(Mutex::new(None)), Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let mut cb = guarded(
            Box::new(move |buf: &mut [f32]| {
                if c.fetch_add(1, Ordering::Relaxed) == 1 {
                    buf[0] = 0.25; // half-written when it panics
                    panic!("test panic in the audio callback");
                }
                buf.fill(0.5);
            }),
            failure.clone(),
            stop.clone(),
        );
        let mut buf = [0.0f32; 4];
        cb(&mut buf);
        assert_eq!(buf, [0.5; 4]);
        assert!(failure.lock().unwrap().is_none());
        cb(&mut buf);
        assert_eq!(buf, [0.0; 4], "the block that panicked is silence");
        assert_eq!(failure.lock().unwrap().as_ref().map(|e| e.code), Some(crucible_diagnostics::Code::StreamStopped));
        buf.fill(1.0);
        cb(&mut buf);
        assert_eq!((buf, calls.load(Ordering::Relaxed)), ([0.0; 4], 2), "never called again");
    }

    /// A driver that calls on after it was let go gets silence, and what it played is left alone.
    #[test]
    fn a_late_call_plays_nothing() {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut cb = guarded(Box::new(|buf: &mut [f32]| buf.fill(0.5)), Arc::new(Mutex::new(None)), stop.clone());
        let mut buf = [9.0f32; 4];
        cb(&mut buf);
        assert_eq!(buf, [0.5; 4]);
        stop.store(true, Ordering::Relaxed);
        cb(&mut buf);
        assert_eq!(buf, [0.0; 4]);
    }
}
