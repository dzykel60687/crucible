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
//! The audio thread's side is `Tap`: a fixed queue it writes without allocating, locking or
//! waiting (the real-time rule). The engine empties it on every `transport.status` and at Stop.
//!
//! Portability: no OS-specific code.

use crate::Engine;
use crate::rack::{self, Key, Route};
use crucible_diagnostics::{self as diag, Code, DawError};
use crucible_plugin_host::Midi;
use crucible_project::{Note, PPQ};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

/// Messages a take can hold between two visits by the engine (20 a second while the window is
/// open): far more than hands and feet can send.
const ROOM: usize = 1 << 14;

/// The queue from the audio thread (the one writer, which never waits) to the engine (the one
/// reader): each key with the timeline frame at which it sounded.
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
    pub(crate) fn push(&self, frame: u64, k: &Key) {
        let h = self.head.load(Relaxed);
        if h - self.tail.load(Relaxed) >= self.buf.len() {
            self.lost.fetch_add(1, Relaxed);
            return;
        }
        let slot = &self.buf[h % self.buf.len()];
        slot.0.store(frame, Relaxed);
        slot.1.store(k.pack(), Relaxed);
        self.head.store(h + 1, std::sync::atomic::Ordering::Release);
    }

    /// The engine only: move what has arrived into `into`.
    fn drain(&self, into: &mut Vec<(u64, Key)>) {
        let h = self.head.load(std::sync::atomic::Ordering::Acquire);
        let mut t = self.tail.load(Relaxed);
        while t != h {
            let slot = &self.buf[t % self.buf.len()];
            into.push((slot.0.load(Relaxed), Key::unpack(slot.1.load(Relaxed))));
            t += 1;
        }
        self.tail.store(t, Relaxed);
    }
}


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
}

impl Take {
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

/// Start a take at timeline frame `from`. Refused when no instrument is loaded: there would be
/// nothing to hear the keys and no track to put them on.
pub(crate) fn begin(e: &mut Engine, tap: &Tap, from: u64) -> Result<(), DawError> {
    if !e.rack.any_loaded() {
        return Err(DawError::new(Code::NothingToRecord, "no instrument is loaded. Give a track an instrument; then Record takes what the keyboards play on it."));
    }
    let mut old = Vec::new();
    tap.drain(&mut old); // nothing from before this take
    tap.lost.store(0, Relaxed);
    e.take = Some(Take { from, heard: Vec::new(), routes: e.rack.routes(&e.project), presses: 0, last: from });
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
    let now = fresh.last().map_or(now, |(f, _)| now.max(*f));
    for (frame, k) in fresh {
        t.presses += usize::from(k.midi.status & 0xF0 == 0x90 && k.midi.b > 0);
        t.last = t.last.max(frame);
        for i in 0..t.routes.len() {
            let (id, route) = t.routes[i];
            if route.hears(id, &k) {
                t.note(id, frame, k.midi);
            }
        }
    }
    let routes = e.rack.routes(&e.project);
    if routes != t.routes {
        for (id, was) in std::mem::replace(&mut t.routes, routes) {
            if !t.routes.contains(&(id, was)) {
                // Its instrument lets go of the keys and the pedal there (`InstSource::release_keys`).
                t.note(id, now, rack::control(0, rack::PEDAL));
                t.note(id, now, rack::control(0, rack::ALL_OFF));
            }
        }
    }
}

/// The audio thread stops noting keys; what it noted is collected. The take itself stays in the
/// engine until `finish`.
pub(crate) fn close(e: &mut Engine, tap: &Tap, now: u64) -> u64 {
    tap.on.store(false, Relaxed);
    poll(e, tap, now);
    tap.lost.swap(0, Relaxed)
}

/// What one track heard of a take, as notes relative to `start_tick`.
#[derive(Default)]
struct Heard {
    notes: Vec<Note>,
    /// Messages that are neither notes nor the sustain pedal.
    left_out: usize,
}

/// Turn messages into notes. `events` holds (tick from the clip's start, message) in the order
/// they arrived; `end` is the tick at which the take stopped.
fn notes(events: &[(i64, Midi)], end: i64) -> Heard {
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
/// `None` when no take was running.
pub(crate) fn finish(e: &mut Engine, at: u64, lost: u64) -> Option<(String, serde_json::Value)> {
    let take = e.take.take()?;
    let (start, end, tracks) = heard(e, &take, at);
    let (mut made, mut said, mut left_out): (Vec<serde_json::Value>, _, _) = (Vec::new(), Vec::new(), 0);
    for (t, heard) in &tracks {
        left_out += heard.left_out;
        if heard.notes.is_empty() {
            continue;
        }
        // The clip runs from where recording began to where it stopped, a beat at least.
        let length = (end - start).max(heard.notes.iter().map(|n| n.start + n.length).max().unwrap_or(0)).max(PPQ);
        let text: Vec<String> = heard.notes.iter().map(|n| format!("{}:{}:{}:{}", n.pitch, n.start, n.length, n.velocity)).collect();
        // `--ppq` says what the notes' ticks are, so the crash journal replays them right even
        // if a later build counts ticks differently (format 10 did, D-050).
        // `--join`: however many tracks heard it, a take is one undo step.
        let join = if made.is_empty() { "off" } else { "on" };
        let tokens = ["clip.take".to_string(), format!("#{}", t.id), crate::clips::beats(start).to_string(), crate::clips::beats(length).to_string(), text.join(","), "--ppq".to_string(), PPQ.to_string(), "--join".to_string(), join.to_string()].map(crate::command::Token::from);
        match e.execute(&tokens) {
            Ok(r) => {
                said.push(format!("{} on {}", crate::clips::plural(heard.notes.len(), "note"), t.name));
                made.push(json!({ "track": t.id, "clip": r.data["id"], "notes": heard.notes.len() }));
            }
            Err(err) => {
                diag::error(err.code, format!("the take for track '{}' could not be kept: {}", t.name, err.message));
                said.push(format!("the notes for {} could not be kept ({err})", t.name));
            }
        }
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

    #[test]
    fn the_tap_keeps_order_and_counts_what_does_not_fit() {
        let tap = Tap::new();
        let key = |n: u8| Key { track: 3, source: 2, midi: m(0x90, n, 100) };
        for i in 0..ROOM + 5 {
            tap.push(i as u64, &key((i % 128) as u8));
        }
        let mut got = Vec::new();
        tap.drain(&mut got);
        assert_eq!(got.len(), ROOM);
        assert!(got.iter().enumerate().all(|(i, (f, k))| *f == i as u64 && k.track == 3 && k.source == 2 && k.midi.a == (i % 128) as u8 && k.midi.status == 0x90));
        assert_eq!(tap.lost.load(Relaxed), 5);
        tap.push(7, &key(1));
        got.clear();
        tap.drain(&mut got);
        assert_eq!(got.len(), 1, "room again once it has been emptied");
    }
}
