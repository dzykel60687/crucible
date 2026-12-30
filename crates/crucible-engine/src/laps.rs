//! The loop (Q31): a part of the song that plays again and again, and the pieces playback needs to turn back
//! without a gap, and to count a bar in.
//!
//! The mixing thread works 40 ms or more ahead of the ear, so it is the first to go back: at the loop's end it
//! goes on with the loop's start, and leaves a **mark** in the queue saying which frame of the song follows
//! there (`Marks`). The device's callback comes to that place later and learns from the mark where the song
//! is now. What it hands over in one go can lie in several stretches of the song, so it goes through them
//! one by one (`Runs`); a turn is to the instruments what any jump is, with nothing missing in between.
//!
//! The loop belongs to the session: it is not saved, not undone, and no change to the song.
//!
//! Portability: no OS-specific code.

use crate::clips::{beats, short, ticks};
use crate::command::{Args, Kind, Reply, Spec, opt};
use crate::{Effect, Engine};
use crucible_diagnostics::{Code, DawError};
use crucible_project::{PPQ, Project, frame_of};
use serde_json::json;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};

/// The shortest loop there is.
const SHORTEST_SECONDS: f64 = 0.05;

pub(crate) static SPECS: &[Spec<Engine>] = &[Spec {
    name: "transport.loop",
    args: &[
        opt("start", Kind::Number, "beat where the loop begins"),
        opt("end", Kind::Number, "beat where the song goes back to its start"),
        opt("state", Kind::Choice(crate::ON_OFF), "on or off (default with a start and an end: on)"),
    ],
    help: "Play a part of the song again and again. Without arguments: say which. Not saved with the song.",
    effect: Effect::System,
    run: transport_loop,
}];

/// The loop as the person has it: where, in ticks, so that another tempo moves it with the beats, and
/// whether it is on.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Lap {
    range: Option<(i64, i64)>,
    on: bool,
}

impl Lap {
    /// Where it is, if it is on.
    pub(crate) fn runs(&self) -> Option<(i64, i64)> {
        self.range.filter(|_| self.on)
    }
    /// For the window.
    pub(crate) fn json(&self) -> serde_json::Value {
        self.range.map_or(serde_json::Value::Null, |(s, t)| json!({ "start": beats(s), "end": beats(t), "on": self.on }))
    }
}

/// The frames of a loop: its first, and the one after its last. At a tempo that makes it too short to play
/// it is as long as the shortest one.
pub(crate) fn frames(p: &Project, (s, t): (i64, i64)) -> (u64, u64) {
    let a = p.frame_at(s).max(0) as u64;
    (a, (p.frame_at(t).max(0) as u64).max(a + (SHORTEST_SECONDS * f64::from(p.sample_rate)).ceil() as u64))
}

/// How many frames the bar before frame `from` lasts: what is counted in. Its clicks are the song's own.
pub(crate) fn count_in(p: &Project, from: u64) -> u64 {
    let ([in_a_bar, unit], fpt) = (p.time_signature, p.frames_per_tick());
    let beat = crate::click::beat_ticks(unit);
    // A start within a frame of a beat is that beat, or rounding could cut the first click off.
    let near = (from as f64 / (beat as f64 * fpt)).round() as i64 * beat;
    let tick = if (frame_of(near, fpt) - from as i64).abs() <= 1 { near } else { (from as f64 / fpt).round() as i64 };
    (from as i64 - frame_of(tick - beat * i64::from(in_a_bar), fpt)).max(0) as u64
}

fn transport_loop(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let state = a.text("state").map(|s| s == "on");
    let bad = |why: &str| DawError::new(Code::BadArgument, why);
    let mut raised = false;
    let set = match (a.number("start"), a.number("end")) {
        (Some(s), Some(t)) => {
            let (s, mut t) = (ticks(s)?.max(0), ticks(t)?);
            if t <= s {
                return Err(DawError::new(Code::ValueOutOfRange, "the loop's end is not after its start"));
            }
            let least = (SHORTEST_SECONDS * e.project.tempo_bpm / 60.0 * PPQ as f64).ceil() as i64;
            if t - s < least {
                (t, raised) = (s + least, true);
            }
            (e.lap.range, e.lap.on) = (Some((s, t)), state.unwrap_or(true));
            true
        }
        (None, None) => {
            if state == Some(true) && e.lap.range.is_none() {
                return Err(bad("no part is set to loop: give a start and an end"));
            }
            let was = e.lap.on;
            e.lap.on = state.unwrap_or(was);
            e.lap.on && !was
        }
        _ => return Err(bad("a loop needs a start and an end")),
    };
    crate::play::follow_loop(e, set);
    let mut text = match e.lap.range.map(|(s, t)| (short(beats(s)), short(beats(t)))) {
        None => "No loop is set".to_string(),
        Some((s, t)) if e.lap.on => format!("Looping beats {s} to {t}"),
        Some((s, t)) if set || state.is_none() => format!("The loop is set to beats {s} to {t}, and is off"),
        Some((s, t)) => format!("Loop off (beats {s} to {t})"),
    };
    if e.take.is_some() && e.lap.on {
        text.push_str("; it rests until the take is over");
    }
    if raised {
        text.push_str(". That is 50 ms, the shortest loop there is");
    }
    let range = e.lap.range.map(|(s, t)| (beats(s), beats(t)));
    let mut data = json!({ "start": range.map(|r| r.0), "end": range.map(|r| r.1), "on": e.lap.on });
    // Where the song is by now, and whether it will turn back there, as `transport.status` says it.
    if let Some((beat, turns)) = crate::play::whereabouts(e) {
        (data["beat"], data["loop"]) = (json!(beat), turns);
    }
    Ok(Reply::new(text, data))
}

// ---------------------------------------------------------------- the queue's turns

/// Where in the queue the song goes back, and to which frame. One writer, the mixing thread, and one
/// reader, the device's callback, as in the queue itself. That holds 65,536 frames at most and a lap at
/// least 50 ms, so there are 30 at once.
pub(crate) struct Marks {
    slot: [(AtomicUsize, AtomicU64); 64],
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl Marks {
    pub(crate) fn new() -> Marks {
        Marks { slot: [const { (AtomicUsize::new(0), AtomicU64::new(0)) }; 64], head: AtomicUsize::new(0), tail: AtomicUsize::new(0) }
    }
    /// No room for another one: the mixing thread waits, as it does for a full queue.
    pub(crate) fn full(&self) -> bool {
        self.head.load(Relaxed) - self.tail.load(Acquire) >= self.slot.len()
    }
    /// The writer: the queue's sample `at` is the first of frame `frame`. Before that sample is queued,
    /// so that the callback never has the sound without the mark.
    pub(crate) fn push(&self, at: usize, frame: u64) {
        let h = self.head.load(Relaxed);
        let s = &self.slot[h % self.slot.len()];
        s.0.store(at, Relaxed);
        s.1.store(frame, Relaxed);
        self.head.store(h + 1, Release);
    }
    /// The reader: the next one.
    pub(crate) fn first(&self) -> Option<(usize, u64)> {
        let t = self.tail.load(Relaxed);
        (t != self.head.load(Acquire)).then(|| {
            let s = &self.slot[t % self.slot.len()];
            (s.0.load(Relaxed), s.1.load(Relaxed))
        })
    }
    /// The reader: done with that one.
    pub(crate) fn pass(&self) {
        self.tail.store(self.tail.load(Relaxed) + 1, Release);
    }
}

/// What a stretch of a buffer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum What {
    /// The bar before a take: silence from the song, and clicks.
    Count,
    /// The song.
    Song,
    /// The queue has nothing: stopped, just jumped, or a dropout.
    Dry,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Run {
    pub what: What,
    /// Where it begins in the buffer, and its length.
    pub offset: usize,
    pub frames: usize,
    /// The song's frame there; in a count so many before the take's first one, so below 0 at the start of
    /// the song. For `Dry` the frame that comes next.
    pub at: i64,
    /// How far the song has gone back since Play or the last jump, all laps together.
    pub turned: u64,
    /// The place in the queue, in frames.
    pub queue: u64,
}

/// What one buffer is made of, in order. A call is 8,192 frames at most, which is five of the shortest laps.
pub(crate) struct Runs {
    list: [Run; 16],
    n: usize,
}

impl Runs {
    pub(crate) fn new() -> Runs {
        Runs { list: [Run { what: What::Dry, offset: 0, frames: 0, at: 0, turned: 0, queue: 0 }; 16], n: 0 }
    }
    pub(crate) fn clear(&mut self) {
        self.n = 0;
    }
    /// Room for one more, and for the `Dry` one that may come last.
    pub(crate) fn has_room(&self) -> bool {
        self.n + 1 < self.list.len()
    }
    pub(crate) fn push(&mut self, r: Run) {
        if r.frames > 0 && self.n < self.list.len() {
            self.list[self.n] = r;
            self.n += 1;
        }
    }
    pub(crate) fn all(&self) -> &[Run] {
        &self.list[..self.n]
    }
}

/// Where the mixing thread let go of an instrument that the device's callback plays from there on
/// (D-056). By its place in the queue: in a loop the same frame of the song comes again and again.
pub(crate) struct HandOver {
    /// In frames; `u64::MAX` until it has let go.
    queue: AtomicU64,
    /// The song's frame there.
    frame: AtomicU64,
}

impl HandOver {
    pub(crate) fn new() -> HandOver {
        HandOver { queue: AtomicU64::new(u64::MAX), frame: AtomicU64::new(0) }
    }
    /// The mixing thread, at the first block it mixes without the instrument. False if it had let go before.
    pub(crate) fn let_go(&self, queue: u64, frame: u64) -> bool {
        let first = self.queue.load(Relaxed) == u64::MAX;
        if first {
            self.frame.store(frame, Relaxed);
            self.queue.store(queue, Release);
        }
        first
    }
    /// The callback: the place in the queue and the song's frame, once it has.
    pub(crate) fn done(&self) -> Option<(u64, u64)> {
        let q = self.queue.load(Acquire);
        (q != u64::MAX).then(|| (q, self.frame.load(Relaxed)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chaos::{Dice, Place, ok, run};

    #[test]
    fn the_loop_command_says_what_it_did() {
        let mut e = Engine::new();
        ok(&mut e, "track.add One");
        for (line, text, data) in [
            ("transport.loop", "No loop is set", json!({ "start": null, "end": null, "on": false })),
            ("transport.loop --state off", "No loop is set", json!({ "start": null, "end": null, "on": false })),
            ("transport.loop 4 12", "Looping beats 4 to 12", json!({ "start": 4.0, "end": 12.0, "on": true })),
            ("transport.loop --state off", "Loop off (beats 4 to 12)", json!({ "start": 4.0, "end": 12.0, "on": false })),
            ("transport.loop", "The loop is set to beats 4 to 12, and is off", json!({ "start": 4.0, "end": 12.0, "on": false })),
            ("transport.loop 1.5 2 --state off", "The loop is set to beats 1.5 to 2, and is off", json!({ "start": 1.5, "end": 2.0, "on": false })),
            ("transport.loop --state on", "Looping beats 1.5 to 2", json!({ "start": 1.5, "end": 2.0, "on": true })),
            ("transport.loop -3 2", "Looping beats 0 to 2", json!({ "start": 0.0, "end": 2.0, "on": true })),
            ("transport.loop 1 1.0001", "Looping beats 1 to 1.1. That is 50 ms, the shortest loop there is", json!({ "start": 1.0, "end": 1.1, "on": true })),
        ] {
            let r = ok(&mut e, line);
            assert_eq!((r.text.as_str(), &r.data), (text, &data), "{line}");
        }
        assert_eq!(e.sync(None)["loop"], json!({ "start": 1.0, "end": 1.1, "on": true }));
    }

    /// Whatever is typed: done or refused with its code, and what was set stays set.
    #[test]
    fn the_loop_command_takes_no_nonsense() {
        let mut e = Engine::new();
        let refused = |e: &mut Engine, line: &str, code: Code| {
            let was = e.lap;
            assert_eq!(run(e, line).unwrap_err().code, code, "{line}");
            assert_eq!(e.lap, was, "{line}: refused, and yet something changed");
        };
        refused(&mut e, "transport.loop --state on", Code::BadArgument);
        for _ in 0..2 {
            refused(&mut e, "transport.loop 4", Code::BadArgument);
            refused(&mut e, "transport.loop --end 4", Code::BadArgument);
            for line in ["transport.loop 4 4", "transport.loop 4 3", "transport.loop -4 0", "transport.loop 0 1e18", "transport.loop 1e18 2e18", "transport.loop -1e18 4"] {
                refused(&mut e, line, Code::ValueOutOfRange);
            }
            for line in ["transport.loop nan 4", "transport.loop 0 nan", "transport.loop 0 inf", "transport.loop a b", "transport.loop 1 2 perhaps"] {
                assert!(run(&mut e, line).is_err(), "{line}");
            }
            ok(&mut e, "transport.loop 1 2 on");
        }
    }

    /// It is this session's and this project's: nothing to save, to undo or to bring back after a crash.
    #[test]
    fn a_loop_is_no_change_to_the_song() {
        let at = Place::new("loop-no-change");
        let mut e = Engine::new();
        ok(&mut e, &format!("track.add One; project.save {}", at.q("Song")));
        let (first, steps) = (e.project().clone(), e.undo.len());
        ok(&mut e, "transport.loop 4 12; transport.loop --state off; transport.loop --state on");
        assert!(*e.project() == first && !e.is_dirty() && e.undo.len() == steps);
        let journal = std::fs::read_to_string(e.side().unwrap().join(crucible_project::JOURNAL_FILE)).unwrap_or_default();
        assert!(!journal.contains("loop"), "{journal}");
        ok(&mut e, "track.add Two; undo");
        assert!(e.lap.runs().is_some(), "undo has nothing to do with it");
        ok(&mut e, "project.save");
        ok(&mut e, &format!("project.open {}", at.q("Song")));
        assert!(e.sync(None)["loop"].is_null());
        e.close();
    }

    #[test]
    fn another_project_has_no_loop() {
        let mut e = Engine::new();
        ok(&mut e, "transport.loop 4 12; project.new --discard");
        assert_eq!((e.lap, ok(&mut e, "transport.loop").text.as_str()), (Lap::default(), "No loop is set"));
    }

    /// The bar before any place: as long as the song's own bar there, and the first click falls into its first
    /// frame when the place is on a beat, however the beats round.
    #[test]
    fn a_start_on_a_beat_never_loses_its_first_click() {
        let mut d = Dice(4_711);
        for _ in 0..20_000 {
            let p = Project {
                sample_rate: *d.of(&[44_100, 48_000, 88_200, 96_000, 192_000]),
                tempo_bpm: 20.0 + d.roll(979_001) as f64 / 1_000.0,
                time_signature: [1 + d.roll(32) as u8, *d.of(&[1u8, 2, 4, 8, 16, 32])],
                ..Project::default()
            };
            let (fpt, beat, bar) = (p.frames_per_tick(), crate::click::beat_ticks(p.time_signature[1]), i64::from(p.time_signature[0]));
            let k = d.roll(2_000) as i64;
            // As `transport.record --from` gets it, a beat in decimals: a frame beside it now and then.
            let from = (p.frame_at(k * beat) + d.roll(3) as i64 - 1).max(0) as u64;
            let hold = count_in(&p, from) as i64;
            assert_eq!(from as i64 - hold, frame_of((k - bar) * beat, fpt), "{} Hz, {} BPM, {:?}, beat {k}", p.sample_rate, p.tempo_bpm, p.time_signature);
            // From anywhere: as long as a bar, to the frame.
            let from = d.roll(10_000_000) as u64;
            let long = (bar * beat) as f64 * fpt;
            assert!((count_in(&p, from) as f64 - long).abs() <= 2.0, "{} is no bar of {long}", count_in(&p, from));
        }
    }
}
