//! A sound device that is not there, for the tests of everything above the drivers (2026-12-22):
//! it asks for sound at the pace a real one would, has two inputs with a tone on the first, and can
//! be pulled out. Built only with the `stand-in` feature, which only tests turn on, so that no test
//! ever opens the machine's own device.
//!
//! It is polite unless it is told otherwise (`behave`, 2026-12-28): real drivers ask for one frame or
//! for eight thousand, come late or all at once, open one time in three, stop asking without a word,
//! or never come back from a call. `Manners::of` makes such a one from a seed.

// PLATFORM: portable: a thread and a clock.

use crate::input::{Capture, InputInfo, MAX_CHANNELS, Turn};
use crate::output::{Driver, InputSaid, OutputRequest, STEP, may_hear};
use crate::{Endpoint, OpenedOutput, OutputCallback, StreamStats, patience};
use crucible_diagnostics::{Code, DawError};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub const NAME: &str = "Stand-in";
/// The same one while its inputs cannot be had: another program has them, or they run at another rate.
pub const NO_INPUTS: &str = "Stand-in, inputs taken";
/// What its driver calls its inputs.
pub const INPUTS: [&str; 2] = ["Guitar In", "In 2"];

/// How a device behaves, as plain data.
#[derive(Debug, Clone, PartialEq)]
pub struct Manners {
    pub driver: Driver,
    /// Frames it asks for, one after the other and over again. Empty: what was requested, or 480.
    pub sizes: Vec<usize>,
    /// So many calls one straight after another, then a pause as long as all of them.
    pub burst: usize,
    /// How fast it really asks, against the rate it was opened at.
    pub pace: f64,
    /// Every so many calls it comes this much late.
    pub late: Option<(u64, Duration)>,
    /// It opens every so-many-th time it is asked to.
    pub opens_one_in: u64,
    pub open_takes: Duration,
    pub stop_takes: Duration,
    /// How long it is waited for when it takes its time over one of the two. Otherwise it gets the
    /// seconds a real driver gets: a computer with much to do is not a driver that hangs.
    pub patience: Duration,
    /// It asks this often and then no more, and says nothing. 0: it opens and never asks.
    pub silent_after: Option<u64>,
    /// It asks this often and then stops with an error: unplugged, reset, another sample rate.
    pub dies_after: Option<u64>,
    /// Input channels.
    pub inputs: usize,
    /// Its inputs are a stream of their own: so many frames at a time, at this pace.
    pub inputs_apart: Option<(usize, f64)>,
    pub inputs_taken: bool,
}

impl Default for Manners {
    fn default() -> Manners {
        Manners {
            driver: Driver::Shared,
            sizes: Vec::new(),
            burst: 1,
            pace: 1.0,
            late: None,
            opens_one_in: 1,
            open_takes: Duration::ZERO,
            stop_takes: Duration::ZERO,
            patience: Duration::from_millis(150),
            silent_after: None,
            dies_after: None,
            inputs: INPUTS.len(),
            inputs_apart: None,
            inputs_taken: false,
        }
    }
}

impl Manners {
    /// How long a call is waited for that `takes` so long.
    fn waits(&self, takes: Duration) -> Duration {
        if takes.is_zero() { patience::PATIENCE } else { self.patience }
    }

    /// Bad ones, the same for the same seed: two or three faults at a time.
    pub fn of(seed: u64) -> Manners {
        let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut roll = move |n: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 11) % n
        };
        let mut m = Manners { driver: [Driver::Shared, Driver::Exclusive, Driver::Asio][roll(3) as usize], ..Manners::default() };
        for _ in 0..2 + roll(2) {
            const SIZES: [usize; 11] = [0, 1, 16, 32, 64, 441, 480, 1_024, 2_048, 4_096, 8_192];
            match roll(12) {
                0 => m.sizes = vec![SIZES[roll(11) as usize].max(1)],
                1 => m.sizes = (0..2 + roll(6)).map(|_| SIZES[roll(11) as usize]).collect(),
                2 => m.burst = 2 + roll(7) as usize,
                3 => m.pace = [0.5, 0.9, 1.1, 2.0, 4.0][roll(5) as usize],
                4 => m.late = Some((3 + roll(40), Duration::from_millis(1 + roll(80)))),
                5 => m.opens_one_in = 2 + roll(2),
                6 => m.open_takes = Duration::from_millis([20, 100, 400][roll(3) as usize]),
                7 => m.stop_takes = Duration::from_millis([20, 100, 400][roll(3) as usize]),
                8 => m.silent_after = Some([0, 1, 5, 50][roll(4) as usize]),
                9 => m.dies_after = Some([1, 5, 50, 200][roll(4) as usize]),
                10 => m.inputs = [0, 1, 3, 18, MAX_CHANNELS][roll(5) as usize],
                _ => m.inputs_apart = Some(([441, 480, 2_048][roll(3) as usize], [0.5, 0.997, 1.0, 1.003, 2.0][roll(5) as usize])),
            }
        }
        m
    }
}

/// What the devices of this thread went through.
#[derive(Default)]
pub struct Tally {
    pub opens: AtomicU64,
    /// Times its inputs were asked for.
    pub inputs: AtomicU64,
    /// Open at this moment, by name, and the most there ever were at once of one name.
    pub open: Mutex<Vec<String>>,
    pub most: AtomicU64,
    /// Calls that reached whoever plays through it after it had been let go.
    pub after_the_end: AtomicU64,
    /// What it was given to play, once somebody has put a list here.
    pub heard: Mutex<Option<Vec<f32>>>,
    /// Done when it is asked to let go, before it does.
    pub at_the_end: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

thread_local! {
    static THERE: RefCell<Option<String>> = RefCell::new(Some(NAME.to_string()));
    static CHANGES: Cell<u64> = const { Cell::new(0) };
    static LEFT_ALONE: Cell<bool> = const { Cell::new(false) };
    static MANNERS: RefCell<Manners> = RefCell::new(Manners::default());
    static TALLY: Arc<Tally> = Arc::default();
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

/// Its ASIO driver has taken the program down the last time.
pub fn leave_alone() {
    LEFT_ALONE.set(true);
}

/// What `try_asio_again` would say.
pub fn try_asio_again() -> bool {
    LEFT_ALONE.take()
}

/// How the device behaves from its next opening on.
pub fn behave(m: Manners) {
    MANNERS.set(m);
}

pub fn tally() -> Arc<Tally> {
    TALLY.with(Arc::clone)
}

/// What `DeviceWatch::changes` would say.
pub fn changes() -> u64 {
    CHANGES.get()
}

/// What `endpoints` would list: the one device, which is then the default output.
pub fn endpoints() -> Vec<Endpoint> {
    THERE.with_borrow(|there| there.iter().map(|n| Endpoint { name: n.clone(), input: false, default: true, rate: None, channels: None, bits: None, muted: None, volume: None, used_by: Vec::new() }).collect())
}

/// The queue the inputs go into, if they are open.
type Into = Arc<Mutex<Option<Arc<Capture>>>>;

pub(crate) struct StandIn {
    who: String,
    patience: Duration,
    pub(crate) driver: Driver,
    stop: Arc<AtomicBool>,
    pub(crate) failure: Arc<Mutex<Option<DawError>>>,
    wakeups: Arc<AtomicU64>,
    capture: Into,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The inputs of the device `name` for `req`, or why they cannot be had.
fn inputs(req: &OutputRequest, name: &str, m: &Manners, tally: &Tally, stop: &Arc<AtomicBool>) -> Result<InputInfo, DawError> {
    tally.inputs.fetch_add(1, Relaxed);
    may_hear(req, name)?;
    if name == NO_INPUTS || m.inputs_taken {
        return Err(DawError::new(Code::DeviceInUse, "another program has the stand-in's inputs"));
    }
    if m.inputs == 0 {
        return Err(DawError::new(Code::DeviceNotFound, "the stand-in has no inputs"));
    }
    if let Some(c) = &req.input {
        Turn { capture: c.clone(), stop: stop.clone() }.open_as(m.inputs, m.inputs_apart.is_none())?;
    }
    Ok(InputInfo {
        device: name.replacen("Speakers (", "Microphone (", 1), // as Windows names the two of one device
        channels: m.inputs as u16,
        format: "32-bit float".to_string(),
        driver: m.driver.name().to_string(),
        names: if m.inputs == INPUTS.len() { INPUTS.map(str::to_string).to_vec() } else { Vec::new() },
    })
}

impl StandIn {
    /// One that is open and does nothing, for a test of what comes before that: no thread, no wait.
    #[cfg(test)]
    pub(crate) fn idle(driver: Driver) -> StandIn {
        StandIn { who: String::new(), patience: Duration::ZERO, driver, stop: Arc::default(), failure: Arc::default(), wakeups: Arc::default(), capture: Arc::default(), thread: None }
    }

    pub(crate) fn stats(&self) -> StreamStats {
        StreamStats { wakeups: self.wakeups.load(Relaxed), ..StreamStats::default() }
    }

    /// The cable is pulled: no more calls, and the reason where a driver leaves it.
    pub(crate) fn pull_out(&self) {
        self.failure.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(|| DawError::new(Code::StreamStopped, "the stand-in was pulled out"));
        if let Some(c) = &*self.capture.lock().unwrap_or_else(|p| p.into_inner()) {
            c.lose();
        }
    }

    /// Its inputs alone, once more.
    pub(crate) fn open_inputs(&self, req: &OutputRequest, name: &str) -> Result<InputInfo, DawError> {
        let mut into = self.capture.lock().unwrap_or_else(|p| p.into_inner());
        *into = None;
        let info = MANNERS.with_borrow(|m| inputs(req, name, m, &tally(), &self.stop))?;
        *into = req.input.clone();
        Ok(info)
    }

    pub(crate) fn shutdown(&mut self) -> Result<(), DawError> {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            patience::end_of(&self.who, self.patience, t)?;
        }
        self.failure.lock().unwrap_or_else(|p| p.into_inner()).clone().map_or(Ok(()), Err)
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

pub(crate) fn start(req: &OutputRequest, mut callback: OutputCallback) -> Result<(StandIn, OpenedOutput, InputSaid), DawError> {
    let Some(name) = THERE.with_borrow(Clone::clone) else {
        return Err(DawError::new(Code::NoOutputDevice, "the stand-in is not plugged in"));
    };
    // One per thread, as every test has its own.
    let who = format!("{name} ({:?})", std::thread::current().id());
    patience::may_ask(&who)?;
    let (m, tally) = (MANNERS.with_borrow(Clone::clone), tally());
    let nth = tally.opens.fetch_add(1, Relaxed) + 1;
    let (frames, channels, rate) = (req.buffer_frames.unwrap_or(480).clamp(16, 8_192) as usize, req.channels.max(1), f64::from(req.sample_rate));
    let sizes = if m.sizes.iter().any(|s| *s > 0) { m.sizes.clone() } else { vec![frames] };
    let (stop, failure, wakeups) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)), Arc::new(AtomicU64::new(0)));
    let (tally_c, gone) = (tally.clone(), Arc::new(AtomicBool::new(false)));
    let gone_c = gone.clone();
    let mut callback = crate::guarded(
        Box::new(move |buf: &mut [f32]| {
            tally_c.after_the_end.fetch_add(u64::from(gone_c.load(Relaxed)), Relaxed);
            callback(buf);
            if let Some(all) = tally_c.heard.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
                all.extend_from_slice(buf);
            }
        }),
        failure.clone(),
        stop.clone(),
    );
    let (tx, rx) = mpsc::channel::<Result<InputSaid, DawError>>();
    let capture: Into = Arc::default();
    let (stop_t, failure_t, wakeups_t, capture_t) = (stop.clone(), failure.clone(), wakeups.clone(), capture.clone());
    let (largest, driver, to_open, to_stop, req_t, name_t) = (sizes.iter().copied().max().unwrap_or(frames), m.driver, m.waits(m.open_takes), m.waits(m.stop_takes), req.clone(), name.clone());
    let thread = std::thread::Builder::new()
        .name("crucible stand-in device".into())
        .spawn(move || {
            std::thread::sleep(m.open_takes);
            if !nth.is_multiple_of(m.opens_one_in) || m.silent_after == Some(0) {
                let _ = tx.send(Err(match m.silent_after {
                    Some(0) => DawError::new(Code::DriverSilent, "the stand-in opened, and never asked for sound"),
                    _ => DawError::new(Code::DeviceInUse, "the stand-in is busy just now"),
                }));
                return;
            }
            let input = req_t.input.as_ref().map(|c| inputs(&req_t, &name_t, &m, &tally, &stop_t).inspect(|_| *capture_t.lock().unwrap_or_else(|p| p.into_inner()) = Some(c.clone())));
            {
                let mut open = tally.open.lock().unwrap_or_else(|p| p.into_inner());
                open.push(name_t.clone());
                tally.most.fetch_max(open.iter().filter(|n| **n == name_t).count() as u64, Relaxed);
            }
            let _ = tx.send(Ok(input));
            let mut buf = vec![0.0f32; largest * channels];
            let mut tone = vec![0.0f32; largest.max(m.inputs_apart.map_or(0, |a| a.0)) * MAX_CHANNELS];
            let began = Instant::now();
            // Frames that came in so far, calls so far, and when the next one is due.
            let (mut k, mut calls, mut next) = (0u64, 0u64, began);
            crucible_diagnostics::mark_realtime_thread();
            while !stop_t.load(Relaxed) && failure_t.lock().unwrap_or_else(|p| p.into_inner()).is_none() {
                if m.silent_after.is_some_and(|n| calls >= n) {
                    std::thread::park_timeout(Duration::from_millis(5));
                    continue;
                }
                if m.dies_after.is_some_and(|n| calls >= n) {
                    *failure_t.lock().unwrap_or_else(|p| p.into_inner()) = Some(DawError::new(Code::StreamStopped, "the stand-in's driver was reset"));
                    break;
                }
                for _ in 0..m.burst.max(1) {
                    let n = sizes[calls as usize % sizes.len()];
                    if let Ok(into) = capture_t.try_lock()
                        && let Some(c) = into.as_ref().filter(|c| !c.gone() && c.channels() > 0)
                    {
                        let ch = c.channels(); // as they were opened, which may be later than this
                        // As the output asks, or by a clock of their own.
                        let (one, due) = m.inputs_apart.map_or((n, k + n as u64), |(one, pace)| (one, (began.elapsed().as_secs_f64() * rate * pace) as u64));
                        while one > 0 && k + one as u64 <= due {
                            let t = &mut tone[..one * ch];
                            for f in t.chunks_mut(ch) {
                                f[0] = (std::f64::consts::TAU * 220.0 * k as f64 / rate).sin() as f32 * 0.1;
                                k += 1;
                            }
                            c.delivered(one);
                            t.chunks(STEP * ch).for_each(|x| c.push(x, ch));
                        }
                    }
                    // In steps, as output.rs hands a large request on.
                    buf[..n * channels].chunks_mut(STEP * channels).for_each(&mut callback);
                    wakeups_t.fetch_add(1, Relaxed);
                    next += Duration::from_secs_f64(n as f64 / rate / m.pace);
                    calls += 1;
                }
                if let Some((_, by)) = m.late.filter(|(every, _)| calls.is_multiple_of(*every)) {
                    std::thread::sleep(by);
                }
                match next.checked_duration_since(Instant::now()) {
                    Some(wait) => std::thread::park_timeout(wait),
                    None => next = Instant::now(), // a busy machine: carry on from here
                }
            }
            if !stop_t.load(Relaxed) {
                // Dead by itself: it still has the device until it is let go.
                while !stop_t.load(Relaxed) {
                    std::thread::park_timeout(Duration::from_millis(5));
                }
            }
            if let Some(f) = tally.at_the_end.lock().unwrap_or_else(|p| p.into_inner()).take() {
                f();
            }
            {
                let mut open = tally.open.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(i) = open.iter().position(|n| *n == name_t) {
                    open.remove(i);
                }
            }
            gone.store(true, Relaxed);
            std::thread::sleep(m.stop_takes);
            // One that has not understood that it was stopped asks once more.
            buf[..channels].chunks_mut(channels).for_each(&mut callback);
        })
        .map_err(|e| DawError::new(Code::StreamStartFailed, format!("could not start the stand-in: {e}")))?;
    let (input, thread) = match patience::answer(&who, "opened", to_open, &rx, thread) {
        Ok((Some(Ok(input)), thread)) => (input, thread),
        Ok((Some(Err(e)), thread)) => return patience::end_of(&who, to_open, thread).and(Err(e)),
        Ok((None, _)) => return Err(DawError::new(Code::StreamStartFailed, "the stand-in ended early")),
        Err(e) => {
            stop.store(true, Relaxed);
            return Err(e);
        }
    };
    let info = OpenedOutput {
        device: name,
        sample_rate: req.sample_rate,
        device_channels: channels as u16,
        format: "32-bit float".to_string(),
        requested_period_ms: 0.0,
        buffer_frames: largest as u32,
        buffer_ms: largest as f64 * 1000.0 / rate,
    };
    Ok((StandIn { who, patience: to_stop, driver, stop, failure, wakeups, capture, thread: Some(thread) }, info, input))
}
