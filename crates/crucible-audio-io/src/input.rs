//! Sound coming in (D-057): the interface's inputs, read beside its outputs.
//!
//! The input's own callback turns what the driver delivers into 32-bit float and leaves it in a
//! `Capture`, a queue with one writer and one reader; the output's callback takes it from there.
//! With ASIO the input and the output are one driver on one clock, and the input's callback runs
//! just before the output's in the same driver call: what came in goes out in the same buffer,
//! with no delay of Crucible's own. With WASAPI the input is a stream of its own (shared mode),
//! so the reader keeps one of the input's buffers in hand to ride out the two clocks' jitter.
//!
//! The samples are the driver's, untouched: integers are scaled by the same power of two output
//! and import use, so a 24-bit input reaches the mix with exactly its 24 bits.

// PLATFORM: portable (cpal). Windows: the ASIO driver's inputs, or WASAPI shared-mode capture.
// macOS: CoreAudio input. Linux: ALSA / PipeWire / JACK input. Nothing here is OS code.

use crate::convert::{DeviceSampleFormat, read_interleaved};
use crate::patience;
use crucible_diagnostics::{Code, DawError};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};
use std::sync::Arc;

/// The most input channels a device may have for Crucible to read it.
pub const MAX_CHANNELS: usize = 64;

/// Samples the queue holds: about 0.7 s of 8 channels at 48 kHz, more than any driver delivers
/// at once.
const ROOM: usize = 1 << 18;

/// Frames converted per step inside the input's callback, so no buffer size needs an allocation.
const STEP: usize = 2048;

/// The queue between the input's callback (writer) and the output's (reader). Real-time safe on
/// both sides: atomics only.
pub struct Capture {
    buf: Vec<AtomicU32>,
    mask: usize,
    /// Samples written and read since the start. They never wrap in practice.
    head: AtomicUsize,
    tail: AtomicUsize,
    /// The device's input channels, interleaved in the queue. 0 until the input is open.
    channels: AtomicUsize,
    /// The most frames the input has delivered at once, however many pushes that took.
    period: AtomicUsize,
    /// Input and output run in one driver call on one clock (ASIO).
    together: AtomicBool,
    /// Samples the input brought that found no room: the reader was not taking them.
    lost: AtomicU64,
    /// The stream ended by itself: unplugged, or taken by another program.
    gone: AtomicBool,
    /// Loudest sample per input channel since last read (f32 bits of the absolute value), for the
    /// input meter.
    peaks: Vec<AtomicU32>,
    /// Pushes with something louder in them than `PLAYED`.
    played: AtomicU64,
}

/// Louder than this somebody plays or speaks: -40 dBFS, well above an input's own noise.
const PLAYED: f32 = 0.01;

impl std::fmt::Debug for Capture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Capture {{ channels: {}, ready: {} }}", self.channels(), self.frames_ready())
    }
}

/// What the input opened as, for the log and the window.
#[derive(Debug, Clone, Serialize)]
pub struct InputInfo {
    pub device: String,
    pub channels: u16,
    pub format: String,
    /// "asio" or "shared".
    pub driver: String,
    /// What the driver calls each input, in order; empty if it does not say (only ASIO does).
    pub names: Vec<String>,
}

impl Capture {
    pub fn new() -> Arc<Capture> {
        Arc::new(Capture {
            buf: (0..ROOM).map(|_| AtomicU32::new(0)).collect(),
            mask: ROOM - 1,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            channels: AtomicUsize::new(0),
            period: AtomicUsize::new(0),
            together: AtomicBool::new(false),
            lost: AtomicU64::new(0),
            gone: AtomicBool::new(false),
            peaks: (0..MAX_CHANNELS).map(|_| AtomicU32::new(0)).collect(),
            played: AtomicU64::new(0),
        })
    }

    /// Whether the stream ended by itself. Until 2026-12-22 nothing noticed: the track was silent.
    pub fn gone(&self) -> bool {
        self.gone.load(Relaxed)
    }

    /// The driver says the stream is over (the input's error callback, or a test).
    pub fn lose(&self) {
        self.gone.store(true, Relaxed);
    }

    /// The device's input channels; 0 while no input is open.
    pub fn channels(&self) -> usize {
        self.channels.load(Acquire)
    }

    /// Whole frames waiting to be read.
    pub fn frames_ready(&self) -> usize {
        self.head.load(Acquire).saturating_sub(self.tail.load(Acquire)).checked_div(self.channels()).unwrap_or(0)
    }

    /// Frames the reader keeps in hand beyond what it takes: none when input and output share one
    /// driver call, else one and a half of the input's buffers, so the input's next delivery
    /// always arrives before the last one is used up.
    pub fn cushion(&self) -> usize {
        if self.together.load(Relaxed) { 0 } else { self.period.load(Relaxed) * 3 / 2 }
    }

    /// The input's largest delivery so far, in frames.
    pub fn period(&self) -> usize {
        self.period.load(Relaxed)
    }

    /// Moves while somebody plays or speaks into an input.
    pub fn played(&self) -> u64 {
        self.played.load(Relaxed)
    }

    /// Samples lost because the reader was not taking them.
    pub fn lost(&self) -> u64 {
        self.lost.load(Relaxed)
    }

    /// Read whole frames into `out` (interleaved, `channels()` per frame), as many as are ready
    /// and fit. Returns the frames read. Reader only.
    pub fn read(&self, out: &mut [f32]) -> usize {
        let ch = self.channels();
        if ch == 0 {
            return 0;
        }
        let t = self.tail.load(Relaxed);
        let n = (out.len() / ch).min(self.head.load(Acquire).saturating_sub(t) / ch) * ch;
        for (i, o) in out[..n].iter_mut().enumerate() {
            *o = f32::from_bits(self.buf[(t + i) & self.mask].load(Relaxed));
        }
        self.tail.store(t + n, Release); // the slots are free for the writer only after the reads
        n / ch
    }

    /// Throw away up to `frames` of the oldest frames. Reader only.
    pub fn skip(&self, frames: usize) {
        let ch = self.channels();
        let t = self.tail.load(Relaxed);
        let n = (frames * ch).min(self.head.load(Acquire).saturating_sub(t));
        self.tail.store(t + n - n % ch.max(1), Release);
    }

    /// The loudest sample on each input channel since this was last asked, and start again.
    pub fn take_peaks(&self) -> Vec<f32> {
        self.peaks[..self.channels().min(MAX_CHANNELS)].iter().map(|p| f32::from_bits(p.swap(0, Relaxed))).collect()
    }

    /// Before the stream starts: the device's channels and whether it shares the output's call.
    /// Only the input stream, or a test standing in for one, calls this.
    pub fn open_as(&self, channels: usize, together: bool) {
        let t = self.tail.load(Relaxed);
        self.head.store(t, Release);
        self.period.store(0, Relaxed);
        self.gone.store(false, Relaxed);
        self.together.store(together, Relaxed);
        self.channels.store(channels, Release);
    }

    /// The stream has ended: nothing more comes.
    pub(crate) fn close(&self) {
        self.channels.store(0, Release);
    }

    /// Writer only: the driver brings `frames` at once, which come in one or more pushes. Until
    /// 2026-12-28 each push counted as a delivery of its own, and with a driver buffer of more than
    /// 4,096 frames the reader took most of it for a pile-up and threw it away.
    pub fn delivered(&self, frames: usize) {
        self.period.fetch_max(frames, Relaxed);
    }

    /// Writer only (the input stream, or a test standing in for one): `x` holds whole frames of
    /// `ch` samples. What does not fit is dropped and counted.
    pub fn push(&self, x: &[f32], ch: usize) {
        self.period.fetch_max(x.len() / ch.max(1), Relaxed);
        let h = self.head.load(Relaxed);
        let room = self.buf.len() - h.saturating_sub(self.tail.load(Acquire));
        let n = x.len().min(room) / ch * ch;
        for (i, v) in x[..n].iter().enumerate() {
            self.buf[(h + i) & self.mask].store(v.to_bits(), Relaxed);
        }
        self.head.store(h + n, Release);
        if n < x.len() {
            self.lost.fetch_add((x.len() - n) as u64, Relaxed);
        }
        let mut played = false;
        for (c, p) in self.peaks.iter().enumerate().take(ch) {
            let loudest = x.iter().skip(c).step_by(ch).fold(0.0f32, |m, v| m.max(v.abs()));
            p.fetch_max(loudest.to_bits(), Relaxed);
            played |= loudest > PLAYED;
        }
        self.played.fetch_add(u64::from(played), Relaxed);
    }
}

/// One try at opening the inputs, and its hold on the queue. The queue is for whoever opens: when a
/// driver takes too long, the next kind of driver gets it, and this try, should it come back after all,
/// leaves it alone. Until 2026-12-28 a late ASIO driver opened its inputs over the ones that were heard,
/// and closed them as it went: the track was silent, and nothing said so.
#[derive(Clone)]
pub(crate) struct Turn {
    pub(crate) capture: Arc<Capture>,
    /// Nobody waits for this try any more, or its stream has been let go.
    pub(crate) stop: Arc<AtomicBool>,
}

impl Turn {
    pub(crate) fn open_as(&self, channels: usize, together: bool) -> Result<(), DawError> {
        patience::wanted(&self.stop)?;
        self.capture.open_as(channels, together);
        Ok(())
    }

    /// The queue, for as long as it is this try's. Real-time safe.
    fn queue(&self) -> Option<&Capture> {
        (!self.stop.load(Relaxed)).then_some(&*self.capture)
    }
}

/// A running input stream. Dropping it ends the stream and tells the queue.
pub(crate) struct InputStream {
    _stream: cpal::Stream,
    turn: Turn,
}

impl Drop for InputStream {
    fn drop(&mut self) {
        self.turn.queue().inspect(|c| c.close());
    }
}

/// Whether a stream carries on after its error callback was given this: a gap in the sound, a
/// thread that got no priority, a default device that moved. Everything else is its end.
pub(crate) fn goes_on(kind: cpal::ErrorKind) -> bool {
    matches!(kind, cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged)
}

/// Why an input would not open, with its code. Windows answers "access denied" (0x80070005,
/// -2147024891 as cpal prints it) while its privacy switch keeps programs from the microphone, which
/// covers every input; cpal has no word of its own for that on Windows.
fn refused(name: &str, what: &str, e: &cpal::Error) -> DawError {
    let raw = e.to_string();
    let denied = e.kind() == cpal::ErrorKind::PermissionDenied || raw.contains("-2147024891") || raw.to_ascii_lowercase().contains("80070005");
    let code = match e.kind() {
        _ if denied => Code::MicrophoneBlocked,
        cpal::ErrorKind::DeviceBusy => Code::DeviceInUse,
        cpal::ErrorKind::UnsupportedConfig => Code::FormatNotSupported,
        cpal::ErrorKind::DeviceNotAvailable => Code::DeviceNotFound,
        _ => Code::StreamStartFailed,
    };
    let how = if denied { "Windows does not let desktop programs use the microphone, and no other input either. Settings, Privacy & security, Microphone: turn on 'Microphone access' and 'Let desktop apps access your microphone'. " } else { "" };
    DawError::new(code, format!("{how}Input of {name} ({what}): {raw}"))
}

/// Open `device`'s inputs at `rate` and start writing them into `turn`'s queue. `together`: the
/// output is the same ASIO driver, opened right after this, so this callback runs first in each
/// driver call. Call on the thread that keeps the stream.
pub(crate) fn open_input(device: &cpal::Device, what: &str, rate: u32, buffer: Option<u32>, turn: Turn, together: bool) -> Result<(InputStream, InputInfo), DawError> {
    use cpal::traits::{DeviceTrait, StreamTrait};
    let name = device.description().map(|x| x.name().to_string()).unwrap_or_default();
    let driver_err = |e: cpal::Error| refused(&name, what, &e);
    const ORDER: [(cpal::SampleFormat, DeviceSampleFormat); 5] = [
        (cpal::SampleFormat::F32, DeviceSampleFormat::F32),
        (cpal::SampleFormat::I32, DeviceSampleFormat::I32),
        (cpal::SampleFormat::I24, DeviceSampleFormat::I24Low),
        (cpal::SampleFormat::F64, DeviceSampleFormat::F64),
        (cpal::SampleFormat::I16, DeviceSampleFormat::I16),
    ];
    let ranges: Vec<cpal::SupportedStreamConfigRange> = device.supported_input_configs().map_err(driver_err)?.collect();
    let fits = |r: &&cpal::SupportedStreamConfigRange| r.min_sample_rate() <= rate && rate <= r.max_sample_rate();
    // Every input the device has: which ones a track hears is the engine's business.
    let Some((range, fmt)) = ORDER.iter().find_map(|(cf, ours)| ranges.iter().filter(fits).filter(|r| r.sample_format() == *cf).max_by_key(|r| r.channels()).map(|r| (r, *ours))) else {
        let offers: Vec<String> = ranges.iter().map(|r| format!("{}-{} Hz {}", r.min_sample_rate(), r.max_sample_rate(), r.sample_format())).collect();
        return Err(DawError::new(
            Code::FormatNotSupported,
            format!(
                "the input of {name} ({what}) does not offer {rate} Hz, the project's rate. It offers: {}.{}",
                if offers.is_empty() { "nothing".to_string() } else { offers.join(", ") },
                // Shared mode takes the rate Windows set for the device; Crucible never converts silently.
                if what == "shared" {
                    format!(" Windows runs this input at another rate. Use the interface's ASIO driver (Settings, Audio, Mode: Exclusive), or set this input to {rate} Hz in Windows: Sound settings, More sound settings, Recording, {name}, Properties, Advanced")
                } else {
                    String::new()
                }
            ),
        ));
    };
    let ch = usize::from(range.channels()).min(MAX_CHANNELS);
    if ch == 0 {
        return Err(DawError::new(Code::DeviceNotFound, format!("{name} ({what}) has no inputs")));
    }
    let config = cpal::StreamConfig { channels: ch as u16, sample_rate: rate, buffer_size: buffer.map_or(cpal::BufferSize::Default, cpal::BufferSize::Fixed) };
    let bps = fmt.bytes_per_sample();
    let mut scratch = vec![0.0f32; STEP * ch];
    let mut marked = false;
    let (into, end) = (turn.clone(), turn.clone());
    turn.open_as(ch, together)?;
    let shut = |e: cpal::Error| {
        turn.queue().inspect(|c| c.close());
        driver_err(e)
    };
    let stream = device
        .build_input_stream_raw(
            config,
            range.sample_format(),
            move |data: &cpal::Data, _: &cpal::InputCallbackInfo| {
                if !marked {
                    crucible_diagnostics::mark_realtime_thread();
                    marked = true;
                }
                let Some(cap) = into.queue() else { return };
                let bytes = data.bytes();
                let frames = bytes.len() / (ch * bps);
                cap.delivered(frames);
                for chunk in bytes[..frames * ch * bps].chunks(STEP * ch * bps) {
                    let n = chunk.len() / (ch * bps);
                    let s = &mut scratch[..n * ch];
                    read_interleaved(chunk, fmt, s);
                    cap.push(s, ch);
                }
            },
            move |e: cpal::Error| {
                // After an overrun the reader sees the queue run short and says so. The end of the
                // stream is noted here; with ASIO the output's own error path reports it too.
                if !goes_on(e.kind()) {
                    end.queue().inspect(|c| c.lose());
                }
            },
            None,
        )
        .map_err(shut)?;
    stream.play().map_err(shut)?;
    #[cfg(all(windows, feature = "asio"))]
    let names = if what == "asio" { crate::asio_names::input_names(ch) } else { Vec::new() };
    #[cfg(not(all(windows, feature = "asio")))]
    let names = Vec::new();
    Ok((
        InputStream { _stream: stream, turn },
        InputInfo { device: name, channels: ch as u16, format: fmt.label().to_string(), driver: what.to_string(), names },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_go_through_whole_and_in_order() {
        let c = Capture::new();
        c.open_as(2, true);
        c.push(&[0.1, -0.2, 0.3, -0.4, 0.5, -0.6], 2);
        assert_eq!(c.frames_ready(), 3);
        let mut out = [0.0f32; 4];
        assert_eq!(c.read(&mut out), 2);
        assert_eq!(out, [0.1, -0.2, 0.3, -0.4]);
        c.skip(5);
        assert_eq!(c.frames_ready(), 0);
        assert_eq!(c.take_peaks(), vec![0.5, 0.6]);
        assert_eq!(c.take_peaks(), vec![0.0, 0.0], "peaks start again once read");
    }

    #[test]
    fn a_blocked_microphone_is_said_with_the_way_out() {
        let blocked = refused("Microphone (USB)", "shared", &cpal::Error::with_message(cpal::ErrorKind::BackendError, "Access is denied. (os error -2147024891)"));
        assert_eq!(blocked.code, Code::MicrophoneBlocked);
        assert!(blocked.message.contains("Privacy & security") && blocked.message.contains("-2147024891"), "{blocked}");
        let other = refused("Microphone (USB)", "shared", &cpal::Error::with_message(cpal::ErrorKind::BackendError, "something else"));
        assert!(other.code == Code::StreamStartFailed && !other.message.contains("Privacy"), "{other}");
    }

    #[test]
    fn a_full_queue_drops_the_new_sound_and_counts_it() {
        let c = Capture::new();
        c.open_as(2, false);
        let block = vec![0.25f32; 4096];
        for _ in 0..(ROOM / block.len() + 3) {
            c.push(&block, 2);
        }
        assert_eq!(c.frames_ready(), ROOM / 2);
        assert_eq!(c.lost(), 3 * 4096);
    }
}
