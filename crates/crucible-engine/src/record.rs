//! Recording what the keyboards play (D-047).
//!
//! While the song runs and recording is on, every key that reaches the instruments is also
//! noted with the place in the song at which it sounded. Stop turns the keys into notes and puts
//! them on the timeline as one MIDI clip per track that heard them, through `clip.take`: a
//! command like any other, so a take is one undo step and survives a crash in the journal.
//!
//! What is recorded is what was heard. A key sounds at the start of the driver buffer it arrives
//! in (`play.rs`, `Stage`), and that is where its note is put, to the nearest tick (about half a
//! millisecond at 120 BPM). Playing the clip back gives the performance as it sounded.
//!
//! Clips hold notes only. The sustain pedal is recorded into the notes' lengths: a key let go
//! while the pedal is down lasts until the pedal comes up. Pitch bend, the mod wheel and
//! aftertouch are not recorded yet, and the take says how many such messages it left out.
//!
//! While a take runs it is written into the crash journal once a second (`write_down`, 2026-12-28), and a
//! project that is opened after a crash gets a clip of what was played (`bring_back`). Until then a
//! take was in memory only until Stop, and a plugin that crashed took all of it along.
//!
//! The audio thread's side is `Tap`: a fixed queue it writes without allocating, locking or
//! waiting (the real-time rule). The engine empties it four times a second (`Engine::tend`), at every
//! `transport.status` and at Stop.
//!
//! While a bar is counted in (Q31) the take waits: what is played then is heard and not recorded, but for a
//! key struck a hair early, or held into the song (`Take::settle`).
//!
//! Portability: no OS-specific code.

use crate::Engine;
use crate::rack::{self, Key, Route};
use crucible_diagnostics::{self as diag, Code, DawError};
use crucible_plugin_host::Midi;
use crucible_project::{Note, PPQ, TAKE, TAKE_END};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Messages a take can hold between two visits by the engine (20 a second while the window is
/// open, four without it): far more than hands and feet can send.
const ROOM: usize = 1 << 14;

/// The queue from the audio thread (the one writer, which never waits) to the engine (the one
/// reader): each key with the timeline frame at which it sounded. In a count before the start of the song
/// that is below 0.
pub(crate) struct Tap {
    on: AtomicBool,
    buf: Box<[(AtomicU64, AtomicU64)]>,
    head: AtomicUsize,
    tail: AtomicUsize,
    lost: AtomicU64,
}

impl Tap {
    pub(crate) fn new() -> Tap {
        Tap { on: AtomicBool::new(false), buf: (0..ROOM).map(|_| (AtomicU64::new(0), AtomicU64::new(0))).collect(), head: AtomicUsize::new(0), tail: AtomicUsize::new(0), lost: AtomicU64::new(0) }
    }

    pub(crate) fn is_on(&self) -> bool {
        self.on.load(Relaxed)
    }

    /// The audio thread only. A full queue drops the message and counts it.
    pub(crate) fn push(&self, frame: i64, k: &Key) {
        let h = self.head.load(Relaxed);
        if h - self.tail.load(Relaxed) >= self.buf.len() {
            self.lost.fetch_add(1, Relaxed);
            return;
        }
        let slot = &self.buf[h % self.buf.len()];
        slot.0.store(frame as u64, Relaxed); // its bits
        slot.1.store(k.pack(), Relaxed);
        self.head.store(h + 1, std::sync::atomic::Ordering::Release);
    }

    /// The engine only: move what has arrived into `into`.
    fn drain(&self, into: &mut Vec<(i64, Key)>) {
        let h = self.head.load(std::sync::atomic::Ordering::Acquire);
        let mut t = self.tail.load(Relaxed);
        while t != h {
            let slot = &self.buf[t % self.buf.len()];
            into.push((slot.0.load(Relaxed) as i64, Key::unpack(slot.1.load(Relaxed))));
            t += 1;
        }
        self.tail.store(t, Relaxed);
    }
}

/// A key struck so little before the start is meant for the start (never more than half a beat).
const EARLY_SECONDS: f64 = 0.15;

/// A take in progress: where in the song it began and what each track heard since.
pub(crate) struct Take {
    pub from: u64,
    /// By track id, each message with its frame. A key belongs to the tracks that heard it when
    /// it was played: until 2026-12-22 that was decided at Stop, so moving the keyboards to
    /// another track mid-take moved all of the take there.
    heard: Vec<(u32, Vec<(u64, Midi)>)>,
    /// What the keyboards played at the last visit.
    routes: Vec<(u32, Route)>,
    presses: usize,
    last: u64,
    /// The bar before it is still being counted. What each track hears until then, and how many frames
    /// before the start count as the start.
    pub counting: bool,
    early: Vec<(u32, i64, Midi)>,
    hair: i64,
    /// Keys struck that little early which are down still: track, key, and how many frames early.
    hasty: Vec<(u32, u8, i64)>,
    /// How many messages of each in `heard` are in the crash journal, and since when.
    written: Vec<usize>,
    wrote: Instant,
}

impl Take {
    pub(crate) fn new(from: u64, routes: Vec<(u32, Route)>) -> Take {
        Take { from, heard: Vec::new(), routes, presses: 0, last: from, counting: false, early: Vec::new(), hair: 0, hasty: Vec::new(), written: Vec::new(), wrote: Instant::now() }
    }

    /// The song begins: of what each track heard in the count, the pedal that is down now is in the take, and
    /// each key that is down still or went down just before: from the start on, and as long as it was held
    /// (`place` sees to those that are down still).
    fn settle(&mut self) {
        // A key's last press, and where it was let go.
        type Press = (i64, Midi, Option<(i64, Midi)>);
        self.counting = false;
        let (from, hair) = (self.from as i64, self.hair);
        let mut rest = std::mem::take(&mut self.early);
        while let Some(track) = rest.first().map(|e| e.0) {
            let mut keys: [Option<Press>; 128] = [None; 128];
            let mut pedal = None;
            rest.retain(|&(id, at, m)| {
                if id == track {
                    let (key, value) = (&mut keys[usize::from(m.a & 127)], m.b & 127);
                    match m.status & 0xF0 {
                        0x90 if value > 0 => *key = Some((at, m, None)),
                        0x80 | 0x90 => {
                            if let Some((_, _, up @ None)) = key {
                                *up = Some((at, m));
                            }
                        }
                        0xB0 if m.a == rack::PEDAL => pedal = (value >= 64).then_some(m),
                        0xB0 if m.a == rack::ALL_OFF => {
                            for (_, down, up) in keys.iter_mut().flatten().filter(|k| k.2.is_none()) {
                                *up = Some((at, Midi { offset: 0, status: 0x80 | down.channel(), a: down.a, b: 0 }));
                            }
                        }
                        _ => {}
                    }
                }
                id != track
            });
            if let Some(m) = pedal {
                self.note(track, self.from, m);
            }
            let mut struck = 0;
            for (at, down, up) in keys.into_iter().flatten().filter(|k| k.2.is_none() || k.0 >= from - hair) {
                self.note(track, self.from, down);
                if let Some((until, m)) = up {
                    let end = self.from + (until - at).max(0) as u64;
                    self.last = self.last.max(end);
                    self.note(track, end, m);
                } else if at >= from - hair {
                    self.hasty.push((track, down.a, from - at));
                }
                struck += 1;
            }
            self.presses = self.presses.max(struck); // the same keys, if several tracks hear them
        }
    }

    /// Where a message of the song that `track` heard at `frame` is noted: there. But a key struck a hair early
    /// and let go right after the start is as long as it was held, up to that hair. With its real end alone 100 ms
    /// struck 95 ms early were a note of 5, which nobody hears.
    fn place(&mut self, track: u32, frame: u64, m: Midi) -> u64 {
        if !matches!(m.status & 0xF0, 0x80 | 0x90) {
            return frame;
        }
        let Some(i) = self.hasty.iter().position(|k| (k.0, k.1) == (track, m.a)) else { return frame };
        let before = self.hasty.swap_remove(i).2;
        if m.status & 0xF0 == 0x90 && m.b > 0 {
            return frame; // struck again
        }
        let held = (frame - self.from) as i64 + before;
        frame.max(self.from + held.min(self.hair) as u64)
    }

    /// The latest place in the song a key was noted at, or where the take began.
    pub(crate) fn last(&self) -> u64 {
        self.last
    }

    /// Keys pressed so far.
    pub(crate) fn presses(&self) -> usize {
        self.presses
    }

    fn note(&mut self, track: u32, frame: u64, m: Midi) {
        match self.heard.iter_mut().find(|(id, _)| *id == track) {
            Some((_, events)) => events.push((frame, m)),
            None => self.heard.push((track, vec![(frame, m)])),
        }
    }
}

/// Refused when no instrument is loaded: there would be nothing to hear the keys and no track to put
/// them on. Somebody with a guitar was told to load an instrument (until 2026-12-28).
pub(crate) fn possible(e: &Engine) -> Result<(), DawError> {
    if e.rack.any_loaded() {
        return Ok(());
    }
    Err(DawError::new(Code::NothingToRecord, if e.project.tracks.iter().any(|t| !t.sound_in.is_empty()) {
        "recording a guitar or a microphone is not built yet: that input is heard, not kept. Record takes what MIDI keyboards play on a track with an instrument."
    } else {
        "no instrument is loaded. Give a track an instrument; then Record takes what the keyboards play on it."
    }))
}

/// Start a take at timeline frame `from`; `counting`: when the bar before it has been counted.
pub(crate) fn begin(e: &mut Engine, tap: &Tap, from: u64, counting: bool) -> Result<(), DawError> {
    possible(e)?;
    let mut old = Vec::new();
    tap.drain(&mut old); // nothing from before this take
    tap.lost.store(0, Relaxed);
    let beat = crate::click::beat_ticks(e.project.time_signature[1]) as f64 * e.project.frames_per_tick();
    let hair = (EARLY_SECONDS * f64::from(e.project.sample_rate)).min(beat / 2.0) as i64;
    e.take = Some(Take { counting, hair, ..Take::new(from, e.rack.routes(&e.project)) });
    tap.on.store(true, Relaxed);
    diag::event("RECORD", format!("did: started recording the keyboards at frame {from}"));
    Ok(())
}

/// Collect the keys that have arrived since the last visit, and give each to the tracks that
/// heard it. `now` is where the song is. Called on every `transport.status` and after every
/// command, so a key and a change of who hears it stay in order.
pub(crate) fn poll(e: &mut Engine, tap: &Tap, now: u64) {
    let Some(t) = &mut e.take else { return };
    let mut fresh = Vec::new();
    tap.drain(&mut fresh);
    let now = fresh.last().map_or(now, |(f, _)| now.max((*f).max(0) as u64));
    for (frame, k) in fresh {
        if t.counting && frame >= t.from as i64 {
            t.settle();
        }
        // A loop that had turned already when Record was pressed is mixed again from there: a key before that
        // place is one at the start.
        let at = frame.max(t.from as i64) as u64;
        if !t.counting {
            t.presses += usize::from(k.midi.status & 0xF0 == 0x90 && k.midi.b > 0);
            t.last = t.last.max(at);
        }
        for i in 0..t.routes.len() {
            let (id, route) = t.routes[i];
            if !route.hears(id, &k) {
                continue;
            }
            if t.counting {
                t.early.push((id, frame, k.midi));
            } else {
                let at = t.place(id, at, k.midi);
                t.last = t.last.max(at);
                t.note(id, at, k.midi);
            }
        }
    }
    // Before a change of who hears them: what is held over the start is held until then.
    if t.counting && now > t.from {
        t.settle();
    }
    let routes = e.rack.routes(&e.project);
    if routes != t.routes {
        let early = t.early.last().map_or(i64::MIN, |k| k.1);
        for (id, was) in std::mem::replace(&mut t.routes, routes) {
            if !t.routes.contains(&(id, was)) {
                // Its instrument lets go of the keys and the pedal there (`InstSource::release_keys`).
                for m in [rack::control(0, rack::PEDAL), rack::control(0, rack::ALL_OFF)] {
                    if t.counting { t.early.push((id, early, m)) } else { t.note(id, now, m) }
                }
            }
        }
    }
    if t.wrote.elapsed() >= Duration::from_secs(1) {
        write_down(e, false);
    }
}

/// The audio thread stops noting keys; what it noted is collected, and written down: whoever calls
/// this lets go of the device next, and a driver whose hardware has gone may never come back from that.
/// The take itself stays in the engine until `finish`.
pub(crate) fn close(e: &mut Engine, tap: &Tap, now: u64) -> u64 {
    tap.on.store(false, Relaxed);
    poll(e, tap, now);
    write_down(e, false);
    tap.lost.swap(0, Relaxed)
}

/// What was heard since the last time as lines for the crash journal, one for each track; `all`: since
/// the take began. Every message ends in a comma, so one that was cut off is told apart.
pub(crate) fn lines(take: &mut Option<Take>, all: bool) -> Vec<String> {
    let Some(t) = take else { return Vec::new() };
    t.wrote = Instant::now();
    if all {
        t.written.clear();
    }
    t.written.resize(t.heard.len(), 0);
    let mut lines = Vec::new();
    for ((track, events), done) in t.heard.iter().zip(&mut t.written) {
        if events.len() > *done {
            let new: String = events[*done..].iter().map(|(f, m)| format!("{f}:{}:{}:{},", m.status, m.a, m.b)).collect();
            lines.push(format!("{TAKE}{} {track} {new}", t.from));
            *done = events.len();
        }
    }
    lines
}

/// Write it into the journal. One that had stopped begins again with the first line, and then holds the
/// whole take (`journal_anew`); one that stops here begins again with whatever is written next, also with
/// all of it. (Until 2026-12-28 it was begun again here, by a line that failed: on a full disk for ever.)
pub(crate) fn write_down(e: &mut Engine, all: bool) {
    for l in lines(&mut e.take, all) {
        let no = e.journal_no;
        e.write_journal(&l);
        if e.journal_no != no || e.journal.is_none() {
            break;
        }
    }
}

/// A line of a crash journal that `lines` made, or `finish` at the take's end. False if there is damage
/// in it: what can be read of it counts all the same.
pub(crate) fn read_back(take: &mut Option<Take>, line: &str) -> bool {
    let text = line.strip_prefix(TAKE).unwrap_or(line);
    if text == TAKE_END {
        *take = None; // what came of it is in the journal already
        return true;
    }
    let mut words = text.splitn(3, ' ');
    let (Some(Ok(from)), Some(Ok(track))) = (words.next().map(str::parse::<u64>), words.next().map(str::parse::<u32>)) else { return false };
    let mut events: Vec<&str> = words.next().unwrap_or_default().split(',').collect();
    let mut whole = events.pop() == Some("") && !events.is_empty(); // nothing comes after the last comma
    for m in events {
        let n: Option<Vec<u64>> = m.split(':').map(|x| x.parse().ok()).collect();
        match n.as_deref() {
            Some(&[frame, status, a, b]) if status.max(a).max(b) < 256 && frame >= from => {
                let t = take.get_or_insert_with(|| Take::new(from, Vec::new()));
                t.last = t.last.max(frame);
                t.note(track, frame, Midi { offset: 0, status: status as u8, a: a as u8, b: b as u8 });
            }
            _ => whole = false,
        }
    }
    whole
}

/// The program ended in the middle of this take: it becomes clips now, as Stop would have made them.
/// What to tell the person, if there was a note in it.
pub(crate) fn bring_back(e: &mut Engine, take: Take) -> Option<String> {
    let at = take.last;
    e.take = Some(Take { written: vec![1], ..take });
    let (text, data) = finish(e, at, 0)?;
    let any = data["clips"].as_array().is_some_and(|c| !c.is_empty());
    any.then(|| format!("Crucible ended in the middle of a take. {} came back.", text.lines().next().unwrap_or_default().replacen("Recorded ", "", 1)))
}

/// What one track heard of a take, as notes relative to `start_tick`.
#[derive(Default)]
pub(crate) struct Heard {
    pub notes: Vec<Note>,
    /// Messages that are neither notes nor the sustain pedal.
    pub left_out: usize,
}

/// Turn messages into notes. `events` holds (tick from the clip's start, message) in the order
/// they arrived; `end` is the tick at which the take stopped.
pub(crate) fn notes(events: &[(i64, Midi)], end: i64) -> Heard {
    let mut h = Heard::default();
    // Per key: when it went down and how hard; and whether only the pedal still holds it.
    let mut down: [Option<(i64, u8)>; 128] = [None; 128];
    let mut by_pedal = [false; 128];
    let mut pedal = false;
    let close = |h: &mut Heard, pitch: usize, (start, velocity): (i64, u8), at: i64| {
        h.notes.push(Note { pitch: pitch as u8, start, length: (at - start).max(1), velocity });
    };
    for (at, m) in events {
        let (pitch, value) = (usize::from(m.a & 127), m.b & 127);
        match m.status & 0xF0 {
            0x90 if value > 0 => {
                // Struck again while still sounding: the earlier note ends here.
                if let Some(was) = down[pitch].take() {
                    close(&mut h, pitch, was, *at);
                }
                (down[pitch], by_pedal[pitch]) = (Some((*at, value.max(1))), false);
            }
            0x80 | 0x90 => {
                if pedal {
                    by_pedal[pitch] = down[pitch].is_some();
                } else if let Some(was) = down[pitch].take() {
                    close(&mut h, pitch, was, *at);
                }
            }
            // The sustain pedal: keys let go while it is down last until it comes up.
            0xB0 if m.a == rack::PEDAL => {
                pedal = value >= 64;
                if !pedal {
                    for p in 0..128 {
                        if std::mem::take(&mut by_pedal[p])
                            && let Some(was) = down[p].take()
                        {
                            close(&mut h, p, was, *at);
                        }
                    }
                }
            }
            // All notes off: every key goes up; what the pedal holds goes on. Some keyboards send
            // it whenever the last key is let go.
            0xB0 if m.a == rack::ALL_OFF => {
                for (p, key) in down.iter_mut().enumerate() {
                    if pedal {
                        by_pedal[p] = key.is_some();
                    } else if let Some(was) = key.take() {
                        close(&mut h, p, was, *at);
                    }
                }
            }
            _ => h.left_out += 1,
        }
    }
    for (p, key) in down.iter_mut().enumerate() {
        if let Some(was) = key.take() {
            close(&mut h, p, was, end);
        }
    }
    h.notes.sort_by_key(|n| (n.start, n.pitch));
    // A key struck a hair early keeps its length from the start of the take on (`Take::settle`). Struck again
    // before that is over, it ends there: with two notes on one key the first to end would cut the other off.
    let mut next = [i64::MAX; 128];
    for n in h.notes.iter_mut().rev() {
        let next = &mut next[usize::from(n.pitch)];
        n.length = n.length.min(*next - n.start);
        *next = n.start;
    }
    h.notes.retain(|n| n.length > 0);
    h
}

/// What each track heard of a take, as notes in ticks from the take's start tick. Keys still down
/// end at `at`. Tracks that heard nothing are left out, and one that was removed meanwhile (undo
/// brings it back, and what it heard with it).
fn heard(e: &Engine, take: &Take, at: u64) -> (i64, i64, Vec<(crucible_project::Track, Heard)>) {
    let fpt = e.project.frames_per_tick();
    let tick = |frame: u64| (frame as f64 / fpt).round() as i64;
    let (start, end) = ((take.from as f64 / fpt).floor() as i64, tick(at.max(take.from)));
    let mut out = Vec::new();
    for t in &e.project.tracks {
        let Some((_, events)) = take.heard.iter().find(|(id, _)| *id == t.id) else { continue };
        let mine: Vec<(i64, Midi)> = events.iter().map(|(f, m)| ((tick(*f) - start).max(0), *m)).collect();
        let h = notes(&mine, (end - start).max(1));
        if !h.notes.is_empty() || h.left_out > 0 {
            out.push((t.clone(), h));
        }
    }
    (start, end, out)
}

/// The take so far, for the window to draw while it records (Dzyan, 2026-11-29: "it should show
/// the notes played right away"): per track, each note as [pitch, start beat, length in beats,
/// velocity], song time. The latest 4,000 per track.
pub(crate) fn so_far(e: &Engine, at: u64) -> serde_json::Value {
    let Some(take) = &e.take else { return serde_json::Value::Null };
    let (start, _, tracks) = heard(e, take, at);
    let beats = crate::clips::beats;
    json!(tracks.iter().map(|(t, h)| {
        let skip = h.notes.len().saturating_sub(4_000);
        json!({ "id": t.id, "notes": h.notes.iter().skip(skip).map(|n| json!([n.pitch, beats(start + n.start), beats(n.length), n.velocity])).collect::<Vec<_>>() })
    }).collect::<Vec<_>>())
}

/// End the take at timeline frame `at`: one new MIDI clip on every track whose instrument heard
/// notes, each through `clip.take`. Returns what to tell the person and the reply's data, or
/// `None` when no take was running, or it was only counted in so far.
pub(crate) fn finish(e: &mut Engine, at: u64, lost: u64) -> Option<(String, serde_json::Value)> {
    let take = e.take.take().filter(|t| !t.counting)?;
    let written = take.written.iter().any(|n| *n > 0);
    let (start, end, tracks) = heard(e, &take, at);
    let (mut made, mut said): (Vec<serde_json::Value>, _) = (Vec::new(), Vec::new());
    let left_out: usize = tracks.iter().map(|(_, h)| h.left_out).sum();
    // More notes than a clip holds go into several, one after the other. (Until 2026-12-28 such a
    // take was refused whole, and lost: three hours of steady playing.)
    const MOST: usize = crate::clips::MAX_NOTES;
    for (t, k, notes, last) in tracks.iter().flat_map(|(t, h)| h.notes.chunks(MOST).enumerate().map(move |(k, n)| (t, k, n, (k + 1) * MOST >= h.notes.len()))) {
        // The clip runs from where recording began to where it stopped, a beat at least.
        let from = if k == 0 { 0 } else { notes[0].start };
        let until = if last { end - start } else { 0 };
        let length = (notes.iter().map(|n| n.start + n.length).max().unwrap_or(0).max(until) - from).max(PPQ);
        let text: Vec<String> = notes.iter().map(|n| format!("{}:{}:{}:{}", n.pitch, n.start - from, n.length, n.velocity)).collect();
        // `--ppq` says what the notes' ticks are, so the crash journal replays them right even
        // if a later build counts ticks differently (format 10 did, D-050).
        // `--join`: however many tracks heard it, a take is one undo step.
        let join = if made.is_empty() { "off" } else { "on" };
        let tokens = ["clip.take".to_string(), format!("#{}", t.id), crate::clips::beats(start + from).to_string(), crate::clips::beats(length).to_string(), text.join(","), "--ppq".to_string(), PPQ.to_string(), "--join".to_string(), join.to_string()].map(crate::command::Token::from);
        match e.execute(&tokens) {
            Ok(r) => {
                said.push(format!("{} on {}", crate::clips::plural(notes.len(), "note"), t.name));
                made.push(json!({ "track": t.id, "clip": r.data["id"], "notes": notes.len() }));
            }
            Err(err) => {
                diag::error(err.code, format!("the take for track '{}' could not be kept: {}", t.name, err.message));
                said.push(format!("the notes for {} could not be kept ({err})", t.name));
            }
        }
    }
    if written {
        e.write_journal(&format!("{TAKE}{TAKE_END}"));
    }
    let mut text = if said.is_empty() { "Recorded nothing: no key was played".to_string() } else { format!("Recorded {}", said.join(", ")) };
    if left_out > 0 {
        text.push_str(&format!("\nNot recorded: {left_out} pitch-bend, wheel or pressure messages. Clips hold notes and the sustain pedal for now."));
    }
    if lost > 0 {
        diag::warn(Code::NothingToRecord, format!("{lost} keyboard messages arrived faster than the take could hold them and were not recorded"));
        text.push_str(&format!("\n{lost} messages arrived faster than the take could hold them and were not recorded."));
    }
    diag::event("RECORD", format!("did: stopped recording at frame {at} | {}", text.replace('\n', " | ")));
    Some((text, json!({ "clips": made, "left_out": left_out, "lost": lost })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(status: u8, a: u8, b: u8) -> Midi {
        Midi { offset: 0, status, a, b }
    }

    /// Keys become notes; a key struck again ends the earlier note; the pedal carries released
    /// keys until it comes up; a key still down at Stop ends there; other messages are counted.
    #[test]
    fn keys_and_the_pedal_become_notes() {
        let ev = [
            (0, m(0x90, 60, 100)),
            (480, m(0x80, 60, 0)),
            (480, m(0x90, 64, 90)),
            (600, m(0x90, 64, 80)), // struck again
            (700, m(0x90, 64, 0)),  // a release sent as a press with no velocity
            (800, m(0xB0, 64, 127)), // pedal down
            (900, m(0x90, 67, 70)),
            (1000, m(0x80, 67, 0)), // let go, held by the pedal
            (1100, m(0xE0, 0, 64)), // pitch bend: not recorded
            (1500, m(0xB0, 64, 0)), // pedal up: 67 ends here
            (1600, m(0x91, 72, 60)), // channel 2, still down at the end
        ];
        let h = notes(&ev, 2000);
        let got: Vec<(u8, i64, i64, u8)> = h.notes.iter().map(|n| (n.pitch, n.start, n.length, n.velocity)).collect();
        assert_eq!(got, [(60, 0, 480, 100), (64, 480, 120, 90), (64, 600, 100, 80), (67, 900, 600, 70), (72, 1600, 400, 60)]);
        assert_eq!(h.left_out, 1);
        assert!(notes(&[], 100).notes.is_empty());
        // The keyboards leave the track: every key ends there, the pedal's too.
        let off = m(0xB0, rack::ALL_OFF, 0);
        let ends = |ev: &[(i64, Midi)]| -> Vec<(u8, i64, i64)> { notes(ev, 2000).notes.iter().map(|n| (n.pitch, n.start, n.length)).collect() };
        let ev = [(0, m(0xB0, 64, 127)), (10, m(0x90, 60, 100)), (20, m(0x80, 60, 0)), (30, m(0x90, 62, 90)), (50, m(0xB0, 64, 0)), (50, off), (70, m(0x80, 62, 0)), (80, m(0x90, 65, 60)), (90, m(0x80, 65, 0))];
        assert_eq!(ends(&ev), [(60, 10, 40), (62, 30, 20), (65, 80, 10)]);
        // A keyboard's own "all notes off" lets go of its keys and leaves the pedal down.
        let ev = [(0, m(0xB0, 64, 127)), (10, m(0x90, 60, 100)), (50, off), (90, m(0xB0, 64, 0))];
        assert_eq!(ends(&ev), [(60, 10, 80)]);
    }

    /// A take of more notes than one clip holds loses none of them, and is one undo step.
    #[test]
    fn a_very_long_take_is_kept_whole() {
        let mut e = Engine::new();
        let mut run = |line: &str| e.execute(&crate::command::split_statements(line).unwrap()[0]).unwrap();
        run("track.add Keys");
        let many = crate::clips::MAX_NOTES + 7;
        // A key down and up every 100 frames, a new one struck before the last has ended.
        let events = (0..many as u64).flat_map(|k| [(k * 100, m(0x90, 60 + (k % 2) as u8, 99)), (k * 100 + 120, m(0x80, 60 + (k % 2) as u8, 0))]).collect();
        e.take = Some(Take { heard: vec![(1, events)], presses: many, ..Take::new(0, Vec::new()) });
        let (text, data) = finish(&mut e, many as u64 * 100, 0).unwrap();
        let held: Vec<usize> = e.project().clips.iter().map(|c| match &c.content { crucible_project::Content::Midi { notes } => notes.len(), _ => 0 }).collect();
        assert_eq!((held, data["clips"].as_array().unwrap().len()), (vec![many - 7, 7], 2), "{text}");
        let c = &e.project().clips[1];
        assert_eq!(e.project().frame_at(c.start), (many as i64 - 7) * 100, "the rest begins where its first note was played");
        e.execute(&["undo".into()]).unwrap();
        assert!(e.project().clips.is_empty(), "one undo step");
    }

    #[test]
    fn the_tap_keeps_order_and_counts_what_does_not_fit() {
        let tap = Tap::new();
        let key = |n: u8| Key { track: 3, source: 2, midi: m(0x90, n, 100) };
        for i in 0..ROOM + 5 {
            tap.push(i as i64, &key((i % 128) as u8));
        }
        let mut got = Vec::new();
        tap.drain(&mut got);
        assert_eq!(got.len(), ROOM);
        assert!(got.iter().enumerate().all(|(i, (f, k))| *f == i as i64 && k.track == 3 && k.source == 2 && k.midi.a == (i % 128) as u8 && k.midi.status == 0x90));
        assert_eq!(tap.lost.load(Relaxed), 5);
        tap.push(7, &key(1));
        got.clear();
        tap.drain(&mut got);
        assert_eq!(got.len(), 1, "room again once it has been emptied");
    }
}
