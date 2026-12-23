//! One way to open an output, whatever the driver: ASIO, WASAPI exclusive or WASAPI shared.
//!
//! Order of preference when the caller does not choose (D-018): the device's ASIO driver if one
//! is installed, else exclusive mode, else shared mode with a note saying why.

// PLATFORM: portable code. ASIO (Windows only, cpal's "asio" feature) and shared mode go through
// cpal, which is CoreAudio on macOS and ALSA / PipeWire / JACK on Linux, so this same path is
// the whole output layer there. Exclusive mode is the Windows-only module wasapi_exclusive.rs.

use crate::convert::{DeviceSampleFormat, write_interleaved};
use crate::input::{Capture, InputInfo, InputStream, open_input};
use crate::{ExclusiveOutput, OpenedOutput, OutputCallback, StreamStats};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crucible_diagnostics::{Code, DawError};
use serde::Serialize;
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
        Some(of) if !crate::same_device(of, device) => Err(DawError::new(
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
    /// Why the stream stopped by itself, if it did.
    pub fn failure(&self) -> Option<DawError> {
        match &self.kind {
            Kind::Exclusive(o) => o.failure(),
            Kind::Cpal(o) => o.failure.lock().unwrap_or_else(|p| p.into_inner()).clone(),
            #[cfg(feature = "stand-in")]
            Kind::StandIn(o) => o.failure.lock().unwrap_or_else(|p| p.into_inner()).clone(),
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
    Ok(Output { driver: Driver::Shared, kind: Kind::StandIn(o), info, notes: Vec::new(), input, input_error, _input_hold: None })
}

/// Names of the installed ASIO drivers. Empty when there are none or ASIO is not compiled in.
pub fn asio_drivers() -> Vec<String> {
    let Some(host) = asio_host() else { return Vec::new() };
    host.output_devices().map(|d| d.filter_map(|d| d.description().ok().map(|x| x.name().to_string())).collect()).unwrap_or_default()
}

fn asio_host() -> Option<cpal::Host> {
    let id = cpal::available_hosts().into_iter().find(|h| h.name() == "ASIO")?;
    cpal::host_from_id(id).ok()
}

/// Open an output and start calling the callback for audio. `make` builds the callback; it is
/// asked again when one driver fails and the next is tried.
pub fn open_output(req: &OutputRequest, make: &mut dyn FnMut() -> OutputCallback) -> Result<Output, DawError> {
    let mut out = open_output_only(req, make)?;
    // A shared-mode input beside an exclusive or shared output (D-057). An ASIO output opened
    // its driver's inputs itself, before its own stream, so they share each driver call.
    if let Some(capture) = &req.input
        && out.driver != Driver::Asio
    {
        match may_hear(req, &out.info.device).and_then(|()| hold_input(&out.info.device, req.sample_rate, capture)) {
            Ok((hold, info)) => (out.input, out._input_hold) = (Some(info), Some(hold)),
            Err(e) => out.input_error = Some(e),
        }
    }
    if let Some(i) = &out.input
        && out.driver != Driver::Asio
    {
        out.notes.push(format!("The inputs of {} are read in shared mode: Windows may convert them, and they are heard about one input buffer later than with ASIO.", i.device));
    }
    Ok(out)
}

fn open_output_only(req: &OutputRequest, make: &mut dyn FnMut() -> OutputCallback) -> Result<Output, DawError> {
    let wrap = |driver, kind: Kind, info: OpenedOutput, notes, input: InputSaid| {
        let (input, input_error) = said(input);
        Output { driver, kind, info, notes, input, input_error, _input_hold: None }
    };
    let exclusive = |cb| crate::open_exclusive_output(req.device.clone(), req.sample_rate, req.buffer_frames, req.channels, cb);
    match req.driver {
        Some(Driver::Asio) => {
            let drivers = asio_drivers();
            let (asio_req, note) = for_asio(req, &drivers, true)?;
            let o = CpalOutput::open(true, &asio_req, make())?;
            Ok(wrap(Driver::Asio, Kind::Cpal(o.0), o.1, note.into_iter().collect(), o.2))
        }
        Some(Driver::Exclusive) => {
            let o = exclusive(make())?;
            let info = o.info().clone();
            Ok(wrap(Driver::Exclusive, Kind::Exclusive(o), info, vec![], None))
        }
        Some(Driver::Shared) => {
            let o = CpalOutput::open(false, req, make())?;
            Ok(wrap(Driver::Shared, Kind::Cpal(o.0), o.1, vec![SHARED_NOTE.to_string()], None))
        }
        None => {
            let mut notes = Vec::new();
            let drivers = asio_drivers();
            // ASIO first, if one of its drivers belongs to the chosen output (or nothing was chosen).
            if let Ok((asio_req, note)) = for_asio(req, &drivers, false) {
                match CpalOutput::open(true, &asio_req, make()) {
                    Ok(o) => return Ok(wrap(Driver::Asio, Kind::Cpal(o.0), o.1, note.into_iter().collect(), o.2)),
                    Err(e) => notes.push(format!("ASIO was tried first and failed: {e}")),
                }
            }
            match exclusive(make()) {
                Ok(o) => {
                    let info = o.info().clone();
                    Ok(wrap(Driver::Exclusive, Kind::Exclusive(o), info, notes, None))
                }
                Err(e) => {
                    notes.push(format!("Exclusive mode was tried and failed: {e}"));
                    notes.push(SHARED_NOTE.to_string());
                    let o = CpalOutput::open(false, req, make())?;
                    Ok(wrap(Driver::Shared, Kind::Cpal(o.0), o.1, notes, None))
                }
            }
        }
    }
}

/// A shared-mode input on a thread of its own: cpal streams stay on the thread that made them.
/// Dropping it ends the stream.
struct InputHold {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for InputHold {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

/// Open the shared-mode input that belongs to the output named `output` (the same interface:
/// "IN 1-2 (BEHRINGER UMC 202HD 192k)" beside "OUT 1-2 (BEHRINGER UMC 202HD 192k)"). Never some
/// other device's input: a laptop's microphone must not stand in for an interface.
fn hold_input(output: &str, rate: u32, capture: &Arc<Capture>) -> Result<(InputHold, InputInfo), DawError> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<InputInfo, DawError>>();
    let (stop_t, capture_t, output_t) = (stop.clone(), capture.clone(), output.to_string());
    let thread = std::thread::Builder::new()
        .name("crucible input stream".into())
        .spawn(move || {
            let host = cpal::default_host();
            let named = |d: &cpal::Device| d.description().map(|x| x.name().to_string()).unwrap_or_default();
            let all: Vec<cpal::Device> = host.input_devices().map(|d| d.collect()).unwrap_or_default();
            let names: Vec<String> = all.iter().map(named).collect();
            let device = match crate::closest_name(&output_t, &names) {
                Some(n) => all.into_iter().find(|d| named(d) == n),
                None => None,
            };
            let Some(device) = device else {
                let _ = ready_tx.send(Err(DawError::new(
                    Code::DeviceNotFound,
                    format!("no input belongs to the output '{output_t}'. Inputs on this machine: {}", if names.is_empty() { "none".to_string() } else { names.join("; ") }),
                )));
                return;
            };
            match open_input(&device, "shared", rate, None, &capture_t, false) {
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
                Ok((stream, info)) => {
                    let _ = ready_tx.send(Ok(info));
                    while !stop_t.load(Ordering::Relaxed) {
                        std::thread::park_timeout(Duration::from_millis(50));
                    }
                    drop(stream);
                }
            }
        })
        .map_err(|e| DawError::new(Code::StreamStartFailed, format!("could not start the input thread: {e}")))?;
    match ready_rx.recv() {
        Ok(Ok(info)) => Ok((InputHold { stop, thread: Some(thread) }, info)),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => Err(DawError::new(Code::StreamStartFailed, "the input thread ended before opening the device")),
    }
}

/// The request with its device named the way the ASIO driver is named, and a note if that name
/// was worked out. `only_one_will_do`: with ASIO asked for outright, a machine's only ASIO driver
/// is used even when its name shares nothing with the chosen output.
fn for_asio(req: &OutputRequest, drivers: &[String], only_one_will_do: bool) -> Result<(OutputRequest, Option<String>), DawError> {
    if drivers.is_empty() {
        return Err(DawError::new(Code::NoOutputDevice, "no ASIO driver is installed on this machine (Settings, Audio shows what is)"));
    }
    let Some(wanted) = &req.device else { return Ok((req.clone(), None)) };
    if drivers.iter().any(|d| d.eq_ignore_ascii_case(wanted)) {
        return Ok((req.clone(), None));
    }
    let picked = crate::closest_name(wanted, drivers).or_else(|| (only_one_will_do && drivers.len() == 1).then(|| drivers[0].as_str()));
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
    stop: Arc<AtomicBool>,
    failure: Arc<Mutex<Option<DawError>>>,
    stats: Arc<CpalStats>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Frames converted per step inside the callback. A driver buffer larger than this is filled in
/// several steps, so no buffer size needs an allocation.
const STEP: usize = 2048;

impl CpalOutput {
    /// Open the stream. The third part says how the inputs went, when an ASIO output was asked to
    /// read them too (`req.input`).
    fn open(asio: bool, req: &OutputRequest, callback: OutputCallback) -> Result<(CpalOutput, OpenedOutput, InputSaid), DawError> {
        let stop = Arc::new(AtomicBool::new(false));
        let failure = Arc::new(Mutex::new(None));
        let callback = crate::guarded(callback, failure.clone());
        let stats = Arc::new(CpalStats::default());
        type Ready = Result<(OpenedOutput, InputSaid), DawError>;
        let (ready_tx, ready_rx) = mpsc::channel::<Ready>();
        let (stop_t, failure_t, stats_t, req_t) = (stop.clone(), failure.clone(), stats.clone(), req.clone());
        let thread = std::thread::Builder::new()
            .name(if asio { "crucible asio stream" } else { "crucible shared stream" }.into())
            .spawn(move || match start(asio, &req_t, callback, stats_t, failure_t.clone()) {
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
                Ok((streams, info, input)) => {
                    let _ = ready_tx.send(Ok((info, input)));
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
        match ready_rx.recv() {
            Ok(Ok((info, input))) => Ok((CpalOutput { stop, failure, stats, thread: Some(thread) }, info, input)),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err(DawError::new(Code::StreamStartFailed, "the stream thread ended before opening the device")),
        }
    }

    fn shutdown(&mut self) -> Result<(), DawError> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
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
) -> Result<(Streams, OpenedOutput, InputSaid), DawError> {
    let what = if asio { "ASIO" } else { "shared-mode" };
    let host = if asio {
        asio_host().ok_or_else(|| DawError::new(Code::NoOutputDevice, "no ASIO driver is installed, or this build has no ASIO support"))?
    } else {
        cpal::default_host()
    };
    let named = |d: &cpal::Device| d.description().map(|x| x.name().to_string()).unwrap_or_default();
    let device = match &req.device {
        None => host.default_output_device().ok_or_else(|| {
            DawError::new(Code::NoOutputDevice, if asio { "no ASIO driver is installed on this machine (audio.output shows what is)".to_string() } else { format!("no default {what} output") })
        })?,
        Some(needle) => {
            let lower = needle.to_lowercase();
            let all: Vec<cpal::Device> = host.output_devices().map_err(|e| DawError::new(Code::AudioDriverError, format!("listing {what} outputs: {e}")))?.collect();
            let names: Vec<String> = all.iter().map(named).collect();
            let close = crate::closest_name(needle, &names).map(str::to_string);
            let mut hits: Vec<cpal::Device> = all.into_iter().filter(|d| named(d).to_lowercase().contains(&lower)).collect();
            if hits.is_empty()
                && let Some(close) = close
                && let Ok(found) = host.output_devices()
            {
                hits = found.filter(|d| named(d) == close).collect();
            }
            match hits.len() {
                1 => hits.remove(0),
                0 => return Err(DawError::new(Code::DeviceNotFound, format!("no {what} output's name contains '{needle}'"))),
                _ => return Err(DawError::new(Code::DeviceAmbiguous, format!("'{needle}' matches several {what} outputs: {}", hits.iter().map(named).collect::<Vec<_>>().join("; ")))),
            }
        }
    };
    let name = named(&device);
    // ASIO inputs (D-057): the same driver, opened before the output so that, in each driver
    // call, the input's callback runs first and what came in goes out in the same buffer.
    let mut input = None;
    let mut input_said = None;
    if asio && let Some(capture) = &req.input {
        match may_hear(req, &name).and_then(|()| open_input(&device, "asio", req.sample_rate, req.buffer_frames, capture, true)) {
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
    let Some((range, fmt)) = ORDER.iter().find_map(|(cf, ours)| {
        // Stereo if the driver lists it; otherwise the fewest channels that hold the source.
        let mut c: Vec<_> = ranges.iter().filter(fits).filter(|r| r.sample_format() == *cf && usize::from(r.channels()) >= req.channels.min(2)).collect();
        c.sort_by_key(|r| r.channels());
        c.first().map(|r| (*r, *ours))
    }) else {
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
    stream.play().map_err(driver_err)?;

    // The buffer the driver really uses shows in the first callbacks.
    let t0 = Instant::now();
    while granted.load(Ordering::Relaxed) == 0 && t0.elapsed() < Duration::from_millis(500) {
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
    #[test]
    fn an_unplugged_device_is_said_in_words_with_the_raw_error_kept() {
        let raw = "Failed to get current padding: OS Error -2004287484 (FormatMessageW() returned error 317) (os error -2004287484)";
        let said = super::gone_words(raw);
        assert!(said.starts_with("the audio device went away: unplugged") && said.contains(raw), "{said}");
        assert_eq!(super::gone_words("something else"), "something else");
    }
}
