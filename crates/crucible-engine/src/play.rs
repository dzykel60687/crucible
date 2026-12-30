//! Live playback (D-034): hear the project, effects included, through an audio device.
//!
//! Two threads besides the caller's:
//!
//! - The **feeder** runs the same `audio::render` an export runs, a little ahead of what is
//!   heard (about 40 ms), into a queue. It reads the clip files and runs every effect. It is not
//!   the audio callback, so reading a disk or a burst of effect work cannot cause a dropout
//!   unless it lasts longer than the queue.
//! - The **audio callback** (the driver's thread) only copies from the queue to the device. It
//!   never allocates, locks, logs or waits (the real-time rule, `docs/02-architecture.md`).
//!
//! Because playback and export share one render path, what is heard is what an export writes,
//! bit for bit, until something is edited during playback.
//!
//! An edit during playback builds a new mixer on the caller's thread and sends it to the feeder,
//! which takes the running effects out of the old one (`Mixer::inherit`), so reverb and echo
//! tails carry on. The change is heard once the queued sound has played: about 40 ms later.
//!
//! **Instruments** (D-044) are the exception: a key must be heard at once, not 40 ms later, so
//! their tracks are mixed inside the audio callback (`Stage`), from a mixer of their own, and
//! added to what the queue holds. While an instrument is loaded the device stays open between
//! Stop and Play (`Rig`, kept in `Engine::standby`), so the keyboards always sound, unless the person
//! has gone to another program that may want it (`rest`). The feeder and its queue come and go with
//! Play and Stop as before.
//!
//! **Recording** (D-047, `record.rs`): while a take runs, the audio callback also notes each key
//! with the place in the song at which it sounded.
//!
//! **Inputs** (D-057, `listen.rs`): a track that hears the interface's input is mixed in the
//! callback too. Not here yet: recording what comes in.
//!
//! **The loop and the count-in** (Q31, `laps.rs`): the feeder turns back at the loop's end and marks the
//! place in the queue; before a take the callback counts a bar in, for which the queue waits, and the feeder
//! too until the song is near (`Shared::too_early`). **The click** (`click.rs`) is added last of all, after
//! the meters: only the ears get it.
//!
//! **The device** may be pulled out, hang, stop asking for sound, or be somebody else's for a while.
//! `heal` notices all of that, from the status commands the window sends and from `Engine::tend`, and
//! `again.rs` says when the next try is due.
//!
//! Portability: none of this is OS code. Devices come from `crucible-audio-io` (seam 1).

use crate::again::Retry;
use crate::audio::{self, Held, Mixer, Part, Reader, Sources, Split, Src};
use crate::click::{self, Click};
use crate::crew::{self, Crew};
use crate::laps::{self, HandOver, Marks, Run, Runs, What};
use crate::rack::{self, LIVE_BLOCK};
use crate::command::{Args, Kind, Reply, Spec, opt, req};
use crate::{Effect, Engine};
use crucible_audio_io as io;
use crucible_diagnostics::{self as diag, Code, DawError};
use crucible_project::{PPQ, Project};
use serde_json::json;
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release, SeqCst}};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// Frames the feeder renders per step. Small, so an edit takes effect quickly.
const BLOCK: usize = 256;
/// How far ahead of the listener the feeder stays, in seconds, unless the device's own buffer
/// needs more (three of its buffers).
const AHEAD_SECONDS: f64 = 0.040;
/// A Stop or a jump fades what was still to come out over this long, instead of cutting it off, which
/// clicks (docs/12, R8). Never the start of anything, and nothing in an export.
const FADE_SECONDS: f64 = 0.005;
/// The most frames that takes: at 192 kHz.
const FADE_ROOM: usize = 960;
/// The most one request of a driver is taken for when it comes in several calls (`Burst`).
const BIGGEST_REQUEST: usize = 8_192;
/// A device that has not asked for sound for this long, and for twenty of its buffers, is dead.
const DEAD_AFTER: Duration = Duration::from_secs(1);
/// An instrument that has not come back from a block of sound for this long hangs.
const HANGS_AFTER: Duration = Duration::from_secs(10);
/// How long Stop waits for the feeder to come out of its last block.
const LEFT_AFTER: Duration = Duration::from_secs(2);
/// Nobody works in Crucible for this long: a device that other programs cannot share is let go. With
/// something played meanwhile (a key opens it again) it stays for longer.
const AWAY: Duration = Duration::from_secs(3);
const AWAY_PLAYING: Duration = Duration::from_secs(60);
/// After a song the three seconds begin when it has rung out, by this level (-60 dBFS), but no later than
/// this long after its end: some sounds never end.
const RUNG_OUT: f32 = 0.001;
const RINGS_FOR: Duration = Duration::from_secs(30);

const DRIVERS: &[&str] = &["auto", "asio", "exclusive", "shared"];

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "transport.play",
        args: &[
            opt("from", Kind::Number, "beat to start at (default: where it is, or the start)"),
            opt("wait", Kind::Bool, "keep the command running until the end of the song, then stop (for one-shot use)"),
            opt("driver", Kind::Choice(DRIVERS), "this time only: asio, exclusive, shared or auto"),
            opt("device", Kind::Text, "this time only: part of the output's name"),
            opt("buffer", Kind::Int, "this time only: driver buffer in frames"),
        ],
        help: "Play the project through the audio output, effects included.",
        effect: Effect::System,
        run: transport_play,
    },
    Spec {
        name: "transport.record",
        args: &[
            opt("from", Kind::Number, "beat to start at (default: where it is, or the start)"),
            opt("driver", Kind::Choice(DRIVERS), "this time only: asio, exclusive, shared or auto"),
            opt("device", Kind::Text, "this time only: part of the output's name"),
            opt("buffer", Kind::Int, "this time only: driver buffer in frames"),
            opt("count-in", Kind::Bool, "count one bar first (default: as transport.metronome has it). Not when the song plays already"),
        ],
        help: "Play, and record what the MIDI keyboards play on the tracks with an instrument. Stop puts it on the timeline as a clip.",
        effect: Effect::System,
        run: transport_record,
    },
    Spec { name: "transport.stop", args: &[], help: "Stop playback and release the audio device. A take being recorded becomes a clip.", effect: Effect::System, run: transport_stop },
    Spec { name: "transport.panic", args: &[], help: "Silence every loaded instrument: all keys up on every channel, pedals too. For a note that hangs. The song plays on.", effect: Effect::System, run: transport_panic },
    Spec { name: "transport.seek", args: &[req("beat", Kind::Number, "beat to jump to")], help: "Move the play position.", effect: Effect::System, run: transport_seek },
    Spec { name: "transport.status", args: &[], help: "Play position, levels, dropouts and the device in use.", effect: Effect::Read, run: transport_status },
    Spec {
        name: "audio.output",
        args: &[
            opt("driver", Kind::Choice(DRIVERS), "auto picks the output's own ASIO driver if it has one, else exclusive, else shared"),
            opt("device", Kind::Text, "part of the output's name, or 'default'"),
            opt("buffer", Kind::Int, "driver buffer in frames, or 0 for the driver's own choice"),
            opt("spread", Kind::Bool, "mix instruments played live on several processor cores (off by default). For several people playing instruments at once, when the sound breaks up. Instruments playing their clips always use several cores"),
        ],
        help: "Show or set this machine's audio output. Remembered per machine, not in the project.",
        effect: Effect::System,
        run: audio_output,
    },
];

// ---------------------------------------------------------------- the queue between the threads

/// Single-writer, single-reader queue of samples. The feeder pushes, the audio callback pops.
/// `head` and `tail` count samples since the start and never wrap in practice.
struct Ring {
    buf: Vec<AtomicU32>,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl Ring {
    fn new(samples: usize) -> Ring {
        let n = samples.next_power_of_two();
        Ring { buf: (0..n).map(|_| AtomicU32::new(0)).collect(), mask: n - 1, head: AtomicUsize::new(0), tail: AtomicUsize::new(0) }
    }
    fn fill(&self) -> usize {
        self.head.load(Acquire).saturating_sub(self.tail.load(Acquire))
    }
    /// The caller has checked there is room.
    fn push(&self, x: &[f32]) {
        let h = self.head.load(Relaxed);
        for (i, v) in x.iter().enumerate() {
            self.buf[(h + i) & self.mask].store(v.to_bits(), Relaxed);
        }
        self.head.store(h + x.len(), Release);
    }
    fn pop(&self, out: &mut [f32]) -> usize {
        let t = self.tail.load(Relaxed);
        let n = out.len().min(self.head.load(Acquire).saturating_sub(t));
        for (i, o) in out[..n].iter_mut().enumerate() {
            *o = f32::from_bits(self.buf[(t + i) & self.mask].load(Relaxed));
        }
        self.tail.store(t + n, Release); // the slots are free for the writer only after the reads
        n
    }
}

/// Everything both threads and the caller can see. Atomics only on the callback's side.
struct Shared {
    ring: Ring,
    /// Frames a second.
    rate: f64,
    /// Samples the feeder keeps queued, at least.
    ahead: AtomicUsize,
    /// The least the queue held when the driver came for sound, since the log last asked.
    low: AtomicUsize,
    /// The slowest mixing step since the log last asked.
    worst_recent_ns: AtomicU64,
    /// Things the feeder did, for the log (files opened and closed, mixers taken over). The
    /// feeder never waits for this lock: a note it cannot hand over is dropped.
    notes: Mutex<Vec<String>>,
    /// The most samples the driver has asked for in one go. Drivers do not always say their
    /// buffer size truthfully up front (shared mode and some ASIO drivers ask for more later),
    /// so the queue is sized from what they actually take: see `want`.
    asked: AtomicUsize,
    /// Queue position below which queued sound is thrown away, and the timeline frame that
    /// position stands for. Set by a seek.
    skip_to: AtomicUsize,
    seek_frame: AtomicU64,
    /// The tempo that frame is a place in, as the bits of the song's frames per tick.
    seek_fpt: AtomicU64,
    /// The jumps the feeder has made, raised after the three above, and the ones the callback has
    /// followed. Until 2026-12-22 the callback looked at `skip_to` alone, and did not see a jump
    /// made while the queue was empty: right after another one, or right after Play.
    jumps: AtomicU64,
    seen: AtomicU64,
    /// The timeline frame handed to the driver next, and the tempo it is in (as `seek_fpt`).
    played: AtomicU64,
    played_fpt: AtomicU64,
    /// Where in the queue the loop turned back, and to which frame.
    marks: Marks,
    /// Frames still to be counted before the song begins: a take's bar. The callback counts them down.
    hold: AtomicU64,
    /// True while an empty queue is expected (just started, just jumped), so it is not a dropout.
    waiting: AtomicBool,
    underruns: AtomicU64,
    /// Feeder load: nanoseconds spent rendering, frames rendered, and the slowest step.
    render_ns: AtomicU64,
    rendered: AtomicU64,
    worst_ns: AtomicU64,
    /// Mixers taken over after edits, and the timeline frame the latest one starts at.
    swaps: AtomicU64,
    swapped_at: AtomicU64,
    /// The last read of a clip's file during which the queue ran dry: how long it took, which file, and
    /// the dropouts counted by then. Feeder and caller only.
    slow: Mutex<Option<(Duration, PathBuf, u64)>>,
    /// The feeder is reading a clip's file, or that took long and it has not said so in `slow` yet.
    reading: AtomicBool,
    /// The clips the feeder has, and which of them it read last.
    clips: Mutex<Vec<Src>>,
    at: AtomicUsize,
    /// Nobody waits for the feeder any more (`Session::drop`), and others play the instruments.
    left: AtomicBool,
    /// Tests: the next read of a clip's file takes so many milliseconds longer.
    #[cfg(test)]
    drag: AtomicU64,
    /// Per-track peaks since last read: (track id, left, right). Feeder and caller only.
    tracks: Mutex<Vec<(u32, f32, f32)>>,
    /// An export has the plugins: the feeder's instruments are silent meanwhile (D-056).
    paused: AtomicBool,
    /// The feeder is inside a block, plugins and all.
    in_render: AtomicBool,
    /// Keys for one track whose instrument is the feeder's: "Play a test note" (`keys_to`).
    keys: Arc<rack::Keys>,
    /// What playback had to do without since Play: clips' files that could not be read, or were not
    /// what was placed. Also why the feeder stopped, if an effect or a plugin failed under it.
    problems: Mutex<Vec<DawError>>,
}

/// A loop in frames: its first, and the one after its last.
type LapFrames = Option<(u64, u64)>;

enum Msg {
    /// The project's new mixer and, where the tempo is another one, the jump that goes with it: at the
    /// old place it would strike the wrong keys. The loop lies at other frames then too.
    Mixer(Box<Mixer>, Option<u64>, LapFrames),
    /// Another loop, or none, and the jump that goes with it, if the feeder may be past its end already.
    Lap(LapFrames, Option<u64>),
    Seek(u64),
    Quit,
}

/// Where the song begins, the loop it plays (in ticks), and the frames that are counted before it.
#[derive(Default)]
pub(crate) struct Start {
    pub from: u64,
    pub lap: Option<(i64, i64)>,
    pub hold: u64,
}

impl From<u64> for Start {
    fn from(from: u64) -> Start {
        Start { from, ..Start::default() }
    }
}

/// The device-independent half of playback: the feeder and its queue. Tests drive it without
/// an audio device by calling the callback themselves.
pub(crate) struct Session {
    sh: Arc<Shared>,
    tx: mpsc::Sender<Msg>,
    feeder: Option<std::thread::JoinHandle<()>>,
    held: Held,
    /// The gains of the mixer the feeder has, or is about to take (review D10).
    levels: Vec<Arc<audio::Level>>,
    /// Which instruments the callback mixes, the rest being the feeder's (D-056). `None`: the
    /// feeder mixes no instruments (tests of the audio alone).
    pub(crate) split: Option<Split>,
    /// The threads that share out the feeder's tracks (D-055), for every mixer it is given.
    crew: Option<Arc<Crew>>,
    /// Jumps asked for so far, and where the last one goes.
    jump: Cell<(u64, u64)>,
    /// Frames per tick: another tempo puts every beat at another frame.
    fpt: f64,
    /// The loop the feeder has, or is about to take: in ticks, and in frames at that tempo.
    lap: Option<((i64, i64), (u64, u64))>,
    /// Problems with files already told (`tell`), so an edit does not repeat them.
    told: Vec<String>,
    /// The instruments, for the name of one that hangs.
    plugins: Vec<AtWork>,
    rate: u32,
    /// Where the song ends: the frame after the last sound, tails included, or further out if
    /// the person moved the end there (D-043). 0 when there is nothing to play.
    end: u64,
}

impl Session {
    #[cfg(test)]
    pub(crate) fn start(p: &Project, from: impl Into<Start>, sources: &Sources) -> Result<Session, DawError> {
        Session::start_with(p, from, sources, None)
    }

    /// Start the feeder at frame `from`. With `ahead`, it mixes the instruments of the tracks the
    /// split does not give the callback (D-056).
    pub(crate) fn start_with(p: &Project, from: impl Into<Start>, sources: &Sources, ahead: Option<(&rack::Rack, Split)>) -> Result<Session, DawError> {
        let Start { from, lap, hold } = from.into();
        let lap = lap.map(|l| (l, laps::frames(p, l)));
        let (rack, split) = ahead.map_or((None, None), |(r, s)| (Some(r), Some(s)));
        let mut m = audio::mixer_for(p, BLOCK, Some(&Held::new()), sources, Part::Tape, rack, split.as_ref())?;
        // The tracks' instruments and effects on several cores (D-055). The crew serves every
        // mixer this session hands the feeder, and ends with the session.
        let crew = Crew::new(crew::hands(), true).map(Arc::new);
        m.crew = crew.clone();
        let (held, end, levels, problems) = (m.held(p), audio::song_end(p, &m), m.levels(), std::mem::take(&mut m.problems));
        let sh = Arc::new(Shared {
            ring: Ring::new(1 << 17),
            rate: f64::from(p.sample_rate),
            ahead: AtomicUsize::new(2 * (AHEAD_SECONDS * f64::from(p.sample_rate)) as usize),
            asked: AtomicUsize::new(0),
            low: AtomicUsize::new(usize::MAX),
            worst_recent_ns: AtomicU64::new(0),
            notes: Mutex::new(Vec::new()),
            skip_to: AtomicUsize::new(0),
            seek_frame: AtomicU64::new(from),
            seek_fpt: AtomicU64::new(p.frames_per_tick().to_bits()),
            jumps: AtomicU64::new(0),
            seen: AtomicU64::new(0),
            played: AtomicU64::new(from),
            played_fpt: AtomicU64::new(p.frames_per_tick().to_bits()),
            marks: Marks::new(),
            hold: AtomicU64::new(hold),
            waiting: AtomicBool::new(true),
            underruns: AtomicU64::new(0),
            render_ns: AtomicU64::new(0),
            rendered: AtomicU64::new(0),
            worst_ns: AtomicU64::new(0),
            swaps: AtomicU64::new(0),
            swapped_at: AtomicU64::new(from),
            slow: Mutex::new(None),
            reading: AtomicBool::new(false),
            clips: Mutex::new(Vec::new()),
            at: AtomicUsize::new(0),
            left: AtomicBool::new(false),
            #[cfg(test)]
            drag: AtomicU64::new(0),
            tracks: Mutex::new(Vec::new()),
            paused: AtomicBool::new(false),
            in_render: AtomicBool::new(false),
            keys: Arc::new(rack::Keys::new()),
            problems: Mutex::new(Vec::new()),
        });
        let mut told = Vec::new();
        tell(problems, &mut told, Some(&sh));
        let (tx, rx) = mpsc::channel();
        let (sh_t, files) = (sh.clone(), sources.clone());
        let feeder = std::thread::Builder::new()
            .name("crucible feeder".into())
            .spawn(move || feed(m, from, lap.map(|l| l.1), rx, &sh_t, &files))
            .map_err(|e| DawError::new(Code::StreamStartFailed, format!("could not start the feeder thread: {e}")))?;
        Ok(Session { sh, tx, feeder: Some(feeder), held, levels, split, crew, jump: Cell::new((0, from)), fpt: p.frames_per_tick(), lap, told, plugins: rack.map_or(Vec::new(), |r| at_work(p, r)), rate: p.sample_rate, end })
    }

    /// The audio callback for the queue alone: interleaved stereo out of it. Real-time safe.
    /// Tests drive this; a real device gets `Stage::callback`, which adds the instruments.
    #[cfg(test)]
    pub(crate) fn callback(&self) -> io::OutputCallback {
        let sh = self.sh.clone();
        let (mut burst, mut tail, mut turned, mut runs) = (Burst::default(), Tail::new(sh.rate), 0, Runs::new());
        Box::new(move |buf: &mut [f32]| {
            tape(&sh, buf, Instant::now(), &mut burst, &mut tail, &mut turned, &mut runs);
        })
    }

    /// The project changed: build its mixer here, hand it to the feeder. At another tempo the song
    /// goes on from the same beat. (Until 2026-12-22 from the same second, so from another bar.)
    pub(crate) fn update(&mut self, p: &Project, sources: &Sources, rack: Option<&rack::Rack>) -> Result<(), DawError> {
        let mut m = audio::mixer_for(p, BLOCK, Some(&self.held), sources, Part::Tape, rack, self.split.as_ref())?;
        m.crew = self.crew.clone();
        tell(std::mem::take(&mut m.problems), &mut self.told, Some(&self.sh));
        (self.held, self.end, self.levels) = (m.held(p), audio::song_end(p, &m), m.levels());
        self.plugins = rack.map_or(Vec::new(), |r| at_work(p, r));
        let was = std::mem::replace(&mut self.fpt, p.frames_per_tick());
        let old = self.lap;
        self.lap = old.map(|(l, _)| (l, laps::frames(p, l)));
        let to = (was != self.fpt).then(|| {
            let now = self.position();
            let to = (now as f64 / was * self.fpt).round() as u64;
            // On the same side of the loop's end as before, whichever way both were rounded.
            match (old, self.lap) {
                (Some((_, (_, end))), Some((_, (_, b)))) => if now < end { to.min(b - 1) } else { to.max(b) },
                _ => to,
            }
        });
        self.goes_to(to);
        let _ = self.tx.send(Msg::Mixer(Box::new(m), to, self.lap.map(|l| l.1)));
        self.wake();
        Ok(())
    }

    pub(crate) fn seek(&self, frame: u64) {
        self.goes_to(Some(frame));
        let _ = self.tx.send(Msg::Seek(frame));
        self.wake();
    }

    /// Another loop, or none. What waits in the queue was mixed for the old one: with the end of either so
    /// near that the feeder may be past it, the song is mixed again from where it is. So it turns at the very
    /// end that was set, the first time, and never at one that is gone. `pull`: from behind the new
    /// loop it goes to its start.
    pub(crate) fn set_lap(&mut self, p: &Project, new: Option<(i64, i64)>, pull: bool) {
        let (old, new) = (self.lap, new.map(|l| (l, laps::frames(p, l))));
        if old == new {
            return;
        }
        self.lap = new;
        let now = self.position();
        // The feeder is no further ahead: the queue, a request and two blocks, the seam before the loop's
        // end, and what this message may take to get there.
        let ahead = ((self.sh.want() + self.sh.asked.load(Relaxed)) / 2 + 2 * BLOCK) as u64 + ((FADE_SECONDS + 0.02) * self.sh.rate) as u64;
        let near = |l: Option<((i64, i64), (u64, u64))>| l.is_some_and(|(_, (_, b))| now < b && b <= now + ahead);
        let to = match new {
            Some((_, (a, b))) if pull && now >= b => Some(a),
            _ => (near(old) || near(new)).then_some(now),
        };
        self.goes_to(to);
        let _ = self.tx.send(Msg::Lap(new.map(|l| l.1), to));
        self.wake();
    }

    /// The loop, in frames, if the song will turn back at its end: it plays, and is not beyond it.
    pub(crate) fn turns_back(&self) -> LapFrames {
        self.lap.map(|l| l.1).filter(|(_, b)| self.position() < *b)
    }

    /// Note a jump that the next message makes.
    fn goes_to(&self, to: Option<u64>) {
        if let Some(frame) = to {
            self.jump.set((self.jump.get().0 + 1, frame));
        }
    }

    fn wake(&self) {
        if let Some(f) = &self.feeder {
            f.thread().unpark();
        }
    }

    /// Where the song is: what the driver gets next, or where the jump goes that it is about to make.
    pub(crate) fn position(&self) -> u64 {
        let (asked, to) = self.jump.get();
        if self.sh.seen.load(Acquire) < asked { to } else { self.sh.played.load(Relaxed) }
    }
}

/// Files a mixer had to do without: each said once, in the log and by `transport.status` for the
/// window. (Until 2026-12-23 the window heard of the first one only.)
fn tell(problems: Vec<DawError>, told: &mut Vec<String>, sh: Option<&Shared>) {
    for p in problems {
        if !told.contains(&p.message) {
            diag::warn(p.code, format!("playback goes on without it: {}", p.message));
            told.push(p.message.clone());
            if let Some(sh) = sh {
                sh.problem(p);
            }
        }
    }
}

/// How much the driver asks for at a time. One request can arrive as several calls one straight after
/// another (`output.rs` cuts large ones up, some drivers do it themselves): a call belongs to the one
/// before if it comes sooner than half the sound of that one lasts.
///
/// Until 2026-12-28 every call within a millisecond of the last one belonged to it. A driver with a
/// small buffer calls that often all the time (64 frames at 96 kHz: every 0.67 ms), so the request
/// grew for ever, the queue with it, and an edit or a fader was heard more than a second late.
#[derive(Default)]
struct Burst {
    samples: usize,
    last: Option<(Instant, usize)>,
}

impl Burst {
    /// A call for `n` samples at `now`: how large the request is so far.
    fn add(&mut self, n: usize, now: Instant, rate: f64) -> usize {
        let same = self.last.is_some_and(|(at, before)| now.saturating_duration_since(at).as_secs_f64() < before as f64 / 2.0 / rate / 2.0);
        self.samples = if same { (self.samples + n).min(2 * BIGGEST_REQUEST).max(n) } else { n };
        self.last = Some((now, n));
        self.samples
    }
}

/// What a Stop or a jump leaves of the old sound: the next few milliseconds of it, fading out, played
/// over whatever follows. Room for it is made before the device opens.
struct Tail {
    buf: [f32; 2 * FADE_ROOM],
    /// Samples of it that are still to be played, and where they begin.
    left: usize,
    at: usize,
    fade: usize,
}

impl Tail {
    fn new(rate: f64) -> Tail {
        Tail { buf: [0.0; 2 * FADE_ROOM], left: 0, at: 0, fade: ((FADE_SECONDS * rate) as usize).clamp(1, FADE_ROOM) }
    }

    /// Take what the queue would have played next, up to its place `until`. One that is still fading
    /// goes on under it. Real-time safe.
    fn catch(&mut self, sh: &Shared, until: usize) {
        let from = sh.ring.tail.load(Relaxed);
        let n = until.min(sh.ring.head.load(Acquire)).saturating_sub(from).min(2 * self.fade) & !1;
        self.buf.copy_within(self.at..self.at + self.left, 0);
        self.buf[self.left..].fill(0.0);
        for i in 0..n {
            let gain = 1.0 - (i / 2 + 1) as f32 / (n / 2 + 1) as f32;
            self.buf[i] += gain * f32::from_bits(sh.ring.buf[(from + i) & sh.ring.mask].load(Relaxed));
        }
        (self.at, self.left) = (0, self.left.max(n));
    }

    fn play(&mut self, buf: &mut [f32]) {
        let n = self.left.min(buf.len());
        for (o, x) in buf.iter_mut().zip(&self.buf[self.at..self.at + n]) {
            *o += x;
        }
        (self.at, self.left) = (self.at + n, self.left - n);
    }
}

/// The queue's half of the audio callback: fill `buf` from the queue, silence where it runs short and
/// while a bar is counted in. `runs` says afterwards what each stretch of it is, and `turned` how far the
/// loop has gone back so far. What a jump cuts off goes into `tail`. Real-time safe.
fn tape(sh: &Shared, buf: &mut [f32], now: Instant, burst: &mut Burst, tail: &mut Tail, turned: &mut u64, runs: &mut Runs) {
    runs.clear();
    sh.asked.fetch_max(burst.add(buf.len(), now, sh.rate), Relaxed);
    let hold = sh.hold.load(Relaxed);
    // The queue's end before all else, and nothing beyond that end is taken: whatever jump and whatever mark
    // was made before that sound is then seen here, too. Until 2026-12-29 the end was looked up last, and a
    // jump made in between gave its first sound out as the old place's.
    let end = sh.ring.head.load(Acquire);
    let jumps = sh.jumps.load(Acquire); // pairs with the feeder's Release: the two below are current
    if jumps != sh.seen.load(Relaxed) {
        // (Read the other way round than `Shared::jump` writes them: of a jump that is being made just now the
        // place in the queue is the new one, at least, and nothing has come since.)
        let (frame, fpt) = (sh.seek_frame.load(Acquire), sh.seek_fpt.load(Acquire));
        let to = sh.skip_to.load(Relaxed).max(sh.ring.tail.load(Relaxed));
        if hold == 0 {
            tail.catch(sh, to); // during a count nobody has heard any of it
        }
        sh.ring.tail.store(to, Release);
        while sh.marks.first().is_some_and(|(at, _)| at <= to) {
            sh.marks.pass();
        }
        *turned = 0;
        sh.played.store(frame, Relaxed);
        sh.played_fpt.store(fpt, Relaxed);
        sh.waiting.store(true, Relaxed); // nothing is queued for a moment: not a dropout
        sh.seen.store(jumps, Release);
    }
    let (frames, mut played, mut next) = (buf.len() / 2, sh.played.load(Relaxed), sh.ring.tail.load(Relaxed));
    // The bar before a take takes nothing from the queue, and so waits for nothing.
    let mut at = hold.min(frames as u64) as usize;
    if at > 0 {
        buf[..2 * at].fill(0.0);
        runs.push(Run { what: What::Count, offset: 0, frames: at, at: played as i64 - hold as i64, turned: 0, queue: (next / 2) as u64 });
        sh.hold.store(hold - at as u64, Relaxed);
        if at == frames {
            return;
        }
    }
    let there = end.saturating_sub(next);
    sh.low.fetch_min(there, Relaxed);
    // The song begins, or goes on after a jump or a dropout, with as much as the driver takes at once.
    // Until 2026-12-28 it began with what there was: the instruments took the rest of that request for a
    // Stop and the next one for another start, and struck every note there twice.
    let early = sh.waiting.load(Relaxed) && there < sh.asked.load(Relaxed);
    let mut left = if early { 0 } else { there.min(2 * (frames - at)) };
    if left > 0 {
        sh.waiting.store(false, Relaxed);
    }
    while left > 0 && runs.has_room() {
        let mark = sh.marks.first();
        let n = mark.map_or(left, |(to, _)| left.min(to - next));
        runs.push(Run { what: What::Song, offset: at, frames: n / 2, at: played as i64, turned: *turned, queue: (next / 2) as u64 });
        sh.ring.pop(&mut buf[2 * at..2 * at + n]);
        (at, next, left, played) = (at + n / 2, next + n, left - n, played + (n / 2) as u64);
        // Followed at once, also where the buffer ends: `played` never says the end of the loop.
        if let Some((_, frame)) = mark.filter(|(to, _)| *to == next) {
            *turned += played - frame;
            played = frame;
            sh.marks.pass();
        }
    }
    sh.played.store(played, Relaxed);
    buf[2 * at..].fill(0.0);
    runs.push(Run { what: What::Dry, offset: at, frames: frames - at, at: played as i64, turned: 0, queue: (next / 2) as u64 });
    if at < frames && !sh.waiting.load(Relaxed) {
        sh.underruns.fetch_add(1, Relaxed);
        sh.waiting.store(true, Relaxed); // one dropout, however many callbacks it lasts
    }
}

/// Leave the loudest sample of each side where the meters read it, and of both where `rest` does.
fn publish_peak(peak: &[AtomicU32; 2], rings: &AtomicU32, buf: &[f32]) {
    let (mut l, mut r) = (0.0f32, 0.0f32);
    for f in buf.as_chunks::<2>().0 {
        l = l.max(f[0].abs());
        r = r.max(f[1].abs());
    }
    peak[0].fetch_max(l.to_bits(), Relaxed);
    peak[1].fetch_max(r.to_bits(), Relaxed);
    rings.fetch_max(l.max(r).to_bits(), Relaxed);
}

// ---------------------------------------------------------------- the stage: what the device plays

/// A place where one thread leaves something for another. Neither waits for the other: the
/// audio thread only ever tries (`try_take`, `try_give`), and tries again at its next block.
struct Slot<T>(Mutex<Option<Box<T>>>);

impl<T> Slot<T> {
    fn new() -> Slot<T> {
        Slot(Mutex::new(None))
    }
    /// Leave `b`; returns what was still there, not yet taken.
    fn put(&self, b: Box<T>) -> Option<Box<T>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).replace(b)
    }
    fn take(&self) -> Option<Box<T>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
    fn try_take(&self) -> Option<Box<T>> {
        self.0.try_lock().ok()?.take()
    }
}

/// Things the audio thread is done with are strung into a chain and left for another thread to
/// free: the audio thread never frees memory.
trait Linked: Sized {
    fn next(&mut self) -> &mut Option<Box<Self>>;
}

impl Linked for Mixer {
    fn next(&mut self) -> &mut Option<Box<Mixer>> {
        &mut self.next
    }
}

/// The queue the device plays from, or none while stopped.
struct Tape {
    sh: Option<Arc<Shared>>,
    next: Option<Box<Tape>>,
}

impl Linked for Tape {
    fn next(&mut self) -> &mut Option<Box<Tape>> {
        &mut self.next
    }
}

/// Put `old` on the audio thread's own pile, then try to leave the pile in `slot`.
fn discard<T: Linked>(pile: &mut Option<Box<T>>, slot: &Slot<T>, old: Option<Box<T>>) {
    if let Some(mut old) = old {
        *old.next() = pile.take();
        *pile = Some(old);
    }
    if pile.is_none() {
        return;
    }
    let Ok(mut there) = slot.0.try_lock() else { return };
    let Some(mut mine) = pile.take() else { return };
    let mut last = &mut mine;
    while last.next().is_some() {
        last = last.next().as_mut().expect("checked just above");
    }
    *last.next() = there.take();
    *there = Some(mine);
}

/// What `Stage::restage` learned from the instruments' mixer it built.
struct Staged {
    held: Held,
    meters: Vec<Arc<rack::Meter>>,
    live: bool,
    levels: Vec<Arc<audio::Level>>,
    problems: Vec<DawError>,
}

/// What the device's callback and the rest of the engine share for as long as the device is open.
pub(crate) struct Stage {
    metro: Arc<click::Metro>,
    tape: Slot<Tape>,
    live: Slot<Mixer>,
    old_tapes: Slot<Tape>,
    old_mixers: Slot<Mixer>,
    keys: Arc<rack::Keys>,
    /// Where the keys are also noted while a take is recorded (D-047).
    pub(crate) tap: crate::record::Tap,
    /// An export has the instruments: the callback leaves them alone.
    paused: AtomicBool,
    /// Callbacks so far, and those that have come to their end.
    calls: AtomicU64,
    ends: AtomicU64,
    /// Loudest sample handed to the device on each side since last read, as f32 bits (for
    /// non-negative floats, larger bits = larger value).
    peak: [AtomicU32; 2],
    /// The same of both sides, since `rest` last looked.
    rings: AtomicU32,
    /// The interface's inputs, when the device was opened with them (D-057).
    pub(crate) capture: Option<Arc<io::Capture>>,
    /// Times the inputs ran short (silence was heard on a listening track), and times the callback
    /// threw old input away because it had piled up (the input's clock runs ahead of the output's).
    pub(crate) in_short: AtomicU64,
    pub(crate) in_trimmed: AtomicU64,
}

impl Stage {
    fn new(keys: Arc<rack::Keys>, metro: Arc<click::Metro>, capture: Option<Arc<io::Capture>>) -> Arc<Stage> {
        Arc::new(Stage {
            metro,
            tape: Slot::new(),
            live: Slot::new(),
            old_tapes: Slot::new(),
            old_mixers: Slot::new(),
            keys,
            tap: crate::record::Tap::new(),
            paused: AtomicBool::new(false),
            calls: AtomicU64::new(0),
            ends: AtomicU64::new(0),
            peak: [AtomicU32::new(0), AtomicU32::new(0)],
            rings: AtomicU32::new(0),
            capture,
            in_short: AtomicU64::new(0),
            in_trimmed: AtomicU64::new(0),
        })
    }

    /// See `Rig::restage`. Returns what the new mixer holds, its meters, whether it has any
    /// track at all, and its gains.
    fn restage(&self, held: &Held, p: &Project, sources: &Sources, rack: &rack::Rack, split: Option<&Split>, crew: Option<&Arc<Crew>>) -> Result<Staged, DawError> {
        let mut m = audio::mixer_for(p, LIVE_BLOCK, Some(held), sources, Part::Live, Some(rack), split)?;
        m.crew = crew.cloned();
        let facts = Staged { held: m.held(p), meters: m.meters(), live: !m.is_empty(), levels: m.levels(), problems: std::mem::take(&mut m.problems) };
        let mut m = Box::new(m);
        // One the audio thread has not taken yet is replaced; what it brought moves on.
        if let Some(mut waiting) = self.live.take() {
            m.inherit(&mut waiting);
        }
        drop(self.live.put(m));
        Ok(facts)
    }

    /// Wait until the callback has been round `rounds` more times, two of which take whatever was left
    /// for it, or for `most` if the device is not running. Whether it has.
    fn settle(&self, rounds: u64, most: Duration) -> bool {
        let (seen, t0) = (self.calls.load(Relaxed), Instant::now());
        while self.calls.load(Relaxed) < seen + rounds {
            if t0.elapsed() >= most {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    /// The driver has asked for sound and is still waiting for it.
    fn inside(&self) -> bool {
        self.calls.load(Relaxed) > self.ends.load(Relaxed)
    }

    /// The device's callback: what the queue holds (while playing), plus the instruments, mixed
    /// here and now. Real-time safe: no allocation, no waiting (see `discard` and `Slot`).
    pub(crate) fn callback(self: &Arc<Stage>, rate: f64) -> io::OutputCallback {
        self.callback_by(rate, Instant::now)
    }

    /// The same by any clock, for tests of when a driver calls.
    fn callback_by(self: &Arc<Stage>, rate: f64, now: impl Fn() -> Instant + Send + 'static) -> io::OutputCallback {
        let st = self.clone();
        let (mut tape_now, mut live_now) = (Box::new(Tape { sh: None, next: None }), Box::new(Mixer::empty()));
        let (mut old_tapes, mut old_mixers): (Option<Box<Tape>>, Option<Box<Mixer>>) = (None, None);
        let (mut burst, mut tail, mut click) = (Burst::default(), Box::new(Tail::new(rate)), Click::new(rate));
        // How far the loop has gone back so far, and what this buffer is made of.
        let (mut turned, mut runs) = (0u64, Box::new(Runs::new()));
        let mut lost = 0u64;
        let (mut l, mut r, mut sl, mut sr) = (vec![0.0f32; LIVE_BLOCK], vec![0.0f32; LIVE_BLOCK], vec![0.0f32; LIVE_BLOCK], vec![0.0f32; LIVE_BLOCK]);
        // Song time for the instruments' effects while the song itself stands still.
        let mut clock = 0u64;
        // And where it stood when the queue last had sound: still there, it only waits for more.
        let mut stood = u64::MAX;
        // The inputs are being taken (D-057): enough had come in to start, and none has run short since.
        let mut primed = false;
        let mut was_paused = false;
        Box::new(move |buf: &mut [f32]| {
            st.calls.fetch_add(1, Relaxed);
            let paused = st.paused.load(Relaxed);
            let was = st.tape.try_take().map(|new| std::mem::replace(&mut tape_now, new));
            if was.is_some() {
                turned = 0;
            }
            // (Not of a song that has not begun: a bar is still being counted.)
            if let Some(sh) = was.as_ref().and_then(|t| t.sh.as_ref()).filter(|sh| sh.hold.load(Relaxed) == 0) {
                tail.catch(sh, usize::MAX);
            }
            discard(&mut old_tapes, &st.old_tapes, was);
            let was = st.live.try_take().map(|mut new| {
                new.inherit(&mut live_now);
                std::mem::replace(&mut live_now, new)
            });
            discard(&mut old_mixers, &st.old_mixers, was);

            let frames = buf.len() / 2;
            match &tape_now.sh {
                Some(sh) => tape(sh, buf, now(), &mut burst, &mut tail, &mut turned, &mut runs),
                None => {
                    buf.fill(0.0);
                    runs.clear();
                    runs.push(Run { what: What::Dry, offset: 0, frames, at: 0, turned: 0, queue: 0 });
                }
            }
            // The interface's inputs (D-057). With ASIO they came in during this same driver call, just
            // before it; in shared mode a little is kept in hand. What nobody hears is not kept.
            let listening = live_now.live.listens && !paused;
            let mut cap = None;
            if let Some(c) = st.capture.as_deref() {
                let ready = c.frames_ready();
                if !listening || c.channels() == 0 {
                    c.skip(ready);
                    primed = false;
                } else {
                    let cushion = c.cushion();
                    primed = primed || ready >= frames + cushion;
                    // More waiting than ever needed: the input's clock runs ahead of the output's, or
                    // the callback was held up. The oldest goes, so the delay stays as short as it was.
                    if primed && ready > frames + cushion + c.period().max(frames) {
                        c.skip(ready - frames - cushion);
                        st.in_trimmed.fetch_add(1, Relaxed);
                    }
                    cap = Some(c);
                }
            }
            // A key let go during the export was heard by nobody, nor one that found the queue full.
            let more = st.keys.lost.load(Relaxed);
            if (std::mem::replace(&mut was_paused, paused) && !paused) || std::mem::replace(&mut lost, more) != more {
                live_now.drop_keys();
            }
            live_now.live.keys.clear();
            if live_now.is_empty() || paused {
                // Nobody to play them: keys must not pile up and sound later.
                while st.keys.pop().is_some() {}
            } else {
                let keys = &mut live_now.live.keys;
                while keys.len() < keys.capacity()
                    && let Some(k) = st.keys.pop()
                {
                    keys.push(k);
                }
                // At another tempo every note lies at another frame. The jump there and the notes for it
                // come one after the other; until both are here the clips' notes rest. (2026-12-28: the
                // old notes were played at the new place, and a wrong key was struck.)
                let in_step = tape_now.sh.as_ref().is_some_and(|sh| sh.played_fpt.load(Relaxed) == live_now.fpt);
                // A take notes each key with where in the song it sounds: the start of this
                // buffer, which is where the instruments below play it. Also while the queue is
                // empty for a moment: a key let go just then must not last to the end of the take.
                if tape_now.sh.is_some() && st.tap.is_on() && let Some(first) = runs.all().first() {
                    for k in keys.iter() {
                        st.tap.push(first.at, k);
                    }
                }
                let next = tape_now.sh.as_ref().map_or(u64::MAX, |sh| sh.played.load(Relaxed));
                if in_step && runs.all().iter().any(|r| r.what == What::Song) {
                    stood = next;
                }
                // (A count is no wait. One from the very place where the song stood would have had its notes ring on.)
                live_now.live.waits = in_step && next == stood && runs.all().first().is_some_and(|r| r.what != What::Count);
                let (mut at, mut this) = (0, 0);
                while at < frames {
                    let part = runs.all()[this];
                    let done = at - part.offset;
                    // While the queue has sound the song is running: the clips' notes play at
                    // their places. Past that (stopped, counting, or the queue ran dry) only the keys do.
                    let run = in_step && part.what == What::Song;
                    let k = LIVE_BLOCK.min(part.frames - done);
                    this += usize::from(done + k == part.frames);
                    (live_now.live.rolling, live_now.live.turned) = (run, if run { part.turned } else { 0 });
                    live_now.live.queue = part.queue + if part.what == What::Song { done as u64 } else { 0 };
                    let start = if run { part.at as u64 + done as u64 } else { clock };
                    if live_now.live.listens {
                        let ch = cap.map_or(0, |c| c.channels()).min(io::input::MAX_CHANNELS);
                        live_now.live.in_ch = ch;
                        let into = &mut live_now.live.input[..k * ch];
                        let got = match cap {
                            Some(c) if primed => c.read(into),
                            _ => 0,
                        };
                        if got < k {
                            into[got * ch..].fill(0.0);
                            if primed {
                                primed = false;
                                st.in_short.fetch_add(1, Relaxed);
                            }
                        }
                    }
                    let _ = audio::render(&mut live_now, start, &mut l[..k], &mut r[..k], (&mut sl, &mut sr), |_, _, _, _| Ok(()));
                    for j in 0..k {
                        buf[2 * (at + j)] += l[j];
                        buf[2 * (at + j) + 1] += r[j];
                    }
                    live_now.live.keys.clear();
                    at += k;
                    clock += k as u64;
                }
                live_now.publish_peaks();
            }
            tail.play(buf);
            publish_peak(&st.peak, &st.rings, buf);
            // For the ears alone, so after the meters have looked.
            if let Some(sh) = &tape_now.sh {
                let (fpt, meter) = (f64::from_bits(sh.played_fpt.load(Relaxed)), st.metro.meter());
                for r in runs.all() {
                    if r.what == What::Count || (r.what == What::Song && st.metro.is_on()) {
                        click.beats(r.offset, r.at, r.frames, fpt, meter);
                    }
                }
            }
            click.play(buf, st.metro.gain());
            st.ends.fetch_add(1, Relaxed);
        })
    }
}

/// The audio device, open, with its stage. Lives in a `Player` while the song plays and in
/// `Engine::standby` between Stop and Play while an instrument is loaded.
pub(crate) struct Rig {
    out: io::Output,
    opened: Instant,
    stage: Arc<Stage>,
    choice: OutputChoice,
    /// That choice would give another driver by now: not kept after the song.
    outdated: bool,
    rate: u32,
    /// The effects the instruments' mixer holds, to carry their sound over an edit.
    held: Held,
    meters: Vec<Arc<rack::Meter>>,
    /// The gains of the instruments' mixer the audio thread has, or will take (review D10).
    levels: Vec<Arc<audio::Level>>,
    /// The threads that share out the instruments played live (D-056), when the person turned
    /// that on: `audio.output --spread on`. The callback then waits for them.
    crew: Option<Arc<Crew>>,
    /// Whether the instruments' mixer the audio thread has, or will take, has any track in it.
    live: bool,
    /// Problems with files already told (`tell`), and whether the log knows that the inputs stopped.
    told: Vec<String>,
    told_gone: bool,
    /// The inputs that would not open, or stopped, while the output is fine.
    hear: Retry,
    heard_since: Instant,
    /// The callbacks at the last look, begun and ended, when that was, and for how long there have been
    /// no more; and whether an instrument that holds one up has been told of.
    looked: (u64, Instant),
    quiet: Duration,
    told_slow: bool,
    /// Behind another window Windows would slow the program down.
    _full_speed: io::Hold,
}

/// What is known about the devices between two looks (`heal`), and what the next one waits for.
#[derive(Default)]
pub(crate) struct Again {
    /// Windows' count of changes, and the devices themselves, as opening one can move the count.
    count: u64,
    devices: Vec<io::Endpoint>,
    /// The output that would not open, or stopped by itself: the next try, what it was a try of, and
    /// what the last one said.
    retry: Retry,
    /// `None`: whatever is wanted, not before the next try is due.
    wanted: Option<Wanted>,
    why: String,
    /// The devices are others now: when that is followed next, and when one was last opened or tried.
    moves: Retry,
    last: Option<Instant>,
    /// Crucible is behind another program's window: from when on it lets go of its device. `None`: in
    /// front, or nobody says so (the command line).
    away: Option<Instant>,
    /// Let go for that reason.
    resting: bool,
    /// The song has stopped, and until then what still sounds keeps the device.
    rings_until: Option<Instant>,
    /// It has played to its end, or gave way to another project (`stop_for`), and the next `transport.status`
    /// says so.
    ended: Option<Reply>,
    /// Keys pressed on the keyboards, and what was played into the inputs, as of the last look.
    pressed: (u64, u64),
    /// When `Engine::tend` last ran.
    tended: Option<Instant>,
    /// Tests put the clock forward by this much.
    #[cfg(test)]
    pub(crate) ahead: Duration,
}

/// What an open device is for: with another output, rate or inputs it is another try.
type Wanted = (OutputChoice, u32, bool);

fn request(choice: &OutputChoice, rate: u32, input: Option<Arc<io::Capture>>, input_of: Option<String>) -> io::OutputRequest {
    io::OutputRequest { driver: choice.driver, device: choice.device.clone(), sample_rate: rate, buffer_frames: choice.buffer, channels: 2, input, input_of }
}

/// How the inputs went, for the log; and whose they are, so that no other's are heard in their place.
fn tell_inputs(e: &mut Engine, out: &io::Output) {
    match (&out.input, &out.input_error) {
        (Some(i), _) => {
            diag::event("AUDIO", format!("inputs open | {} [{}, {} channel(s), {}]{}", i.device, i.driver, i.channels, i.format, if i.names.is_empty() { String::new() } else { format!(" | the driver calls them: {}", i.names.join("; ")) }));
            e.inputs_on = Some(i.device.clone());
        }
        (None, Some(err)) => diag::warn(err.code, format!("the inputs cannot be heard: {}", err.message)),
        _ => {}
    }
}

impl Rig {
    /// Open the output this machine is set to. `inputs`: read the interface's inputs too, for a
    /// track that listens (D-057). What `heal` goes by is noted first, so that a change which comes
    /// while the device opens is not missed.
    fn open(e: &mut Engine, choice: &OutputChoice, inputs: bool) -> Result<Rig, DawError> {
        e.again.resting = false;
        let began = e.now();
        let done = Rig::open_now(e, choice, inputs);
        let now = e.now(); // it can have taken seconds
        e.again.last = Some(now);
        (e.again.retry.took, e.again.moves.took) = (now - began, now - began);
        e.again.moves.opened();
        match &done {
            Ok(_) => e.again.retry.opened(),
            Err(err) => {
                e.again.retry.failed(now);
                (e.again.wanted, e.again.why) = (Some((choice.clone(), e.project.sample_rate, inputs)), err.to_string());
            }
        }
        done
    }

    fn open_now(e: &mut Engine, choice: &OutputChoice, inputs: bool) -> Result<Rig, DawError> {
        e.again.count = crate::devices::generation(e);
        let devices = crate::devices::present();
        let others = crate::devices::others_on(&devices, choice.device.as_deref());
        e.again.devices = crate::devices::plain(devices);
        let rate = e.project.sample_rate;
        let capture = inputs.then(io::Capture::new);
        // Keys that nobody heard while no device was open must not sound now, all at once.
        while e.rack.keys.pop().is_some() {}
        let stage = Stage::new(e.rack.keys.clone(), e.metro.clone(), capture.clone());
        let req = request(choice, rate, capture, e.inputs_on.clone());
        diag::event("AUDIO", format!("opening the output | asked for: {}", choice.text()));
        if !others.is_empty() {
            diag::event("AUDIO", format!("other programs with sound on this output: {}", others.join(", ")));
        }
        // No test opens the machine's own device.
        #[cfg(test)]
        let open = io::open_stand_in;
        #[cfg(not(test))]
        let open = io::open_output;
        let slow = slowest(&at_work(&e.project, &e.rack));
        let mut out = open(&req, &mut || stage.callback(f64::from(rate))).map_err(|mut e| {
            // Its last call is still inside a plugin: no fault of the driver's. Another kind of driver finds the
            // device in use then, by that call. What it said is for the log: it blames another program.
            if matches!(e.code, Code::DriverHangs | Code::DeviceInUse) && let Some(who) = &slow {
                diag::warn(e.code, &e.message);
                return DawError::new(Code::PluginProcessFailed, format!("{who} has not come back from making sound, and {} still waits for it. If that does not end, close Crucible and start it again", choice.device.as_deref().unwrap_or("the audio device")));
            }
            // "In use" is far more useful with a name beside it.
            if e.code == Code::DeviceInUse && !others.is_empty() {
                e.message.push_str(&format!(" Programs with sound on it now: {}.", others.join(", ")));
            }
            e
        })?;
        if out.driver() == io::Driver::Exclusive && !others.is_empty() {
            out.notes.push(format!("{} also had sound on this output. Exclusive mode silences other programs while Crucible plays; choose the Shared driver in Settings to let them carry on.", others.join(", ")));
        }
        for n in &out.notes {
            diag::info(format!("playback: {n}"));
        }
        let (mut hear, now) = (Retry::default(), e.now());
        tell_inputs(e, &out);
        if out.input_error.is_some() {
            hear.failed(now);
        }
        e.rack.silent = None;
        let crew = if choice.spread { Crew::new(crew::hands(), true).map(Arc::new) } else { None };
        if let Some(c) = &crew {
            diag::event("AUDIO", format!("instruments played live are mixed on {} threads (audio.output --spread on)", c.size() + 1));
        }
        Ok(Rig { out, opened: now, stage, choice: choice.clone(), outdated: false, rate, held: Held::new(), meters: Vec::new(), levels: Vec::new(), crew, live: false, told: Vec::new(), told_gone: false, hear, heard_since: now, looked: (0, now), quiet: Duration::ZERO, told_slow: false, _full_speed: io::hold(io::Need::FullSpeed) })
    }

    /// `Stage::settle` for this device: it gets the time of four of its own buffers.
    fn settle(&self, rounds: u64) -> bool {
        self.stage.settle(rounds, Duration::from_millis(250).max(Duration::from_secs_f64(self.out.info().buffer_ms * 4.0 / 1000.0)))
    }

    /// Give up on a device that says nothing and asks for nothing.
    fn dead(&self) {
        self.out.give_up(DawError::new(Code::StreamStopped, format!("{} stopped asking for sound, and its driver does not say why. Is it switched on and connected?", self.out.info().device)));
    }

    /// Has it asked for sound since the last look? A driver can stop without a word: after the computer
    /// slept, when an interface's clock goes. Until 2026-12-28 the song then stood still, "playing", and
    /// neither Stop nor Play got out of it. True: it has asked, and an instrument holds it up (`held_up`).
    fn look(&mut self, now: Instant) -> bool {
        let seen = self.stage.calls.load(Relaxed) + self.stage.ends.load(Relaxed);
        // However long ago the last look was, it is half a second: nobody was asked meanwhile, and after
        // a sleep the driver may only be a little behind.
        let since = now.saturating_duration_since(self.looked.1).min(Duration::from_millis(500));
        if seen == self.looked.0 {
            self.quiet += since;
        } else {
            (self.quiet, self.told_slow) = (Duration::ZERO, false);
        }
        self.looked = (seen, now);
        if self.quiet < DEAD_AFTER.max(Duration::from_secs_f64(self.out.info().buffer_ms * 20.0 / 1000.0)) {
            return false;
        }
        let held_up = self.stage.inside();
        if !held_up {
            self.dead();
        }
        held_up
    }

    /// The device's inputs stopped by themselves while its output runs on (shared mode, where they
    /// are a stream of their own).
    fn input_gone(&self) -> bool {
        self.stage.capture.as_ref().is_some_and(|c| c.gone())
    }

    /// Whether the device was opened with its inputs (D-057), whether or not they opened.
    fn inputs(&self) -> bool {
        self.stage.capture.is_some()
    }

    /// Opened with its inputs, and they are not there: they would not open, or have stopped since.
    fn deaf(&self) -> bool {
        self.inputs() && (self.out.input_error.is_some() || self.input_gone())
    }

    /// It was to be the system's default output, and that is another one now. The system's names are
    /// compared whole: "Speakers (Realtek)" and "Headphones (Realtek)" are one chip and two outputs, and
    /// until 2026-12-28 the sound stayed on the one it was on. An ASIO driver has a name of its own.
    fn moved(&self, devices: &[io::Endpoint]) -> bool {
        let mine = &self.out.info().device;
        let same = |d: &io::Endpoint| if self.out.driver() == io::Driver::Asio { io::same_device(&d.name, mine) } else { d.name == *mine };
        self.choice.device.is_none() && devices.iter().any(|d| !d.input && d.default && !same(d))
    }

    fn close(self, why: &str) -> Result<(), DawError> {
        diag::event("AUDIO", format!("output released ({why}) | {}", self.device_text()));
        let Rig { out, stage, .. } = self;
        let result = out.stop();
        drop(stage);
        result
    }

    /// Build the instruments' mixer from the project as it is now and leave it for the audio
    /// thread, which carries the running effects and the sounding notes over into it.
    fn restage(&mut self, p: &Project, sources: &Sources, rack: &rack::Rack, split: Option<&Split>) -> Result<(), DawError> {
        let s = self.stage.restage(&self.held, p, sources, rack, split, self.crew.as_ref())?;
        (self.held, self.meters, self.live, self.levels) = (s.held, s.meters, s.live, s.levels);
        tell(s.problems, &mut self.told, None);
        Ok(())
    }

    /// Free what the audio thread is done with.
    fn tidy(&self) {
        drop(self.stage.old_tapes.take());
        drop(self.stage.old_mixers.take());
    }

    fn device_text(&self) -> String {
        let i = self.out.info();
        format!("{} [{}, {}, {} Hz, {}-frame buffer = {:.1} ms]", i.device, self.out.driver().name(), i.format, i.sample_rate, i.buffer_frames, i.buffer_ms)
    }
}

impl Session {
    /// What the feeder does not come back from: a clip's file, or an instrument.
    fn stuck_at(&self) -> (Code, String) {
        let clips = self.sh.clips.lock().unwrap_or_else(|p| p.into_inner());
        match clips.get(self.sh.at.load(Relaxed)) {
            Some(Src::File(f)) if self.sh.reading.load(Acquire) => (Code::SlowDisk, format!("reading {} from {}", f.file_name().unwrap_or_default().display(), place_of(&f.to_string_lossy()))),
            _ => (Code::PluginProcessFailed, slowest(&self.plugins).unwrap_or("an instrument".to_string())),
        }
    }
}

/// The feeder ends between two blocks. One that is stuck in the middle of one is waited for no longer than a
/// driver would be, as whoever waits has the engine: it is left to itself, with a mixer of its own, and
/// ends when it comes back. Until 2026-12-28 Stop waited for as long as that took.
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Quit);
        let Some(f) = self.feeder.take() else { return };
        let t0 = Instant::now();
        while !f.is_finished() {
            if t0.elapsed() >= LEFT_AFTER {
                self.sh.left.store(true, Release);
                let (code, at) = self.stuck_at();
                return diag::warn(code, format!("the mixing thread has not come back for {} s and is left to itself; it is at: {at}", LEFT_AFTER.as_secs()));
            }
            f.thread().unpark();
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = f.join();
    }
}

impl Shared {
    /// How many samples the feeder keeps queued: the configured amount, or three of the driver's
    /// largest requests if that is more, within what the queue can hold.
    fn want(&self) -> usize {
        self.ahead.load(Relaxed).max(3 * self.asked.load(Relaxed)).min(self.ring.buf.len() - BLOCK * 4)
    }

    /// So much of the count is left that nothing of the song is mixed yet: what is muted, deleted or turned down in
    /// the count must not be heard when the song begins, and a note that an instrument was given cannot be taken
    /// back. The last quarter of a second is for mixing; or as much as the queue holds, with a device that takes
    /// more at once. (An edit while the song plays comes no sooner either.)
    fn too_early(&self) -> bool {
        self.hold.load(Relaxed) > (self.rate as u64 / 4).max(self.want() as u64 / 2)
    }

    /// The mixing thread goes on at frame `frame` of the song, at a tempo of `fpt`: what is queued so far is not
    /// played any more. The place in the queue is written first: a callback that comes in the middle and has the
    /// new frame already has that place, too.
    fn jump(&self, frame: u64, fpt: u64) {
        self.skip_to.store(self.ring.head.load(Relaxed), Relaxed);
        self.seek_fpt.store(fpt, Release);
        self.seek_frame.store(frame, Release);
        self.jumps.fetch_add(1, Release); // after those it goes with (review A6)
    }

    /// Something playback has to do without, for the window. Once each.
    fn problem(&self, p: DawError) {
        let mut all = self.problems.lock().unwrap_or_else(|p| p.into_inner());
        if !all.iter().any(|x| x.message == p.message) {
            all.push(p);
        }
    }

    /// Something the feeder did, for the log. Only when the log records everything, and never
    /// waited for: the feeder must not be held up by whoever is reading the notes.
    fn note(&self, text: impl FnOnce() -> String) {
        if diag::everything()
            && let Ok(mut n) = self.notes.try_lock()
        {
            n.push(text());
        }
    }
}

/// The feeder thread. Owns the mixer and the open clip files. A clip whose file cannot be read is
/// silent until the next edit or jump, and the song goes on (until 2026-12-22 all of it fell silent).
/// At the end of `lap` it goes on with that loop's start (`laps.rs`).
fn feed(mut m: Mixer, from: u64, mut lap: LapFrames, rx: mpsc::Receiver<Msg>, sh: &Shared, files: &Sources) {
    let _priority = io::AudioPriority::join();
    sh.note(|| format!("the mixing thread has {} more threads for the tracks' instruments and effects", m.crew.as_ref().map_or(0, |c| c.size())));
    // Where the next block begins, where the last one ended, and how far the loop has gone back since a jump.
    let (mut pos, mut ended, mut turned) = (from, from, 0u64);
    // The loop's seam (`audio::Seam`), and how close to its start a clip is wanted again after the turn.
    let fade = |(a, b): (u64, u64)| ((FADE_SECONDS * sh.rate) as u64).min((b - a) / 4);
    let soon = sh.rate as u64;
    sh.note(|| format!("the mixing thread started at frame {from} with {} clips", m.voices.len()));
    // Where a clip begins, where it ends, and its sound.
    type Span = (u64, u64, Src);
    let open = |m: &Mixer| -> (Vec<Option<Reader>>, Vec<Span>) {
        *sh.clips.lock().unwrap_or_else(|p| p.into_inner()) = m.voices.iter().map(|v| v.src().clone()).collect();
        (m.voices.iter().map(|_| None).collect(), m.voices.iter().map(|v| (v.start(), v.end(), v.src().clone())).collect())
    };
    let (mut readers, mut spans) = open(&m);
    let mut mute = vec![false; spans.len()];
    let (mut l, mut r, mut sl, mut sr) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK], vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut both = vec![0.0f32; BLOCK * 2];
    let mut peaks: Vec<(u32, f32, f32)> = Vec::new();
    let mut failed = false;
    // Whether anything is mixed yet; and before that, in a count, how much of the clips' files is read.
    let (mut mixed, mut read) = (false, 0u64);
    loop {
        loop {
            let to = match rx.try_recv() {
                Ok(Msg::Mixer(mut new, to, moved)) => {
                    new.inherit(&mut m);
                    // Instruments the callback takes over (D-056): this is where the feeder lets go. The
                    // notes that sound in them are those of where it left off, also if it has jumped or turned
                    // back since.
                    for h in &new.handovers {
                        if h.let_go((sh.ring.head.load(Relaxed) / 2) as u64, ended) {
                            sh.note(|| format!("an instrument moved to the device's callback at frame {pos}"));
                        }
                    }
                    (m, lap) = (*new, moved);
                    (readers, spans) = open(&m);
                    (mute, read) = (vec![false; spans.len()], 0);
                    sh.swapped_at.store(pos, Relaxed);
                    sh.swaps.fetch_add(1, Relaxed);
                    sh.note(|| format!("a new mixer took over at frame {pos} ({} clips)", m.voices.len()));
                    to
                }
                Ok(Msg::Lap(new, to)) => {
                    lap = new;
                    to
                }
                Ok(Msg::Seek(frame)) => Some(frame),
                Ok(Msg::Quit) | Err(mpsc::TryRecvError::Disconnected) => {
                    // The callback has the instruments again after this: nothing left held.
                    if !sh.paused.load(Acquire) && !sh.left.load(Acquire) {
                        m.let_go(pos);
                    }
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            };
            if let Some(frame) = to {
                sh.note(|| format!("jumped from frame {pos} to frame {frame}"));
                (pos, turned, read) = (frame, 0, 0);
                mute.fill(false);
                sh.jump(frame, m.fpt);
            }
        }
        let early = sh.too_early();
        if failed || early && read >= sh.want() as u64 / 2 || sh.ring.fill() + BLOCK * 2 > sh.want() || sh.marks.full() {
            std::thread::park_timeout(Duration::from_millis(1));
            continue;
        }
        // Whole blocks, but one ends where the loop does, and one where its seam begins. A place at or beyond
        // the end never turns back: the song plays on.
        let turn = lap.filter(|(_, b)| pos < *b);
        let seam = turn.map(|l| l.1 - fade(l)).filter(|s| pos >= *s);
        let n = turn.map_or(BLOCK, |l| BLOCK.min((if seam.is_some() { l.1 } else { l.1 - fade(l) } - pos) as usize));
        m.seam = turn.zip(seam).map(|(l, from)| audio::Seam { from, len: fade(l), back: l.1 - l.0 });
        m.live.turned = turned;
        let t0 = Instant::now();
        // Files are read here, and one that takes half of what the queue holds can empty it.
        let (long, dry) = (Duration::from_secs_f64(sh.want() as f64 / 4.0 / sh.rate), sh.underruns.load(Relaxed));
        let mut slowest = (Duration::ZERO, 0usize); // a clip's file, by its number
        let fetch = |i: usize, at: u64, a: &mut [f32], b: &mut [f32]| {
            let mut read = || {
                if readers[i].is_none() {
                    readers[i] = Some(Reader::open(&spans[i].2)?);
                    sh.note(|| format!("opened {}", spans[i].2.name()));
                }
                #[cfg(test)]
                std::thread::sleep(Duration::from_millis(sh.drag.swap(0, Relaxed)));
                readers[i].as_mut().expect("opened above").read(at, a, b)
            };
            sh.at.store(i, Relaxed);
            sh.reading.store(true, Release);
            let (began, result) = (Instant::now(), if mute[i] { Ok(()) } else { read() });
            slowest = slowest.max((began.elapsed(), i));
            if slowest.0 < long {
                sh.reading.store(false, Relaxed);
            }
            // The instruments come next in a block, and are others' by now: notes struck here would sound on.
            if sh.left.load(Acquire) {
                return Err(DawError::new(Code::SlowDisk, "it was read when nobody waited for it any more"));
            }
            if mute[i] {
                a.fill(0.0);
                b.fill(0.0);
            } else if let Err(e) = result {
                mute[i] = true;
                a.fill(0.0);
                b.fill(0.0);
                if e.code == Code::AudioMissing
                    && let Src::File(f) = &spans[i].2
                {
                    files.mark_gone(&f.to_string_lossy()); // the window shows its clips as missing
                }
                diag::warn(e.code, format!("playback goes on without it: {}", e.message));
                sh.problem(e);
            }
            Ok(())
        };
        if early {
            // The song is far off. The files get the time until then: a disk may have to wake up first.
            let at = pos + read;
            read += BLOCK as u64;
            let _ = audio::read_ahead(&m, at, (&mut l, &mut r), (&mut sl, &mut sr), fetch); // fails only if left
            sh.reading.store(false, Relaxed);
            if sh.left.load(Acquire) {
                return;
            }
            continue;
        }
        if !std::mem::replace(&mut mixed, true) {
            m.settle();
        }
        // Inside a block the feeder may be playing plugins; `pause_live` waits for it to be out.
        sh.in_render.store(true, SeqCst);
        m.live.paused = sh.paused.load(SeqCst);
        // Part of what waits in the queue is time for a plugin that a save, or its own window, keeps busy
        // for a moment. (Until 2026-12-28 it got none, and each save cut a hole.) The rest is the
        // driver's: its next request, and what two blocks take to mix.
        let asked = sh.asked.load(Relaxed);
        let spare = if asked == 0 { 0 } else { sh.ring.fill().saturating_sub(asked + 2 * (BLOCK * 2)) / 2 };
        m.live.until = Some(t0 + Duration::from_secs_f64(spare as f64 / sh.rate));
        m.live.keys.clear();
        while m.live.keys.len() < m.live.keys.capacity()
            && let Some(k) = sh.keys.pop()
        {
            m.live.keys.push(k);
        }
        let result = audio::render(&mut m, pos, &mut l[..n], &mut r[..n], (&mut sl, &mut sr), fetch);
        sh.in_render.store(false, SeqCst);
        if sh.left.load(Acquire) {
            return;
        }
        if let Err(e) = result {
            // A plugin or an effect failed on a mixing thread. Silence from here on;
            // `transport.status` reports why.
            diag::error(e.code, format!("playback stopped feeding: {}", e.message));
            sh.problem(e);
            sh.waiting.store(true, Relaxed);
            sh.reading.store(false, Relaxed);
            failed = true;
            continue;
        }
        (pos, ended) = (pos + n as u64, pos + n as u64);
        // The files of clips that are over are closed, except those the loop comes back to in a moment: its
        // turn is then no slower than any other block.
        let again = |from: u64, until: u64| lap.is_some_and(|l| pos <= l.1 && from < l.0 + soon && until + fade(l) > l.0);
        for (i, (from, until, _)) in spans.iter().enumerate() {
            if *until <= pos && !again(*from, *until) {
                readers[i] = None;
            }
        }
        for k in 0..n {
            (both[2 * k], both[2 * k + 1]) = (l[k], r[k]);
        }
        if let Some((a, _)) = lap.filter(|(_, b)| pos == *b) {
            sh.marks.push(sh.ring.head.load(Relaxed) + 2 * n, a);
            turned += pos - a;
            pos = a;
        }
        sh.ring.push(&both[..2 * n]);
        let ns = t0.elapsed().as_nanos() as u64;
        sh.render_ns.fetch_add(ns, Relaxed);
        sh.rendered.fetch_add(n as u64, Relaxed);
        sh.worst_ns.fetch_max(ns, Relaxed);
        sh.worst_recent_ns.fetch_max(ns, Relaxed);
        if slowest.0 >= long {
            let now = sh.underruns.load(Relaxed);
            if now > dry
                && let Src::File(f) = &spans[slowest.1].2
                && let Ok(mut s) = sh.slow.try_lock()
            {
                *s = Some((slowest.0, f.clone(), now));
            }
            sh.reading.store(false, Release); // after `slow`, for `watch`
        }
        m.take_peaks(&mut peaks);
        if let Ok(mut t) = sh.tracks.try_lock() {
            for p in peaks.drain(..) {
                match t.iter_mut().find(|x| x.0 == p.0) {
                    Some(x) => (x.1, x.2) = (x.1.max(p.1), x.2.max(p.2)),
                    None => t.push(p),
                }
            }
        }
    }
}

// ---------------------------------------------------------------- the device half

/// This machine's output choice. Lives beside the logs, not in any project (`03-platform-notes.md`:
/// device choices are per machine).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct OutputChoice {
    driver: Option<io::Driver>,
    device: Option<String>,
    buffer: Option<u32>,
    /// Instruments played live are mixed on several cores (D-056). Off by default: the callback
    /// then waits for other threads, the one exception to the real-time rule, taken at the
    /// person's word.
    spread: bool,
}

fn settings_file() -> Option<PathBuf> {
    Some(diag::data_dir()?.join("audio-output.json"))
}

impl OutputChoice {
    fn load() -> OutputChoice {
        let Some(v) = settings_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else {
            return OutputChoice::default();
        };
        OutputChoice {
            driver: v["driver"].as_str().and_then(io::Driver::parse),
            device: v["device"].as_str().map(str::to_string),
            buffer: v["buffer"].as_u64().map(|b| b as u32),
            spread: v["spread"].as_bool().unwrap_or(false),
        }
    }

    fn save(&self) -> Result<(), DawError> {
        let file = settings_file().ok_or_else(|| DawError::new(Code::OutputChoiceNotSaved, "no per-user folder to keep the audio output choice in"))?;
        let fail = |e: std::io::Error| DawError::new(Code::OutputChoiceNotSaved, format!("{}: {e}", file.display()));
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        diag::files::save(&file, self.json().to_string().as_bytes()).map_err(fail)
    }

    fn json(&self) -> serde_json::Value {
        json!({ "driver": self.driver.map(io::Driver::name), "device": self.device, "buffer": self.buffer, "spread": self.spread })
    }

    fn text(&self) -> String {
        format!(
            "driver {}, device {}, buffer {}, instruments played live on {}",
            self.driver.map_or("auto (the output's own ASIO driver if it has one, else exclusive, else shared)", io::Driver::name),
            self.device.as_deref().unwrap_or("the system default"),
            self.buffer.map_or("the driver's own choice".to_string(), |b| format!("{b} frames")),
            if self.spread { "several cores" } else { "one core" }
        )
    }

    /// Apply a command's `driver`, `device` and `buffer` options on top of this choice.
    fn with(&self, a: &Args) -> OutputChoice {
        let mut c = self.clone();
        if let Some(d) = a.text("driver") {
            c.driver = io::Driver::parse(d);
        }
        if let Some(d) = a.text("device") {
            c.device = (d != "default" && !d.is_empty()).then(|| d.to_string());
        }
        if let Some(b) = a.int("buffer") {
            c.buffer = (b > 0).then_some(b as u32);
        }
        if let Some(s) = a.flag("spread") {
            c.spread = s;
        }
        c
    }
}

pub(crate) struct Player {
    session: Session,
    rig: Rig,
    began: Instant,
    /// What the log has been told so far, so it hears of each dropout once (`watch`).
    told: Cell<Told>,
    /// The computer does not go to sleep in the middle of the song. Windows sees to that for a program
    /// that plays through Windows, which one with an ASIO driver does not.
    _awake: io::Hold,
}

#[derive(Clone, Copy)]
struct Told {
    at: Instant,
    /// Dropouts by cause, as last reported: queue ran dry, driver overruns, driver timeouts.
    counts: (u64, u64, u64),
    /// Loudest master sample since the last health line.
    peak: f32,
    failed: bool,
    /// When a dropout line was last written: one a second at most, however many there are.
    warned: Option<Instant>,
    /// Late wake-ups of the driver's thread, as last reported.
    late: u64,
    /// Whether the log has been told that the driver asks for more than it reported.
    told_asked: bool,
    /// Mixing time and frames, and late wake-ups, at the last once-a-second line.
    second: (u64, u64, u64),
    /// Something outside (the window's once-a-second line) asks for the numbers itself.
    ticked: bool,
}

/// How often a health line goes into the log while playing: every second while the log records
/// everything (test builds), else every ten.
fn health_every() -> Duration {
    Duration::from_secs(if diag::everything() { 1 } else { 10 })
}

impl Player {
    /// Start the song on an open device. On failure the device comes back with the error.
    fn start(p: &Project, start: Start, mut rig: Rig, sources: &Sources, rack: &rack::Rack) -> Result<Player, Box<(DawError, Rig)>> {
        // D-056: the callback keeps the instruments the keyboards play; the feeder mixes the rest
        // ahead. The callback gives those up before the feeder starts, so no plugin is ever
        // played by both.
        let split = Split { live: rack.live_tracks().to_vec(), handovers: Vec::new() };
        if rack.any_loaded() || hears_inputs(p) {
            if let Err(e) = rig.restage(p, sources, rack, Some(&split)) {
                return Err(Box::new((e, rig)));
            }
            rig.settle(2);
        }
        let (from, hold) = (start.from, start.hold);
        let session = match Session::start_with(p, start, sources, Some((rack, split))) {
            Ok(s) => s,
            Err(e) => return Err(Box::new((e, rig))),
        };
        let ahead = ((AHEAD_SECONDS * f64::from(p.sample_rate)) as usize).max(3 * rig.out.info().buffer_frames as usize);
        session.sh.ahead.store(2 * ahead, Relaxed);
        session.sh.asked.fetch_max(2 * (rig.out.info().buffer_frames as usize).min(BIGGEST_REQUEST), Relaxed); // for its first request
        session.wake();
        rig.stage.peak[0].store(0, Relaxed);
        rig.stage.peak[1].store(0, Relaxed);
        drop(rig.stage.tape.put(Box::new(Tape { sh: Some(session.sh.clone()), next: None })));
        let pl = Player { session, rig, began: Instant::now(), told: Cell::new(Told { at: Instant::now(), counts: (0, 0, 0), peak: 0.0, failed: false, warned: None, late: 0, told_asked: false, second: (0, 0, 0), ticked: false }), _awake: io::hold(io::Need::Awake) };
        let rate = f64::from(p.sample_rate);
        diag::event(
            "AUDIO",
            format!(
                "start | {} | queue {:.0} ms ahead | from {:.2} s{}{} | {} tracks, {} clips, {} effects | sound ends at {:.1} s",
                pl.device_text(),
                ahead as f64 * 1000.0 / rate,
                from as f64 / rate,
                if hold > 0 { format!(", {:.2} s counted in", hold as f64 / rate) } else { String::new() },
                pl.session.lap.map_or(String::new(), |(_, (a, b))| format!(", looping {:.2} to {:.2} s", a as f64 / rate, b as f64 / rate)),
                p.tracks.len(),
                p.clips.len(),
                p.tracks.iter().map(|t| t.effects.len()).sum::<usize>(),
                pl.session.end as f64 / rate
            ),
        );
        Ok(pl)
    }

    /// Dropouts by cause: the queue ran dry (mixing fell behind), the driver reported an
    /// overrun, the driver never asked for sound.
    fn counts(&self) -> (u64, u64, u64) {
        (self.session.sh.underruns.load(Relaxed), self.rig.out.driver_xruns(), if self.rig.out.driver() == io::Driver::Exclusive { self.rig.out.stats().timeouts } else { 0 })
    }

    fn dropouts(&self) -> u64 {
        let (queue, driver, timeouts) = self.counts();
        queue + driver + timeouts
    }

    /// The loudest master sample on each side since this was last asked, and start again.
    fn take_peak(&self) -> [f32; 2] {
        let p = &self.rig.stage.peak;
        [f32::from_bits(p[0].swap(0, Relaxed)), f32::from_bits(p[1].swap(0, Relaxed))]
    }

    fn seconds(&self) -> f64 {
        self.session.position() as f64 / f64::from(self.session.rate)
    }

    /// The numbers that say how playback is coping, in one phrase for the log.
    fn health(&self) -> String {
        let (load, worst) = self.load();
        let (sh, stats) = (&self.session.sh, self.rig.out.stats());
        format!(
            "dropouts {}, late wake-ups {}, mixing {load:.1}% of one core, slowest step {worst:.0}% of its slot, queue {:.0}% full, longest driver gap {:.1} ms, edits taken over {}",
            self.dropouts(),
            stats.late_wakeups,
            100.0 * sh.ring.fill() as f64 / sh.want().max(1) as f64,
            stats.worst_gap_ms,
            sh.swaps.load(Relaxed)
        )
    }

    /// How playback did since this was last asked (about a second ago): the least the queue held
    /// when the driver came for sound, how much of a core mixing took and its slowest step, late
    /// wake-ups, the loudest sample. For the once-a-second line; asking resets the measurements.
    fn second(&self) -> String {
        let mut t = self.told.get();
        let sh = &self.session.sh;
        let rate = f64::from(self.session.rate);
        let (ns, frames, late) = (sh.render_ns.load(Relaxed), sh.rendered.load(Relaxed), self.rig.out.stats().late_wakeups);
        let (dns, dframes) = (ns.saturating_sub(t.second.0) as f64, frames.saturating_sub(t.second.1) as f64);
        let mixing = if dframes > 0.0 { 100.0 * dns / 1e9 / (dframes / rate) } else { 0.0 };
        let slowest = 100.0 * sh.worst_recent_ns.swap(0, Relaxed) as f64 / 1e9 / (BLOCK as f64 / rate);
        let low = sh.low.swap(usize::MAX, Relaxed);
        let queue = if low == usize::MAX { "no request".to_string() } else { format!("low {:.0}%", 100.0 * low as f64 / sh.want().max(1) as f64) };
        t.peak = t.peak.max(f32::from_bits(self.rig.stage.peak[0].load(Relaxed))).max(f32::from_bits(self.rig.stage.peak[1].load(Relaxed)));
        let peak = db(t.peak).map_or("silent".to_string(), |d| format!("{d:+.1} dBFS"));
        let line = format!(
            "at {:.1} s | queue {queue} | mixing {mixing:.1}%, slowest step {slowest:.0}% | late wake-ups +{}, dropouts {} | peak {peak}",
            self.seconds(),
            late.saturating_sub(t.second.2),
            self.dropouts()
        );
        (t.second, t.peak, t.at) = ((ns, frames, late), 0.0, Instant::now());
        self.told.set(t);
        line
    }

    /// Why the queue ran dry, in words. The files are read on the mixing thread, so a slow disk is a
    /// dropout as well as slow mixing: which file it was, and where. `told`: the dropouts already told.
    fn ran_dry(&self, times: u64, told: u64) -> (Code, String) {
        let sh = &self.session.sh;
        let (code, why) = match sh.slow.lock().unwrap_or_else(|p| p.into_inner()).take() {
            Some((took, file, by)) if by > told => {
                (Code::SlowDisk, format!("reading {} from {} took {:.0} ms, and {:.0} ms are kept ready", file.file_name().unwrap_or_default().display(), place_of(&file.to_string_lossy()), took.as_secs_f64() * 1000.0, 1000.0 * sh.want() as f64 / 2.0 / sh.rate))
            }
            _ if sh.reading.load(Relaxed) => (Code::SlowDisk, "an audio file has still not been read".to_string()),
            _ => (Code::Dropout, "mixing fell behind".to_string()),
        };
        (code, format!("the queue ran dry {times} time(s): {why}"))
    }

    /// Keep the log informed while playing: dropouts when they are first seen, with their cause
    /// (one line a second at most, so a machine that cannot keep up does not flood the log); a
    /// device failure once; and a health line every ten seconds. `last` writes whatever is still
    /// unreported, for the end of playback. Called from
    /// `transport.status`, which the window runs many times a second, and from the one-shot
    /// wait loop. Never from an audio thread: those only count (the real-time rule). What it said of
    /// dropouts, if it did.
    fn watch(&self, peak: Option<[f32; 2]>, last: bool) -> Option<(Code, String)> {
        let (mut t, mut said) = (self.told.get(), None);
        if let Some(p) = peak {
            t.peak = t.peak.max(p[0]).max(p[1]);
        }
        let mut now = self.counts();
        if !last && self.session.sh.reading.load(Acquire) {
            now.0 = t.counts.0; // next time: which file it was shows when it has been read
        }
        if now != t.counts && (last || t.warned.is_none_or(|w| w.elapsed() >= Duration::from_secs(1))) {
            let (mut why, mut code) = (Vec::new(), Code::Dropout);
            if now.0 > t.counts.0 {
                let (its, words) = self.ran_dry(now.0 - t.counts.0, t.counts.0);
                code = its;
                why.push(words);
            }
            if now.1 > t.counts.1 {
                why.push(format!("the driver reported {} overrun(s)", now.1 - t.counts.1));
            }
            if now.2 > t.counts.2 {
                why.push(format!("the driver did not ask for sound {} time(s)", now.2 - t.counts.2));
            }
            let text = format!("near {:.2} s of the song: {} | {}", self.seconds(), why.join("; "), self.health());
            diag::warn(code, &text);
            (t.counts, t.warned, said) = (now, Some(Instant::now()), Some((code, text)));
        }
        // A late wake-up is a near miss: on record when it happens, but not a warning.
        let stats = self.rig.out.stats();
        if stats.late_wakeups > t.late && (last || t.warned.is_none_or(|w| w.elapsed() >= Duration::from_secs(1))) {
            diag::event("AUDIO", format!("the driver's thread woke late {} time(s) near {:.2} s | longest gap so far {:.1} ms | {}", stats.late_wakeups - t.late, self.seconds(), stats.worst_gap_ms, self.health()));
            (t.late, t.warned) = (stats.late_wakeups, Some(Instant::now()));
        }
        if !t.failed
            && let Some(err) = self.rig.out.failure()
        {
            diag::error(err.code, format!("the audio device failed near {:.2} s of the song: {}", self.seconds(), err.message));
            t.failed = true;
        }
        let (asked, reported) = (self.session.sh.asked.load(Relaxed) / 2, self.rig.out.info().buffer_frames as usize);
        if !t.told_asked && asked > reported + reported / 2 {
            diag::event("AUDIO", format!("the driver asks for up to {asked} frames at a time, not the {reported} it reported; the queue now keeps {} frames ready", self.session.sh.want() / 2));
            t.told_asked = true;
        }
        // What the mixing thread did since the last look.
        if let Ok(mut notes) = self.session.sh.notes.try_lock() {
            for n in notes.drain(..) {
                diag::event("AUDIO", format!("mixing thread: {n}"));
            }
        }
        self.told.set(t);
        // The once-a-second line, unless the window writes it into its own (`alive`).
        if !t.ticked && t.at.elapsed() >= health_every() {
            diag::event("AUDIO", self.second());
        }
        said
    }

    /// End playback: put the totals in the log and hand the device back, still open. The caller
    /// keeps it for the instruments or releases it (`park`).
    fn finish(self, why: &str) -> Rig {
        self.watch(None, true);
        diag::event("AUDIO", format!("stop ({why}) | at {:.2} s of the song, {:.1} s after starting | {}", self.seconds(), self.began.elapsed().as_secs_f64(), self.health()));
        let Player { session, rig, .. } = self;
        drop(rig.stage.tape.put(Box::new(Tape { sh: None, next: None })));
        drop(session);
        rig
    }

    fn device_text(&self) -> String {
        self.rig.device_text()
    }

    /// Feeder load as a share of real time, and its slowest step as a share of that step's length.
    fn load(&self) -> (f64, f64) {
        let sh = &self.session.sh;
        let (ns, frames) = (sh.render_ns.load(Relaxed) as f64, sh.rendered.load(Relaxed) as f64);
        let rate = f64::from(self.session.rate);
        if frames == 0.0 { (0.0, 0.0) } else { (100.0 * ns / 1e9 / (frames / rate), 100.0 * sh.worst_ns.load(Relaxed) as f64 / 1e9 / (BLOCK as f64 / rate)) }
    }

    fn summary(&self) -> String {
        let (load, worst) = self.load();
        let late = self.rig.out.stats().late_wakeups;
        format!("{} dropouts, {late} late wake-ups; mixing used {load:.1}% of one core (slowest step {worst:.0}% of its time slot)", self.dropouts())
    }
}

/// Where a file is, in words: a drive or a network share.
fn place_of(file: &str) -> String {
    let parts: Vec<&str> = file.split(['/', '\\']).collect();
    match parts.as_slice() {
        ["", "", server, share, ..] => format!("the network share {server}\\{share}"),
        [drive, ..] if drive.len() == 2 && drive.ends_with(':') => format!("drive {drive}"),
        _ => "its disk".to_string(),
    }
}

fn frames_per_beat(p: &Project) -> f64 {
    p.frames_per_tick() * PPQ as f64
}

fn db(x: f32) -> Option<f64> {
    (x > 0.0).then(|| 20.0 * f64::from(x).log10())
}

/// The tracks that hear an input live (D-057: one is chosen on the track, `track.source`).
pub(crate) fn input_tracks(p: &Project) -> impl Iterator<Item = &crucible_project::Track> {
    p.tracks.iter().filter(|t| !t.sound_in.is_empty())
}

/// Whether some track hears an input live.
pub(crate) fn hears_inputs(p: &Project) -> bool {
    input_tracks(p).next().is_some()
}

/// The same, for the engine as it is now.
pub(crate) fn listening(e: &Engine) -> bool {
    hears_inputs(&e.project)
}

/// Whoever sends a key to one track's instrument (`instrument.note`): the queue of whoever plays that
/// instrument now. While the song plays that is the feeder, for a track the keyboards do not play
/// (D-056); until 2026-12-23 the key was lost there.
pub(crate) fn keys_to(e: &Engine, track: u32) -> Arc<rack::Keys> {
    match &e.player {
        Some(pl) if pl.session.split.as_ref().is_some_and(|s| !s.live.contains(&track)) => pl.session.sh.keys.clone(),
        _ => e.rack.keys.clone(),
    }
}

/// Keep the device for the instruments and the inputs, or let it go when nothing needs it.
fn park(e: &mut Engine, rig: Rig, why: &str) -> Result<(), DawError> {
    // A device that went away is never kept: `heal` opens a fresh one when it is back.
    if died(e, &rig) {
        return rig.close(why);
    }
    if e.rack.any_loaded() || listening(e) {
        diag::event("AUDIO", format!("the output stays open for the instruments or the inputs | {}", rig.device_text()));
        e.standby = Some(rig);
        // From here on, not from when he went to the other program: the last chord still rings. (Until
        // 2026-12-28 it was cut off if he had been gone for three seconds.)
        let now = e.now();
        (e.again.away, e.again.rings_until) = (e.again.away.map(|from| from.max(now + AWAY)), Some(now + RINGS_FOR));
        // Stopped: the callback mixes every instrument again (D-056).
        live_update(e);
        Ok(())
    } else {
        // Not before the end of the song has faded out (`Tail`), and the last click has rung out, and both
        // have left the driver's buffers.
        let ms = if e.metro.is_on() { click::RINGS_MS } else { FADE_SECONDS * 1000.0 };
        let fade = (ms / rig.out.info().buffer_ms.max(0.1)).ceil() as u64;
        rig.settle(fade + 2);
        rig.close(why)
    }
}

/// Whether the device stopped by itself; if so, when the next try is due.
fn died(e: &mut Engine, rig: &Rig) -> bool {
    let Some(err) = rig.out.failure() else { return false };
    let now = e.now();
    e.again.retry.died(rig.opened, now);
    (e.again.wanted, e.again.why) = (Some((rig.choice.clone(), rig.rate, rig.inputs())), err.to_string());
    true
}

/// The song stops: what was played while a take ran becomes clips, and lines in the crash journal,
/// before anybody asks anything of the device again. A driver whose hardware has gone may never come
/// back from being let go (`patience`), or take the program with it, and until 2026-12-28 the take was
/// still in memory then. What to say about the take, if there was one.
fn set_down(e: &mut Engine, pl: Player, why: &str) -> (Option<(String, serde_json::Value)>, Result<(), DawError>) {
    let frame = pl.session.position();
    let lost = crate::record::close(e, &pl.rig.stage.tap, frame);
    let rig = pl.finish(why);
    if died(e, &rig) {
        // Its successor waits its turn. The clip is an edit, and opens nothing while this one is still
        // held, whatever is wanted of a device by now (`live_update`).
        let wanted = e.again.wanted.take();
        let kept = crate::record::finish(e, frame, lost);
        let closed = rig.close(why);
        e.again.wanted = wanted;
        return (kept, closed);
    }
    // Where the engine finds it: nobody opens another one for the clip either.
    e.standby = Some(rig);
    let kept = crate::record::finish(e, frame, lost);
    let parked = e.standby.take().map_or(Ok(()), |rig| park(e, rig, why));
    (kept, parked)
}

fn say(released: Result<(), DawError>) {
    if let Err(err) = released {
        diag::warn(err.code, format!("releasing the audio device: {}", err.message));
    }
}

/// `park`, where a device that will not be let go properly is worth a line in the log and no more.
fn park_or_say(e: &mut Engine, rig: Rig, why: &str) {
    let parked = park(e, rig, why);
    say(parked);
}

/// The instruments or what they play changed: give the audio thread a new mixer for them, and
/// open or release the device as instruments come and go. Never an error: instruments that
/// cannot be heard say why in `instrument.status`. A device that would not open just now is not
/// tried again here, whatever is edited meanwhile: `heal` does that when it is due. (Until 2026-12-28
/// every edit was another try, and with a slow driver every edit took seconds.)
pub(crate) fn live_update(e: &mut Engine) {
    let inputs = listening(e);
    let want = e.rack.any_loaded() || inputs;
    // A track that starts listening while the song plays on a device opened without its inputs
    // (D-057): playback starts again from where it is, with them. A short gap, said in the log.
    if inputs && e.take.is_none() && e.player.as_ref().is_some_and(|pl| !pl.rig.inputs()) {
        reopen_with_inputs(e);
    }
    if e.player.is_none() {
        let (rate, choice) = (e.project.sample_rate, e.output().clone());
        if let Some(r) = e.standby.take_if(|r| !want || r.rate != rate || r.choice != choice || r.outdated || r.inputs() != inputs || r.out.failure().is_some())
            && let why = if !want { "nothing needs it: no instrument is loaded and no track has an input" } else if r.inputs() != inputs { "the inputs are opened or closed" } else { "the output or the rate changed" }
            && let Err(err) = r.close(why)
        {
            diag::warn(err.code, format!("releasing the audio device: {}", err.message));
        }
        if !want {
            e.rack.silent = None;
            return;
        }
        #[cfg(test)]
        if !e.plugged {
            // Most tests take the device's part themselves (`tests::Desk`).
            e.rack.silent = Some("tests have no audio device".to_string());
            return;
        }
        if e.standby.is_none() {
            if e.again.resting {
                return; // for another program's sake, until the person is back (`rest`)
            }
            let now = e.now();
            if e.again.retry.waits() && !e.again.retry.due(now) && e.again.wanted.as_ref().is_none_or(|w| *w == (choice.clone(), rate, inputs)) {
                if e.rack.silent.is_none() {
                    e.rack.silent = Some(e.again.why.clone());
                }
                return;
            }
            match Rig::open(e, &choice, inputs) {
                Ok(r) => {
                    diag::event("AUDIO", format!("output open for the instruments or the inputs | {}", r.device_text()));
                    e.standby = Some(r);
                }
                Err(err) => {
                    let why = err.in_words();
                    if e.rack.silent.as_ref() != Some(&why) {
                        diag::warn(err.code, format!("the instruments cannot be heard: {}", err.message));
                    }
                    e.rack.silent = Some(why);
                    return;
                }
            }
        }
    }
    // A track the keyboards were given while the song plays (D-056): its instrument moves from
    // the feeder to the callback, and stays there until Stop.
    if let Some(pl) = &mut e.player
        && let Some(split) = &mut pl.session.split
    {
        // An instrument taken off such a track is gone, and the one it gets next plays at once, not
        // from the place where that one changed hands (2026-12-23: it stayed silent up to there).
        split.handovers.retain(|(t, _)| e.rack.loaded(*t).is_some());
        let joined: Vec<u32> = e.rack.live_tracks().iter().copied().filter(|t| !split.live.contains(t)).collect();
        if !joined.is_empty() {
            for t in &joined {
                split.live.push(*t);
                split.handovers.push((*t, Arc::new(HandOver::new())));
            }
            diag::event("AUDIO", format!("the keyboards now play track(s) {joined:?}: their instruments move from the mixing thread to the device's callback"));
            if let Err(err) = pl.session.update(&e.project, &e.sources, Some(&e.rack)) {
                diag::warn(err.code, format!("the instruments keep their old places: {}", err.message));
            }
            // While a bar is counted in nobody has heard any of the queue. Mixed again, the instrument changes
            // hands at once, not 40 ms into the song.
            if pl.session.sh.hold.load(Relaxed) > 0 {
                pl.session.seek(pl.session.position());
            }
        }
    }
    let (rig, split) = match (&mut e.player, &mut e.standby) {
        (Some(pl), _) => (&mut pl.rig, pl.session.split.as_ref()),
        (None, Some(r)) => (r, None),
        _ => return,
    };
    rig.tidy();
    if rig.rate != e.project.sample_rate || (!want && !rig.live) {
        return;
    }
    if let Err(err) = rig.restage(&e.project, &e.sources, &e.rack, split) {
        diag::warn(err.code, format!("the instruments keep their old settings: {}", err.message));
    }
}

/// The device stopped by itself: unplugged, switched off, reset by its driver (his test, 2026-12-05:
/// the UMC pulled out while playing; until then playback stayed on the dead device, and Play
/// reused it). Playback stops, a take keeps what was played, and the device is let go, never
/// reused. Whether the song was playing; `Engine::stop_note` then says why it is not any more, to
/// the next `transport.status`, whoever called this.
fn drop_dead(e: &mut Engine) -> bool {
    let mut stopped = false;
    if let Some(err) = e.player.as_ref().and_then(|pl| pl.rig.out.failure())
        && let Some(pl) = e.player.take()
    {
        let (kept, _) = set_down(e, pl, "the audio device stopped");
        e.rack.silent = Some(err.in_words());
        let mut why = if err.code == Code::PluginProcessFailed { err.message } else { format!("the audio device stopped: {}", err.message) };
        if let Some((kept, _)) = kept {
            why.push_str(&format!("\n{kept}"));
        }
        e.stop_note = Some(why);
        stopped = true;
    }
    if let Some(err) = e.standby.as_ref().and_then(|r| r.out.failure())
        && let Some(r) = e.standby.take()
    {
        diag::warn(err.code, format!("the audio device the instruments or inputs had stopped: {}", err.message));
        died(e, &r);
        let _ = r.close("the audio device stopped");
        e.rack.silent = Some(err.in_words());
    }
    stopped
}

/// The device that is open now, playing or not.
fn open_rig(e: &mut Engine) -> Option<&mut Rig> {
    e.player.as_mut().map(|p| &mut p.rig).or(e.standby.as_mut())
}

/// Inputs that are a stream of their own (shared mode) and would not open, or have stopped, are tried
/// again by themselves, a little later each time, while the output plays on: a track with an input
/// must not cost a gap in what the keyboards play. With ASIO they are the output's own driver.
fn hear_again(e: &mut Engine, now: Instant) {
    let of = e.inputs_on.clone();
    let Some(r) = open_rig(e).filter(|r| r.deaf() && r.out.driver() != io::Driver::Asio) else { return };
    if r.input_gone() && !std::mem::replace(&mut r.told_gone, true) {
        diag::warn(Code::StreamStopped, "the inputs stopped by themselves while the output runs on; they are tried again in a moment");
        r.hear.died(r.heard_since, now);
    }
    if !r.hear.due(now) {
        return;
    }
    let before = r.out.input_error.take().map(|err| err.to_string());
    let req = request(&r.choice, r.rate, r.stage.capture.clone(), of);
    let began = Instant::now();
    r.out.open_inputs(&req);
    r.hear.took = began.elapsed();
    let now = now + r.hear.took;
    match r.out.input_error.as_ref().map(|err| err.to_string()) {
        Some(why) => {
            r.hear.failed(now);
            if before.as_ref() != Some(&why) {
                diag::warn(Code::StreamStopped, format!("the inputs still cannot be heard: {why}"));
            }
        }
        None => {
            r.hear.opened();
            (r.told_gone, r.heard_since) = (false, now);
            if let Some(i) = r.out.input.clone() {
                diag::event("AUDIO", format!("inputs open again | {} [{}, {} channel(s), {}]", i.device, i.driver, i.channels, i.format));
                e.inputs_on = Some(i.device);
            }
        }
    }
}

/// The person has gone to another program and the song is stopped: a device that nobody else can use
/// meanwhile is let go, and taken again when he is back or plays a key. Whether it is let go.
fn rest(e: &mut Engine, now: Instant) -> bool {
    let Some(from) = e.again.away else { return false };
    let pressed = played_on(e);
    let was = std::mem::replace(&mut e.again.pressed, pressed);
    if pressed.0 > was.0 || pressed.1 > was.1 {
        e.again.away = Some(now + AWAY_PLAYING);
        wake(e, now);
        return false;
    }
    let loud = e.standby.as_ref().is_some_and(|r| f32::from_bits(r.stage.rings.swap(0, Relaxed)) > RUNG_OUT);
    if loud && e.again.rings_until.is_some_and(|t| now < t) {
        e.again.away = Some(from.max(now + AWAY));
        return false;
    }
    if now < from || e.take.is_some() {
        return e.again.resting;
    }
    if let Some(r) = e.standby.take_if(|r| r.out.driver() != io::Driver::Shared) {
        e.again.resting = true;
        e.rack.silent = None;
        say(r.close("another program is in front, and may want to be heard"));
    } else if e.standby.is_none() && e.output().driver != Some(io::Driver::Shared) {
        e.again.resting = true; // nor is one opened that is not open yet, or would not open
    }
    e.again.resting
}

/// Moves while somebody plays: on a keyboard, or into an input that is open (a guitar, with the notes
/// for it in the browser).
fn played_on(e: &Engine) -> (u64, u64) {
    (e.rack.pressed(), e.standby.as_ref().and_then(|r| r.stage.capture.as_ref()).map_or(0, |c| c.played()))
}

/// The device is wanted again: one that was let go, at once. One that would not open keeps its own time
/// (`again.rs`), or every glance at another program would be a try that holds the engine for seconds.
fn wake(e: &mut Engine, now: Instant) {
    if std::mem::take(&mut e.again.resting) && !e.again.retry.waits() {
        e.again.retry.soon(now);
    }
}

/// An instrument and whose it is, in words, and what it is at.
type AtWork = (String, Arc<crucible_plugin_host::instance::Counters>);

fn at_work(p: &Project, rack: &rack::Rack) -> Vec<AtWork> {
    p.tracks.iter().filter_map(|t| rack.loaded(t.id).map(|i| (format!("{} on '{}'", i.info().name, t.name), i.counters().clone()))).collect()
}

/// The one that has been at one block of sound for longest, and for more than a second.
fn slowest(all: &[AtWork]) -> Option<String> {
    all.iter().filter_map(|(who, c)| Some((c.at_a_block()?, who))).max().filter(|(long, _)| *long >= DEAD_AFTER).map(|(_, who)| who.clone())
}

/// The driver has asked for sound, and an instrument takes seconds over it: it reads from a slow disk,
/// loads another patch, or hangs. A gap, then, and no fault of the device's: it is named once, and the
/// song goes on when it is back. After `HANGS_AFTER` it is taken not to come back, and the device goes
/// with it, as that waits in the middle of the call. (Until 2026-12-28 one second of it was a dead driver,
/// which ended the song and the take.)
fn held_up(e: &mut Engine) {
    let who = slowest(&at_work(&e.project, &e.rack)).unwrap_or("an instrument".to_string());
    let Some(r) = open_rig(e) else { return };
    if r.quiet >= HANGS_AFTER {
        let long = HANGS_AFTER.as_secs();
        r.out.give_up(DawError::new(Code::PluginProcessFailed, format!("{who} has not come back from making sound for {long} s, and {} waits for it. If that does not end, close Crucible and start it again", r.out.info().device)));
    } else if !std::mem::replace(&mut r.told_slow, true) {
        let p = DawError::new(Code::Dropout, format!("{who} takes more than a second over a moment of sound, and all other sound waits for it. The song goes on when it is done"));
        diag::warn(p.code, &p.message);
        if let Some(pl) = &e.player {
            pl.session.sh.problem(p);
        }
    }
}

/// For the status commands the window asks many times a second: a device that went away is let go
/// (`drop_dead`). While the song is stopped the instruments and inputs get theirs again, or the right
/// one, once the devices are not what they were when it was last opened or tried: it was not there or
/// would not open, its inputs were not there, or the system's default is another one now.
pub(crate) fn heal(e: &mut Engine) {
    if open_rig(e).is_some_and(|r| r.look(Instant::now())) {
        held_up(e);
    }
    drop_dead(e);
    let now = e.now();
    hear_again(e, now);
    if e.player.is_some() || !(e.rack.any_loaded() || listening(e)) || rest(e, now) {
        return;
    }
    let (count, due) = (crate::devices::generation(e), e.again.retry.due(now));
    let mut news = e.again.moves.due(now);
    if count == e.again.count && !due && !news {
        return;
    }
    let devices = crate::devices::plain(crate::devices::present());
    news |= devices != e.again.devices;
    (e.again.count, e.again.devices) = (count, devices);
    if !due && !news {
        return; // a setting that does not matter here; opening a device can touch some
    }
    let why = match &mut e.standby {
        None => "",
        // The interface is back, say. Those of a stream of their own are tried alone (`hear_again`).
        Some(r) if r.deaf() && r.out.driver() == io::Driver::Asio => "its inputs are not open, and are tried again",
        Some(r) if r.moved(&e.again.devices) => "the system's default output is another one now",
        Some(r) => {
            if news && r.deaf() {
                r.hear.soon(now);
            }
            e.again.retry.opened();
            e.again.moves.opened();
            return;
        }
    };
    if news {
        // A reason to try, whatever the last try said, but not at every turn.
        if e.again.last.is_some_and(|last| !e.again.moves.may_move(last, now)) {
            return;
        }
        e.again.retry.soon(now);
    }
    if let Some(r) = e.standby.take() {
        say(r.close(why));
    }
    live_update(e);
}

/// The song plays on a device opened without its inputs and a track now listens (D-057): stop and
/// start again from the same place, on the device opened with them. ASIO cannot add inputs to a
/// running driver; this costs a gap of a fraction of a second, once.
fn reopen_with_inputs(e: &mut Engine) {
    let Some(pl) = e.player.take() else { return };
    let at = pl.session.position();
    let lap = lap_of(e);
    let rig = pl.finish("a track now hears an input");
    let (choice, rate) = (rig.choice.clone(), rig.rate);
    if let Err(err) = rig.close("opened again with its inputs") {
        diag::warn(err.code, format!("releasing the audio device: {}", err.message));
    }
    let rig = match Rig::open(e, &choice, true) {
        Ok(r) => r,
        Err(err) => {
            diag::warn(err.code, format!("playback stopped: the device could not be opened again with its inputs: {}", err.message));
            e.stop_note = Some(format!("the device could not be opened again with its inputs: {err}"));
            return;
        }
    };
    match Player::start(&e.project, Start { from: at, lap, hold: 0 }, rig, &e.sources, &e.rack) {
        Ok(pl) => {
            diag::event("AUDIO", format!("playing on from {:.2} s with the inputs open", at as f64 / f64::from(rate)));
            e.player = Some(pl);
        }
        Err(failed) => {
            let (err, rig) = *failed;
            diag::warn(err.code, format!("playback could not go on with the inputs open: {}", err.message));
            e.stop_note = Some(err.to_string());
            e.standby = Some(rig);
        }
    }
}

/// An export takes the instruments (`on`), or gives them back. Waits until the audio thread has
/// let go of them: two of its rounds, or a moment if the device is not running.
pub(crate) fn pause_live(e: &Engine, on: bool) {
    // The feeder's instruments (D-056): silent from its next block; wait for the one under way.
    if let Some(pl) = &e.player {
        let sh = &pl.session.sh;
        sh.paused.store(on, SeqCst);
        let t0 = Instant::now();
        while on && sh.in_render.load(SeqCst) && t0.elapsed() < Duration::from_millis(250) {
            std::hint::spin_loop();
        }
    }
    let Some(stage) = e.player.as_ref().map(|p| &p.rig).or(e.standby.as_ref()).map(|r| r.stage.clone()) else { return };
    stage.paused.store(on, Relaxed);
    if on {
        stage.settle(2, Duration::from_millis(250));
    }
}

/// An export has been under way for `long`. Nobody can say meanwhile that he has gone to another program, as
/// the export has the engine; so a device that other programs cannot share, and that plays nothing now, is
/// let go after the same time, and taken again when the window is found in front (`wake`). Not on the
/// command line, where nobody looks.
pub(crate) fn lend(e: &mut Engine, long: Duration) {
    if long >= AWAY
        && e.player.is_none()
        && e.again.tended.is_some()
        && let Some(r) = e.standby.take_if(|r| r.stage.paused.load(Relaxed) && r.out.driver() != io::Driver::Shared)
    {
        e.again.resting = true;
        say(r.close("a long export has the instruments, and another program may want to be heard"));
    }
}

/// For `instrument.status` while the song is stopped: the level of each track with an instrument, and the
/// output's since last asked (as f32 bits), and the device in words. While the song plays,
/// `transport.status` reports the levels, so this leaves them alone.
pub(crate) fn live_levels(e: &Engine) -> LiveLevels {
    match (&e.player, &e.standby) {
        (Some(pl), _) => LiveLevels { tracks: Vec::new(), master: None, output: json!({ "open": true, "playing": true, "device": pl.device_text() }) },
        (None, Some(r)) => LiveLevels {
            tracks: r.meters.iter().filter(|m| !input_tracks(&e.project).any(|t| t.id == m.track)).map(|m| (m.track, m.peak[0].swap(0, Relaxed), m.peak[1].swap(0, Relaxed))).collect(),
            master: Some([r.stage.peak[0].swap(0, Relaxed), r.stage.peak[1].swap(0, Relaxed)]),
            output: json!({ "open": true, "playing": false, "device": r.device_text(), "driver": r.out.driver().name(), "buffer_ms": r.out.info().buffer_ms, "dropouts": r.out.driver_xruns() }),
        },
        _ => LiveLevels { tracks: Vec::new(), master: None, output: json!({ "open": false, "playing": false }) },
    }
}

/// Why a track that listens to its input is not heard, if something stands in the way (D-057). That the
/// device was let go for another program is no fault (`rest`): until 2026-12-28 the console said it was.
pub(crate) fn input_trouble(e: &Engine) -> Option<String> {
    match e.player.as_ref().map(|p| &p.rig).or(e.standby.as_ref()) {
        None => e.rack.silent.clone().or_else(|| (!e.again.resting).then(|| "the audio device is not open".to_string())),
        Some(r) if !r.inputs() => Some("the device was opened without its inputs".to_string()),
        Some(r) if r.input_gone() => Some("the inputs stopped by themselves: unplugged, or taken by another program".to_string()),
        Some(r) => r.out.input_error.as_ref().map(|err| err.in_words()),
    }
}

/// For `input.status`: the inputs' levels and how they are coping (D-057). The listening tracks'
/// levels only while the song is stopped (`transport.status` has them while it plays), and the
/// output's only when no instrument is loaded (`instrument.status` has it then).
pub(crate) fn input_levels(e: &Engine) -> InputLevels {
    let Some(r) = e.player.as_ref().map(|p| &p.rig).or(e.standby.as_ref()) else {
        return InputLevels { trouble: input_trouble(e), ..InputLevels::default() };
    };
    let c = r.stage.capture.as_deref();
    let stopped = e.player.is_none();
    InputLevels {
        tracks: if stopped { r.meters.iter().filter(|m| input_tracks(&e.project).any(|t| t.id == m.track)).map(|m| (m.track, m.peak[0].swap(0, Relaxed), m.peak[1].swap(0, Relaxed))).collect() } else { Vec::new() },
        master: (stopped && !e.rack.any_loaded()).then(|| [r.stage.peak[0].swap(0, Relaxed), r.stage.peak[1].swap(0, Relaxed)]),
        device: r.out.input.as_ref().filter(|_| !r.input_gone()).map(|i| format!("{} [{}, {} channel(s), {}, buffer {} frames]", i.device, i.driver, i.channels, i.format, c.map_or(0, |c| c.period()))),
        trouble: input_trouble(e),
        channels: c.filter(|_| !r.deaf()).map_or(0, |c| c.channels()),
        names: r.out.input.as_ref().map(|i| i.names.clone()).unwrap_or_default(),
        inputs: c.map(|c| c.take_peaks()).unwrap_or_default(),
        short: r.stage.in_short.load(Relaxed),
        trimmed: r.stage.in_trimmed.load(Relaxed),
        lost: c.map_or(0, |c| c.lost()),
    }
}

/// See `input_levels`. Levels of tracks and the output are f32 bits; the inputs' are floats.
#[derive(Default)]
pub(crate) struct InputLevels {
    pub tracks: Vec<(u32, u32, u32)>,
    pub master: Option<[u32; 2]>,
    pub device: Option<String>,
    pub trouble: Option<String>,
    /// The device's inputs, while they are open; 0 otherwise.
    pub channels: usize,
    /// What the driver calls each input, if it says.
    pub names: Vec<String>,
    pub inputs: Vec<f32>,
    pub short: u64,
    pub trimmed: u64,
    pub lost: u64,
}

/// See `live_levels`. Levels are f32 bits.
pub(crate) struct LiveLevels {
    /// Track id, left, right.
    pub tracks: Vec<(u32, u32, u32)>,
    pub master: Option<[u32; 2]>,
    pub output: serde_json::Value,
}

/// The program is closing or the project is going: let the device go.
pub(crate) fn release(e: &mut Engine, why: &str) {
    // A take that was never stopped goes with the project it was played into. (One that is only counted in
    // so far has nothing in it.)
    if let Some(t) = e.take.take().filter(|t| !t.counting) {
        diag::warn(Code::NothingToRecord, format!("a take of {} keys was not kept: the device was released before Stop ({why})", t.presses()));
    }
    if let Some(pl) = e.player.take() {
        e.standby = Some(pl.finish(why));
    }
    if let Some(r) = e.standby.take()
        && let Err(err) = r.close(why)
    {
        diag::warn(err.code, format!("releasing the audio device: {}", err.message));
    }
}

/// While a take runs: collect the keys the audio thread has noted since the last visit.
fn note_take(e: &mut Engine) {
    if e.take.is_some()
        && let Some(pl) = &e.player
    {
        let (stage, now) = (pl.rig.stage.clone(), pl.session.position());
        crate::record::poll(e, &stage.tap, now);
    }
}

/// Called by the engine after every command that is not a read. `plugins`: an instrument was
/// loaded or taken down. `levels`: the command can only have moved a gain or a pan.
pub(crate) fn after_command(e: &mut Engine, file: bool, changed: bool, plugins: bool, levels: bool) {
    e.metro.set_meter(e.project.time_signature);
    note_take(e);
    if levels && !file && !plugins {
        if changed {
            set_levels(e);
        }
        return;
    }
    after_command_playing(e, changed);
    if file || changed || plugins {
        live_update(e);
    }
}

/// A gain or a pan moved and nothing else (review D10): the mixers that are running, or about to,
/// are told where it is now, and glide there. No mixer is built and no file reopened, so a fader
/// can be dragged while the song plays and be heard as it moves.
fn set_levels(e: &mut Engine) {
    let any_solo = e.project.tracks.iter().any(|t| t.solo);
    let (tape, live) = match (&e.player, &e.standby) {
        (Some(pl), _) => (pl.session.levels.as_slice(), pl.rig.levels.as_slice()),
        (None, Some(r)) => (&[][..], r.levels.as_slice()),
        _ => return,
    };
    for t in &e.project.tracks {
        let out = audio::strip_out(&e.project, t, any_solo);
        for l in tape.iter().chain(live).filter(|l| l.track == t.id) {
            l.set(out);
        }
    }
}

/// The song stops at the person's word, for another project or another sample rate: before its instruments
/// are taken down and the next ones load, which can take a minute. Until 2026-12-29 it stopped after that,
/// and the rest of it played on without them.
pub(crate) fn stop_for(e: &mut Engine, why: &str) {
    if let Some(pl) = e.player.take() {
        say(set_down(e, pl, why).1);
        e.again.ended = Some(Reply::new(format!("Stopped: {why}"), json!({ "playing": false, "asked": true, "stopped_because": why })).logged());
    }
}

fn after_command_playing(e: &mut Engine, changed: bool) {
    let Some(pl) = &mut e.player else { return };
    let stop_because = if !changed {
        None
    } else {
        let t0 = Instant::now();
        let result = pl.session.update(&e.project, &e.sources, Some(&e.rack));
        if result.is_ok() {
            diag::event("AUDIO", format!("edit taken over near {:.2} s | new mixer built in {:.1} ms", pl.seconds(), t0.elapsed().as_secs_f64() * 1000.0));
        }
        result.err().map(|err| err.to_string())
    };
    if let Some(mut why) = stop_because {
        if let Some(pl) = e.player.take() {
            // A take under way ends here too, and keeps what was played.
            let (kept, parked) = set_down(e, pl, &why);
            say(parked);
            if let Some((kept, _)) = kept {
                why.push_str(&format!("\n{kept}"));
            }
        }
        e.stop_note = Some(why);
    }
}

/// For the window's once-a-second log line: how playback did in the last second, or `None` when
/// nothing is playing. Once this has been asked, playback leaves its own once-a-second line out.
pub(crate) fn alive(e: &Engine) -> Option<String> {
    let pl = e.player.as_ref()?;
    let mut t = pl.told.get();
    t.ticked = true;
    pl.told.set(t);
    Some(pl.second())
}

/// This machine's output choice as data, for the device list.
pub(crate) fn choice_json(e: &mut Engine) -> serde_json::Value {
    e.output().json()
}

/// The same as the drivers are asked for it.
pub(crate) fn choice_request(e: &mut Engine) -> io::OutputRequest {
    let c = e.output();
    io::OutputRequest { driver: c.driver, device: c.device.clone(), ..Default::default() }
}

/// One phrase for the log: where playback is, or that it is not running. `ago` moves the
/// position back by that many seconds: a mark is typed a moment after the thing it is about.
pub(crate) fn where_now(e: &Engine, ago: f64) -> String {
    let Some(pl) = &e.player else { return "not playing".to_string() };
    let at = (pl.seconds() - ago).max(0.0);
    let beat = at * f64::from(pl.session.rate) / frames_per_beat(&e.project);
    format!("playing, {at:.2} s into the song (beat {beat:.2}) through {} | {}", pl.device_text(), pl.health())
}

/// This machine's output choice and the ASIO drivers installed, for the log.
pub(crate) fn output_text(e: &mut Engine) -> String {
    let asio = io::asio_drivers();
    format!("{} | ASIO drivers installed: {}", e.output().text(), if asio.is_empty() { "none".to_string() } else { asio.join("; ") })
}

/// E5030: a take is timed by the play position, so nothing may move it until Stop. Until
/// 2026-12-22 a click on the ruler while recording piled every earlier key up at one point.
fn refuse_move_while_recording(e: &Engine) -> Result<(), DawError> {
    match e.take {
        Some(_) => Err(DawError::new(Code::WhileRecording, "press Stop first; the play position cannot move during a take")),
        None => Ok(()),
    }
}

/// The loop as playback has it: none while a take runs, or each lap would be recorded over the one before.
fn lap_of(e: &Engine) -> Option<(i64, i64)> {
    e.lap.runs().filter(|_| e.take.is_none())
}

/// The loop was set or switched. `pull`: from behind it the song goes to its start.
pub(crate) fn follow_loop(e: &mut Engine, pull: bool) {
    let lap = lap_of(e);
    if let Some(pl) = &mut e.player {
        pl.session.set_lap(&e.project, lap, pull);
    }
}

fn transport_play(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    begin(e, a, None)
}

/// Start the song. For a `take` it plays straight on, loop or not, after a bar that is counted in if that
/// says so. (`Engine::take` is there only when this has returned.)
fn begin(e: &mut Engine, a: &Args, take: Option<bool>) -> Result<Reply, DawError> {
    let died = drop_dead(e).then(|| e.stop_note.take()).flatten();
    let fpb = frames_per_beat(&e.project);
    let from = a.number("from").map(|b| (b.max(0.0) * fpb).round() as u64);
    // Waiting holds the engine until the song has ended: from a window nothing would answer any
    // more, Stop included.
    if a.flag("wait") == Some(true) && e.rack.owner.is_some() {
        return Err(DawError::new(Code::BadArgument, "--wait is for the command line: it holds the program until the song has ended. Without it the song plays, and Stop works"));
    }
    if from.is_some() || a.flag("wait") == Some(true) {
        refuse_move_while_recording(e)?;
    }
    if let Some(pl) = &e.player
        && a.flag("wait") != Some(true)
    {
        if let Some(f) = from {
            pl.session.seek(f);
        }
        return Ok(Reply::text(format!("Already playing through {}", pl.device_text())));
    }
    if let Some(old) = e.player.take() {
        e.standby = Some(old.finish("starting again"));
    }
    (e.stop_note, e.again.ended) = (None, None);
    audio::refresh_all(e);
    // The device the instruments already have open is used as it is; anything else is opened.
    let (choice, rate) = (e.output().with(a), e.project.sample_rate);
    let inputs = listening(e);
    let present = if e.standby.is_some() { crate::devices::present() } else { Vec::new() };
    if let Some(r) = e.standby.take_if(|r| r.choice != choice || r.outdated || r.rate != rate || r.inputs() != inputs || r.deaf() || r.moved(&present) || !(r.settle(2) || r.stage.inside())) {
        say(r.close("another output was asked for, the inputs are opened or closed, or it does not answer"));
    }
    let rig = match e.standby.take() {
        Some(r) => r,
        None => Rig::open(e, &choice, inputs)?,
    };
    let from = from.unwrap_or(0);
    let start = Start {
        from,
        // Whoever waits for the end of the song gets there.
        lap: if take.is_none() && a.flag("wait") != Some(true) { lap_of(e) } else { None },
        hold: if take == Some(true) { laps::count_in(&e.project, from) } else { 0 },
    };
    let pl = match Player::start(&e.project, start, rig, &e.sources, &e.rack) {
        Ok(pl) => pl,
        Err(failed) => {
            let (err, rig) = *failed;
            park_or_say(e, rig, "playback could not start");
            return Err(err);
        }
    };
    let mut text = format!("Playing through {}", pl.device_text());
    for n in died.iter().flat_map(|w| w.lines().map(str::to_string)).collect::<Vec<_>>().iter().chain(&pl.rig.out.notes) {
        text.push_str(&format!("\nNote: {n}"));
    }
    e.player = Some(pl);
    live_update(e);
    if a.flag("wait") != Some(true) {
        return Ok(Reply::new(text, json!({ "playing": true })).logged());
    }
    let Some(pl) = e.player.take() else { return Ok(Reply::text(text)) };
    // One-shot use: stay here until the end of the song, then stop.
    let (end, t0) = (pl.session.end, Instant::now());
    let limit = Duration::from_secs_f64((end.saturating_sub(from) as f64 / f64::from(pl.session.rate)) * 1.5 + 5.0);
    while pl.session.position() < end && pl.rig.out.failure().is_none() && t0.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(20));
        pl.watch(Some(pl.take_peak()), false);
    }
    let played = pl.session.position().saturating_sub(from) as f64 / f64::from(pl.session.rate);
    let (summary, dropouts, failure) = (pl.summary(), pl.dropouts(), pl.rig.out.failure());
    let data = json!({ "playing": false, "seconds": played, "dropouts": dropouts, "load_percent": pl.load().0, "worst_step_percent": pl.load().1, "device": pl.rig.out.info(), "driver": pl.rig.out.driver().name() });
    let why = if failure.is_some() { "the device failed" } else { "the end of the song" };
    let rig = pl.finish(why);
    let stopped = park(e, rig, why);
    if let Some(f) = failure {
        return Err(f);
    }
    stopped?;
    Ok(Reply::new(format!("{text}\nPlayed {played:.1} s: {summary}"), data))
}

/// `transport.record`: play, and note what the keyboards play (D-047).
fn transport_record(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    drop_dead(e);
    if e.take.is_some() {
        return Ok(Reply::new("Already recording", json!({ "playing": true, "recording": true })));
    }
    crate::record::possible(e)?; // said before the device is opened for nothing
    let count = a.flag("count-in").unwrap_or(e.metro.counts_in());
    let started = if e.player.is_none() { Some(begin(e, a, Some(count))?) } else { None };
    let Some(pl) = &mut e.player else { return Err(DawError::new(Code::StreamStartFailed, "playback did not start, so nothing is recorded")) };
    pl.session.set_lap(&e.project, None, false);
    let (stage, from) = (pl.rig.stage.clone(), pl.session.position());
    let count_in = counting(&e.project, pl);
    crate::record::begin(e, &stage.tap, from, !count_in.is_null())?;
    let mut text = format!("Recording the keyboards from beat {:.2}{}", from as f64 / frames_per_beat(&e.project), if count_in.is_null() { "" } else { ", after one bar is counted in" });
    if let Some(r) = started {
        text.push_str(&format!("\n{}", r.text));
    }
    Ok(Reply::new(text, json!({ "playing": true, "recording": true, "from_beat": from as f64 / frames_per_beat(&e.project), "count_in": count_in })).logged())
}

/// The bar that is counted before a take: how many beats it has, how many are to come with the one that
/// sounds, and when the song begins. Null at any other time.
fn counting(p: &Project, pl: &Player) -> serde_json::Value {
    let hold = pl.session.sh.hold.load(Relaxed);
    if hold == 0 {
        return serde_json::Value::Null;
    }
    let [beats, unit] = p.time_signature;
    let beat = click::beat_ticks(unit) as f64 * p.frames_per_tick();
    json!({ "beats": beats, "beats_left": (((hold - 1) as f64 / beat) as u64 + 1).min(u64::from(beats)), "seconds_left": hold as f64 / f64::from(pl.session.rate) })
}

fn transport_stop(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    let Some(pl) = e.player.take() else {
        // A take outlives a device that failed under it: Stop still keeps what was played.
        let at = e.take.as_ref().map_or(0, |t| t.last());
        return Ok(match crate::record::finish(e, at, 0) {
            Some((text, data)) => Reply::new(text, json!({ "playing": false, "recorded": data })).logged(),
            None => Reply::new("Not playing", json!({ "playing": false })),
        });
    };
    let fpb = frames_per_beat(&e.project);
    let (frame, summary) = (pl.session.position(), pl.summary());
    let mut data = json!({ "playing": false, "frame": frame, "beat": frame as f64 / fpb, "dropouts": pl.dropouts() });
    // Whatever the device does on being let go: it has stopped, and the take is kept.
    let (kept, parked) = set_down(e, pl, "transport.stop");
    say(parked);
    let mut text = format!("Stopped at beat {:.2}: {summary}", frame as f64 / fpb);
    if let Some((said, recorded)) = kept {
        text = format!("{said}\n{text}");
        data["recorded"] = recorded;
    }
    Ok(Reply::new(text, data).logged())
}

/// Every key up on every instrument, whoever plays it now, whether anybody knows that it is down or not.
fn transport_panic(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    use crucible_plugin_host::Midi;
    let tracks: Vec<u32> = e.project.tracks.iter().map(|t| t.id).filter(|t| e.rack.loaded(*t).is_some()).collect();
    for &track in &tracks {
        let keys = keys_to(e, track);
        // "All sound off" and "all notes off" for whoever knows them; a release for every other one.
        let all = (0..16u8).flat_map(|c| [rack::PEDAL, 120, rack::ALL_OFF].map(|k| rack::control(c, k))).chain((0..128).map(|k| Midi::note_off(0, 0, k)));
        let t0 = Instant::now();
        for midi in all {
            // The device takes them as they come. With none open nothing sounds, and whoever plays the
            // instrument next lets go of everything first (`InstSource::fresh`).
            while !keys.push(rack::Key { track, source: 0, midi }) && t0.elapsed() < Duration::from_millis(100) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    Ok(Reply::new(format!("Every key is up on {}", crate::clips::plural(tracks.len(), "instrument")), json!({ "instruments": tracks.len() })).logged())
}

fn transport_seek(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let beat = a.need_number("beat")?.max(0.0);
    refuse_move_while_recording(e)?;
    match &e.player {
        Some(pl) => pl.session.seek((beat * frames_per_beat(&e.project)).round() as u64),
        None => return Ok(Reply::text("Not playing; transport.play --from <beat> starts there")),
    }
    Ok(Reply::text(format!("Playing from beat {beat:.2}")))
}

/// The end of the song: stop there (D-043). Before 2026-11-26 playback ran on in silence
/// until Stop. A project with nothing in it has no end and plays until stopped.
/// A take runs past the end: a recording into empty space has no end to stop at. So does a loop that ends
/// there or later: it plays its silence and turns back.
fn stop_at_the_end(e: &mut Engine) {
    if e.take.is_none()
        && e.player.as_ref().is_some_and(|pl| pl.session.end > 0 && pl.session.position() >= pl.session.end && pl.session.turns_back().is_none())
        && let Some(pl) = e.player.take()
    {
        let (end_beat, summary) = (pl.session.end as f64 / frames_per_beat(&e.project), pl.summary());
        let rig = pl.finish("the end of the song");
        park_or_say(e, rig, "the end of the song");
        e.again.ended = Some(Reply::new(format!("Stopped at the end of the song, beat {end_beat:.2}: {summary}"), json!({ "playing": false, "ended": true, "beat": end_beat, "stopped_because": null })).logged());
    }
}

/// The loop the song will turn back in, in beats.
fn turns(pl: &Player, fpb: f64) -> serde_json::Value {
    json!(pl.session.turns_back().map(|(a, b)| json!({ "start": a as f64 / fpb, "end": b as f64 / fpb })))
}

/// The beat the song is at, while it plays, and the loop it will turn back in.
pub(crate) fn whereabouts(e: &Engine) -> Option<(f64, serde_json::Value)> {
    let fpb = frames_per_beat(&e.project);
    e.player.as_ref().map(|pl| (pl.session.position() as f64 / fpb, turns(pl, fpb)))
}

fn transport_status(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    let fpb = frames_per_beat(&e.project);
    heal(e);
    stop_at_the_end(e);
    if let Some(ended) = e.again.ended.take() {
        return Ok(ended);
    }
    let Some(pl) = &e.player else {
        // Said once: why playback ended by itself, if it did.
        let why = e.stop_note.take();
        let r = Reply::new(why.as_ref().map_or("Stopped".to_string(), |w| format!("Stopped: {w}")), json!({ "playing": false, "stopped_because": why }));
        return Ok(if why.is_some() { r.logged() } else { r });
    };
    // Keys noted by the audio thread since the last visit join the take.
    let now = pl.session.position();
    note_take(e);
    let recording = e.take.as_ref().map(|t| json!({ "from_beat": t.from as f64 / fpb, "notes": t.presses(), "tracks": crate::record::so_far(e, now) }));
    let Some(pl) = &e.player else { return Ok(Reply::text("Stopped")) };
    let sh = &pl.session.sh;
    let frame = pl.session.position();
    let (beat, seconds) = (frame as f64 / fpb, frame as f64 / f64::from(pl.session.rate));
    let peak = pl.take_peak();
    pl.watch(Some(peak), false);
    // Those of the song's first blocks, mixed near the end of a count, wait until these are heard.
    let mut levels = if sh.hold.load(Relaxed) > 0 { Vec::new() } else { std::mem::take(&mut *sh.tracks.lock().unwrap_or_else(|p| p.into_inner())) };
    // The callback's come from the audio thread itself. A track can be in both: its clips are the
    // feeder's (2026-12-23: its meter showed the callback's half alone).
    for m in &pl.rig.meters {
        let [l, r] = [&m.peak[0], &m.peak[1]].map(|p| f32::from_bits(p.swap(0, Relaxed)));
        match levels.iter_mut().find(|x| x.0 == m.track) {
            Some(x) => (x.1, x.2) = (x.1.max(l), x.2.max(r)),
            None => levels.push((m.track, l, r)),
        }
    }
    let tracks: Vec<_> = levels.into_iter().map(|(id, l, r)| json!({ "id": id, "peak": [db(l), db(r)] })).collect();
    let problems: Vec<String> = pl.rig.out.failure().iter().chain(sh.problems.lock().unwrap_or_else(|p| p.into_inner()).iter()).map(|p| p.to_string()).collect();
    let (load, worst) = pl.load();
    let mut text = format!("Playing at beat {beat:.2} ({seconds:.1} s) through {}: {}", pl.device_text(), pl.summary());
    for p in &problems {
        text.push_str(&format!("\n{p}"));
    }
    Ok(Reply::new(
        text,
        json!({
            "playing": true, "frame": frame, "beat": beat, "seconds": seconds, "end_beat": pl.session.end as f64 / fpb,
            "driver": pl.rig.out.driver().name(), "device": pl.rig.out.info(), "notes": pl.rig.out.notes,
            "ahead_ms": sh.ahead.load(Relaxed) as f64 / 2.0 * 1000.0 / f64::from(pl.session.rate),
            "dropouts": pl.dropouts(), "late_wakeups": pl.rig.out.stats().late_wakeups, "load_percent": load, "worst_step_percent": worst,
            "edits_taken_over": sh.swaps.load(Relaxed),
            "peak": [db(peak[0]), db(peak[1])], "tracks": tracks,
            "recording": recording, "problems": problems,
            // Only if the song will turn back; the places as they are played.
            "loop": turns(pl, fpb),
            "count_in": counting(&e.project, pl),
        }),
    ))
}

fn audio_output(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    #[cfg(not(test))]
    let try_asio_again = io::try_asio_again;
    #[cfg(test)]
    let try_asio_again = io::stand_in::try_asio_again;
    // The same choice once more is another one all the same, if a driver was left out of it (E2023).
    let anew = (a.text("driver").is_some() || a.text("device").is_some()) && try_asio_again();
    if anew {
        e.try_again();
        if let Some(r) = open_rig(e) {
            r.outdated = true;
        }
    }
    let new = e.output().with(a);
    let changed = new != *e.output();
    if changed {
        new.save()?;
        if new.device != e.output().device {
            e.inputs_on = None; // this one was chosen, so its inputs are the ones to hear
        }
        e.output = Some(new.clone());
    }
    let mut text = format!("Audio output{}: {}", if changed { " set" } else { "" }, new.text());
    let asio = io::asio_drivers();
    text.push_str(&if asio.is_empty() { "\nASIO drivers installed: none".to_string() } else { format!("\nASIO drivers installed: {}", asio.join("; ")) });
    if (changed || anew) && e.player.is_some() {
        text.push_str("\nPlayback keeps its current device until it is stopped and started again.");
    } else if changed || anew {
        live_update(e); // the instruments move to the new output now
    }
    Ok(Reply::new(text, json!({ "choice": new.json(), "asio_drivers": asio })))
}

impl Engine {
    pub(crate) fn output(&mut self) -> &OutputChoice {
        self.output.get_or_insert_with(OutputChoice::load)
    }

    /// The time, as far as devices and keyboards are concerned: tests put it forward.
    pub(crate) fn now(&self) -> Instant {
        #[cfg(test)]
        return Instant::now() + self.again.ahead;
        #[cfg(not(test))]
        Instant::now()
    }

    /// The person has chosen something anew: a device or inputs that were refused are tried at once.
    pub(crate) fn try_again(&mut self) {
        let now = self.now();
        if let Some(r) = open_rig(self) {
            r.hear.soon(now);
        }
        self.again.retry.soon(now);
    }

    /// For a front end with a window, to say whether one of the program's windows is in front, a
    /// plugin's among them. While none is and the song is stopped, a device that other programs cannot
    /// share is let go after three seconds; it is opened again when one is, or when a key is played.
    pub fn in_front(&mut self, front: bool) {
        let now = self.now();
        if front {
            self.again.away = None;
            wake(self, now);
        } else if self.again.away.is_none() {
            (self.again.away, self.again.pressed) = (Some(now + AWAY), played_on(self));
        }
    }

    /// For a front end to call a few times a second, whatever its window shows or asks for: looks after
    /// the audio device and the keyboards, has a take written down, and stops the song at its end. (Until
    /// 2026-12-28 only the window's own questions did, and a minimised window asks none.)
    pub fn tend(&mut self) {
        let now = self.now();
        // Nobody has come by for a while: the computer slept, or something long ran.
        let slept = self.again.tended.replace(now).is_some_and(|t| now.saturating_duration_since(t) > Duration::from_secs(10));
        note_take(self);
        rack::look_for_keyboards(self, slept);
        heal(self);
        stop_at_the_end(self);
    }
}

/// Tests elsewhere: the device that is open now, playing or not, to be pulled out.
#[cfg(test)]
pub(crate) fn stand_in(e: &Engine) -> Option<&io::Output> {
    e.player.as_ref().map(|p| &p.rig).or(e.standby.as_ref()).map(|r| &r.out)
}

#[cfg(test)]
mod loops;
#[cfg(test)]
mod manners;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crucible_project::Content;
    use std::path::Path;

    pub(super) fn run(e: &mut Engine, line: &str) -> Reply {
        let mut last = None;
        for tokens in crate::command::split_statements(line).unwrap() {
            last = Some(e.execute(&tokens).unwrap_or_else(|err| panic!("{line}: {err}")));
        }
        last.unwrap()
    }

    /// A saved project in a temp folder: two tracks of noise, a reverb and an echo.
    pub(super) fn song(name: &str) -> (Engine, PathBuf) {
        let dir = crucible_diagnostics::test_folder(&format!("play-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        for (file, frames) in [("a.wav", 30_000usize), ("b.wav", 20_000)] {
            let spec = hound::WavSpec { channels: 2, sample_rate: 48_000, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(dir.join(file), spec).unwrap();
            for _ in 0..frames * 2 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                w.write_sample(((seed >> 40) as i32 - (1 << 23)) / 4).unwrap();
            }
            w.finalize().unwrap();
        }
        let mut e = Engine::new();
        let q = |p: PathBuf| format!("\"{}\"", p.display().to_string().replace('\\', "/"));
        run(&mut e, &format!("project.new Play --discard; project.save {}", q(dir.join("proj"))));
        run(&mut e, &format!("audio.import {}; audio.import {}", q(dir.join("a.wav")), q(dir.join("b.wav"))));
        run(&mut e, &format!("track.add One; track.add Two; clip.place One 0 {}; clip.place Two 0.5 {}", q(dir.join("a.wav")), q(dir.join("b.wav"))));
        run(&mut e, "fx.add One reverb; fx.set One 1 mix 30; fx.add Two echo; fx.set Two 1 time 60; fx.set Two 1 sync 0; track.pan Two 30");
        (e, dir)
    }

    pub(super) fn export(e: &mut Engine, dir: &Path, name: &str) -> Vec<f32> {
        let f = dir.join(name);
        run(e, &format!("project.export \"{}\" --bits 32f", f.display().to_string().replace('\\', "/")));
        hound::WavReader::open(f).unwrap().samples::<f32>().map(Result::unwrap).collect()
    }

    /// Stand in for the audio device: pull `frames` stereo frames through the callback in
    /// uneven pieces, waiting for the feeder like a (very patient) driver would: until it has made
    /// every jump it was asked for, and has the sound from there, with a request to spare (`tape`). In a count
    /// there is no sound to wait for until the song is near.
    pub(crate) fn pull(s: &Session, cb: &mut io::OutputCallback, frames: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames * 2);
        let mut k = 0usize;
        let ready = || {
            let jumped = s.sh.jumps.load(Acquire) >= s.jump.get().0;
            let tail = s.sh.ring.tail.load(Relaxed).max(s.sh.skip_to.load(Relaxed));
            match jumped {
                true if s.sh.too_early() => usize::MAX,
                true => s.sh.ring.head.load(Acquire).saturating_sub(tail),
                false => 0,
            }
        };
        while out.len() < frames * 2 {
            let n = ([333usize, 64, 480, 1][k % 4] * 2).min(frames * 2 - out.len());
            k += 1;
            let t0 = Instant::now();
            while ready() < n + s.sh.asked.load(Relaxed) {
                // The driver comes and the jump is followed, which makes room behind it: with the
                // queue full of what was before, the feeder has none (2026-12-23).
                if s.sh.jumps.load(Acquire) != s.sh.seen.load(Acquire) {
                    cb(&mut []);
                }
                assert!(t0.elapsed() < Duration::from_secs(10), "the feeder stopped feeding");
                std::thread::sleep(Duration::from_millis(1));
            }
            let mut buf = vec![9.0f32; n];
            cb(&mut buf);
            out.extend(buf);
        }
        out
    }

    #[test]
    fn playback_is_the_export_bit_for_bit() {
        let (mut e, dir) = song("same");
        let want = export(&mut e, &dir, "want.wav");
        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut cb = s.callback();
        let got = pull(&s, &mut cb, want.len() / 2);
        if let Some(i) = (0..want.len()).find(|&i| got[i] != want[i]) {
            let n = (0..want.len()).filter(|&i| got[i] != want[i]).count();
            let worst = (0..want.len()).map(|i| (got[i] - want[i]).abs()).fold(0.0f32, f32::max);
            panic!("playback differs from the export: first at sample {i} of {} ({} vs {}), {n} differ, largest difference {worst:e}", want.len(), got[i], want[i]);
        }
        assert_eq!(s.sh.underruns.load(Relaxed), 0);
        assert_eq!(s.position(), (want.len() / 2) as u64);
        // The callback itself never allocates.
        let mut buf = vec![0.0f32; 512];
        assert_eq!(crate::alloc_count::during(|| cb(&mut buf)), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A gain change during playback: before it the old export; then the gain glides for 5 ms
    /// instead of stepping (review D10); after that the new export, exactly. That only holds if
    /// the reverb and echo carried on untouched through the change.
    #[test]
    fn an_edit_during_playback_keeps_the_effects_running() {
        let (mut e, dir) = song("edit");
        let before = export(&mut e, &dir, "before.wav");
        let mut s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut cb = s.callback();
        let mut got = pull(&s, &mut cb, 6_000);
        run(&mut e, "track.gain One -6; track.pan Two -40");
        s.update(e.project(), &e.sources, None).unwrap();
        let after = export(&mut e, &dir, "after.wav");
        let t0 = Instant::now();
        while s.sh.swaps.load(Relaxed) == 0 {
            assert!(t0.elapsed() < Duration::from_secs(10));
            got.extend(pull(&s, &mut cb, 64));
        }
        let at = s.sh.swapped_at.load(Relaxed) as usize * 2;
        got.extend(pull(&s, &mut cb, after.len() / 2 - got.len() / 2));
        assert!(at > 0 && at < after.len());
        let glide = 2 * audio::ramp_frames(e.project().sample_rate) as usize;
        assert!(got[..at] == before[..at], "sound before the edit changed");
        assert!(got[at + glide..] == after[at + glide..], "sound after the edit is not the edited project's");
        // In between: no step. The first frame is still nearly the old sound, and no frame is
        // further from both exports than they are from each other.
        let step = |k: usize| (before[k] - after[k]).abs();
        let loud = (at..at + glide).max_by(|a, b| step(*a).total_cmp(&step(*b))).unwrap();
        assert!(step(loud) > 1e-3, "the edit must be audible for this test to mean anything");
        assert!((got[at] - before[at]).abs() <= step(at) * 0.02 + 1e-7, "the gain stepped: {} to {}, wanted {}", before[at], got[at], after[at]);
        for k in at..at + glide {
            assert!((got[k] - before[k]).abs() <= step(k) + 1e-6 && (got[k] - after[k]).abs() <= step(k) + 1e-6, "frame {} left the path between old and new", (k - at) / 2);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Review D10: a fader dragged while the song plays is heard as it moves. No mixer is built
    /// for it and no file reopened; the gain glides for 5 ms and from then on the sound is the
    /// edited project's export, exactly. The whole drag is one undo step.
    #[test]
    fn a_dragged_fader_is_heard_at_once_without_a_new_mixer() {
        let (mut e, dir) = song("drag");
        let before = export(&mut e, &dir, "before.wav");
        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut cb = s.callback();
        let mut got = pull(&s, &mut cb, 6_000);
        let undo_before = e.undo.len();
        for db in [-1.0, -2.5, -4.0, -6.0] {
            run(&mut e, &format!("track.gain One {db} --drag"));
            // What `set_levels` does while a real player runs: tell the running mixer.
            let any_solo = e.project().tracks.iter().any(|t| t.solo);
            for t in &e.project().tracks {
                for l in s.levels.iter().filter(|l| l.track == t.id) {
                    l.set(audio::strip_out(e.project(), t, any_solo));
                }
            }
            got.extend(pull(&s, &mut cb, 700));
        }
        run(&mut e, "track.gain One -6");
        assert_eq!(e.undo.len(), undo_before + 1, "the whole drag is one undo step");
        let after = export(&mut e, &dir, "after.wav");
        got.extend(pull(&s, &mut cb, after.len() / 2 - got.len() / 2));
        assert_eq!(s.sh.swaps.load(Relaxed), 0, "no new mixer was built for the drag");
        assert!(got[..12_000] == before[..12_000], "sound before the drag changed");
        // The last value was set by frame 6000 + 3 * 700; the feeder is at most its queue ahead
        // of that. Give the queue and the glide room, then the rest is the edited project exactly.
        let settled = 2 * (6_000 + 4 * 700 + s.sh.ring.buf.len() / 2);
        assert!(settled < after.len() / 2, "the song is long enough for this test");
        assert!(got[settled..] == after[settled..], "after the drag the sound is not the edited project's");
        // In between, a fader going down never made a sample louder than it was.
        let louder = (12_000..settled).find(|k| got[*k].abs() > before[*k].abs().max(after[*k].abs()) + 1e-4);
        assert_eq!(louder, None, "a sample left the range between the old sound and the new");
        run(&mut e, "undo");
        assert_eq!(e.project().tracks[0].gain_db, 0.0, "one undo puts the fader back where the drag began");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A setting of the effect itself changes: the tail must carry on, not restart from silence.
    #[test]
    fn an_effect_change_during_playback_keeps_its_tail() {
        let (mut e, dir) = song("tail");
        run(&mut e, "fx.set One 1 decay 3");
        let mut s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut cb = s.callback();
        pull(&s, &mut cb, 31_000); // clip One (30,000 frames) has ended: only its reverb tail sounds on the left
        run(&mut e, "fx.set One 1 mix 60; track.mute Two");
        s.update(e.project(), &e.sources, None).unwrap();
        let t0 = Instant::now();
        while s.sh.swaps.load(Relaxed) == 0 {
            assert!(t0.elapsed() < Duration::from_secs(10));
            pull(&s, &mut cb, 64);
        }
        let tail = pull(&s, &mut cb, 4_800);
        let rms = (tail.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / tail.len() as f64).sqrt();
        assert!(rms > 1e-4, "the reverb tail was cut by the change (rms {rms})");
        // An IR Reverb added while playing has no file yet: playback carries on.
        run(&mut e, "fx.add One irreverb");
        s.update(e.project(), &e.sources, None).expect("a fileless IR Reverb must not stop playback");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_seek_jumps_without_counting_a_dropout() {
        let (e, dir) = song("seek");
        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut cb = s.callback();
        pull(&s, &mut cb, 2_000);
        s.seek(12_000);
        assert_eq!(s.position(), 12_000, "where it goes, before the device has followed");
        let got = pull(&s, &mut cb, 1_000);
        assert_eq!(s.position(), 13_000);
        assert!(got.iter().any(|x| *x != 0.0));
        // As a drag along the ruler sends them, one after the other: the last one counts.
        for f in [5_000, 6_000, 7_000, 20_000] {
            s.seek(f);
        }
        assert_eq!(s.position(), 20_000);
        pull(&s, &mut cb, 500);
        assert_eq!(s.position(), 20_500);
        assert_eq!(s.sh.underruns.load(Relaxed), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Stop the feeder where it is and empty its queue: the test queues the song itself from here on.
    pub(super) fn by_hand(s: &mut Session) {
        let _ = s.tx.send(Msg::Quit);
        s.wake();
        s.feeder.take().unwrap().join().unwrap();
        s.sh.ring.tail.store(s.sh.ring.head.load(Relaxed), Relaxed);
    }

    /// A jump made while the queue is empty (right after another one, before anything of it was
    /// mixed) is followed too. Until 2026-12-22 the position then stayed at the first one's place
    /// until the next jump or Stop, off by as much as the drag had moved.
    #[test]
    fn a_jump_with_nothing_queued_is_followed() {
        let (e, dir) = song("close-jumps");
        let mut s = Session::start(e.project(), 0, &e.sources).unwrap();
        by_hand(&mut s);
        let sh = &s.sh;
        let (mut buf, mut burst, mut tail, mut turned, mut runs) = ([0.0f32; 64], Burst::default(), Tail::new(48_000.0), 0, Runs::new());
        for to in [1_000, 2_000, 500] {
            sh.jump(to, sh.seek_fpt.load(Relaxed));
            tape(sh, &mut buf, Instant::now(), &mut burst, &mut tail, &mut turned, &mut runs);
            let [run] = runs.all() else { panic!("one stretch") };
            assert_eq!((run.what, run.at, run.frames), (What::Dry, to as i64, 32));
        }
        assert_eq!(sh.underruns.load(Relaxed), 0, "an empty queue after a jump is no dropout");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Another tempo while the song plays: it goes on from the same beat, with the sound that is
    /// there now. It used to go on from the same second, which is another bar.
    #[test]
    fn a_new_tempo_while_playing_stays_on_the_beat() {
        let (mut e, dir) = song("tempo");
        run(&mut e, "fx.remove One 1; fx.remove Two 1");
        let mut s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut cb = s.callback();
        pull(&s, &mut cb, 9_600); // beat 0.4 at 120 BPM
        run(&mut e, "project.tempo 60");
        s.update(e.project(), &e.sources, None).unwrap();
        assert_eq!(s.position(), 19_200, "beat 0.4 of a song half as fast");
        let got = pull(&s, &mut cb, 12_000);
        assert_eq!(s.position(), 31_200);
        let want = export(&mut e, &dir, "slow.wav");
        assert!(got[..] == want[2 * 19_200..2 * 31_200], "what is heard is the song from that beat on");
        run(&mut e, "undo");
        s.update(e.project(), &e.sources, None).unwrap();
        assert_eq!(s.position(), 15_600, "and back with undo");
        run(&mut e, "track.gain One -3");
        s.update(e.project(), &e.sources, None).unwrap();
        assert_eq!(s.jump.get().0, 2, "any other edit does not jump");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A clip's file goes away while the song plays (a stick pulled out, a share that is gone): that
    /// clip is silent, the rest plays on, and the window learns which file it was. Until 2026-12-22
    /// all of it fell silent.
    #[test]
    fn one_bad_file_silences_only_its_clip() {
        let (mut e, dir) = song("bad-file");
        let (two, gone) = e.project().clips.iter().find_map(|c| match &c.content {
            Content::Audio { source, .. } if source.ends_with("b.wav") => Some((c.id, source.clone())),
            _ => None,
        }).unwrap();
        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        std::fs::remove_file(dir.join("b.wav")).unwrap(); // its clip begins at frame 12,000
        let mut cb = s.callback();
        let got = pull(&s, &mut cb, 40_000);
        let said = s.sh.problems.lock().unwrap().clone();
        assert!(said.len() == 1 && said[0].code == Code::AudioMissing, "it is said, once: {said:?}");
        assert!(!e.sources.there(&gone), "and the window will show the clip as missing");
        assert_eq!(s.sh.underruns.load(Relaxed), 0);
        run(&mut e, &format!("clip.remove {two}"));
        let want = export(&mut e, &dir, "rest.wav");
        assert!(got[..] == want[..2 * 40_000], "the rest of the song, sample for sample");
        let _ = std::fs::remove_dir_all(dir);
    }

    // ---- instruments (D-044), on the test instrument: one sine per key, velocity/127 * 0.25 loud

    /// Stands in for the open device: a stage, its callback, and what its mixer holds.
    pub(super) struct Desk {
        pub(super) stage: Arc<Stage>,
        pub(super) cb: io::OutputCallback,
        pub(super) held: Held,
    }

    impl Desk {
        pub(super) fn new(e: &Engine) -> Desk {
            let stage = Stage::new(e.rack.keys.clone(), e.metro.clone(), None);
            let mut d = Desk { cb: stage.callback(48_000.0), stage, held: Held::new() };
            d.restage(e);
            d
        }
        /// A desk whose device has inputs (D-057): the test writes into `cap` as the input stream would.
        pub(super) fn with_input(e: &Engine, cap: Arc<io::Capture>) -> Desk {
            let stage = Stage::new(e.rack.keys.clone(), e.metro.clone(), Some(cap));
            let mut d = Desk { cb: stage.callback(48_000.0), stage, held: Held::new() };
            d.restage(e);
            d
        }
        /// What `live_update` does after a command, when a device is open.
        pub(super) fn restage(&mut self, e: &Engine) {
            self.held = self.stage.restage(&self.held, e.project(), &e.sources, &e.rack, None, None).unwrap().held;
        }
        /// `frames` of stereo sound with the song stopped, in pieces of uneven size.
        pub(super) fn hear(&mut self, frames: usize) -> Vec<f32> {
            let mut out = Vec::new();
            for (k, n) in [300usize, 1500, 64].iter().cycle().enumerate() {
                let n = (*n).min(frames - out.len() / 2);
                if n == 0 || k > 10_000 {
                    break;
                }
                let mut buf = vec![9.0f32; n * 2];
                (self.cb)(&mut buf);
                out.extend(buf);
            }
            out
        }
    }

    pub(super) fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    /// A full-velocity key on the test instrument, as an RMS level.
    const KEY: f64 = 0.25 * std::f64::consts::FRAC_1_SQRT_2;

    /// An engine with the test instrument on a track named Keys (track id 1).
    pub(super) fn band() -> Engine {
        let synth = rack::test_synth();
        let mut e = Engine::new();
        run(&mut e, &format!("project.new Band --discard; track.add Keys --kind instrument; instrument.set Keys \"{synth}\""));
        e
    }

    #[test]
    fn a_key_sounds_at_once_and_follows_the_fader() {
        let mut e = band();
        assert_eq!(e.project().tracks[0].instrument.as_ref().unwrap().name, crucible_test_synth::NAME);
        let mut d = Desk::new(&e);
        assert_eq!(rms(&d.hear(2_000)), 0.0, "silence before any key");

        run(&mut e, "instrument.note Keys 69 --velocity 127");
        let on = d.hear(4_800);
        assert!(on[0] == 0.0 && on[2] != 0.0, "the key must sound in the very block that takes it");
        assert!((rms(&on) - KEY).abs() < 0.005, "level {} vs {KEY}", rms(&on));
        assert!(on.as_chunks::<2>().0.iter().all(|f| f[0] == f[1]), "centre pan: both sides alike");

        // The fader moves while the key is held: the note carries on, 6 dB down, not struck again.
        run(&mut e, "track.gain Keys -6.0206; track.pan Keys 100");
        d.restage(&e);
        let glide = audio::ramp_frames(e.project().sample_rate) as usize;
        let gliding = d.hear(glide);
        assert!(gliding[0] != 0.0 && gliding[2 * glide - 2].abs() < 1e-3, "the pan glides to the right over 5 ms, no step: left starts at {} and ends at {}", gliding[0], gliding[2 * glide - 2]);
        let down = d.hear(4_800);
        let (left, right): (Vec<f32>, Vec<f32>) = down.as_chunks::<2>().0.iter().map(|f| (f[0], f[1])).unzip();
        assert_eq!(rms(&left), 0.0, "panned hard right");
        assert!((rms(&right) - KEY / 2.0).abs() < 0.005, "level after the fader moved: {}", rms(&right));

        // Muted: silence, but the plugin still hears the key come up, so nothing is stuck later.
        run(&mut e, "track.mute Keys on");
        d.restage(&e);
        d.hear(glide); // the mute fades in 5 ms instead of cutting
        run(&mut e, "instrument.note Keys 69 --off");
        assert_eq!(rms(&d.hear(2_000)), 0.0);
        run(&mut e, "track.mute Keys off; track.pan Keys 0");
        d.restage(&e);
        assert_eq!(rms(&d.hear(2_000)), 0.0, "a key released while the track was muted sounded again");

        // The device's callback never allocates, with an instrument sounding.
        run(&mut e, "instrument.note Keys 60");
        d.hear(1_000);
        let mut buf = vec![0.0f32; 960];
        assert_eq!(crate::alloc_count::during(|| (d.cb)(&mut buf)), 0, "the callback allocated");
        assert!(rms(&buf) > 0.01);
        e.close();
    }

    /// A note dragged up and back in the piano roll: the first press' release came in the middle of the second.
    #[test]
    fn a_key_pressed_again_sounds_for_as_long_as_the_second_press_says() {
        let mut e = band();
        let mut d = Desk::new(&e);
        run(&mut e, "instrument.note Keys 60 --seconds 0.15");
        assert!(rms(&d.hear(2_000)) > 0.01);
        run(&mut e, "instrument.note Keys 60 --seconds 20");
        std::thread::sleep(Duration::from_millis(400));
        assert!(rms(&d.hear(4_800)) > 0.01, "the first press took the second one's sound away");
        run(&mut e, "instrument.note Keys 60 --off");
        d.hear(2_000);
        assert_eq!(rms(&d.hear(2_000)), 0.0, "one release is enough for both");
        run(&mut e, "instrument.note Keys 62 --seconds 0.05");
        let t0 = Instant::now();
        while rms(&d.hear(2_000)) > 0.0 {
            assert!(t0.elapsed().as_secs() < 10, "it never ended by itself");
            std::thread::sleep(Duration::from_millis(20));
        }
        e.close();
    }

    #[test]
    fn the_keyboards_play_one_track_and_obey_its_channel() {
        let synth = rack::test_synth();
        let mut e = band();
        run(&mut e, &format!("track.add Pad --kind instrument; instrument.set Pad \"{synth}\"; track.pan Keys -100; track.pan Pad 100"));
        let mut d = Desk::new(&e);
        // The newest instrument is the one the keyboards play: Pad, on the right.
        let key = |e: &Engine, status: u8, pitch: u8, vel: u8| assert!(e.rack.keys.push(rack::Key { track: 0, source: 0, midi: crucible_plugin_host::Midi { offset: 0, status, a: pitch, b: vel } }));
        let sides = |x: &[f32]| -> (f64, f64) {
            let (l, r): (Vec<f32>, Vec<f32>) = x.as_chunks::<2>().0.iter().map(|f| (f[0], f[1])).unzip();
            (rms(&l), rms(&r))
        };
        key(&e, 0x90, 60, 127);
        let (l, r) = sides(&d.hear(4_800));
        assert!(l == 0.0 && (r - KEY).abs() < 0.005, "only Pad should sound: left {l}, right {r}");

        // The keyboards move to Keys while the key is still down: Pad lets go of it.
        run(&mut e, "track.live Keys --only");
        d.restage(&e);
        let (l, r) = sides(&d.hear(4_800));
        assert_eq!((l, r), (0.0, 0.0), "a held key rang on after the keyboards left the track");
        key(&e, 0x90, 60, 127);
        let (l, r) = sides(&d.hear(4_800));
        assert!((l - KEY).abs() < 0.005 && r == 0.0, "only Keys should sound: left {l}, right {r}");
        key(&e, 0x80, 60, 0);

        // Both tracks, Pad on channel 2 only: a key on channel 1 reaches Keys alone.
        run(&mut e, "track.live Pad; track.input Pad all --channel 2");
        d.restage(&e);
        d.hear(1_000);
        key(&e, 0x90, 64, 127);
        let (l, r) = sides(&d.hear(4_800));
        assert!(l > 0.1 && r == 0.0, "channel 1 reached the track that listens to channel 2: left {l}, right {r}");
        key(&e, 0x91, 67, 127);
        let (_, r) = sides(&d.hear(4_800));
        assert!(r > 0.1, "channel 2 did not reach its track");
        // A keyboard named in the project that is not connected: the track hears none.
        run(&mut e, "track.input Pad \"no such keyboard\" --channel 0");
        d.restage(&e);
        d.hear(1_000);
        key(&e, 0x90, 72, 127);
        let (l, r) = sides(&d.hear(4_800));
        assert!(l > 0.1 && r == 0.0, "left {l}, right {r}");
        e.close();
    }

    /// What `live_update` does while the song plays: the callback's instruments, as the split says.
    pub(super) fn restage_split(d: &mut Desk, e: &Engine, split: Option<&Split>, crew: Option<&Arc<Crew>>) {
        d.held = d.stage.restage(&d.held, e.project(), &e.sources, &e.rack, split, crew).unwrap().held;
    }

    /// D-056: an instrument the keyboards do not play is mixed ahead by the feeder, and the song
    /// sounds exactly as exported. Given to the keyboards mid-song, in the middle of a held note,
    /// the instrument moves to the device's callback at the frame where the feeder let go: no
    /// gap, no note struck twice. The whole of it is still the export, sample for sample.
    #[test]
    fn an_instrument_moves_to_the_keyboards_mid_song_without_a_seam() {
        let mut e = band();
        let dir = crucible_diagnostics::test_folder("play-handover");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run(&mut e, "clip.add Keys 0 4; note.add 1 60 0.25 3; note.add 1 64 0.5 0.5 --velocity 70; note.add 1 67 2.5 1 --velocity 90; track.gain Keys -3");
        let want = export(&mut e, &dir, "want.wav");

        let mut s = Session::start_with(e.project(), 0, &e.sources, Some((&e.rack, Split::default()))).unwrap();
        let mut d = Desk::new(&e);
        restage_split(&mut d, &e, s.split.as_ref(), None);
        (d.cb)(&mut [0.0f32; 2]); // the callback takes its (empty) instruments' mixer
        drop(d.stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
        let busy = |e: &Engine| crate::rack::test_instance(e, 1).counters().busy.load(Relaxed);
        let mut got = pull(&s, &mut d.cb, 30_000);
        assert_eq!(busy(&e), 0, "only the feeder played the plugin");
        assert!(rms(&got[2 * 13_000..2 * 30_000]) > 0.05, "the first note sounds, mixed ahead");

        // The keyboards take the track: what `live_update` does.
        let at = Arc::new(HandOver::new());
        // Where the feeder had got to: the listener plus what waits in the queue.
        let ahead_of_us = s.sh.played.load(Relaxed) + s.sh.ring.fill() as u64 / 2;
        let split = s.split.as_mut().unwrap();
        split.live.push(1);
        split.handovers.push((1, at.clone()));
        s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
        restage_split(&mut d, &e, s.split.as_ref(), None);
        got.extend(pull(&s, &mut d.cb, want.len() / 2 - got.len() / 2));
        let (_, h) = at.done().expect("it let go");
        // The feeder lets go no earlier than where it had got to: what it mixed stays mixed. How
        // much further it gets first depends on the machine (a test pulls faster than real time,
        // so the feeder is not held to the 40 ms it keeps ahead of a real device). The seam is
        // what matters, and the comparison below finds it at any frame.
        assert!(h >= ahead_of_us, "the feeder let go at {h}, it had got to {ahead_of_us}");
        if let Some(i) = (0..want.len()).find(|&i| got[i] != want[i]) {
            panic!("the hand-over at frame {h} changed the sound: first at frame {} ({} vs {})", i / 2, got[i], want[i]);
        }
        drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
        drop(s);
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A plugin kept busy, as a save does that asks for its settings, or its own window while it opens. The
    /// queue is of the usual length and the driver comes for its sound at the pace of a real one, in
    /// small pieces and in large ones. A short moment is waited for, and nothing is missing from the
    /// instrument's sound. A long one costs that instrument a gap, as it always did, and the rest of the
    /// song nothing: what the mixer spends on waiting is never what the driver needs next, and it waits
    /// once, not at every block, so the queue is full again long before the plugin is back.
    #[test]
    fn a_busy_plugin_costs_the_rest_of_the_song_nothing() {
        let mut e = band();
        run(&mut e, "clip.add Keys 0 8; note.add 1 60 0 8");
        let plugin = crate::rack::test_instance(&e, 1);
        let lost = || plugin.counters().busy.load(Relaxed);
        // Dropouts, how full the queue was at least once the plugin had been busy for 100 ms, blocks the
        // plugin missed, and whether the note sounds without a hole.
        let play = |frames: usize, held: u64| {
            let s = Session::start_with(e.project(), 0, &e.sources, Some((&e.rack, Split::default()))).unwrap();
            s.sh.ahead.store(2 * (3 * frames).max((AHEAD_SECONDS * 48_000.0) as usize), Relaxed); // as `Player::start` has it
            let (mut cb, before) = (s.callback(), lost());
            let mut request = |times: usize| -> Vec<f32> {
                (0..times).flat_map(|_| {
                    let mut buf = vec![0.0f32; 2 * frames];
                    cb(&mut buf);
                    s.wake(); // it sees the room at once, not when its nap is over
                    std::thread::sleep(Duration::from_secs_f64(frames as f64 / 48_000.0));
                    buf
                }).collect()
            };
            until("the queue is full", || s.sh.ring.fill() + BLOCK * 2 > s.sh.want());
            request(4);
            let (held_by, (tx, rx)) = (plugin.clone(), mpsc::channel());
            let busy = std::thread::spawn(move || held_by.hold_for_test(Duration::from_millis(held), tx));
            rx.recv().unwrap();
            let mut got = request(4_800 / frames + 1);
            s.sh.low.store(usize::MAX, Relaxed);
            got.extend(request(9_600 / frames));
            let full = s.sh.low.load(Relaxed) as f64 / s.sh.want() as f64;
            busy.join().unwrap();
            (s.sh.underruns.load(Relaxed), full, lost() - before, got.chunks(2 * 64).all(|c| rms(c) > 0.001))
        };
        for (frames, held) in [(128, 10), (480, 300), (640, 300), (1_024, 300), (2_048, 300)] {
            // A computer busy with something else can empty any queue; a fault does it every time.
            let mut seen = Vec::new();
            let good = (0..5).any(|_| {
                let (dropouts, full, lost, whole) = play(frames, held);
                seen.push((dropouts, full, lost, whole));
                dropouts == 0 && full > 0.75 && (held > 10 || (lost == 0 && whole))
            });
            assert!(good, "requests of {frames} frames, busy for {held} ms: {seen:?}");
        }
        e.close();
    }

    /// D-056: Stop in the middle of a note, whether the feeder or the callback (after taking the
    /// track over) was playing it: the note is let go, not left ringing once the callback has
    /// every instrument again.
    #[test]
    fn stop_lets_go_of_notes_on_either_side_of_a_hand_over() {
        for handover in [false, true] {
            let mut e = band();
            run(&mut e, "clip.add Keys 0 8; note.add 1 60 0 8");
            let mut s = Session::start_with(e.project(), 0, &e.sources, Some((&e.rack, Split::default()))).unwrap();
            let mut d = Desk::new(&e);
            restage_split(&mut d, &e, s.split.as_ref(), None);
            (d.cb)(&mut [0.0f32; 2]);
            drop(d.stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
            pull(&s, &mut d.cb, 10_000);
            if handover {
                let split = s.split.as_mut().unwrap();
                split.live.push(1);
                split.handovers.push((1, Arc::new(HandOver::new())));
                s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
                restage_split(&mut d, &e, s.split.as_ref(), None);
                pull(&s, &mut d.cb, 20_000);
            }
            assert!(rms(&pull(&s, &mut d.cb, 2_000)) > 0.05, "the long note is sounding (hand-over: {handover})");
            // Stop, as `Player::finish` and `park` do it.
            drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
            drop(s);
            restage_split(&mut d, &e, None, None);
            d.hear(480); // it fades out (`Tail`)
            assert_eq!(rms(&d.hear(4_000)), 0.0, "a note rang on after Stop (hand-over: {handover})");
            e.close();
        }
    }

    /// D-056, the setting: instruments played live mixed on several threads sound exactly as on
    /// one. Two engines, the same keys on three instruments, one callback with a crew.
    #[test]
    fn live_instruments_on_several_cores_sound_the_same() {
        let synth = rack::test_synth();
        let hear = |crew: Option<Arc<Crew>>| {
            let mut e = Engine::new();
            run(&mut e, "project.new Band --discard");
            for (k, name) in ["A", "B", "C"].iter().enumerate() {
                run(&mut e, &format!("track.add {name} --kind instrument; instrument.set {name} \"{synth}\"; track.pan {name} {}", k as i32 * 50 - 50));
            }
            let mut d = Desk::new(&e);
            restage_split(&mut d, &e, None, crew.as_ref());
            run(&mut e, "instrument.note A 60; instrument.note B 64 --velocity 90; instrument.note C 67 --velocity 50");
            let out = d.hear(6_000);
            run(&mut e, "instrument.note A 60 --off; instrument.note B 64 --off; instrument.note C 67 --off");
            d.hear(64);
            assert_eq!(rms(&d.hear(2_000)), 0.0);
            e.close();
            out
        };
        let alone = hear(None);
        assert!(rms(&alone) > 0.1, "three keys sound");
        let crew = Crew::new(3, true).map(Arc::new);
        assert!(crew.is_some());
        let spread = hear(crew);
        assert!(alone == spread, "three live instruments on four threads sound different from one");
    }

    /// D-056: the setting is part of this machine's output choice: `audio.output --spread`.
    #[test]
    fn the_live_cores_setting_is_part_of_the_output_choice() {
        let spec = SPECS.iter().find(|s| s.name == "audio.output").unwrap();
        let on = OutputChoice::default().with(&crate::command::parse(spec, &["--spread".into(), "on".into()]).unwrap());
        assert!(on.spread && on.json()["spread"] == true && on.text().contains("several cores"));
        assert!(!OutputChoice::default().spread, "off unless the person turns it on");
        let off = on.with(&crate::command::parse(spec, &["--spread".into(), "off".into()]).unwrap());
        assert!(!off.spread && off.text().contains("one core"));
    }

    /// Notes in a clip, played live through the device's callback, are the export, bit for bit:
    /// each note starts and ends on its exact sample whatever the sizes of the device's requests.
    #[test]
    fn clip_notes_play_as_the_export_writes_them() {
        let mut e = band();
        let dir = crucible_diagnostics::test_folder("play-notes");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run(&mut e, "clip.add Keys 0.25 2; note.add 1 60 0 0.5; note.add 1 64 0.25 0.5 --velocity 64; note.add 1 67 1 0.75; track.gain Keys -3");
        let want = export(&mut e, &dir, "notes.wav");
        assert!(want.len() / 2 > 48_000 + 54_000, "the export includes the time the instrument rings out: {} frames", want.len() / 2);
        let first = want.iter().position(|x| *x != 0.0).unwrap() / 2;
        assert_eq!(first, 6_001, "the first note starts a quarter beat in (frame 6000; a sine's first sample is 0)");

        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut d = Desk::new(&e);
        drop(d.stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
        let got = pull(&s, &mut d.cb, want.len() / 2);
        if let Some(i) = (0..want.len()).find(|&i| got[i] != want[i]) {
            panic!("live differs from the export: first at sample {i} of {} ({} vs {})", want.len(), got[i], want[i]);
        }

        // Stop in the middle of a note: it is let go, not left ringing.
        s.seek(24_000 + 6_000 + 2_000); // inside the third note
        let t0 = Instant::now();
        while s.sh.skip_to.load(Relaxed) == 0 {
            assert!(t0.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(crate::alloc_count::during(|| (d.cb)(&mut [0.0f32; 2])), 0, "the jump allocated");
        // A jump lands inside the note: it sounds from there on. Another note added meanwhile neither
        // cuts it off nor strikes it again: it stays one unbroken sine, each sample as the two before
        // it say. (Until 2026-12-28 both the jump and the edit silenced it.)
        let mut held = pull(&s, &mut d.cb, 2_000);
        run(&mut e, "note.add 1 72 1.9 0.05");
        restage_split(&mut d, &e, None, None);
        held.extend(pull(&s, &mut d.cb, 2_000));
        assert!(rms(&held[..200]) > 0.05 && rms(&held[held.len() - 200..]) > 0.05);
        let turn = 2.0 * (std::f64::consts::TAU * 440.0 * 2f64.powf((67.0 - 69.0) / 12.0) / 48_000.0).cos();
        let left: Vec<f64> = held.iter().step_by(2).map(|x| f64::from(*x)).collect();
        if let Some(k) = left.windows(3).position(|w| (w[0] + w[2] - turn * w[1]).abs() > 1e-5) {
            panic!("the held note broke at frame {k} of {}", left.len());
        }
        s.seek(6_000);
        let t0 = Instant::now();
        while s.sh.seek_frame.load(Relaxed) != 6_000 {
            assert!(t0.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
        (d.cb)(&mut [0.0f32; 2]);
        assert!(rms(&pull(&s, &mut d.cb, 4_000)) > 0.05, "the first note did not sound after jumping back to it");
        drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
        d.hear(64);
        assert_eq!(rms(&d.hear(2_000)), 0.0, "a clip's note rang on after Stop");
        drop(s);
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A clip muted while it plays is gone at the next change of mixers, whoever mixes it, and from there on
    /// the sound is what an export holds. Unmuted it is there again, also a note that began before.
    #[test]
    fn a_clip_muted_while_it_plays() {
        let (mut e, dir) = song("mute");
        run(&mut e, "fx.remove One 1; fx.remove Two 1");
        let whole = export(&mut e, &dir, "whole.wav");
        let mut s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut cb = s.callback();
        let mut got = pull(&s, &mut cb, 3_000);
        run(&mut e, "clip.mute 1");
        s.update(e.project(), &e.sources, None).unwrap();
        let without = export(&mut e, &dir, "without.wav");
        until("the feeder has it", || s.sh.swaps.load(Relaxed) == 1);
        let off = s.sh.swapped_at.load(Relaxed) as usize * 2;
        got.extend(pull(&s, &mut cb, off / 2 + 3_000 - got.len() / 2));
        run(&mut e, "clip.mute 1 --state off");
        s.update(e.project(), &e.sources, None).unwrap();
        until("the feeder has it", || s.sh.swaps.load(Relaxed) == 2);
        let on = s.sh.swapped_at.load(Relaxed) as usize * 2;
        got.extend(pull(&s, &mut cb, whole.len() / 2 - got.len() / 2));
        assert!(0 < off && off < on && on < whole.len(), "muted at {off}, unmuted at {on} of {}", whole.len());
        let as_should = [&whole[..off], &without[off..on], &whole[on..]].concat();
        if let Some(k) = (0..whole.len()).find(|&k| got[k] != as_should[k]) {
            panic!("sample {k} is {}, not {} (muted at {off}, unmuted at {on})", got[k], as_should[k]);
        }
        assert!(whole[off..on] != without[off..on], "the clip must be audible for this test to mean anything");
        drop(s);
        e.close();
        let _ = std::fs::remove_dir_all(dir);

        // A held note, played by the callback and by the feeder.
        for live in [true, false] {
            let mut e = band();
            run(&mut e, "clip.add Keys 0 64; note.add 1 60 0 64");
            let (mut s, mut d) = at_beat(&e, 0.0, if live { &[1] } else { &[] });
            if live {
                run(&mut e, "instrument.note Keys 72");
            }
            assert!(rms(&pull(&s, &mut d.cb, 4_000)) > 0.1);
            // Each sample of a sine is as the two before it say.
            let only = |x: &[f32], pitch: f64| {
                let turn = 2.0 * (std::f64::consts::TAU * 440.0 * 2f64.powf((pitch - 69.0) / 12.0) / 48_000.0).cos();
                let left: Vec<f64> = x.iter().step_by(2).map(|x| f64::from(*x)).collect();
                rms(x) > 0.05 && left.windows(3).all(|w| (w[0] + w[2] - turn * w[1]).abs() < 1e-5)
            };
            for (k, state) in ["on", "off"].iter().enumerate() {
                run(&mut e, &format!("clip.mute 1 --state {state}"));
                s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
                restage_split(&mut d, &e, s.split.as_ref(), None);
                assert_eq!(crate::alloc_count::during(|| (d.cb)(&mut [0.0f32; 2])), 0, "the change allocated");
                until("the feeder has it", || s.sh.swaps.load(Relaxed) == k as u64 + 1);
                pull(&s, &mut d.cb, s.sh.swapped_at.load(Relaxed).saturating_sub(s.position()) as usize);
                let got = pull(&s, &mut d.cb, 4_000);
                match (live, *state) {
                    (true, "on") => assert!(only(&got, 72.0), "the key held on the keyboard goes on, alone"),
                    (true, _) => {
                        run(&mut e, "instrument.note Keys 72 --off");
                        pull(&s, &mut d.cb, 64);
                        assert!(only(&pull(&s, &mut d.cb, 2_000), 60.0), "the note is there again");
                    }
                    (false, "on") => assert_eq!(rms(&got), 0.0, "the note rang on"),
                    (false, _) => assert!(only(&got, 60.0), "the note is there again"),
                }
            }
            drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
            drop(s);
            e.close();
        }
    }

    /// The song on the keyboards' track, as `Player::start` begins it at beat `from`; and where the
    /// callback has the instruments of `live`.
    fn at_beat(e: &Engine, from: f64, live: &[u32]) -> (Session, Desk) {
        begun(e, ((from * frames_per_beat(e.project())) as u64).into(), live)
    }

    /// The same with a loop, or with a bar that is counted in.
    pub(super) fn begun(e: &Engine, start: Start, live: &[u32]) -> (Session, Desk) {
        let split = Split { live: live.to_vec(), handovers: Vec::new() };
        let s = Session::start_with(e.project(), start, &e.sources, Some((&e.rack, split))).unwrap();
        let mut d = Desk::new(e);
        restage_split(&mut d, e, s.split.as_ref(), None);
        (d.cb)(&mut [0.0f32; 2]);
        drop(d.stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
        (s, d)
    }

    /// Another tempo puts every note at another frame. The jump to the same beat and the notes for the
    /// new tempo reach the callback one after the other, in either order, and until both are there no
    /// key is struck: the old notes hold other keys at the new frame. (Found by review, 2026-12-28.)
    #[test]
    fn a_new_tempo_strikes_no_wrong_key() {
        for notes_first in [false, true] {
            let mut e = band();
            // At beat 6 the soft key. With the notes of one tempo and the place of the other, a loud one.
            run(&mut e, "clip.add Keys 0 64; note.add 1 48 0 4; note.add 1 60 4 4 --velocity 20; note.add 1 72 8 56");
            let (mut s, mut d) = at_beat(&e, 6.0, &[1]);
            let soft = |x: &[f32], what: &str| {
                assert!(x.iter().all(|v| v.abs() < 0.05), "{what}: a wrong key (notes first: {notes_first})");
                assert!(rms(&x[x.len() - 1_000..]) > 0.02, "{what}: the right key is not heard (notes first: {notes_first})");
            };
            soft(&pull(&s, &mut d.cb, 2_000), "at first");
            for tempo in [60, 120, 90, 60] {
                run(&mut e, &format!("project.tempo {tempo}"));
                let mut got = Vec::new();
                if notes_first {
                    restage_split(&mut d, &e, s.split.as_ref(), None);
                    got.extend(pull(&s, &mut d.cb, 500));
                }
                s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
                got.extend(pull(&s, &mut d.cb, 1_000));
                if !notes_first {
                    restage_split(&mut d, &e, s.split.as_ref(), None);
                }
                got.extend(pull(&s, &mut d.cb, 1_000));
                soft(&got, &format!("{tempo} BPM"));
            }
            drop(s);
            e.close();
        }
    }

    /// Another instrument chosen in the middle of a held note plays it from there, whoever mixes the
    /// track, also when the keyboards are given the track with it. Until 2026-12-28 it was silent until
    /// the next note, as the one before had been told of this one.
    #[test]
    fn a_new_instrument_plays_the_note_that_is_held() {
        for (live, joins) in [(true, false), (false, false), (false, true)] {
            let mut e = band();
            run(&mut e, "clip.add Keys 0 64; note.add 1 60 0 64");
            let (mut s, mut d) = at_beat(&e, 0.0, if live { &[1] } else { &[] });
            assert!(rms(&pull(&s, &mut d.cb, 4_000)) > 0.1);
            let mut sent = 0;
            for name in [crucible_test_synth::NAME_MONO, crucible_test_synth::NAME] {
                run(&mut e, &format!("instrument.set Keys \"{name}\""));
                s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
                if joins && s.split.as_ref().unwrap().live.is_empty() {
                    let split = s.split.as_mut().unwrap();
                    split.live.push(1);
                    split.handovers.push((1, Arc::new(HandOver::new())));
                    s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
                }
                restage_split(&mut d, &e, s.split.as_ref(), None);
                // Past what was mixed ahead before the feeder took the last of them: a test pulls faster
                // than any device, so that can be a second.
                sent += if joins && sent == 0 { 2 } else { 1 };
                until("the feeder has it", || s.sh.swaps.load(Relaxed) == sent);
                let got = pull(&s, &mut d.cb, (s.sh.swapped_at.load(Relaxed) - s.position()) as usize + 4_000);
                assert!(rms(&got[got.len() - 2_000..]) > 0.1, "{name} is silent (live: {live}, given to the keyboards with it: {joins})");
            }
            // It is let go like any other.
            drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
            drop(s);
            restage_split(&mut d, &e, None, None);
            d.hear(512); // what was queued fades out over 5 ms
            assert_eq!(rms(&d.hear(2_000)), 0.0, "and rings on after Stop (live: {live}, joins: {joins})");
            e.close();
        }
    }

    /// A track is given to the keyboards and the tempo changes before it has changed hands: the callback
    /// begins at the new place, not at the frame where the feeder let go, which is another beat now.
    #[test]
    fn a_new_tempo_during_a_hand_over_is_followed() {
        let mut e = band();
        run(&mut e, "clip.add Keys 0 400; note.add 1 60 0 400");
        let (mut s, mut d) = at_beat(&e, 100.0, &[]);
        pull(&s, &mut d.cb, 500);
        let at = Arc::new(HandOver::new());
        let split = s.split.as_mut().unwrap();
        split.live.push(1);
        split.handovers.push((1, at.clone()));
        s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
        restage_split(&mut d, &e, s.split.as_ref(), None);
        until("the feeder lets go", || at.done().is_some());
        pull(&s, &mut d.cb, 100);
        run(&mut e, "project.tempo 240");
        s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
        pull(&s, &mut d.cb, 500);
        restage_split(&mut d, &e, s.split.as_ref(), None);
        assert!(rms(&pull(&s, &mut d.cb, 4_000)[4_000..]) > 0.1, "the held note is not heard");
        drop(s);
        e.close();
    }

    /// D-047 (Dzyan, 2026-11-28: "add recording functionality"): what the keyboards play while
    /// the song runs becomes one MIDI clip, in one undo step, and plays back as it sounded.
    #[test]
    fn a_take_becomes_a_clip_that_plays_as_it_sounded() {
        let mut none = Engine::new();
        assert_eq!(none.execute(&["transport.record".into()]).unwrap_err().code, Code::NothingToRecord, "nothing to record into without an instrument");
        none.execute(&["track.add".into(), "Guitar".into(), "--input".into(), "1".into()]).unwrap();
        let why = none.execute(&["transport.record".into()]).unwrap_err().message;
        assert!(why.contains("guitar") && why.contains("not built yet"), "a guitarist is told to load an instrument: {why}");

        let mut e = band();
        let dir = crucible_diagnostics::test_folder("play-take");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut d = Desk::new(&e);
        drop(d.stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
        // A key before Record is not in the take.
        run(&mut e, "instrument.note Keys 72 --velocity 50");
        pull(&s, &mut d.cb, 1_200);
        run(&mut e, "instrument.note Keys 72 --off");
        pull(&s, &mut d.cb, 1_200);
        crate::record::begin(&mut e, &d.stage.tap, s.position(), false).unwrap();
        pull(&s, &mut d.cb, 2_400); // song frame 4,800 now: beat 0.2 at 120 BPM
        run(&mut e, "instrument.note Keys 60 --velocity 100");
        let heard = pull(&s, &mut d.cb, 24_000); // held for half a second
        run(&mut e, "instrument.note Keys 60 --off");
        pull(&s, &mut d.cb, 2_400);
        run(&mut e, "instrument.note Keys 64 --velocity 80");
        pull(&s, &mut d.cb, 12_000); // still down when the take stops
        crate::record::poll(&mut e, &d.stage.tap, s.position());
        assert_eq!(e.take.as_ref().unwrap().presses(), 2);
        let at = s.position();
        let lost = crate::record::close(&mut e, &d.stage.tap, at);
        // Before the device is let go, which a driver whose hardware has gone may never come back from.
        let written = std::fs::read_to_string(e.side().unwrap().join(crucible_project::JOURNAL_FILE)).unwrap();
        assert!(written.contains("!take ") && written.contains(":64:80,"), "the take is not safe yet: {written}");
        let (text, data) = crate::record::finish(&mut e, at, lost).unwrap();
        assert!(text.contains("2 notes on Keys"), "{text}");
        assert_eq!(data["clips"].as_array().unwrap().len(), 1);

        // One frame is 400 ticks at 120 BPM and 48 kHz (D-050). The take began at frame 2,400.
        let fr = |frames: i64| frames * 400;
        let c = e.project().clips[0].clone();
        assert_eq!((c.start, c.length), (fr(2_400), fr(40_800)), "from where Record was pressed to where it stopped");
        let Content::Midi { notes } = &c.content else { panic!("a MIDI clip") };
        let got: Vec<(u8, i64, i64, u8)> = notes.iter().map(|n| (n.pitch, n.start, n.length, n.velocity)).collect();
        assert_eq!(got, [(60, fr(2_400), fr(24_000), 100), (64, fr(28_800), fr(12_000), 80)], "each key where it sounded, the held one ended at Stop");
        run(&mut e, "undo");
        assert!(e.project().clips.is_empty(), "a take is one undo step");
        run(&mut e, "redo");
        assert_eq!(e.history.iter().filter(|l| l.starts_with("clip.take ")).count(), 1, "and one line in the crash journal: {:?}", e.history);

        // Played back, the first note is the sound that was heard while recording, sample for sample.
        run(&mut e, "instrument.note Keys 64 --off"); // the key still held is let go first
        drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
        d.hear(64);
        drop(s);
        let want = export(&mut e, &dir, "take.wav");
        if let Some(i) = (0..heard.len()).find(|&i| want[2 * 4_800 + i] != heard[i]) {
            panic!("the clip does not play as the take sounded: first at sample {i} of {} ({} played, {} heard); export is {} samples", heard.len(), want[2 * 4_800 + i], heard[i], want.len());
        }
        assert_eq!(want[2 * 4_799], 0.0);
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The keyboards move to another track in the middle of a take, and an instrument is taken
    /// down (2026-12-22): each key stays on the track that heard it, and one held at that moment
    /// ends there, as its sound did. Until then all of it went to whichever track the keyboards
    /// played at Stop.
    #[test]
    fn a_take_stays_with_the_tracks_that_heard_it() {
        let mut e = band();
        run(&mut e, &format!("track.add Pad; instrument.set Pad \"{}\"; track.live Keys --only", rack::test_synth()));
        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut d = Desk::new(&e);
        drop(d.stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
        let key = |e: &Engine, status: u8, pitch: u8| assert!(e.rack.keys.push(rack::Key { track: 0, source: 0, midi: crucible_plugin_host::Midi { offset: 0, status, a: pitch, b: 100 } }));
        crate::record::begin(&mut e, &d.stage.tap, 0, false).unwrap();
        key(&e, 0x90, 60);
        pull(&s, &mut d.cb, 2_400);
        // The command itself is a visit; without a device open the test makes it.
        run(&mut e, "track.live Pad --only");
        crate::record::poll(&mut e, &d.stage.tap, s.position());
        d.restage(&e);
        key(&e, 0x80, 60);
        key(&e, 0x90, 64);
        pull(&s, &mut d.cb, 2_400);
        key(&e, 0x80, 64);
        pull(&s, &mut d.cb, 2_400);
        run(&mut e, "instrument.clear Keys");
        let at = s.position();
        let lost = crate::record::close(&mut e, &d.stage.tap, at);
        assert_eq!(e.take.as_ref().unwrap().presses(), 2);
        let (text, _) = crate::record::finish(&mut e, at, lost).unwrap();
        let fr = |frames: i64| frames * 400; // ticks, at 120 BPM and 48 kHz
        let mut got = Vec::new();
        for c in &e.project().clips {
            let Content::Midi { notes } = &c.content else { panic!("a MIDI clip") };
            got.extend(notes.iter().map(|n| (c.track, n.pitch, n.start, n.length)));
        }
        assert_eq!(got, [(1, 60, 0, fr(2_400)), (2, 64, fr(2_400), fr(2_400))], "{text}");
        // However many tracks heard it, a take is one undo step.
        run(&mut e, "undo");
        assert!(e.project().clips.is_empty());
        run(&mut e, "redo");
        assert_eq!(e.project().clips.len(), 2);
        drop(s);
        e.close();
    }

    /// A key let go at a moment when the mixing thread has fallen behind and the queue is empty ends
    /// its note there. Until 2026-12-22 such a key was not noted: its note lasted to the end of the take.
    #[test]
    fn a_take_hears_keys_while_the_queue_is_empty() {
        let mut e = band();
        let mut s = Session::start(e.project(), 0, &e.sources).unwrap();
        by_hand(&mut s);
        let mut d = Desk::new(&e);
        drop(d.stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
        let on = |d: &mut Desk, frames: usize| {
            s.sh.ring.push(&vec![0.0; 2 * frames]);
            d.hear(frames);
        };
        crate::record::begin(&mut e, &d.stage.tap, 0, false).unwrap();
        run(&mut e, "instrument.note Keys 60 --velocity 100");
        on(&mut d, 2_400);
        run(&mut e, "instrument.note Keys 60 --off");
        d.hear(480); // the queue is empty: silence from the song, the keys go on
        on(&mut d, 4_800);
        let at = s.position();
        assert_eq!(at, 7_200);
        let lost = crate::record::close(&mut e, &d.stage.tap, at);
        crate::record::finish(&mut e, at, lost).unwrap();
        let Content::Midi { notes } = &e.project().clips[0].content else { panic!("a MIDI clip") };
        assert_eq!(notes.iter().map(|n| (n.start, n.length)).collect::<Vec<_>>(), [(0, 2_400 * 400)]);
        drop(s);
        e.close();
    }

    /// An export has the instruments to itself; keys let go meanwhile are heard by nobody, and one
    /// that ends in the middle of a note leaves the plugin holding it. Neither rings on afterwards.
    #[test]
    fn nothing_rings_on_after_an_export() {
        let mut e = band();
        let mut d = Desk::new(&e);
        run(&mut e, "instrument.note Keys 60");
        assert!(rms(&d.hear(960)) > 0.01);
        d.stage.paused.store(true, Relaxed);
        run(&mut e, "instrument.note Keys 60 --off");
        assert_eq!(rms(&d.hear(960)), 0.0, "silent while the export has the instrument");
        d.stage.paused.store(false, Relaxed);
        assert_eq!(rms(&d.hear(4_800)), 0.0, "the key is up, though nobody heard it");
        drop(d);

        let dir = crucible_diagnostics::test_folder("play-cut");
        std::fs::create_dir_all(&dir).unwrap();
        run(&mut e, "clip.add Keys 0 8; note.add 1 60 0 8");
        run(&mut e, &format!("project.export \"{}\" --end 1 --replace", dir.join("cut.wav").display().to_string().replace('\\', "/")));
        assert_eq!(rms(&Desk::new(&e).hear(4_800)), 0.0, "the note the export was cut in");
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// However the keyboards leave an instrument, nothing sounds on: not the keys they hold, on
    /// whatever channel, nor what their pedal holds. Until 2026-12-22 a pedal down while the
    /// keyboards moved to another track rang for ever, and so did a key held on an unplugged one.
    #[test]
    fn nothing_rings_on_when_the_keyboards_go() {
        let mut e = band();
        let mut d = Desk::new(&e);
        let send = |e: &Engine, status: u8, a: u8, b: u8| assert!(e.rack.keys.push(rack::Key { track: 0, source: 0, midi: crucible_plugin_host::Midi { offset: 0, status, a, b } }));
        // A key and another under the pedal, both on channel 3.
        let play = |e: &Engine, d: &mut Desk| {
            send(e, 0xB2, 64, 127);
            send(e, 0x92, 60, 127);
            send(e, 0x92, 64, 127);
            send(e, 0x82, 60, 0);
            let x = rms(&d.hear(4_800));
            assert!(x > KEY, "both sound: {x}");
        };
        play(&e, &mut d);
        run(&mut e, "track.live Keys off");
        d.restage(&e);
        assert_eq!(rms(&d.hear(4_800)), 0.0, "taken off the track");
        run(&mut e, "track.live Keys on");
        d.restage(&e);
        d.hear(64);
        play(&e, &mut d);
        rack::let_go(&e.rack.keys, 0);
        assert_eq!(rms(&d.hear(4_800)), 0.0, "unplugged");
        // The window's test note lets go of itself.
        run(&mut e, "instrument.note Keys 72 --seconds 0.05");
        assert!(rms(&d.hear(960)) > 0.01);
        until("the note ends by itself", || rms(&d.hear(960)) == 0.0);
        e.close();
    }

    /// Wait until something is so, for at most ten seconds.
    pub(super) fn until(what: &str, mut so: impl FnMut() -> bool) {
        let t0 = Instant::now();
        while !so() {
            assert!(t0.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The interface is pulled out while the song plays: it stops, and says why to whichever status
    /// the window asks for first. (It asks for the instruments' and the inputs' as well, and until
    /// 2026-12-22 the reason was lost when one of those came first.) A take keeps what was played.
    #[test]
    fn a_device_pulled_out_is_told_once_and_the_take_is_kept() {
        for first in ["instrument.status", "input.status", "transport.status", "transport.play", "transport.stop"] {
            let mut e = band();
            run(&mut e, "transport.record");
            run(&mut e, "instrument.note Keys 60 --velocity 90");
            until("the key is heard", || {
                run(&mut e, "transport.status");
                e.take.as_ref().unwrap().presses() == 1
            });
            stand_in(&e).unwrap().pull_out();
            let r = run(&mut e, first);
            let said = if first.starts_with("transport") { r } else { run(&mut e, "transport.status") };
            let told = format!("{}{}", said.text, said.data);
            assert!(told.contains("1 note on Keys"), "{first}: {told}");
            assert!(first == "transport.stop" || told.contains("pulled out"), "{first}: {told}");
            assert!(e.take.is_none(), "{first}: the take has ended");
            assert_eq!(e.project().clips.len(), 1, "{first}: and is kept");
            run(&mut e, "transport.stop");
            assert_eq!(run(&mut e, "transport.status").data["stopped_because"], serde_json::Value::Null, "{first}: said once");
            e.close();
        }
    }

    /// Between songs the instruments and inputs have the device. Pulled out, they say why they are
    /// silent; Play says so too; plugged in again, they are back by themselves.
    #[test]
    fn a_device_comes_back_when_it_is_plugged_in_again() {
        let mut e = band();
        e.plugged = true;
        run(&mut e, "track.source Keys 1-2");
        assert!(e.standby.is_some());
        let open = |e: &mut Engine| run(e, "input.status").data["trouble"].is_null();
        assert!(open(&mut e));
        stand_in(&e).unwrap().pull_out();
        io::stand_in::plug(None);
        assert!(!open(&mut e) && e.standby.is_none());
        assert_eq!(e.execute(&["transport.play".into()]).unwrap_err().code, Code::NoOutputDevice);
        assert!(e.player.is_none() && !open(&mut e));
        io::stand_in::plug(Some(io::stand_in::NAME));
        assert!(open(&mut e) && e.standby.is_some(), "back");
        run(&mut e, "transport.play");
        assert_eq!(run(&mut e, "transport.status").data["playing"], true);
        run(&mut e, "transport.stop");
        e.close();
    }

    /// When the device the instruments have was opened: another moment, another opening.
    fn opened(e: &Engine) -> Instant {
        e.standby.as_ref().expect("the instruments have a device").opened
    }

    /// A driver that is reset (another buffer size in its own panel) stops, is there all the time, and
    /// Windows says nothing. And an interface switched on after the project was opened is found.
    /// Until 2026-12-23 both stayed silent until the next Play.
    #[test]
    fn a_device_is_tried_again_without_being_asked() {
        let mut e = band();
        e.plugged = true;
        run(&mut e, "clip.add Keys 8 1");
        let first = opened(&e);
        stand_in(&e).unwrap().pull_out();
        run(&mut e, "instrument.status");
        assert!(e.standby.is_none(), "it is let go");
        until("it is tried again in a moment", || {
            run(&mut e, "instrument.status");
            e.standby.is_some()
        });
        assert!(opened(&e) > first);
        // What Windows reports because a device was opened is no reason to open it again.
        let second = opened(&e);
        io::stand_in::stir();
        run(&mut e, "instrument.status");
        assert_eq!(opened(&e), second);
        // Not there when it was wanted, and switched on later.
        stand_in(&e).unwrap().pull_out();
        io::stand_in::plug(None);
        run(&mut e, "instrument.status; clip.add Keys 9 1");
        assert!(e.standby.is_none() && e.rack.silent.is_some());
        io::stand_in::plug(Some(io::stand_in::NAME));
        run(&mut e, "instrument.status");
        assert!(e.standby.is_some() && e.rack.silent.is_none());
        e.close();
    }

    /// Inputs that would not open (another program has them, Windows runs them at another rate) are
    /// tried again when the devices change, when the input is chosen again, and at Play. Until
    /// 2026-12-23 never, though the message says what to set right in Windows.
    #[test]
    fn inputs_that_would_not_open_are_tried_again() {
        let mut e = Engine::new();
        e.plugged = true;
        io::stand_in::plug(Some(io::stand_in::NO_INPUTS));
        run(&mut e, "project.new Band --discard; track.add Guitar --input 1");
        let status = |e: &mut Engine| run(e, "input.status").data;
        let s = status(&mut e);
        assert!(s["open"] == false && s["trouble"].as_str().unwrap().contains("another program"), "{s}");
        let (first, tally) = (opened(&e), io::stand_in::tally());
        io::stand_in::stir();
        status(&mut e);
        assert_eq!((opened(&e), tally.inputs.load(Relaxed)), (first, 1), "nothing has changed");
        run(&mut e, "track.source Guitar 1");
        status(&mut e);
        assert_eq!((opened(&e), tally.inputs.load(Relaxed)), (first, 2), "chosen again: tried again, and the output plays on");
        // By themselves too, a little later each time: the other program may let go of them, and Windows
        // says nothing then. (Until 2026-12-28 they stayed silent.)
        for (seconds, tries) in [(1, 3), (1, 3), (1, 4), (3, 4), (1, 5), (8, 6), (15, 7), (15, 8)] {
            e.again.ahead += Duration::from_secs(seconds);
            status(&mut e);
            assert_eq!(tally.inputs.load(Relaxed), tries);
        }
        io::stand_in::plug(Some(io::stand_in::NAME));
        let s = status(&mut e);
        assert!(s["open"] == true && s["trouble"].is_null(), "{s}");
        e.close();
    }

    /// The interface is pulled out, and the system's default is now the laptop: its speakers play, but
    /// its microphone is not opened in the interface's place, as that howls. Chosen by hand it is. And
    /// when the interface is back, so is everything. (Until 2026-12-23 the microphone was opened, and
    /// Crucible stayed on the laptop.)
    #[test]
    fn a_laptops_microphone_does_not_stand_in_for_the_interface() {
        const LAPTOP: &str = "Laptop Speakers";
        let mut e = band();
        e.plugged = true;
        run(&mut e, "track.add Guitar --input 1");
        let now = |e: &mut Engine| {
            let s = run(e, "input.status").data;
            (stand_in(e).map(|o| o.info().device.clone()).unwrap_or_default(), s["open"] == true, s["trouble"].as_str().unwrap_or("").to_string())
        };
        assert_eq!(now(&mut e), (io::stand_in::NAME.into(), true, String::new()));
        let pull = |e: &Engine, instead: &str| {
            stand_in(e).unwrap().pull_out();
            io::stand_in::plug(Some(instead));
        };
        pull(&e, LAPTOP);
        let (on, open, why) = now(&mut e);
        assert!(on == LAPTOP && !open && why.contains(io::stand_in::NAME) && why.contains("howls"), "{on} {open} {why}");
        run(&mut e, "transport.play");
        assert!(!now(&mut e).1, "nor by Play");
        run(&mut e, "transport.stop");
        // Back in its socket, it is the default again, and nobody pulls the laptop's speakers out.
        io::stand_in::plug(Some(io::stand_in::NAME));
        assert_eq!(now(&mut e), (io::stand_in::NAME.into(), true, String::new()));
        pull(&e, LAPTOP);
        assert!(!now(&mut e).1);
        run(&mut e, "track.source Guitar 1");
        assert_eq!(now(&mut e), (LAPTOP.into(), true, String::new()), "his word");
        e.close();
    }

    /// Notes held when the device goes away are let go when it is back: until 2026-12-23 the plugin
    /// was never told, and they sounded for ever. The same when the song starts or stops under them.
    #[test]
    fn nothing_held_outlives_the_device_or_the_run() {
        let mut e = band();
        e.plugged = true;
        run(&mut e, "clip.add Keys 0 64; note.add 1 72 0 64; track.gain Keys -1");
        let send = |e: &Engine, status: u8, a: u8, b: u8| assert!(e.rack.keys.push(rack::Key { track: 0, source: 0, midi: crucible_plugin_host::Midi { offset: 0, status, a, b } }));
        let loud = |e: &mut Engine| {
            let line = if e.player.is_some() { "transport.status" } else { "instrument.status" };
            run(e, line).data["peak"][0].as_f64().is_some_and(|db| db > -60.0)
        };
        let quiet = |e: &mut Engine, what: &str| {
            let mut since = Instant::now();
            until(what, || {
                if loud(e) {
                    since = Instant::now();
                }
                since.elapsed() > Duration::from_millis(60)
            });
        };
        // A key, and another that the pedal holds.
        let hold = |e: &mut Engine| {
            send(e, 0xB1, 64, 127);
            send(e, 0x91, 60, 127);
            send(e, 0x91, 64, 127);
            send(e, 0x81, 60, 0);
            until("they sound", || loud(e));
        };
        quiet(&mut e, "nothing is played yet");
        hold(&mut e);
        stand_in(&e).unwrap().pull_out();
        until("the device is back", || {
            run(&mut e, "instrument.status");
            e.standby.is_some()
        });
        quiet(&mut e, "keys and pedal are up");
        // The same with the clip's note, held on a track that the keyboards play.
        run(&mut e, "transport.play");
        until("the clip sounds", || loud(&mut e));
        stand_in(&e).unwrap().pull_out();
        until("the device is back", || {
            run(&mut e, "instrument.status");
            e.standby.is_some()
        });
        quiet(&mut e, "the clip's note is up");
        // A test note on a track the keyboards do not play, with the song started before its end: the
        // instrument changes hands under it.
        run(&mut e, "clip.remove 1; track.live Keys off; instrument.note Keys 69 --velocity 127");
        until("the test note sounds", || loud(&mut e));
        run(&mut e, "clip.add Keys 100 1; transport.play");
        quiet(&mut e, "it is up");
        // And one while the song plays, which was not heard at all.
        run(&mut e, "instrument.note Keys 69 --velocity 127 --seconds 0.05");
        until("the test note sounds during the song", || loud(&mut e));
        quiet(&mut e, "and ends");
        run(&mut e, "transport.stop");
        quiet(&mut e, "nothing is left after Stop");
        e.close();
    }

    /// A key let go while the plugin is busy with its settings (a save) waits for its next block. An
    /// edit just then brings a new mixer, and until 2026-12-23 the key was lost with the old one.
    #[test]
    fn a_key_let_go_while_the_plugin_is_busy_survives_an_edit() {
        let mut e = band();
        let mut d = Desk::new(&e);
        run(&mut e, "instrument.note Keys 69 --velocity 127");
        assert!(rms(&d.hear(4_800)) > KEY / 2.0);
        let (held, (tx, rx)) = (rack::test_instance(&e, 1), mpsc::channel());
        let holder = std::thread::spawn(move || held.hold_for_test(Duration::from_millis(100), tx));
        rx.recv().unwrap();
        run(&mut e, "instrument.note Keys 69 --off");
        assert_eq!(rms(&d.hear(64)), 0.0, "the plugin is busy");
        d.restage(&e);
        assert_eq!(rms(&d.hear(64)), 0.0, "and still is when the new mixer comes");
        holder.join().unwrap();
        assert_eq!(rms(&d.hear(4_800)), 0.0, "the key is up");
        e.close();
    }

    /// Removed and chosen again on a track that changed hands during the song, an instrument plays at
    /// once. Until 2026-12-23 it was silent up to the place in the song where that had happened.
    #[test]
    fn an_instrument_put_back_on_a_track_that_changed_hands_plays_at_once() {
        let synth = rack::test_synth();
        let mut e = band();
        run(&mut e, "clip.add Keys 0 400; track.live Keys off; transport.play --from 120; track.live Keys on");
        let handed_over = |e: &Engine| e.player.as_ref().unwrap().session.split.as_ref().unwrap().handovers.first().is_some_and(|h| h.1.done().is_some());
        until("the track changes hands a minute into the song", || handed_over(&e));
        run(&mut e, &format!("instrument.clear Keys; transport.seek 0; instrument.set Keys \"{synth}\"; instrument.note Keys 69 --velocity 127"));
        until("it is heard", || run(&mut e, "transport.status").data["tracks"].as_array().unwrap().iter().any(|t| t["peak"][0].as_f64().is_some_and(|db| db > -60.0)));
        e.close();
    }

    /// A track with clips of audio and an input is mixed in two places. Its meter shows the louder of
    /// the two; until 2026-12-23 the input's silence hid the clip.
    #[test]
    fn one_track_has_one_level() {
        let (mut e, dir) = song("one-level");
        run(&mut e, "track.source One 2; track.mute Two; transport.play");
        until("the clip shows on the meter", || {
            let s = run(&mut e, "transport.status").data;
            let mine: Vec<_> = s["tracks"].as_array().unwrap().iter().filter(|t| t["id"] == 1).collect();
            assert!(mine.len() < 2, "{s}");
            mine.first().is_some_and(|t| t["peak"][0].as_f64().is_some_and(|db| db > -40.0))
        });
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Every file that playback has to do without is named. (Until 2026-12-23 the first alone, and the
    /// next one only at the next Play.)
    #[test]
    fn every_bad_file_is_named() {
        let (mut e, dir) = song("bad-files");
        for f in ["a.wav", "b.wav"] {
            let spec = hound::WavSpec { channels: 2, sample_rate: 44_100, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(dir.join(f), spec).unwrap();
            (0..60_000).for_each(|_| w.write_sample(0).unwrap());
            w.finalize().unwrap();
        }
        run(&mut e, "transport.play");
        let said = run(&mut e, "transport.status").data["problems"].clone();
        let said: Vec<&str> = said.as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect();
        assert!(said.len() == 2 && said.iter().all(|p| p.starts_with("E5028")) && said[0].contains("a.wav") && said[1].contains("b.wav"), "{said:?}");
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An export begins with the song, not with what an instrument still sounded of from before it.
    /// (Until 2026-12-23 a key held down was in the first moments of the file.)
    #[test]
    fn an_export_begins_with_the_song() {
        let mut e = band();
        let dir = crucible_diagnostics::test_folder("play-export-start");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run(&mut e, "clip.add Keys 0 4; note.add 1 60 1 1");
        let want = export(&mut e, &dir, "want.wav");
        let mut d = Desk::new(&e);
        run(&mut e, "instrument.note Keys 69 --velocity 127; instrument.note Keys 2 --velocity 127");
        assert!(rms(&d.hear(4_800)) > KEY / 2.0);
        run(&mut e, "instrument.note Keys 2 --off"); // the bottom octave rings on
        d.hear(64);
        let got = export(&mut e, &dir, "got.wav");
        let most = got.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(got.len() == want.len() && most < 1.6e-5, "the same as with nothing held, to -96 dBFS: {most}, {} and {} samples", got.len(), want.len());
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Shared mode: the inputs are a stream of their own and can stop alone. The track fell silent
    /// and nothing said why; now it does, and they are opened again at the next device change or Play.
    #[test]
    fn inputs_that_stop_alone_are_noticed_and_opened_again() {
        let mut e = Engine::new();
        e.plugged = true;
        run(&mut e, "project.new Band --discard; track.add Guitar --input 1");
        let status = |e: &mut Engine| run(e, "input.status").data;
        // What the driver calls its inputs, and which of them has a signal (the stand-in: the first).
        assert_eq!(status(&mut e)["names"], json!(io::stand_in::INPUTS));
        until("the tone comes in", || !status(&mut e)["levels"][0].is_null());
        assert!(status(&mut e)["levels"][1].is_null(), "nothing is plugged into the second");
        let lose = |e: &Engine| e.player.as_ref().map(|p| &p.rig).or(e.standby.as_ref()).unwrap().stage.capture.as_ref().unwrap().lose();
        lose(&e);
        let s = status(&mut e);
        assert!(s["open"] == false && s["trouble"].as_str().unwrap().contains("stopped by themselves"), "{s}");
        until("they are opened again in a moment", || status(&mut e)["open"] == true);
        lose(&e);
        run(&mut e, "transport.play");
        assert!(status(&mut e)["trouble"].is_null(), "Play opens them again too");
        e.close();
    }

    /// From a window, waiting for the end of the song would hold everything, Stop included.
    #[test]
    fn a_window_never_waits_for_the_song() {
        let mut e = Engine::new();
        e.rack.owner = Some(1);
        let wait = ["transport.play".into(), "--wait".into()];
        assert_eq!(e.execute(&wait).unwrap_err().code, Code::BadArgument);
        assert!(e.player.is_none());
        e.close();
    }

    /// A take is timed by the song's clock and belongs to its project (E5030, 2026-12-22). Until
    /// then a new tempo stretched what was already played, a jump piled it up at one place, and
    /// opening another project put the take into that one.
    #[test]
    fn nothing_moves_under_a_take() {
        let mut e = band();
        run(&mut e, "project.tempo 100; track.add Other");
        let d = Desk::new(&e);
        crate::record::begin(&mut e, &d.stage.tap, 0, false).unwrap();
        let tries = |e: &mut Engine, line: &str| e.execute(&crate::command::split_statements(line).unwrap()[0]).map_err(|err| err.code);
        run(&mut e, "undo"); // the track: nothing to do with the clock
        for line in ["project.tempo 90", "project.rate 96000", "undo", "transport.seek 4", "transport.play --from 4", "transport.play --wait", "project.new", "project.open nowhere", "project.export nowhere.wav"] {
            assert_eq!(tries(&mut e, line).err(), Some(Code::WhileRecording), "{line}");
        }
        assert_eq!(e.project().tempo_bpm, 100.0);
        run(&mut e, "redo; track.gain Keys -3; transport.play"); // anything else is fine
        run(&mut e, "transport.stop");
        run(&mut e, "project.tempo 90; undo; undo");
        // Dropped on the person's word, the take goes with its project and never into the next.
        crate::record::begin(&mut e, &d.stage.tap, 0, false).unwrap();
        run(&mut e, "project.new Next --discard");
        assert!(e.take.is_none());
        let r = e.execute(&["transport.stop".into()]).unwrap();
        assert!(r.data["recorded"].is_null() && e.project().clips.is_empty(), "{}", r.text);
        e.close();
    }

    /// D-060: one track hears an input and has an instrument, and both are heard (2026-12-22: the
    /// instrument's sound used to replace the guitar's).
    #[test]
    fn an_instrument_and_an_input_on_one_track_both_sound() {
        let mut e = band();
        run(&mut e, "track.source Keys 1");
        let cap = io::Capture::new();
        cap.open_as(1, true);
        let mut d = Desk::with_input(&e, cap.clone());
        let n = 480;
        let guitar: Vec<f32> = (0..n).map(|j| (j as f32 * 0.05).sin() * 0.125).collect();
        let call = |d: &mut Desk| {
            cap.push(&guitar, 1);
            let mut buf = vec![9.0f32; 2 * n];
            (d.cb)(&mut buf);
            buf.iter().step_by(2).copied().collect::<Vec<f32>>()
        };
        assert_eq!(call(&mut d), guitar, "the guitar alone");
        run(&mut e, "instrument.note Keys 69 --velocity 127");
        let both = call(&mut d);
        let keys: Vec<f32> = both.iter().zip(&guitar).map(|(b, g)| b - g).collect();
        assert!((rms(&keys) - KEY).abs() < 0.02, "the key under the guitar: {}", rms(&keys));
        e.close();
    }

    /// Q23 (2026-11-28): a whole-song export does not cut an instrument that is still ringing
    /// two seconds after its last note. It plays on until the sound is gone; one that never
    /// stops is cut after a minute, and says so.
    #[test]
    fn an_export_lets_an_instrument_ring_out() {
        let mut e = band();
        let dir = crucible_diagnostics::test_folder("play-ring");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = |name: &str| format!("\"{}\"", dir.join(name).display().to_string().replace('\\', "/"));
        // Key 5 is in the test instrument's bottom octave: released at beat 1 (frame 24,000), it
        // falls 60 dB in five seconds, so it is under -96 dBFS about 6.8 s after that.
        run(&mut e, "clip.add Keys 0 1; note.add 1 5 0 1");
        let r = run(&mut e, &format!("project.export {} --bits 32f", out("ring.wav")));
        let x: Vec<f32> = hound::WavReader::open(dir.join("ring.wav")).unwrap().samples::<f32>().map(Result::unwrap).collect();
        let frames = x.len() / 2;
        assert!((395_000..=410_000).contains(&frames), "the export runs on until a second after the ring has gone: {frames} frames");
        assert!(r.data["ring_seconds"].as_f64().unwrap() > 5.0 && r.data["ring_cut"] == false, "{}", r.data);
        let peak = |from: usize, to: usize| x[2 * from..2 * to].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak(120_000, 130_000) > 0.005, "it still sounds where the export used to stop: {}", peak(120_000, 130_000));
        assert!(peak(frames - 40_000, frames) < 1.6e-5, "the file ends in what counts as silence: {}", peak(frames - 40_000, frames));

        // An explicit end is obeyed as before.
        let r = run(&mut e, &format!("project.export {} --bits 32f --end 4", out("cut.wav")));
        assert_eq!(r.data["frames"], 96_000);

        // Key 0 never stops: the export gives up a minute after the song's end, with a warning.
        run(&mut e, "note.edit 1 5 0 --to-pitch 0");
        let r = run(&mut e, &format!("project.export {} --bits 32f", out("drone.wav")));
        assert_eq!(r.data["frames"], 120_000 + 60 * 48_000, "{}", r.text);
        assert!(r.data["ring_cut"] == true && r.text.contains("W5025"), "{}", r.text);
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_instrument_keeps_its_settings_through_save_open_and_undo() {
        let mut e = band();
        let dir = crucible_diagnostics::test_folder("play-state");
        let _ = std::fs::remove_dir_all(&dir);
        let q = |p: PathBuf| format!("\"{}\"", p.display().to_string().replace('\\', "/"));
        // Half level: the one setting the test instrument has. Its saved form is those 8 bytes.
        let inst = rack::test_instance(&e, 1);
        let mut state = inst.state().unwrap();
        let at = state.windows(8).position(|w| w == 1.0f64.to_le_bytes()).expect("the level in the settings");
        state[at..at + 8].copy_from_slice(&0.5f64.to_le_bytes());
        inst.set_state(&state).unwrap();
        let level = |e: &mut Engine| {
            let mut d = Desk::new(e);
            run(e, "instrument.note Keys 69 --velocity 127");
            let x = rms(&d.hear(4_800));
            run(e, "instrument.note Keys 69 --off");
            d.hear(64);
            x
        };
        assert!((level(&mut e) - KEY / 2.0).abs() < 0.005);

        // Taken off and brought back by undo: the same sound, not the plugin's defaults.
        run(&mut e, "instrument.clear Keys");
        assert!(e.project().tracks[0].instrument.is_none());
        run(&mut e, "undo");
        assert!((level(&mut e) - KEY / 2.0).abs() < 0.005, "undo brought the plugin back without its settings");

        // Saved, closed, opened: the settings are inside the project's one file (D-046).
        run(&mut e, &format!("project.save {}", q(dir.join("song"))));
        let file = e.project().tracks[0].instrument.as_ref().unwrap().state.clone().expect("the project names the settings");
        let project_file = e.file().unwrap().to_path_buf();
        assert_eq!(crucible_project::load(&project_file).unwrap().states.get(&file), Some(&state), "the settings are in the project's file");
        assert_eq!(std::fs::read_dir(dir.join("song")).unwrap().count(), 1, "nothing but the project's file is written into its folder");
        assert!(!e.is_dirty());
        run(&mut e, "project.new --discard");
        assert!(!e.rack.any_loaded(), "the old project's plugin is still loaded");
        run(&mut e, &format!("project.open {}", q(dir.join("song"))));
        assert!((level(&mut e) - KEY / 2.0).abs() < 0.005, "the settings did not come back with the project");

        // A machine without the plugin: the track says so, and a save elsewhere keeps the settings.
        let json = std::fs::read_to_string(&project_file).unwrap();
        let id = e.project().tracks[0].instrument.as_ref().unwrap().class_id.clone();
        std::fs::write(&project_file, json.replace(&id, "00000000000000000000000000000BAD")).unwrap();
        run(&mut e, &format!("project.new --discard; project.open {}", q(dir.join("song"))));
        let status = run(&mut e, "instrument.status");
        assert_eq!(status.data["instruments"][0]["state"], "missing", "{}", status.text);
        run(&mut e, &format!("project.save {}", q(dir.join("copy"))));
        assert_eq!(crucible_project::load(&dir.join("copy")).unwrap().states.get(&file), Some(&state), "the missing plugin's settings were not kept");

        // A plugin that is not there at all is refused, and the track stays as it was.
        let err = e.execute(&["instrument.set".into(), "Keys".into(), "no such plugin".into()]).unwrap_err();
        assert_eq!(err.code, Code::PluginNotFound);
        assert_eq!(e.project().tracks[0].instrument.as_ref().unwrap().class_id, "00000000000000000000000000000BAD");
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A driver that asks for far more at a time than the 40 ms the queue starts with: a big
    /// shared-mode or ASIO buffer, which drivers do not always report up front. Before
    /// 2026-11-25 every such request ran the queue dry, so the dropout count climbed without
    /// end. The queue has to grow to fit what the driver really takes.
    #[test]
    fn the_queue_grows_to_fit_a_driver_that_asks_for_big_buffers() {
        let (e, dir) = song("big");
        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut cb = s.callback();
        let mut buf = vec![0.0f32; 2 * 8192]; // 8,192 frames in one request: 171 ms at 48 kHz
        assert!(buf.len() > s.sh.ahead.load(Relaxed), "the test needs a request larger than the starting queue");
        cb(&mut buf); // the first request shows the queue what this driver takes
        let t0 = Instant::now();
        while s.sh.ring.fill() < buf.len() {
            assert!(t0.elapsed() < Duration::from_secs(20), "the queue never grew: it holds {} of the {} samples asked for", s.sh.ring.fill(), buf.len());
            std::thread::sleep(Duration::from_millis(1));
        }
        let before = s.sh.underruns.load(Relaxed);
        cb(&mut buf);
        assert_eq!(s.sh.underruns.load(Relaxed), before, "a request the queue had time to fill was still short");
        assert!(buf.iter().any(|x| *x != 0.0), "the request was answered with silence");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// D-057: a guitar on input 1 of a two-input interface is heard in both ears at its own level,
    /// in the very buffer it came in (ASIO: one driver call), sample for sample. It follows the
    /// track's pan, its choice of input and its mute; switched off, what comes in is not kept.
    #[test]
    fn a_guitar_on_input_1_is_heard_in_both_ears_at_once() {
        let mut e = Engine::new();
        run(&mut e, "project.new Band --discard; track.add Guitar --kind audio --input 1");
        let cap = io::Capture::new();
        cap.open_as(2, true);
        let mut d = Desk::with_input(&e, cap.clone());
        let n = 300; // more than one of the callback's blocks
        let one: Vec<f32> = (0..n).map(|j| (j as f32 * 0.05).sin() * 0.5).collect();
        let two: Vec<f32> = (0..n).map(|j| if j % 2 == 0 { 0.25 } else { -0.25 }).collect();
        let x: Vec<f32> = (0..n).flat_map(|j| [one[j], two[j]]).collect();
        let call = |d: &mut Desk| {
            cap.push(&x, 2);
            let mut buf = vec![9.0f32; 2 * n];
            (d.cb)(&mut buf);
            buf
        };
        let out = call(&mut d);
        for j in 0..n {
            assert_eq!((out[2 * j], out[2 * j + 1]), (one[j], one[j]), "frame {j}: input 1, unchanged, in both ears, with no delay");
        }
        assert_eq!(d.stage.in_short.load(Relaxed), 0);

        run(&mut e, "track.pan Guitar 100");
        d.restage(&e);
        let out = (0..4).map(|_| call(&mut d)).last().unwrap();
        assert!(out.iter().step_by(2).all(|v| *v == 0.0) && out.iter().skip(1).step_by(2).zip(&one).all(|(a, b)| a == b), "panned right: the right side only, after the glide");

        run(&mut e, "track.pan Guitar 0; track.source Guitar 2");
        d.restage(&e);
        let out = (0..4).map(|_| call(&mut d)).last().unwrap();
        assert!((0..n).all(|j| out[2 * j] == two[j] && out[2 * j + 1] == two[j]), "input 2 chosen: input 2 is heard");

        run(&mut e, "track.mute Guitar");
        d.restage(&e);
        assert_eq!(rms(&(0..4).map(|_| call(&mut d)).last().unwrap()), 0.0, "muted");

        run(&mut e, "track.mute Guitar off; track.source Guitar none");
        d.restage(&e);
        let out = call(&mut d);
        assert_eq!(rms(&out), 0.0, "not listening: nothing is heard");
        assert_eq!(cap.frames_ready(), 0, "and what came in is not kept for later");
        e.close();
    }

    /// D-057, shared mode: the input is a stream of its own with its own buffer (480 frames here)
    /// and the output asks for 128 at a time. The callback starts once it holds one and a half of
    /// the input's buffers beyond what it needs, then plays every input sample in order with one
    /// steady delay. Starved, it plays silence and counts it; flooded, it drops the oldest so the
    /// delay does not grow, and counts that.
    #[test]
    fn a_shared_mode_input_keeps_one_steady_delay() {
        let mut e = Engine::new();
        run(&mut e, "project.new Band --discard; track.add Mic --kind audio; track.source Mic 1");
        let cap = io::Capture::new();
        cap.open_as(1, false);
        let mut d = Desk::with_input(&e, cap.clone());
        let (period, ask) = (480usize, 128usize);
        let sig = |i: usize| (i + 1) as f32 / 65_536.0; // exact, and never 0: its value is its place
        let pushed = Cell::new(0usize);
        let mut delays = Vec::new();
        let step = |d: &mut Desk, k: usize, feed: bool| -> Option<i64> {
            while feed && pushed.get() + period <= (k + 1) * ask {
                cap.push(&(pushed.get()..pushed.get() + period).map(sig).collect::<Vec<_>>(), 1);
                pushed.set(pushed.get() + period);
            }
            let mut buf = vec![0.0f32; 2 * ask];
            (d.cb)(&mut buf);
            if buf[0] == 0.0 {
                assert_eq!(rms(&buf), 0.0, "a buffer is all sound or all silence here");
                return None;
            }
            let i0 = (buf[0] * 65_536.0).round() as usize - 1;
            // Starved, a buffer may run dry part of the way: sound, then silence.
            let played = (0..ask).find(|&j| buf[2 * j] == 0.0).unwrap_or(ask);
            assert!(!feed || played == ask, "fed, a buffer is never short");
            for j in 0..ask {
                let want = if j < played { sig(i0 + j) } else { 0.0 };
                assert_eq!((buf[2 * j], buf[2 * j + 1]), (want, want), "every input sample, in order, in both ears");
            }
            Some((k * ask) as i64 - i0 as i64)
        };
        for k in 0..200 {
            if let Some(dl) = step(&mut d, k, true) {
                delays.push(dl);
            }
        }
        assert!(delays.len() > 180, "it starts within a few buffers: {} of 200 played", delays.len());
        assert!(delays.iter().all(|x| *x == delays[0]), "one steady delay: {:?}", &delays[..10]);
        assert!(delays[0] as usize <= ask + period * 3 / 2 + period, "the delay stays within the cushion: {}", delays[0]);
        assert_eq!((d.stage.in_short.load(Relaxed), d.stage.in_trimmed.load(Relaxed)), (0, 0));

        for k in 200..230 {
            step(&mut d, k, false);
        }
        assert_eq!(d.stage.in_short.load(Relaxed), 1, "starved once: counted once, silence after");
        // The input comes back; everything it held up meanwhile arrives at once.
        for _ in 0..8 {
            cap.push(&(pushed.get()..pushed.get() + period).map(sig).collect::<Vec<_>>(), 1);
            pushed.set(pushed.get() + period);
        }
        let mut back = Vec::new();
        for k in 230..300 {
            back.extend(step(&mut d, k, true));
        }
        assert!(d.stage.in_trimmed.load(Relaxed) >= 1, "the pile-up was trimmed");
        let last = *back.last().unwrap();
        assert!(back.iter().rev().take(20).all(|x| *x == last), "steady again");
        e.close();
    }

    /// D-057, as he asked on 2026-12-05: "+ Input" makes a track that hears input 1 from
    /// the start, with no switch to press; "none" stops it; any track takes an input (D-060); the
    /// choice is saved with the project and comes back with undo.
    #[test]
    fn an_input_track_hears_its_input_from_the_start() {
        let mut e = Engine::new();
        run(&mut e, "project.new Band --discard; track.add --kind audio --input 1; track.add Keys --kind instrument");
        let t = &e.project().tracks[0];
        assert_eq!((t.name.as_str(), t.sound_in.as_slice()), ("Input 1", &[1u16][..]));
        assert!(listening(&e), "heard at once");
        let bad = |e: &mut Engine, line: &str| e.execute(&crate::command::split_statements(line).unwrap()[0]).unwrap_err();
        run(&mut e, "track.source Keys 1; undo");
        assert_eq!(bad(&mut e, "track.source #1 0-9-9").code, Code::BadArgument);
        run(&mut e, "track.source #1 none");
        assert!(e.project().tracks[0].sound_in.is_empty() && !listening(&e), "none: not heard");
        run(&mut e, "undo");
        assert_eq!(e.project().tracks[0].sound_in, [1], "undo brings the input back");
        e.close();
    }
}
