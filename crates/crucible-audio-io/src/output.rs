//! One way to open an output, whatever the driver: ASIO, WASAPI exclusive or WASAPI shared.
//!
//! Order of preference when the caller does not choose (D-018): the device's ASIO driver if one
//! is installed, else exclusive mode, else shared mode with a note saying why.

// PLATFORM: portable code. ASIO (Windows only, cpal's "asio" feature) and shared mode go through
// cpal, which is CoreAudio on macOS and ALSA / PipeWire / JACK on Linux, so this same path is
// the whole output layer there. Exclusive mode is the Windows-only module wasapi_exclusive.rs.

use crate::convert::{DeviceSampleFormat, write_interleaved};
use crate::input::{Capture, InputInfo, InputStream, Turn, open_input};
use crate::{ExclusiveOutput, OpenedOutput, OutputCallback, StreamStats, patience};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crucible_diagnostics::{Code, DawError};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Driver {
    Asio,
    Exclusive,
    Shared,
}

impl Driver {
    pub const NAMES: [&'static str; 3] = ["asio", "exclusive", "shared"];

    pub fn name(self) -> &'static str {
        match self {
            Driver::Asio => "asio",
            Driver::Exclusive => "exclusive",
            Driver::Shared => "shared",
        }
    }

    pub fn parse(s: &str) -> Option<Driver> {
        [Driver::Asio, Driver::Exclusive, Driver::Shared].into_iter().find(|d| d.name() == s)
    }
}

#[derive(Debug, Clone, Default)]
pub struct OutputRequest {
    /// `None` picks by the order in the module docs.
    pub driver: Option<Driver>,
    /// Part of the device name (for ASIO: the driver name). `None` is the system default.
    pub device: Option<String>,
    pub sample_rate: u32,
    /// Driver buffer in frames. `None` takes the driver's own choice.
    pub buffer_frames: Option<u32>,
    /// Channels the callback produces. Extra device channels get silence.
    pub channels: usize,
    /// Also read the device's inputs into this queue (D-057). With ASIO they are the same
    /// driver's; otherwise the shared-mode input whose name matches the output's.
    pub input: Option<Arc<Capture>>,
    /// Only if they are this interface's, the one whose inputs were chosen. When it is pulled out
    /// the system default is a laptop's own speakers, and its microphone beside them howls.
    pub input_of: Option<String>,
}

/// Whether `req` may read the inputs of the output named `device`.
pub(crate) fn may_hear(req: &OutputRequest, device: &str) -> Result<(), DawError> {
    match &req.input_of {
        // By the rule that chose it as well: names such as "USB Audio Device" have no word of their own.
        Some(of) if !crate::same_device(of, device) && crate::input_for(device, std::slice::from_ref(of), None).is_none() => Err(DawError::new(
            Code::DeviceNotFound,
            format!("the inputs heard until now were those of {of}, which is not there. {device} plays instead, and its own inputs are left alone: a microphone beside its speakers howls. To hear them, choose the input on the track again"),
        )),
        _ => Ok(()),
    }
}

/// A running output stream. Dropping it stops the stream.
pub struct Output {
    driver: Driver,
    kind: Kind,
    info: OpenedOutput,
    /// Things the user should know, e.g. why a preferred driver was not used.
    pub notes: Vec<String>,
    /// The inputs, when they were asked for and opened (D-057).
    pub input: Option<InputInfo>,
    /// Why they were asked for and are not open. The output plays on regardless.
    pub input_error: Option<DawError>,
    /// A shared-mode input's own thread (an ASIO input lives with the output's stream).
    _input_hold: Option<InputHold>,
}

enum Kind {
    Exclusive(ExclusiveOutput),
    Cpal(CpalOutput),
    #[cfg(feature = "stand-in")]
    StandIn(crate::stand_in::StandIn),
}

impl Output {
    pub fn driver(&self) -> Driver {
        self.driver
    }
    pub fn info(&self) -> &OpenedOutput {
        &self.info
    }
    pub fn stats(&self) -> StreamStats {
        match &self.kind {
            Kind::Exclusive(o) => o.stats(),
            Kind::Cpal(o) => o.stats.snapshot(),
            #[cfg(feature = "stand-in")]
            Kind::StandIn(o) => o.stats(),
        }
    }
    /// Dropouts the driver itself reported (ASIO and shared mode only).
    pub fn driver_xruns(&self) -> u64 {
        match &self.kind {
            Kind::Cpal(o) => o.stats.xruns.load(Ordering::Relaxed),
            _ => 0,
        }
    }
    fn failed(&self) -> &Mutex<Option<DawError>> {
        match &self.kind {
            Kind::Exclusive(o) => o.failed(),
            Kind::Cpal(o) => &o.failure,
            #[cfg(feature = "stand-in")]
            Kind::StandIn(o) => &o.failure,
        }
    }
    /// Why the stream stopped by itself, if it did.
    pub fn failure(&self) -> Option<DawError> {
        self.failed().lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    /// Whoever has the output found out that it is dead, though its driver has not said so.
    pub fn give_up(&self, why: DawError) {
        self.failed().lock().unwrap_or_else(|p| p.into_inner()).get_or_insert(why);
    }
    /// Read the inputs `req` asks for, without touching the output, which may be sounding: they would
    /// not open, or have stopped by themselves. Not with ASIO, whose inputs are the output's own driver.
    pub fn open_inputs(&mut self, req: &OutputRequest) {
        let Some(capture) = &req.input else { return };
        #[cfg(feature = "stand-in")]
        if let Kind::StandIn(o) = &self.kind {
            let (input, error) = said(Some(o.open_inputs(req, &self.info.device)));
            (self.input, self.input_error) = (input, error);
            return;
        }
        if self.driver == Driver::Asio {
            return;
        }
        self._input_hold = None; // the old one lets go of the queue first
        capture.close();
        match may_hear(req, &self.info.device).and_then(|()| hold_input(&self.info.device, req.sample_rate, capture)) {
            Ok((hold, info)) => (self.input, self.input_error, self._input_hold) = (Some(info), None, Some(hold)),
            Err(e) => (self.input, self.input_error) = (None, Some(e)),
        }
    }
    pub fn stop(self) -> Result<(), DawError> {
        match self.kind {
            Kind::Exclusive(o) => o.stop(),
            Kind::Cpal(mut o) => o.shutdown(),
            #[cfg(feature = "stand-in")]
            Kind::StandIn(mut o) => o.shutdown(),
        }
    }
    /// Tests: pull the stand-in's cable while it is open.
    #[cfg(feature = "stand-in")]
    pub fn pull_out(&self) {
        if let Kind::StandIn(o) = &self.kind {
            o.pull_out();
        }
    }
}

/// Tests: `open_output` for the device that is not there, whichever the request names.
#[cfg(feature = "stand-in")]
pub fn open_stand_in(req: &OutputRequest, make: &mut dyn FnMut() -> OutputCallback) -> Result<Output, DawError> {
    let (o, info, input) = crate::stand_in::start(req, make())?;
    let (input, input_error) = said(input);
    Ok(Output { driver: o.driver, kind: Kind::StandIn(o), info, notes: Vec::new(), input, input_error, _input_hold: None })
}

/// Names of the installed ASIO drivers, none of which is loaded for it. Empty when there are none or
/// ASIO is not compiled in.
pub fn asio_drivers() -> Vec<String> {
    #[cfg(all(windows, feature = "asio"))]
    return crate::asio_names::driver_names();
    #[cfg(not(all(windows, feature = "asio")))]
    Vec::new()
}

/// The name of the ASIO driver that is being opened is in this file until it is open, or has refused. One
/// that is still in it when Crucible starts crashed the program, or hung until somebody ended it.
fn asio_marker() -> Option<PathBuf> {
    Some(crucible_diagnostics::data_dir()?.join("asio-opening.txt"))
}

struct Marked(Option<PathBuf>);

impl Drop for Marked {
    fn drop(&mut self) {
        if let Some(f) = &self.0 {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Note that `name` is being opened; refused if it is the one that did not come back the last time.
/// Otherwise a project with an instrument would crash Crucible at every start.
fn mark(file: Option<PathBuf>, name: &str) -> Result<Marked, DawError> {
    let Some(file) = file else { return Ok(Marked(None)) };
    if std::fs::read_to_string(&file).is_ok_and(|was| was == name) {
        return Err(DawError::new(Code::DriverLeftAlone, format!("{name} (ASIO): Crucible ended while it was opening this driver, so it is not tried again until you click Exclusive in Settings, Audio")));
    }
    let written = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, name));
    Ok(Marked(written.is_ok().then_some(file)))
}

/// The ASIO driver that took Crucible down the last time, and is not tried again unless it is asked for (E2023).
pub fn asio_left_alone() -> Option<String> {
    std::fs::read_to_string(asio_marker()?).ok()
}

/// What a choice of output means with the devices there are now, for the window to show: the output itself, or
/// none if the one that is chosen is not connected; and the ASIO driver, if the sound goes through one. The
/// same rule that opens them. (Until 2026-12-28 the window had one of its own. It named an ASIO driver that
/// was not used, and called one of two equal monitors "not connected" while it played.)
pub fn means(req: &OutputRequest, default: Option<&str>, outputs: &[String], asio: &[String], alone: Option<&str>) -> (Option<String>, Option<String>) {
    let output = match &req.device {
        Some(wanted) => crate::pick(wanted, outputs, "").ok().map(|i| outputs[i].clone()),
        None => default.map(String::from),
    };
    let outright = req.driver == Some(Driver::Asio);
    let through = if outright || req.driver.is_none() { for_asio(req, default, asio, outright).ok().and_then(|(r, _)| r.device) } else { None };
    (output, through.filter(|d| outright || Some(d.as_str()) != alone))
}

/// The person has chosen: a driver that was left alone gets another try. Whether there is one.
pub fn try_asio_again() -> bool {
    asio_marker().is_some_and(|f| std::fs::remove_file(f).is_ok())
}

fn asio_host() -> Option<cpal::Host> {
    let id = cpal::available_hosts().into_iter().find(|h| h.name() == "ASIO")?;
    cpal::host_from_id(id).ok()
}

/// Open an output and start calling the callback for audio. `make` builds the callback; it is
/// asked again when one driver fails and the next is tried.
///
/// With `CRUCIBLE_TEST_QUIET` in the environment (tests run while the computer is used) the device is
/// shared, whatever was asked for, so nobody's call falls silent, and what it plays is 60 dB lower.
pub fn open_output(req: &OutputRequest, make: &mut dyn FnMut() -> OutputCallback) -> Result<Output, DawError> {
    if std::env::var_os("CRUCIBLE_TEST_QUIET").is_some() && req.driver != Some(Driver::Asio) {
        let shared = OutputRequest { driver: Some(Driver::Shared), ..req.clone() };
        return open_any(&shared, &mut || {
            let mut whole = make();
            Box::new(move |buf: &mut [f32]| {
                whole(buf);
                buf.iter_mut().for_each(|x| *x *= 0.001);
            })
        });
    }
    open_any(req, make)
}

fn open_any(req: &OutputRequest, make: &mut dyn FnMut() -> OutputCallback) -> Result<Output, DawError> {
    let mut out = open_output_only(req, make)?;
    // A shared-mode input beside an exclusive or shared output (D-057). An ASIO output opened
    // its driver's inputs itself, before its own stream, so they share each driver call.
    out.open_inputs(req);
    if out.info.device_channels == 1 && req.channels > 1 {
        out.notes.push(format!("{} has one channel: left and right are played together through it.", out.info.device));
    }
    if let Some(i) = &out.input
        && out.driver != Driver::Asio
    {
        out.notes.push(format!("The inputs of {} are read in shared mode: Windows may convert them, and they are heard about one input buffer later than with ASIO.", i.device));
    }
    Ok(out)
}

fn open_output_only(req: &OutputRequest, make: &mut dyn FnMut() -> OutputCallback) -> Result<Output, DawError> {
    // What "the system default" is now: an ASIO driver is used for it only if it is that device's.
    let asked = !matches!(req.driver, Some(Driver::Exclusive | Driver::Shared));
    let default = if asked && req.device.is_none() { crate::default_output() } else { None };
    let drivers = if asked { asio_drivers() } else { Vec::new() };
    in_order(req, default.as_deref(), &drivers, make, &mut open_with)
}

/// Open the output through one kind of driver.
fn open_with(driver: Driver, req: &OutputRequest, callback: OutputCallback) -> Result<Output, DawError> {
    let (kind, info, notes, input) = match driver {
        Driver::Exclusive => {
            let o = crate::open_exclusive_output(req.device.clone(), req.sample_rate, req.buffer_frames, req.channels, callback)?;
            let (info, notes) = (o.info().clone(), o.notes().to_vec());
            (Kind::Exclusive(o), info, notes, None)
        }
        _ => {
            let (o, info, input) = CpalOutput::open(driver == Driver::Asio, req, callback)?;
            (Kind::Cpal(o), info, Vec::new(), input)
        }
    };
    let (input, input_error) = said(input);
    Ok(Output { driver, kind, info, notes, input, input_error, _input_hold: None })
}

/// Opens through one kind of driver: `open_with`, or a test's own.
type Opener<'a> = &'a mut dyn FnMut(Driver, &OutputRequest, OutputCallback) -> Result<Output, DawError>;

/// The driver asked for, or the order in the module docs: each kind that fails says why in the notes,
/// or in the error if none is left.
fn in_order(req: &OutputRequest, default: Option<&str>, asio: &[String], make: &mut dyn FnMut() -> OutputCallback, open: Opener) -> Result<Output, DawError> {
    let mut notes = Vec::new();
    if req.driver.is_none_or(|d| d == Driver::Asio) {
        let outright = req.driver.is_some();
        match for_asio(req, default, asio, outright) {
            Ok((asio_req, note)) => match open(Driver::Asio, &asio_req, make()) {
                Ok(mut o) => {
                    o.notes.extend(note);
                    return Ok(o);
                }
                Err(e) if outright => return Err(e),
                Err(e) => notes.push(format!("ASIO was tried first and failed: {e}")),
            },
            Err(e) if outright => return Err(e),
            Err(_) => {} // no such driver belongs to this output: nothing to say
        }
    }
    if req.driver.is_none_or(|d| d == Driver::Exclusive) {
        match open(Driver::Exclusive, req, make()) {
            Ok(mut o) => {
                o.notes.splice(0..0, notes);
                return Ok(o);
            }
            Err(e) if req.driver.is_some() => return Err(e),
            Err(e) => notes.push(format!("Exclusive mode was tried and failed: {e}")),
        }
    }
    match open(Driver::Shared, req, make()) {
        Ok(mut o) => {
            notes.push(SHARED_NOTE.to_string());
            o.notes.splice(0..0, notes);
            Ok(o)
        }
        Err(mut e) => {
            notes.iter().for_each(|n| e.message.push_str(&format!(". {n}")));
            Err(e)
        }
    }
}

/// A shared-mode input on a thread of its own: cpal streams stay on the thread that made them.
/// Dropping it ends the stream.
struct InputHold {
    stop: Arc<AtomicBool>,
    who: String,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for InputHold {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = patience::end_of(&self.who, patience::PATIENCE, t);
        }
    }
}

/// Open the shared-mode input that belongs to the output named `output` (the same interface:
/// "IN 1-2 (BEHRINGER UMC 202HD 192k)" beside "OUT 1-2 (BEHRINGER UMC 202HD 192k)"). Never some
/// other device's input: a laptop's microphone must not stand in for an interface.
fn hold_input(output: &str, rate: u32, capture: &Arc<Capture>) -> Result<(InputHold, InputInfo), DawError> {
    let who = format!("the inputs beside {output}");
    patience::may_ask(&who)?;
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<InputInfo, DawError>>();
    let (stop_t, turn, output_t) = (stop.clone(), Turn { capture: capture.clone(), stop: stop.clone() }, output.to_string());
    let thread = std::thread::Builder::new()
        .name("crucible input stream".into())
        .spawn(move || {
            let host = cpal::default_host();
            let named = |d: &cpal::Device| d.description().map(|x| x.name().to_string()).unwrap_or_default();
            let all: Vec<cpal::Device> = host.input_devices().map(|d| d.collect()).unwrap_or_default();
            let names = crate::told_apart(all.iter().map(named).collect());
            let default = host.default_input_device().map(|d| named(&d));
            let Some(device) = crate::input_for(&output_t, &names, default.as_deref()).and_then(|i| all.into_iter().nth(i)) else {
                let _ = ready_tx.send(Err(DawError::new(
                    Code::DeviceNotFound,
                    format!("no input belongs to the output '{output_t}'. Inputs on this machine: {}", if names.is_empty() { "none".to_string() } else { names.join("; ") }),
                )));
                return;
            };
            match open_input(&device, "shared", rate, None, turn, false) {
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
                Ok((stream, info)) => {
                    let _ = ready_tx.send(Ok(info));
                    // At once, if nobody waits any more.
                    while !stop_t.load(Ordering::Relaxed) {
                        std::thread::park_timeout(Duration::from_millis(50));
                    }
                    drop(stream);
                }
            }
        })
        .map_err(|e| DawError::new(Code::StreamStartFailed, format!("could not start the input thread: {e}")))?;
    match patience::answer(&who, "opened", patience::PATIENCE, &ready_rx, thread) {
        Ok((Some(Ok(info)), thread)) => Ok((InputHold { stop, who, thread: Some(thread) }, info)),
        Ok((Some(Err(e)), thread)) => patience::end_of(&who, patience::PATIENCE, thread).and(Err(e)),
        Ok((None, _)) => Err(DawError::new(Code::StreamStartFailed, "the input thread ended before opening the device")),
        Err(e) => {
            stop.store(true, Ordering::Relaxed);
            Err(e)
        }
    }
}

/// The request with its device named the way the ASIO driver is named, and a note if that name
/// was worked out. With no device chosen it is the `default` output's driver or none at all: until
/// 2026-12-28 the first one installed was taken, whatever device it belonged to. `only_one_will_do`:
/// with ASIO asked for outright, a machine's only ASIO driver is used even when its name shares
/// nothing with the chosen output.
pub(crate) fn for_asio(req: &OutputRequest, default: Option<&str>, drivers: &[String], only_one_will_do: bool) -> Result<(OutputRequest, Option<String>), DawError> {
    if drivers.is_empty() {
        return Err(DawError::new(Code::NoOutputDevice, "no ASIO driver is installed on this machine (Settings, Audio shows what is)"));
    }
    let Some(wanted) = req.device.as_deref().or(default) else {
        return Err(DawError::new(Code::NoOutputDevice, "the system has no default output, so no ASIO driver belongs to it. Choose a device under Settings, Audio"));
    };
    if let Some(d) = drivers.iter().find(|d| d.eq_ignore_ascii_case(wanted)) {
        return Ok((OutputRequest { device: Some(d.clone()), ..req.clone() }, None));
    }
    let only = only_one_will_do && req.device.is_some() && drivers.len() == 1;
    let picked = crate::closest_name(wanted, drivers).or_else(|| only.then(|| drivers[0].as_str()));
    match picked {
        Some(name) => Ok((
            OutputRequest { device: Some(name.to_string()), ..req.clone() },
            Some(format!("{wanted} is played through its ASIO driver, {name}.")),
        )),
        None => Err(DawError::new(
            Code::DeviceNotFound,
            format!("no ASIO driver belongs to '{wanted}'. ASIO drivers installed: {}. Choose one under Settings, Audio", drivers.join("; ")),
        )),
    }
}

/// How the inputs went, when an ASIO output was asked to read them too: `None` when not asked.
pub(crate) type InputSaid = Option<Result<InputInfo, DawError>>;

fn said(input: InputSaid) -> (Option<InputInfo>, Option<DawError>) {
    match input {
        Some(Ok(i)) => (Some(i), None),
        Some(Err(e)) => (None, Some(e)),
        None => (None, None),
    }
}

/// What the stream's thread keeps: the output, and the ASIO inputs that share its driver.
type Streams = (cpal::Stream, Option<InputStream>);

/// A stream's error in words a person can act on, the raw text kept (the diagnostics rule).
/// Windows says AUDCLNT_E_DEVICE_INVALIDATED (0x88890004, -2004287484 as cpal prints it) when the
/// device is unplugged, switched off or reset by its driver.
fn gone_words(raw: &str) -> String {
    if raw.contains("-2004287484") || raw.to_ascii_lowercase().contains("88890004") {
        format!("the audio device went away: unplugged, switched off or reset by its driver. Playback stopped; plug it back in and press Play ({raw})")
    } else {
        raw.to_string()
    }
}

const SHARED_NOTE: &str = "Shared mode: Windows mixes this with other programs' sound and converts it to the device's own format, so it is not bit-exact and adds delay.";

// ---------------------------------------------------------------- cpal streams (ASIO, shared)

#[derive(Default)]
struct CpalStats {
    wakeups: AtomicU64,
    late: AtomicU64,
    worst_gap_us: AtomicU64,
    xruns: AtomicU64,
}

impl CpalStats {
    fn snapshot(&self) -> StreamStats {
        StreamStats {
            wakeups: self.wakeups.load(Ordering::Relaxed),
            timeouts: self.xruns.load(Ordering::Relaxed),
            late_wakeups: self.late.load(Ordering::Relaxed),
            worst_gap_ms: self.worst_gap_us.load(Ordering::Relaxed) as f64 / 1000.0,
        }
    }
}

/// An ASIO or shared-mode stream. cpal streams must stay on the thread that made them on some
/// systems, so one thread opens the stream, keeps it, and drops it when told to stop.
struct CpalOutput {
    /// The driver, in words, for who waits for it.
    who: String,
    stop: Arc<AtomicBool>,
    failure: Arc<Mutex<Option<DawError>>>,
    stats: Arc<CpalStats>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// How long a driver that has opened may take until it asks for sound for the first time.
pub(crate) const FIRST_CALL: Duration = Duration::from_secs(2);

/// Frames converted per step inside the callback. A driver buffer larger than this is filled in
/// several steps, so no buffer size needs an allocation.
pub(crate) const STEP: usize = 2048;

impl CpalOutput {
    /// Open the stream. The third part says how the inputs went, when an ASIO output was asked to
    /// read them too (`req.input`).
    fn open(asio: bool, req: &OutputRequest, callback: OutputCallback) -> Result<(CpalOutput, OpenedOutput, InputSaid), DawError> {
        let who = format!("{} ({})", req.device.as_deref().unwrap_or("the default output"), if asio { "ASIO" } else { "shared mode" });
        patience::may_ask(&who)?;
        let stop = Arc::new(AtomicBool::new(false));
        let failure = Arc::new(Mutex::new(None));
        let callback = crate::guarded(callback, failure.clone(), stop.clone());
        let stats = Arc::new(CpalStats::default());
        type Ready = Result<(OpenedOutput, InputSaid), DawError>;
        let (ready_tx, ready_rx) = mpsc::channel::<Ready>();
        let (stop_t, failure_t, stats_t, req_t) = (stop.clone(), failure.clone(), stats.clone(), req.clone());
        let thread = std::thread::Builder::new()
            .name(if asio { "crucible asio stream" } else { "crucible shared stream" }.into())
            .spawn(move || match start(asio, &req_t, callback, stats_t, failure_t.clone(), &stop_t) {
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
                Ok((streams, info, input)) => {
                    let _ = ready_tx.send(Ok((info, input)));
                    // Let go again at once, if nobody waits any more.
                    while !stop_t.load(Ordering::Relaxed) && failure_t.lock().unwrap_or_else(|p| p.into_inner()).is_none() {
                        std::thread::park_timeout(Duration::from_millis(50));
                    }
                    // The output first: its callback reads what the input's leaves.
                    let (output, input) = streams;
                    drop(output);
                    drop(input);
                }
            })
            .map_err(|e| DawError::new(Code::StreamStartFailed, format!("could not start the stream thread: {e}")))?;
        match patience::answer(&who, "opened", if asio { patience::ASIO_PATIENCE } else { patience::PATIENCE }, &ready_rx, thread) {
            Ok((Some(Ok((info, input))), thread)) => Ok((CpalOutput { who, stop, failure, stats, thread: Some(thread) }, info, input)),
            Ok((Some(Err(e)), thread)) => patience::end_of(&who, patience::PATIENCE, thread).and(Err(e)),
            Ok((None, _)) => Err(DawError::new(Code::StreamStartFailed, "the stream thread ended before opening the device")),
            Err(e) => {
                stop.store(true, Ordering::Relaxed);
                Err(e)
            }
        }
    }

    fn shutdown(&mut self) -> Result<(), DawError> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            patience::end_of(&self.who, patience::PATIENCE, t)?;
        }
        self.failure.lock().unwrap_or_else(|p| p.into_inner()).clone().map_or(Ok(()), Err)
    }
}

impl Drop for CpalOutput {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn start(
    asio: bool,
    req: &OutputRequest,
    mut callback: OutputCallback,
    stats: Arc<CpalStats>,
    failure: Arc<Mutex<Option<DawError>>>,
    stop: &Arc<AtomicBool>,
) -> Result<(Streams, OpenedOutput, InputSaid), DawError> {
    let what = if asio { "ASIO" } else { "shared-mode" };
    let host = if asio {
        asio_host().ok_or_else(|| DawError::new(Code::NoOutputDevice, "no ASIO driver is installed, or this build has no ASIO support"))?
    } else {
        cpal::default_host()
    };
    let named = |d: &cpal::Device| d.description().map(|x| x.name().trim().to_string()).unwrap_or_default();
    let mut opening = None;
    let listing = |e| DawError::new(Code::AudioDriverError, format!("listing {what} outputs: {e}"));
    let (device, name) = if asio {
        // cpal loads one driver after the other to list them: no further than the one that is wanted,
        // and each is in the log before it is loaded, so that one which takes Crucible along is known.
        let (names, wanted) = (asio_drivers(), req.device.as_deref().unwrap_or_default());
        let at = crate::pick(wanted, &names, what)?;
        opening = Some(mark(asio_marker(), &names[at])?);
        crucible_diagnostics::event("AUDIO", format!("loading ASIO drivers, in this order: {}", names[..=at].join("; ")));
        let mut found = host.output_devices().map_err(listing)?.map(|d| (named(&d), d)).take_while(|(n, _)| !names[at + 1..].contains(n));
        let Some((name, device)) = found.find(|(n, _)| *n == names[at]) else {
            return Err(DawError::new(Code::DeviceNotFound, format!("the ASIO driver {} would not load, or has no outputs. Is its device connected and switched on?", names[at])));
        };
        (device, name)
    } else {
        let mut all: Vec<cpal::Device> = host.output_devices().map_err(listing)?.collect();
        let names = crate::told_apart(all.iter().map(named).collect());
        match &req.device {
            Some(wanted) => {
                let at = crate::pick(wanted, &names, what)?;
                (all.swap_remove(at), names[at].clone())
            }
            None => {
                let d = host.default_output_device().ok_or_else(|| DawError::new(Code::NoOutputDevice, format!("no default {what} output")))?;
                let at = all.iter().position(|x| x.id().is_ok_and(|id| d.id().is_ok_and(|mine| mine == id)));
                let name = at.map_or_else(|| named(&d), |i| names[i].clone());
                (d, name)
            }
        }
    };
    // ASIO inputs (D-057): the same driver, opened before the output so that, in each driver
    // call, the input's callback runs first and what came in goes out in the same buffer.
    let mut input = None;
    let mut input_said = None;
    // Finding and loading it can have taken so long that another kind of driver plays by now.
    patience::wanted(stop)?;
    if asio && let Some(capture) = &req.input {
        let turn = Turn { capture: capture.clone(), stop: stop.clone() };
        match may_hear(req, &name).and_then(|()| open_input(&device, "asio", req.sample_rate, req.buffer_frames, turn, true)) {
            Ok((s, info)) => (input, input_said) = (Some(s), Some(Ok(info))),
            Err(e) => input_said = Some(Err(e)),
        }
    }
    let driver_err = |e: cpal::Error| {
        let code = match e.kind() {
            cpal::ErrorKind::DeviceBusy => Code::DeviceInUse,
            cpal::ErrorKind::UnsupportedConfig => Code::FormatNotSupported,
            cpal::ErrorKind::DeviceNotAvailable => Code::DeviceNotFound,
            _ => Code::StreamStartFailed,
        };
        DawError::new(code, format!("{name} ({what}): {e}"))
    };

    // Best format the driver offers at this rate. Floats first: they need no conversion.
    const ORDER: [(cpal::SampleFormat, DeviceSampleFormat); 5] = [
        (cpal::SampleFormat::F32, DeviceSampleFormat::F32),
        (cpal::SampleFormat::I32, DeviceSampleFormat::I32),
        (cpal::SampleFormat::I24, DeviceSampleFormat::I24Low),
        (cpal::SampleFormat::F64, DeviceSampleFormat::F64),
        (cpal::SampleFormat::I16, DeviceSampleFormat::I16),
    ];
    let ranges: Vec<cpal::SupportedStreamConfigRange> = device.supported_output_configs().map_err(driver_err)?.collect();
    let fits = |r: &&cpal::SupportedStreamConfigRange| r.min_sample_rate() <= req.sample_rate && req.sample_rate <= r.max_sample_rate();
    // Stereo if the driver lists it; otherwise the fewest channels that hold the source; one channel
    // (a speakerphone, a headset while its microphone is on) before no sound at all.
    let offered = |least: usize| {
        ORDER.iter().find_map(|(cf, ours)| ranges.iter().filter(fits).filter(|r| r.sample_format() == *cf && usize::from(r.channels()) >= least).min_by_key(|r| r.channels()).map(|r| (*r, *ours)))
    };
    let Some((range, fmt)) = offered(req.channels.min(2)).or_else(|| offered(1)) else {
        let rates: Vec<String> = ranges.iter().map(|r| format!("{}-{} Hz {}", r.min_sample_rate(), r.max_sample_rate(), r.sample_format())).collect();
        return Err(DawError::new(
            Code::FormatNotSupported,
            format!("{name} ({what}) does not offer {} Hz. It offers: {}", req.sample_rate, if rates.is_empty() { "nothing".to_string() } else { rates.join(", ") }),
        ));
    };
    let dev_ch = usize::from(range.channels());
    let config = cpal::StreamConfig {
        channels: range.channels(),
        sample_rate: req.sample_rate,
        buffer_size: req.buffer_frames.map_or(cpal::BufferSize::Default, cpal::BufferSize::Fixed),
    };

    let src_ch = req.channels.max(1);
    let bps = fmt.bytes_per_sample();
    let rate = f64::from(req.sample_rate);
    let mut scratch = vec![0.0f32; STEP * src_ch];
    let mut last: Option<Instant> = None;
    let mut marked = false;
    let granted = Arc::new(AtomicU64::new(0));
    let (granted_cb, stats_cb, stats_err) = (granted.clone(), stats.clone(), stats);
    patience::wanted(stop)?;
    let stream = device
        .build_output_stream_raw(
            config,
            range.sample_format(),
            move |data: &mut cpal::Data, _: &cpal::OutputCallbackInfo| {
                if !marked {
                    crucible_diagnostics::mark_realtime_thread();
                    marked = true;
                }
                let bytes = data.bytes_mut();
                let frames = bytes.len() / (dev_ch * bps);
                let now = Instant::now();
                if let Some(prev) = last {
                    let gap = now.duration_since(prev).as_micros() as u64;
                    stats_cb.worst_gap_us.fetch_max(gap, Ordering::Relaxed);
                    if gap as f64 > 1.5e6 * frames as f64 / rate {
                        stats_cb.late.fetch_add(1, Ordering::Relaxed);
                    }
                }
                last = Some(now);
                stats_cb.wakeups.fetch_add(1, Ordering::Relaxed);
                granted_cb.fetch_max(frames as u64, Ordering::Relaxed);
                for chunk in bytes.chunks_mut(STEP * dev_ch * bps) {
                    let n = chunk.len() / (dev_ch * bps);
                    let src = &mut scratch[..n * src_ch];
                    callback(src);
                    write_interleaved(src, src_ch, chunk, dev_ch, fmt);
                }
            },
            move |e: cpal::Error| {
                if e.kind() == cpal::ErrorKind::Xrun {
                    stats_err.xruns.fetch_add(1, Ordering::Relaxed);
                } else if !crate::input::goes_on(e.kind()) {
                    // The stream is ending: no longer real-time.
                    *failure.lock().unwrap_or_else(|p| p.into_inner()) = Some(DawError::new(Code::StreamStopped, gone_words(&e.to_string())));
                }
            },
            None,
        )
        .map_err(driver_err)?;
    // The driver has opened. From here on what plays through it runs too, plugins among it, and a crash
    // in one of those is not the driver's.
    drop(opening);
    patience::wanted(stop)?;
    stream.play().map_err(driver_err)?;

    // The buffer the driver really uses shows in the first callbacks. One that never calls (switched
    // off, a clock that does not run) would leave the song standing at its start, silent, without a
    // word: until 2026-12-28 it did.
    let t0 = Instant::now();
    while granted.load(Ordering::Relaxed) == 0 {
        if t0.elapsed() > FIRST_CALL {
            return Err(DawError::new(Code::DriverSilent, format!("{name} ({what}) opened, and did not ask for sound within {:.0} s", FIRST_CALL.as_secs_f64())));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    // Shared mode often starts with a short request and settles on a longer one.
    std::thread::sleep(Duration::from_millis(60));
    let buffer_frames = granted.load(Ordering::Relaxed) as u32;
    Ok((
        (stream, input),
        OpenedOutput {
            device: name,
            sample_rate: req.sample_rate,
            device_channels: range.channels(),
            format: fmt.label().to_string(),
            requested_period_ms: req.buffer_frames.map_or(0.0, |f| f64::from(f) * 1000.0 / rate),
            buffer_frames,
            buffer_ms: f64::from(buffer_frames) * 1000.0 / rate,
        },
        input_said,
    ))
}

#[cfg(test)]
mod tests {
    /// Every combination of what is installed, chosen and works: the first kind of driver in the order
    /// that works is used, an ASIO driver only if it is the output's own, each is asked once, and what
    /// failed is said.
    #[cfg(feature = "stand-in")]
    #[test]
    fn the_first_driver_that_works_is_used() {
        use super::*;
        use crate::stand_in::StandIn;
        let info = OpenedOutput { device: "Stand-in".into(), sample_rate: 48_000, device_channels: 2, format: String::new(), requested_period_ms: 0.0, buffer_frames: 480, buffer_ms: 10.0 };
        let umc = "OUT 1-2 (BEHRINGER UMC 202HD 192k)";
        let chip = "Speakers (Realtek(R) Audio)";
        let own = "UMC ASIO Driver".to_string();
        let stray = "ASIO4ALL v2".to_string();
        for asio in [vec![], vec![own.clone()], vec![stray.clone()], vec![stray.clone(), own.clone()]] {
            for device in [None, Some(umc), Some(chip)] {
                for default in [umc, chip] {
                    for wanted in [None, Some(Driver::Asio), Some(Driver::Exclusive), Some(Driver::Shared)] {
                        for works in 0..8u8 {
                            let ok = |d: Driver| works & (1 << d as u8) != 0;
                            let req = OutputRequest { driver: wanted, device: device.map(str::to_string), sample_rate: 48_000, channels: 2, ..OutputRequest::default() };
                            let (mut tried, mut made) = (Vec::new(), 0);
                            let got = in_order(
                                &req,
                                device.is_none().then_some(default),
                                &asio,
                                &mut || {
                                    made += 1;
                                    Box::new(|_: &mut [f32]| {})
                                },
                                &mut |d, r, cb| {
                                    tried.push((d, r.device.clone()));
                                    if !ok(d) {
                                        return Err(DawError::new(Code::DriverSilent, format!("{} said no", d.name())));
                                    }
                                    drop(cb);
                                    Ok(Output { driver: d, kind: Kind::StandIn(StandIn::idle(d)), info: info.clone(), notes: Vec::new(), input: None, input_error: None, _input_hold: None })
                                },
                            );
                            // The only one will do if it is asked for outright, for a device that is named.
                            let belongs = device.unwrap_or(default) == umc && asio.contains(&own) || wanted.is_some() && device.is_some() && asio.len() == 1;
                            let mut order = [Driver::Asio, Driver::Exclusive, Driver::Shared].to_vec();
                            order.retain(|d| wanted.is_none_or(|w| w == *d) && (*d != Driver::Asio || belongs));
                            let first = order.iter().position(|d| ok(*d));
                            let what = format!("asio {asio:?}, device {device:?}, default {default}, driver {wanted:?}, works {works:03b}");
                            assert_eq!(got.as_ref().ok().map(|o| o.driver), first.map(|i| order[i]), "{what}");
                            assert_eq!(tried.iter().map(|t| t.0).collect::<Vec<_>>(), order[..first.map_or(order.len(), |i| i + 1)], "{what}");
                            assert_eq!(made, tried.len(), "{what}");
                            for (d, name) in &tried {
                                let expect = if *d == Driver::Asio { asio.iter().find(|a| **a == own).or(asio.first()).cloned() } else { req.device.clone() };
                                assert_eq!(*name, expect, "{what}");
                            }
                            // Whatever was tried in vain is told, by the notes or by the error.
                            let told = got.map_or_else(|e| e.message, |o| o.notes.join(" | "));
                            for (d, _) in tried.iter().filter(|t| !ok(t.0)) {
                                assert!(told.contains(&format!("{} said no", d.name())), "{what}: {told}");
                            }
                        }
                    }
                }
            }
        }
    }

    /// ASIO needs too long, and exclusive mode is opened in its place, with inputs of its own in the same
    /// queue. When the ASIO driver comes back after all, those go on as they were. Until 2026-12-28 it
    /// took the queue over and closed it, and the guitar was silent without a word.
    #[cfg(feature = "stand-in")]
    #[test]
    fn a_driver_that_comes_too_late_leaves_the_inputs_alone() {
        use super::*;
        use crate::stand_in::{self, Manners};
        let slow = Duration::from_millis(300);
        let capture = Capture::new();
        let req = OutputRequest { sample_rate: 48_000, channels: 2, input: Some(capture.clone()), ..OutputRequest::default() };
        let out = in_order(&req, Some("UMC"), &["UMC".to_string()], &mut || Box::new(|_: &mut [f32]| {}), &mut |driver, r, cb| {
            let asio = driver == Driver::Asio;
            stand_in::plug(Some(if asio { "UMC" } else { "OUT 1-2 (UMC)" }));
            stand_in::behave(Manners { driver, inputs: if asio { 8 } else { 2 }, open_takes: if asio { slow } else { Duration::ZERO }, patience: slow / 6, ..Manners::default() });
            let (o, info, input) = stand_in::start(r, cb)?;
            let (input, input_error) = said(input);
            Ok(Output { driver, kind: Kind::StandIn(o), info, notes: Vec::new(), input, input_error, _input_hold: None })
        })
        .unwrap();
        assert!(out.driver() == Driver::Exclusive && out.input.is_some());
        let t0 = Instant::now();
        while t0.elapsed() < slow * 2 {
            assert_eq!(capture.channels(), 2, "after {:?}", t0.elapsed());
            std::thread::sleep(Duration::from_millis(5));
        }
        capture.skip(usize::MAX / 2);
        std::thread::sleep(Duration::from_millis(100));
        assert!(capture.frames_ready() > 0, "and sound still comes in");
        stand_in::plug(Some(stand_in::NAME));
    }

    /// A driver that crashed Crucible while it was opened is left alone from then on, until the person
    /// chooses again; one that opened, or said no, is not.
    #[test]
    fn a_driver_that_took_the_program_down_is_not_tried_again() {
        let file = crucible_diagnostics::test_folder("asio-marker").join("opening.txt");
        let _ = std::fs::remove_file(&file);
        let of = |name: &str| super::mark(Some(file.clone()), name);
        drop(of("UMC ASIO Driver").unwrap());
        assert!(!file.exists(), "it came back");
        std::mem::forget(of("UMC ASIO Driver").unwrap()); // the crash
        assert_eq!(of("UMC ASIO Driver").err().unwrap().code, super::Code::DriverLeftAlone);
        assert_eq!(of("UMC ASIO Driver").err().unwrap().code, super::Code::DriverLeftAlone, "for as long as nobody chooses");
        drop(of("Another ASIO Driver").unwrap());
        assert!(of("UMC ASIO Driver").is_ok(), "one marker: another driver has opened since");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn an_unplugged_device_is_said_in_words_with_the_raw_error_kept() {
        let raw = "Failed to get current padding: OS Error -2004287484 (FormatMessageW() returned error 317) (os error -2004287484)";
        let said = super::gone_words(raw);
        assert!(said.starts_with("the audio device went away: unplugged") && said.contains(raw), "{said}");
        assert_eq!(super::gone_words("something else"), "something else");
    }
}
