//! A sound device that is not there, for the tests of everything above the drivers (2026-12-22):
//! it asks for sound at the pace a real one would, has two inputs with a tone on the first, and can
//! be pulled out. Built only with the `stand-in` feature, which only tests turn on, so that no test
//! ever opens the machine's own device.

// PLATFORM: portable: a thread and a clock.

use crate::input::{Capture, InputInfo};
use crate::output::{Driver, InputSaid, OutputRequest, may_hear};
use crate::{Endpoint, OpenedOutput, OutputCallback, StreamStats};
use crucible_diagnostics::{Code, DawError};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const NAME: &str = "Stand-in";
/// The same one while its inputs cannot be had: another program has them, or they run at another rate.
pub const NO_INPUTS: &str = "Stand-in, inputs taken";
/// What its driver calls its inputs.
pub const INPUTS: [&str; 2] = ["Guitar In", "In 2"];

thread_local! {
    static THERE: RefCell<Option<String>> = RefCell::new(Some(NAME.to_string()));
    static CHANGES: Cell<u64> = const { Cell::new(0) };
}

/// The device that is plugged in for whoever opens one next on this thread, by its name: `NAME`,
/// another, or none. One that is open is pulled out with `Output::pull_out`.
pub fn plug(there: Option<&str>) {
    THERE.set(there.map(str::to_string));
    stir();
}

/// The system reports a change that means nothing, as Windows does when a device is opened.
pub fn stir() {
    CHANGES.set(CHANGES.get() + 1);
}

/// What `DeviceWatch::changes` would say.
pub fn changes() -> u64 {
    CHANGES.get()
}

/// What `endpoints` would list: the one device, which is then the default output.
pub fn endpoints() -> Vec<Endpoint> {
    THERE.with_borrow(|there| there.iter().map(|n| Endpoint { name: n.clone(), input: false, default: true, rate: None, channels: None, bits: None, used_by: Vec::new() }).collect())
}

pub(crate) struct StandIn {
    stop: Arc<AtomicBool>,
    pub(crate) failure: Arc<Mutex<Option<DawError>>>,
    wakeups: Arc<AtomicU64>,
    capture: Option<Arc<Capture>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl StandIn {
    pub(crate) fn stats(&self) -> StreamStats {
        StreamStats { wakeups: self.wakeups.load(Relaxed), ..StreamStats::default() }
    }

    /// The cable is pulled: no more calls, and the reason where a driver leaves it.
    pub(crate) fn pull_out(&self) {
        self.failure.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(|| DawError::new(Code::StreamStopped, "the stand-in was pulled out"));
        if let Some(c) = &self.capture {
            c.lose();
        }
    }

    pub(crate) fn shutdown(&mut self) -> Result<(), DawError> {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
        self.failure.lock().unwrap_or_else(|p| p.into_inner()).clone().map_or(Ok(()), Err)
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

pub(crate) fn start(req: &OutputRequest, callback: OutputCallback) -> Result<(StandIn, OpenedOutput, InputSaid), DawError> {
    let Some(name) = THERE.with_borrow(Clone::clone) else {
        return Err(DawError::new(Code::NoOutputDevice, "the stand-in is not plugged in"));
    };
    let (frames, channels, rate) = (req.buffer_frames.unwrap_or(480).clamp(16, 8_192) as usize, req.channels.max(1), f64::from(req.sample_rate));
    let period = Duration::from_secs_f64(frames as f64 / rate);
    let (stop, failure, wakeups) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)), Arc::new(AtomicU64::new(0)));
    let mut callback = crate::guarded(callback, failure.clone());
    let refused = may_hear(req, &name).err().or_else(|| (name == NO_INPUTS).then(|| DawError::new(Code::DeviceInUse, "another program has the stand-in's inputs")));
    let capture = req.input.clone().filter(|_| refused.is_none());
    if let Some(c) = &capture {
        c.open_as(INPUTS.len(), true);
    }
    let (stop_t, failure_t, wakeups_t, capture_t) = (stop.clone(), failure.clone(), wakeups.clone(), capture.clone());
    let thread = std::thread::Builder::new()
        .name("crucible stand-in device".into())
        .spawn(move || {
            crucible_diagnostics::mark_realtime_thread();
            let mut buf = vec![0.0f32; frames * channels];
            let mut tone = vec![0.0f32; frames * INPUTS.len()];
            let (mut k, mut next) = (0u64, Instant::now());
            while !stop_t.load(Relaxed) && failure_t.lock().unwrap_or_else(|p| p.into_inner()).is_none() {
                if let Some(c) = capture_t.as_ref().filter(|c| !c.gone()) {
                    for f in tone.as_chunks_mut::<2>().0 {
                        f[0] = (std::f64::consts::TAU * 220.0 * k as f64 / rate).sin() as f32 * 0.1;
                        k += 1;
                    }
                    c.push(&tone, INPUTS.len());
                }
                callback(&mut buf);
                wakeups_t.fetch_add(1, Relaxed);
                next += period;
                match next.checked_duration_since(Instant::now()) {
                    Some(wait) => std::thread::park_timeout(wait),
                    None => next = Instant::now(), // a busy machine: carry on from here
                }
            }
        })
        .map_err(|e| DawError::new(Code::StreamStartFailed, format!("could not start the stand-in: {e}")))?;
    let info = || InputInfo {
        device: name.clone(),
        channels: INPUTS.len() as u16,
        format: "32-bit float".to_string(),
        driver: Driver::Shared.name().to_string(),
        names: INPUTS.map(str::to_string).to_vec(),
    };
    let input = req.input.as_ref().map(|_| refused.map_or_else(|| Ok(info()), Err));
    let info = OpenedOutput {
        device: name,
        sample_rate: req.sample_rate,
        device_channels: channels as u16,
        format: "32-bit float".to_string(),
        requested_period_ms: 0.0,
        buffer_frames: frames as u32,
        buffer_ms: period.as_secs_f64() * 1000.0,
    };
    Ok((StandIn { stop, failure, wakeups, capture, thread: Some(thread) }, info, input))
}
