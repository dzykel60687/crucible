//! Instruments (D-044): the plugins tracks have, and the keyboards that play them.
//!
//! The project says which plugin a track has (`Track::instrument`, by class id). This module
//! keeps the loaded plugins in step with that after every command (`sync`), so undo, redo, open
//! and crash recovery need nothing special: they change the project and the plugins follow.
//!
//! Three kinds of thread meet here:
//!
//! - **The main thread** (the one that runs the program's windows) makes every plugin call that
//!   is not sound: load, settings, the plugin's own window, unload. VST3 requires it
//!   (`12-known-daw-problems.md` P3). Commands run on another thread in the window program, so
//!   they hand those calls over (`Rack::on_main`) and wait. The command-line program runs
//!   commands on its main thread and calls straight through.
//! - **The audio device's thread** makes the sound: `InstSource::fill`, called from the mixer's
//!   `render`. Keys reach it through a queue (`Keys`), notes in clips through a list built when
//!   the project changes. It never allocates, and never waits (see `crucible-plugin-host`'s
//!   `instance.rs` for the one bounded try it makes for the plugin).
//! - **MIDI input threads**, one per keyboard, put what is played into that queue.
//!
//! Which track the keyboards play is not part of the project: like the play position, it is
//! where the person is working now (`track.live`). Which keyboard and channel a track listens
//! to is (`track.input`).
//!
//! Portability: no OS code. Plugins come from `crucible-plugin-host`, keyboards from
//! `crucible-midi-io` (seams).

use crate::command::{Args, Kind, Reply, Spec, opt, req};
use crate::laps::HandOver;
use crate::{Effect, Engine};
use crucible_diagnostics::{self as diag, Code, DawError};
use crucible_midi_io as midi;
use crucible_plugin_host::{self as host, catalog};
use crucible_project::{Content, Instrument, PPQ, Project, States, Track};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

/// The largest block a plugin is asked for while playing live. The device's requests are cut
/// into pieces of this size.
pub(crate) const LIVE_BLOCK: usize = 1024;
/// How long an instrument is given, at least, to ring out after its last note when a whole song
/// is exported. If it still sounds then, the export plays on until it is silent (`audio.rs`,
/// `RING_FLOOR`).
const RELEASE_SECONDS: f64 = 2.0;
/// Seconds a plugin gets to describe itself when the person points at its file.
const PROBE_SECONDS: u64 = 60;

/// How a front end lets the engine run something on the main thread.
pub type MainThread = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// Set when the program is closing, so nothing waits for a main thread that has stopped listening.
static CLOSING: AtomicBool = AtomicBool::new(false);

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "plugin.list",
        args: &[opt("all", Kind::Bool, "effects and everything else too, not only instruments")],
        help: "The plugins found on this machine at the last scan.",
        effect: Effect::Read,
        run: plugin_list,
    },
    Spec {
        name: "plugin.scan",
        args: &[
            opt("all", Kind::Bool, "ask every plugin again, not only new and changed ones"),
            opt("retry", Kind::Bool, "ask the ones that could not be read again too"),
            opt("timeout", Kind::Int, "seconds allowed per plugin (default 60)"),
        ],
        help: "Look for VST3 plugins in the system's plugin folders and ask each new one what it is.",
        effect: Effect::System,
        run: plugin_scan,
    },
    Spec {
        name: "plugin.folder",
        args: &[req("folder", Kind::Text, "a folder that holds plugins, or one plugin's .vst3")],
        help: "Also look for plugins in this folder, now and at every later scan.",
        effect: Effect::System,
        run: plugin_folder,
    },
    Spec {
        name: "instrument.set",
        args: &[crate::TRACK, req("plugin", Kind::Text, "a plugin's name or part of it, its class id, or the path of a .vst3")],
        help: "Give a track an instrument plugin and let the keyboards play it.",
        effect: Effect::Edit,
        run: instrument_set,
    },
    Spec { name: "instrument.clear", args: &[crate::TRACK], help: "Take the instrument off a track.", effect: Effect::Edit, run: instrument_clear },
    Spec { name: "instrument.show", args: &[crate::TRACK], help: "Open the instrument's own window.", effect: Effect::System, run: instrument_show },
    Spec {
        name: "instrument.hide",
        args: &[opt("track", Kind::Track, "name, position (1, 2, ...) or id (#3)"), opt("all", Kind::Bool, "every instrument's window")],
        help: "Close the instrument's own window.",
        effect: Effect::System,
        run: instrument_hide,
    },
    Spec {
        name: "instrument.retry",
        args: &[crate::TRACK],
        help: "Load an instrument again that is missing, did not load, or was left out because Crucible ended while it was at work. Those left out together with it come back too.",
        effect: Effect::System,
        run: instrument_retry,
    },
    Spec {
        name: "instrument.status",
        args: &[],
        help: "Each instrument: loaded or not and why, its window, its level; the keyboards connected and what they sent.",
        effect: Effect::Read,
        run: instrument_status,
    },
    Spec {
        name: "instrument.note",
        args: &[crate::TRACK, req("pitch", Kind::Int, "MIDI note number, 0 to 127 (60 is middle C)"), opt("velocity", Kind::Int, "1 to 127 (default 100)"), opt("off", Kind::Bool, "release the note instead"), opt("seconds", Kind::Number, "release it by itself after this long (at most 60)")],
        help: "Press or release one key on a track's instrument, as a keyboard would.",
        effect: Effect::System,
        run: instrument_note,
    },
    Spec {
        name: "track.live",
        args: &[crate::TRACK, opt("state", Kind::Choice(crate::ON_OFF), "on or off (default: on)"), opt("only", Kind::Bool, "and take the keyboards off every other track")],
        help: "Choose whether the MIDI keyboards play this track's instrument.",
        effect: Effect::System,
        run: track_live,
    },
    Spec {
        name: "track.input",
        args: &[crate::TRACK, req("keyboard", Kind::Text, "'all', or part of one keyboard's name"), opt("channel", Kind::Int, "MIDI channel 1 to 16, or 0 for all (default: as it is)")],
        help: "Choose which MIDI keyboard and channel a track listens to.",
        effect: Effect::Edit,
        run: track_input,
    },
];

// ---------------------------------------------------------------- keys on their way to the sound

/// One MIDI message on its way to the instruments. `track` 0 goes to every track the keyboards
/// play; another number goes to that track alone (`instrument.note`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Key {
    pub track: u32,
    /// Which keyboard it came from: its place in this session's list.
    pub source: u16,
    pub midi: host::Midi,
}

impl Key {
    /// One number for a queue of atomics: track (24 bits), keyboard (16), then the message.
    pub(crate) fn pack(self) -> u64 {
        (u64::from(self.track & 0xFF_FFFF) << 40) | (u64::from(self.source) << 24) | (u64::from(self.midi.status) << 16) | (u64::from(self.midi.a) << 8) | u64::from(self.midi.b)
    }

    pub(crate) fn unpack(v: u64) -> Key {
        Key { track: (v >> 40) as u32, source: (v >> 24) as u16, midi: host::Midi { offset: 0, status: (v >> 16) as u8, a: (v >> 8) as u8, b: v as u8 } }
    }
}

/// The queue between the MIDI threads and commands (many writers, one at a time) and the audio
/// device's thread (the one reader, which never waits).
pub(crate) struct Keys {
    buf: Box<[AtomicU64]>,
    head: AtomicUsize,
    tail: AtomicUsize,
    write: Mutex<()>,
    /// Messages that found the queue full. One of them may have been a key coming up, so whoever plays
    /// the instruments lets go of every key when this moves (2026-12-28; until then it sounded on).
    pub(crate) lost: AtomicU64,
}

impl Keys {
    pub(crate) fn new() -> Keys {
        Keys { buf: (0..1024).map(|_| AtomicU64::new(0)).collect(), head: AtomicUsize::new(0), tail: AtomicUsize::new(0), write: Mutex::new(()), lost: AtomicU64::new(0) }
    }

    /// False when the queue is full (nothing is reading: no audio device is open).
    pub(crate) fn push(&self, k: Key) -> bool {
        let _one_writer = self.write.lock().unwrap_or_else(|p| p.into_inner());
        let h = self.head.load(Relaxed);
        if h - self.tail.load(std::sync::atomic::Ordering::Acquire) >= self.buf.len() {
            self.lost.fetch_add(1, Relaxed);
            return false;
        }
        self.buf[h % self.buf.len()].store(k.pack(), Relaxed);
        self.head.store(h + 1, std::sync::atomic::Ordering::Release);
        true
    }

    /// The audio thread only.
    pub(crate) fn pop(&self) -> Option<Key> {
        let t = self.tail.load(Relaxed);
        if t == self.head.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let v = self.buf[t % self.buf.len()].load(Relaxed);
        self.tail.store(t + 1, std::sync::atomic::Ordering::Release); // the slot is free only after the read (review A6)
        Some(Key::unpack(v))
    }
}

/// A track's level as the audio thread last saw it, for the meters.
pub(crate) struct Meter {
    pub track: u32,
    pub peak: [AtomicU32; 2],
}

// ---------------------------------------------------------------- one instrument in the mix

/// Which keys reach a track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Route {
    /// The keyboards play this track.
    live: bool,
    /// Only this keyboard, by its place in the session's list. `u16::MAX`: a named keyboard
    /// that is not connected, so none.
    source: Option<u16>,
    /// 0 is every channel, else 1 to 16.
    channel: u8,
}

impl Route {
    /// Whether a message is for this track: sent to it by number, or played on a keyboard and
    /// channel the track listens to.
    pub(crate) fn hears(&self, track: u32, k: &Key) -> bool {
        if k.track != 0 { k.track == track } else { self.live && self.source.is_none_or(|s| s == k.source) && (self.channel == 0 || self.channel == k.midi.channel() + 1) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Ev {
    frame: u64,
    pitch: u8,
    /// 0 releases the key.
    velocity: u8,
}

/// A track's instrument as the mixer uses it: the plugin's audio half, the notes of the track's
/// clips as a list in time order, and what is sounding now.
pub(crate) struct InstSource {
    proc: host::Processor,
    track: u32,
    route: Route,
    events: Vec<Ev>,
    /// Changes when the notes do, so a mixer that takes over knows whether its list is the same.
    events_id: u64,
    cursor: usize,
    /// The timeline frame expected next while the song runs. Anything else is a jump.
    next: u64,
    rolling: bool,
    /// See `LiveIn::waits`.
    waits: bool,
    /// Keys held down right now, as bits: by the clips, and by the keyboards on each MIDI channel.
    clip_on: u128,
    key_on: [u128; 16],
    /// The channels on which a keyboard holds the sustain pedal down, as bits.
    pedal: u16,
    /// Let go of the clips' notes, or the keyboards', at the next block.
    drop_clip: bool,
    drop_keys: bool,
    /// Work out again which of the clips' keys are down: the notes were changed while the song runs.
    renew: bool,
    midi: Vec<host::Midi>,
    /// An export waits for the plugin; live playing never does.
    wait: bool,
    /// Taken over from the feeder mid-song (D-056): the place in the queue from which this one plays
    /// the plugin, once the feeder has let go of it. Before it: silence, the plugin left alone. `None`:
    /// no hand-over, play at once.
    from: Option<Arc<HandOver>>,
    /// The hand-over has happened: this one plays the plugin now.
    taken: bool,
    /// It has not played yet, and follows no other in the same place. Whoever had the plugin before
    /// may have left with keys down: the device pulled out, the song started during a test note. They
    /// go up first (2026-12-23: they sounded for ever).
    fresh: bool,
    /// What the plugin is told of the song: the tempo and the time signature, and frames a quarter note.
    song: host::Song,
    quarter: f64,
}

/// Messages an instrument gets in one block at most. (And sixteen pedals: `release_keys`.)
const MIDI_ROOM: usize = 2048;

/// The controllers that matter for what goes on sounding: the sustain pedal, and "all notes off".
pub(crate) use host::PEDAL;
pub(crate) const ALL_OFF: u8 = 123;

pub(crate) fn control(channel: u8, controller: u8) -> host::Midi {
    host::Midi { offset: 0, status: 0xB0 | (channel & 15), a: controller, b: 0 }
}

impl InstSource {
    fn release(midi: &mut Vec<host::Midi>, held: &mut u128, channel: u8) {
        while *held != 0 {
            let pitch = held.trailing_zeros() as u8;
            *held &= !(1u128 << pitch);
            if midi.len() < MIDI_ROOM {
                midi.push(host::Midi::note_off(0, channel, pitch));
            }
        }
    }

    /// The keyboards leave this track: the keys they hold go up, and so does the sustain pedal.
    /// (Until 2026-12-22 only the keys, and those on channel 1 alone: the pedal rang on.)
    fn release_keys(&mut self) {
        for (channel, held) in self.key_on.iter_mut().enumerate() {
            Self::release(&mut self.midi, held, channel as u8);
            if self.pedal & (1 << channel) != 0 {
                self.midi.push(control(channel as u8, PEDAL));
            }
        }
        self.pedal = 0;
    }

    /// Make this block of the instrument's sound. `start` is the timeline frame of its first
    /// sample while the song runs (`rolling`), and `queue` its place in what the feeder mixed;
    /// `keys` is what was played since the last block.
    pub(crate) fn fill(&mut self, start: u64, rolling: bool, queue: u64, keys: &[Key], l: &mut [f32], r: &mut [f32]) {
        let Some(from) = self.from.as_ref().filter(|_| !self.taken) else { return self.play(start, rolling, keys, l, r) };
        // By the place in the queue, which only ever goes on: in a loop the same frame comes again, and a
        // jump leaves what was queued behind. Until 2026-12-29 it went by the frame, and guessed the jumps.
        let mine = from.done().filter(|(at, _)| if rolling { queue + l.len() as u64 > *at } else { queue >= *at });
        let Some((at, let_go)) = mine else {
            // Still the feeder's, or its sound is in the queue still.
            l.fill(0.0);
            r.fill(0.0);
            return;
        };
        let o = if rolling { at.saturating_sub(queue) as usize } else { 0 };
        self.take_over(let_go, if rolling { start + o as u64 } else { let_go });
        l[..o].fill(0.0);
        r[..o].fill(0.0);
        self.play(start + o as u64, rolling, keys, &mut l[o..], &mut r[o..]);
    }

    /// Begin playing the plugin at frame `h`. The feeder let go of it at `let_go`; the notes the
    /// clips hold there were struck by the feeder and are still sounding. Without a jump
    /// (`h == let_go`) they are noted as held, so their releases come from here and a Stop lets
    /// them go. After a jump they are let go at once, as any jump does, and those held at `h` struck.
    /// So is one that the plugin was never told of: a plugin chosen as the track changed hands may
    /// not have played for the feeder at all.
    fn take_over(&mut self, let_go: u64, h: u64) {
        self.taken = true;
        let held = self.events.partition_point(|e| e.frame < let_go);
        self.clip_on = 0;
        for e in &self.events[..held] {
            let bit = 1u128 << e.pitch;
            if e.velocity > 0 {
                self.clip_on |= bit;
            } else {
                self.clip_on &= !bit;
            }
        }
        self.clip_on &= self.proc.keys_down();
        (self.drop_clip, self.renew) = (h != let_go, true);
        self.cursor = self.events.partition_point(|e| e.frame < h);
        (self.next, self.rolling) = (h, true);
    }

    /// A mixer for the callback that takes this track over from the feeder mid-song (D-056).
    pub(crate) fn take_over_at(&mut self, at: Arc<HandOver>) {
        self.from = Some(at);
    }

    fn play(&mut self, start: u64, rolling: bool, keys: &[Key], l: &mut [f32], r: &mut [f32]) {
        let n = l.len() as u64;
        // In the middle of the song, which has nothing to play for a moment: no Stop. (Until 2026-12-28 each
        // dropout let the clips' notes go and struck them again.)
        let waits = self.waits && self.rolling && !rolling;
        // While the song stands still, it stands where it stopped.
        let at = if rolling { start } else if self.next == u64::MAX { 0 } else { self.next };
        self.proc.tell(host::Song { runs: rolling || waits, frame: at, quarters: at as f64 / self.quarter, ..self.song });
        self.midi.clear();
        let jumped = rolling && (!self.rolling || start != self.next);
        if self.drop_clip || jumped || (self.rolling && !rolling && !waits) {
            Self::release(&mut self.midi, &mut self.clip_on, 0);
        }
        if self.drop_keys {
            self.release_keys();
        }
        (self.drop_clip, self.drop_keys) = (false, false);
        if std::mem::take(&mut self.fresh) {
            self.proc.keep_only(self.clip_on); // of a hand-over: they are its own now
        }
        for k in keys {
            if !self.route.hears(self.track, k) {
                continue;
            }
            let (bit, channel) = (1u128 << (k.midi.a & 127), k.midi.channel());
            let held = &mut self.key_on[usize::from(channel)];
            match k.midi.status & 0xF0 {
                0x90 if k.midi.b > 0 => *held |= bit,
                0x80 | 0x90 => *held &= !bit,
                0xB0 if k.midi.a == PEDAL && k.midi.b >= 64 => self.pedal |= 1 << channel,
                0xB0 if k.midi.a == PEDAL => self.pedal &= !(1 << channel),
                // Not every plugin knows this message, but every one knows a release.
                0xB0 if k.midi.a == ALL_OFF => Self::release(&mut self.midi, held, channel),
                _ => {}
            }
            // A release is never the one to be left out.
            if self.midi.len() < MIDI_ROOM - 256 || k.midi.status & 0xF0 == 0x80 {
                self.midi.push(k.midi);
            }
        }
        if rolling {
            if std::mem::take(&mut self.renew) || jumped {
                self.chase(start);
            }
            while let Some(e) = self.events.get(self.cursor).filter(|e| e.frame < start + n) {
                let (offset, bit) = ((e.frame.max(start) - start) as u32, 1u128 << e.pitch);
                if e.velocity > 0 {
                    self.clip_on |= bit;
                    if self.midi.len() < MIDI_ROOM - 256 {
                        self.midi.push(host::Midi::note_on(offset, 0, e.pitch, e.velocity));
                    }
                } else {
                    self.clip_on &= !bit;
                    if self.midi.len() < MIDI_ROOM {
                        self.midi.push(host::Midi::note_off(offset, 0, e.pitch));
                    }
                }
                self.cursor += 1;
            }
            self.next = start + n;
        }
        self.rolling = rolling || waits;
        self.proc.process(&self.midi, l, r, self.wait);
    }

    /// The song goes on at frame `start`, from somewhere else or with other notes: keys that are down
    /// there and do not sound yet are struck, from their attack; those that should be up go up; the
    /// others sound on. Until 2026-12-28 a note sounded from its own start or not at all: Play inside a
    /// long chord was silence, and moving one note cut off all the others.
    fn chase(&mut self, start: u64) {
        self.cursor = self.events.partition_point(|e| e.frame < start);
        let (mut down, mut hard) = (0u128, [0u8; 128]);
        // A key that goes up in this very frame counts as up, and one struck in it is not chased.
        let until = self.cursor + self.events[self.cursor..].iter().take_while(|e| e.frame == start && e.velocity == 0).count();
        for e in &self.events[..until] {
            if e.velocity > 0 {
                (down, hard[usize::from(e.pitch)]) = (down | 1 << e.pitch, e.velocity);
            } else {
                down &= !(1 << e.pitch);
            }
        }
        let (mut up, mut new) = (self.clip_on & !down, down & !self.clip_on);
        Self::release(&mut self.midi, &mut up, 0);
        while new != 0 && self.midi.len() < MIDI_ROOM - 256 {
            let pitch = new.trailing_zeros() as u8;
            self.midi.push(host::Midi::note_on(0, 0, pitch, hard[usize::from(pitch)]));
            new &= new - 1;
        }
        self.clip_on = down;
    }

    /// Take over from the same track's instrument in the mixer this one replaces: what is
    /// sounding carries on. Keys that the changed clips no longer hold are let go, as are held keys
    /// the track no longer listens to. No allocation.
    pub(crate) fn adopt(&mut self, old: &mut InstSource) {
        (self.rolling, self.next) = (old.rolling, old.next);
        self.taken = old.taken || old.from.is_none();
        if !self.proc.follow(&mut old.proc) {
            // Another plugin: no key is down in it, and those the clips hold are struck. (Until
            // 2026-12-28 they counted as down, and it was silent until the next note.)
            self.renew = true;
            return;
        }
        self.fresh = old.fresh;
        (self.clip_on, self.key_on, self.pedal) = (old.clip_on, old.key_on, old.pedal);
        self.renew = old.renew || self.events_id != old.events_id;
        self.cursor = old.cursor; // of the same list; for another one `renew` finds the place
        self.drop_keys = self.route != old.route;
    }

    pub(crate) fn track(&self) -> u32 {
        self.track
    }

    /// See `LiveIn::waits`.
    pub(crate) fn waits(&mut self, waits: bool) {
        self.waits = waits;
    }

    /// See `host::Processor::patient`.
    pub(crate) fn patient(&mut self, until: Option<Instant>) {
        self.proc.patient(until);
    }

    /// The keys the keyboards hold, and their pedals, go up at the next block.
    pub(crate) fn drop_keys(&mut self) {
        self.drop_keys = true;
    }

    /// The frame just after the instrument's last note in the clips has rung out.
    pub(crate) fn end(&self, rate: u32) -> u64 {
        self.events.last().map_or(0, |e| e.frame + (RELEASE_SECONDS * f64::from(rate)) as u64)
    }
}

/// A track's MIDI clips as one list of key presses and releases in time order, but for muted ones. A note
/// sounds where it lies inside its clip, as it is drawn: one that starts before the left edge is struck at
/// the edge, one that runs past the right edge is cut there. A key has one note at a time, as on a
/// keyboard (and as `record.rs` writes one down): struck again while it sounds, in the same clip or
/// in another one, its earlier note ends there. (Until 2026-12-28 that note's own end came later and
/// silenced the new one.) At the same instant releases come first, so a repeated note is struck again.
fn events(p: &Project, track: u32) -> (Vec<Ev>, u64) {
    // Pitch, the frames it goes down and up, velocity.
    let mut keys: Vec<(u8, u64, u64, u8)> = Vec::new();
    for c in p.clips.iter().filter(|c| c.track == track && !c.mute) {
        let Content::Midi { notes } = &c.content else { continue };
        for n in notes {
            let (on, off) = (n.start.max(c.offset), (n.start + n.length).min(c.offset + c.length));
            if on < off {
                let [on, off] = [on, off].map(|t| p.frame_at(c.start + (t - c.offset)).max(0) as u64);
                keys.push((n.pitch & 127, on, off.max(on + 1), n.velocity.clamp(1, 127)));
            }
        }
    }
    // Two at once on one key: it is struck once, as hard and as long as the more so.
    keys.sort_unstable();
    keys.dedup_by(|b, a| {
        let same = (a.0, a.1) == (b.0, b.1);
        if same {
            (a.2, a.3) = (a.2.max(b.2), a.3.max(b.3));
        }
        same
    });
    let mut out = Vec::with_capacity(keys.len() * 2);
    for (i, &(pitch, on, off, velocity)) in keys.iter().enumerate() {
        let again = keys.get(i + 1).filter(|k| k.0 == pitch).map_or(off, |k| k.1);
        out.push(Ev { frame: on, pitch, velocity });
        out.push(Ev { frame: off.min(again), pitch, velocity: 0 });
    }
    out.sort_unstable_by_key(|e| (e.frame, e.velocity > 0, e.pitch));
    // FNV-1a over the list: the same notes give the same number.
    let id = out.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, e| (h ^ (e.frame << 16 | u64::from(e.pitch) << 8 | u64::from(e.velocity))).wrapping_mul(0x0100_0000_01b3));
    (out, id)
}

// ---------------------------------------------------------------- the keyboards

/// The MIDI inputs of this session. A keyboard keeps its place in `names` for as long as the
/// program runs, also while it is unplugged, so the audio thread can tell them apart by number.
#[derive(Default)]
struct MidiIn {
    /// As the person sees them: the second of two alike is "Name (2)".
    names: Vec<String>,
    /// Each one's port, as far as it was seen last. On another USB socket it has another.
    ids: Vec<String>,
    counts: Vec<Arc<AtomicU64>>,
    /// Keys pressed on any of them.
    pressed: Arc<AtomicU64>,
    /// Keyboards whose first message is in the log.
    heard: Vec<bool>,
    open: Vec<(usize, Port)>,
    /// Keyboards that would not open, with why (usually: another program has it).
    refused: Vec<(String, String)>,
    /// When those were last tried.
    tried: Option<Instant>,
    error: Option<String>,
    looked: Option<Instant>,
}

/// An open keyboard, and how often its device had come and gone when it was opened.
struct Port {
    conn: midi::Connection,
    arrivals: u64,
}

// No test opens this machine's own keyboards.
#[cfg(not(test))]
use midi::{arrivals, connect, enumerate_inputs};
#[cfg(test)]
use midi::stand_in::{arrivals, connect, enumerate_inputs};

/// The keyboards are looked for this often; one that would not open is tried again after the second.
const MIDI_LOOK: Duration = Duration::from_secs(2);
const MIDI_AGAIN: Duration = Duration::from_secs(5);

impl MidiIn {
    /// Open every keyboard that is connected and not open yet; let go of the ones that left. One that
    /// was away since the last look, if only for a moment, has the same port again and its connection
    /// is dead: until 2026-12-28 it stayed silent for the rest of the session, and a key held down when
    /// it went sounded on. `all`: that goes for every one of them (the computer was asleep).
    fn refresh(&mut self, keys: &Arc<Keys>, now: Instant, all: bool) {
        self.looked = Some(now);
        let report = enumerate_inputs();
        self.error = report.error;
        self.open.retain(|(i, p)| {
            let there = report.inputs.iter().any(|r| r.id == p.conn.id);
            let same = !all && arrivals(&p.conn.id) == p.arrivals;
            if !there || !same {
                diag::event("MIDI", format!("keyboard {}: {}", if there { "was away for a moment and is opened again" } else { "disconnected" }, self.names[*i]));
                let_go(keys, *i as u16);
            }
            there && same
        });
        // One that another program had is tried again every few seconds: that program may have
        // closed. (Until 2026-12-22 it stayed dead until it was unplugged.)
        self.refused.retain(|(name, _)| report.inputs.iter().any(|p| p.name == *name));
        let again = self.tried.is_none_or(|t| now.saturating_duration_since(t) > MIDI_AGAIN);
        for p in &report.inputs {
            let refused = self.refused.iter().position(|(n, _)| *n == p.name);
            if self.open.iter().any(|(_, o)| o.conn.id == p.id) || (refused.is_some() && !again) {
                continue;
            }
            let i = self.place(&p.id, &p.name);
            let (keys, count, pressed, arrivals) = (keys.clone(), self.counts[i].clone(), self.pressed.clone(), arrivals(&p.id));
            let opened = connect(&p.id, move |[status, a, b]| {
                count.fetch_add(1, Relaxed);
                pressed.fetch_add(u64::from(status & 0xF0 == 0x90 && b > 0), Relaxed);
                keys.push(Key { track: 0, source: i as u16, midi: host::Midi { offset: 0, status, a, b } });
            });
            match opened {
                Ok(conn) => {
                    diag::event("MIDI", format!("keyboard connected: {}", self.names[i]));
                    self.open.push((i, Port { conn, arrivals }));
                    if let Some(r) = refused {
                        self.refused.remove(r);
                    }
                }
                Err(e) => {
                    self.tried = Some(now);
                    let why = e.to_string();
                    match refused {
                        Some(r) if self.refused[r].1 == why => {} // said before
                        Some(r) => self.refused[r].1 = why,
                        None => {
                            diag::warn(e.code, e.message.clone());
                            self.refused.push((p.name.clone(), why));
                        }
                    }
                }
            }
        }
    }

    /// The place of the keyboard on this port: the one it had, else that of one of the same name that is
    /// not connected (it is on another socket now), else a new one. Two alike have two places: until
    /// 2026-12-28 they shared one, and a track could not listen to one of them alone.
    fn place(&mut self, id: &str, name: &str) -> usize {
        let number = |rest: &str| rest.strip_prefix(" (").and_then(|r| r.strip_suffix(')')).is_some_and(|k| k.parse::<u16>().is_ok());
        let alike = |n: &str| n == name || n.strip_prefix(name).is_some_and(number);
        let free = |i: &usize| alike(&self.names[*i]) && !self.open.iter().any(|(o, _)| o == i);
        if let Some(i) = (0..self.ids.len()).find(|&i| self.ids[i] == id && alike(&self.names[i])).or((0..self.names.len()).find(free)) {
            self.ids[i] = id.to_string();
            return i;
        }
        let shown = (1..).map(|k| if k == 1 { name.to_string() } else { format!("{name} ({k})") }).find(|n| !self.names.contains(n));
        self.names.push(shown.unwrap_or_else(|| name.to_string()));
        self.ids.push(id.to_string());
        self.counts.push(Arc::new(AtomicU64::new(0)));
        self.heard.push(false);
        self.names.len() - 1
    }

    fn close(&mut self) {
        if !self.open.is_empty() {
            diag::event("MIDI", format!("{} keyboard(s) let go", self.open.len()));
        }
        self.open.clear();
        self.refused.clear();
        (self.looked, self.tried) = (None, None);
    }

    /// The place of the keyboard named `text`, or whose name contains it, among those open now.
    fn index_of(&self, text: &str) -> u16 {
        let t = text.to_lowercase();
        let find = |fits: &dyn Fn(&str) -> bool| self.open.iter().map(|(i, _)| *i).find(|i| fits(&self.names[*i].to_lowercase()));
        find(&|n| n == t).or_else(|| find(&|n| n.contains(&t))).map_or(u16::MAX, |i| i as u16)
    }
}

/// A keyboard was unplugged, or lost its power: nobody can let go of what it held down, so it is
/// done here. (Until 2026-12-22 those notes sounded for ever.)
pub(crate) fn let_go(keys: &Keys, source: u16) {
    for channel in 0..16 {
        for controller in [PEDAL, ALL_OFF] {
            keys.push(Key { track: 0, source, midi: control(channel, controller) });
        }
    }
}

// ---------------------------------------------------------------- the rack

enum What {
    Loaded(host::Instance),
    /// Not installed on this machine. Its saved settings are kept as they are.
    Missing(String),
    /// Installed, but it would not load.
    Failed(String),
}

impl What {
    /// It took Crucible down the last time, or may have: only the person has it tried again.
    fn left_out(&self) -> bool {
        matches!(self, What::Failed(why) if why.starts_with(Code::PluginTookUsDown.id()))
    }
}

struct Slot {
    class_id: String,
    rate: u32,
    what: What,
    /// The settings the project has for this plugin and the plugin does not: it refused them, or it is
    /// not here to take them. A save writes them again as they are, until the person changes the plugin.
    /// (Until 2026-12-28 a plugin that refused them had its default sound written over them.)
    unrestored: Option<Vec<u8>>,
    /// Blocks lost (the plugin was busy, the plugin failed) and samples that were not numbers,
    /// as last put in the log.
    told: (u64, u64, u64),
    /// The log has been told that it hangs.
    hangs: bool,
}

pub(crate) struct Rack {
    post: Option<(MainThread, ThreadId)>,
    pub(crate) probe: Option<host::ProbeCommand>,
    slots: HashMap<u32, Slot>,
    /// Settings of plugins that were taken down this session, by track and class id, so undoing
    /// the removal brings the sound back as it was; and whether they were changed since the save.
    attic: HashMap<(u32, String), (Vec<u8>, bool)>,
    /// A plugin that was just chosen for this track, started already (`instrument.set`).
    ready: Option<(u32, host::Instance)>,
    /// The tracks the keyboards play.
    live: Vec<u32>,
    midi: MidiIn,
    pub(crate) keys: Arc<Keys>,
    /// The keys pressed for a time (`instrument.note --seconds`), by track and pitch, and when each comes up.
    timed: Arc<Mutex<HashMap<(u32, u8), Instant>>>,
    /// The program's main window (its native handle): plugins' windows float above it.
    pub(crate) owner: Option<isize>,
    /// The loaded plugins, for the main thread's regular look-in (`PluginService`).
    serviced: Arc<Mutex<Vec<host::Instance>>>,
    /// Why the instruments cannot be heard, when the audio device would not open.
    pub(crate) silent: Option<String>,
    /// What happened while plugins were loaded that the person has to know, for the reply of the command
    /// that led to it. Each with its code.
    pub(crate) news: Vec<String>,
}

/// What a front end calls from its main thread a few times a second, without the engine: keeps
/// the plugins' windows alive and notices settings changed in them. Answers the keys pressed in
/// those windows that no plugin used ("Space", "Ctrl+S", "Ctrl+Z"), for the front end to obey.
#[derive(Clone)]
pub struct PluginService(Arc<Mutex<Vec<host::Instance>>>);

impl PluginService {
    pub fn tick(&self) -> Vec<&'static str> {
        let all = self.0.lock().unwrap_or_else(|p| p.into_inner()).clone();
        for i in &all {
            i.service();
        }
        host::instance::bury();
        host::editor_window::keys()
    }
}

impl Rack {
    pub(crate) fn new() -> Rack {
        Rack { post: None, probe: None, slots: HashMap::new(), attic: HashMap::new(), ready: None, live: Vec::new(), midi: MidiIn::default(), keys: Arc::new(Keys::new()), timed: Arc::default(), owner: None, serviced: Arc::default(), silent: None, news: Vec::new() }
    }

    pub(crate) fn set_main_thread(&mut self, post: MainThread) {
        self.post = Some((post, std::thread::current().id()));
    }

    pub(crate) fn service(&self) -> PluginService {
        PluginService(self.serviced.clone())
    }

    /// Run `f` on the main thread and wait for its answer. Straight away when this is the main
    /// thread, or when no front end has said how to reach it (the command line, tests).
    fn on_main<R: Send + 'static>(&self, f: impl FnOnce() -> R + Send + 'static) -> Result<R, DawError> {
        match &self.post {
            Some((post, main)) if std::thread::current().id() != *main => {
                let (tx, rx) = mpsc::channel();
                post(Box::new(move || {
                    let _ = tx.send(f());
                }));
                loop {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(r) => return Ok(r),
                        Err(mpsc::RecvTimeoutError::Timeout) if !CLOSING.load(Relaxed) => {}
                        Err(_) => return Err(DawError::new(Code::HostInitFailed, "the program is closing, so the plugin was left alone")),
                    }
                }
            }
            _ => Ok(f()),
        }
    }

    pub(crate) fn loaded(&self, track: u32) -> Option<&host::Instance> {
        match &self.slots.get(&track)?.what {
            What::Loaded(i) => Some(i),
            _ => None,
        }
    }

    /// Keys pressed on the keyboards so far.
    pub(crate) fn pressed(&self) -> u64 {
        self.midi.pressed.load(Relaxed)
    }

    pub(crate) fn any_loaded(&self) -> bool {
        self.slots.values().any(|s| matches!(s.what, What::Loaded(_)))
    }

    /// Whether a plugin's settings were changed from its own window since the last save.
    pub(crate) fn touched(&self) -> bool {
        self.slots.values().any(|s| matches!(&s.what, What::Loaded(i) if i.counters().touched.load(Relaxed)))
    }

    /// The tracks the keyboards play (D-056: the callback mixes their instruments while the song
    /// plays; the feeder mixes the rest ahead).
    pub(crate) fn live_tracks(&self) -> &[u32] {
        &self.live
    }

    /// Which keys reach track `t` now.
    fn route(&self, t: &Track) -> Route {
        Route { live: self.live.contains(&t.id), source: t.input.as_deref().map(|name| self.midi.index_of(name)), channel: t.input_channel }
    }

    /// Which keys reach each track with a loaded instrument, now: what a recording of the
    /// keyboards goes by (D-047).
    pub(crate) fn routes(&self, p: &Project) -> Vec<(u32, Route)> {
        p.tracks.iter().filter(|t| self.loaded(t.id).is_some()).map(|t| (t.id, self.route(t))).collect()
    }

    /// The instrument of track `t` for a mixer, if it is loaded. `export` makes one that waits
    /// for the plugin and takes no keys.
    pub(crate) fn source(&self, p: &Project, t: &Track, export: bool) -> Option<Box<InstSource>> {
        let inst = self.loaded(t.id)?;
        let (events, events_id) = events(p, t.id);
        let heard = self.route(t);
        let route = Route { live: !export && heard.live, ..heard };
        let song = host::Song { runs: false, frame: 0, quarters: 0.0, tempo: p.tempo_bpm, signature: p.time_signature };
        Some(Box::new(InstSource { song, quarter: p.frames_per_tick() * PPQ as f64, proc: inst.processor(), track: t.id, route, events, events_id, cursor: 0, next: u64::MAX, rolling: false, waits: false, clip_on: 0, key_on: [0; 16], pedal: 0, drop_clip: false, drop_keys: false, renew: false, midi: Vec::with_capacity(MIDI_ROOM + 16), wait: export, from: None, taken: false, fresh: true }))
    }

    /// Tell every loaded plugin that an export begins or has ended. Those that refuse, by track, and why.
    pub(crate) fn offline(&self, offline: bool, rate: u32) -> Vec<(u32, String)> {
        let mut refused = Vec::new();
        for (track, i) in self.slots.iter().filter_map(|(t, s)| match &s.what {
            What::Loaded(i) => Some((*t, i)),
            _ => None,
        }) {
            let (_out, inst) = (i.wait_out(), i.clone());
            match self.on_main(move || inst.set_offline(offline, LIVE_BLOCK, rate)) {
                Ok(Ok(())) => {}
                Ok(Err(e)) | Err(e) => {
                    diag::warn(e.code, format!("track #{track}: {}", e.message));
                    refused.push((track, e.message));
                }
            }
        }
        refused
    }

    fn take_down(&mut self, track: u32) {
        let Some(slot) = self.slots.remove(&track) else { return };
        let key = (track, slot.class_id.to_lowercase());
        let changed = matches!(&slot.what, What::Loaded(i) if i.counters().touched.load(Relaxed));
        if let Some(bytes) = slot.unrestored.filter(|_| !changed) {
            self.attic.insert(key.clone(), (bytes, false));
            if let What::Loaded(inst) = slot.what {
                let _ = self.on_main(move || inst.unload());
            }
            return;
        }
        let What::Loaded(inst) = slot.what else { return };
        let i = inst.clone();
        // Its settings are kept for this session, so undoing the removal restores the sound. They cannot be
        // asked for again, so one that takes long over a block of sound is waited for.
        let _out = inst.wait_out();
        match self.on_main(move || {
            let changed = i.counters().touched.load(Relaxed);
            let state = i.state();
            i.unload();
            state.map(|bytes| (bytes, changed))
        }) {
            Ok(Ok(kept)) => {
                self.attic.insert(key, kept);
            }
            Ok(Err(e)) | Err(e) => {
                diag::warn(e.code, format!("{}: its settings could not be kept: {}", inst.info().name, e.message));
                self.news.push(format!("{}: {}'s settings as they are now could not be kept: {}", e.code.id(), inst.info().name, e.message));
            }
        }
    }

    /// `saved`: its settings as the project's file has them.
    fn put_up(&mut self, track: u32, want: &Instrument, rate: u32, cat: &catalog::Catalog, saved: Option<Vec<u8>>) {
        // Those it had when it was taken down this session come first: they may not be saved.
        let mut kept = self.attic.remove(&(track, want.class_id.to_lowercase())).or(saved.map(|bytes| (bytes, false)));
        let what = match cat.best(&want.class_id) {
            None => {
                let why = format!("{} by {} is not among the plugins found on this machine. Install it and scan again; its saved settings are kept.", want.name, want.vendor);
                diag::warn(Code::PluginNotFound, format!("track #{track}: {why}"));
                What::Missing(why)
            }
            // It crashed or hung in here the last time: the project opens without it (docs/12, O6).
            Some(item) if let Some(blame) = host::suspects::blamed(&item.class_id, &item.path) => {
                let (name, path) = (&item.name, item.path.display());
                let why = if blame.others == 0 {
                    format!("{name} ({path}) took Crucible down the last time, while {}. Its saved settings are kept.", blame.doing)
                } else {
                    format!("Crucible ended the last time while {} instruments were making their first sounds, {name} ({path}) among them. One of them was the cause, or something else was. Trying one of them again loads them all; choosing it anew loads only that one. Their saved settings are kept.", blame.others + 1)
                };
                let why = DawError::new(Code::PluginTookUsDown, why);
                diag::warn(why.code, format!("track #{track}: {}", why.message));
                What::Failed(why.to_string())
            }
            Some(item) => {
                let (path, class) = (item.path.clone(), item.class_id.clone());
                let ready = self.ready.take_if(|(t, _)| *t == track).map(|(_, inst)| Ok(Ok(inst)));
                match ready.unwrap_or_else(|| self.on_main(move || host::Instance::load(&path, Some(&class), rate, LIVE_BLOCK))) {
                    Ok(Ok(inst)) => {
                        if self.post.is_none() {
                            inst.watch_alone(); // nobody looks in (`PluginService`)
                        }
                        if let Some((bytes, changed)) = kept.take() {
                            let i = inst.clone();
                            // Handed back with the answer: they are the only copy.
                            match self.on_main(move || (i.set_state(&bytes), bytes)) {
                                Ok((Ok(()), _)) => {}
                                Ok((Err(e), bytes)) => {
                                    diag::warn(e.code, format!("track #{track}: {}. They are kept as they are.", e.message));
                                    self.news.push(format!("{}: {} did not take the settings saved with this project, so it has its default sound. The saved ones stay in the project until you change something in the plugin. ({})", e.code.id(), want.name, e.message));
                                    kept = Some((bytes, false));
                                }
                                Err(e) => diag::warn(e.code, e.message),
                            }
                            // What was not saved before it was taken down still is not.
                            inst.counters().touched.store(changed && kept.is_none(), Relaxed);
                        }
                        What::Loaded(inst)
                    }
                    Ok(Err(e)) | Err(e) => {
                        diag::error(e.code, format!("track #{track}: {}", e.message));
                        What::Failed(e.to_string())
                    }
                }
            }
        };
        self.slots.insert(track, Slot { class_id: want.class_id.clone(), rate, what, unrestored: kept.map(|(bytes, _)| bytes), told: (0, 0, 0), hangs: false });
    }

    /// The program is ending, or another project takes over: every plugin goes, its window with
    /// it, and nothing is kept. Another project's tracks have the same numbers, so until
    /// 2026-12-22 a plugin that both used kept the first one's sound, and the next save wrote it
    /// into the second.
    pub(crate) fn clear(&mut self) {
        for slot in std::mem::take(&mut self.slots).into_values() {
            if let What::Loaded(inst) = slot.what {
                let _ = self.on_main(move || inst.unload());
            }
        }
        self.attic.clear();
        self.live.clear();
        self.midi.close();
        self.serviced.lock().unwrap_or_else(|p| p.into_inner()).clear();
        let _ = self.on_main(host::instance::bury);
    }
}

/// The program is closing: nothing waits for the main thread from here on.
pub(crate) fn closing() {
    CLOSING.store(true, Relaxed);
}

/// Bring the loaded plugins in step with the project. Called after every command that is not a
/// read. Returns true when a plugin was loaded or taken down.
pub(crate) fn sync(e: &mut Engine) -> bool {
    let (rate, now) = (e.project.sample_rate, e.now());
    let want: Vec<(u32, Instrument)> = e.project.tracks.iter().filter_map(|t| Some((t.id, t.instrument.clone()?))).collect();
    let gone: Vec<u32> = e.rack.slots.iter().filter(|(id, s)| !want.iter().any(|(w, i)| w == *id && i.class_id.eq_ignore_ascii_case(&s.class_id) && s.rate == rate)).map(|(id, _)| *id).collect();
    let new: Vec<&(u32, Instrument)> = want.iter().filter(|(id, _)| gone.contains(id) || !e.rack.slots.contains_key(id)).collect();
    if gone.is_empty() && new.is_empty() {
        return false;
    }
    for id in gone {
        e.rack.take_down(id);
    }
    if !new.is_empty() {
        let cat = catalog::load();
        for (id, inst) in new {
            let saved = inst.state.as_ref().and_then(|name| e.states.get(name)).cloned();
            e.rack.put_up(*id, inst, rate, &cat, saved);
        }
    }
    let r = &mut e.rack;
    r.live.retain(|t| matches!(r.slots.get(t), Some(Slot { what: What::Loaded(_), .. })));
    if r.live.is_empty()
        && let Some(first) = e.project.tracks.iter().find(|t| r.loaded(t.id).is_some())
    {
        r.live.push(first.id);
    }
    *r.serviced.lock().unwrap_or_else(|p| p.into_inner()) = r.slots.values().filter_map(|s| match &s.what {
        What::Loaded(i) => Some(i.clone()),
        _ => None,
    }).collect();
    if r.any_loaded() {
        r.midi.refresh(&r.keys, now, false);
    } else {
        r.midi.close();
    }
    let _ = r.on_main(host::instance::bury);
    true
}

/// Every instrument's settings for the project's file (D-046), and in the project the name each is under
/// there. From the plugin itself; for one that is not here, or refused what was saved, those saved
/// settings again. Also what could not be saved, in words, each with its code. The plugins written down
/// count as unchanged from here on and go into `written`: if the save fails after all, `still_changed`
/// takes that back.
pub(crate) fn save_states(e: &mut Engine, written: &mut Vec<(u32, host::Instance)>) -> (States, Vec<String>) {
    let (mut states, mut problems) = (States::new(), Vec::new());
    for i in 0..e.project.tracks.len() {
        let (id, Some(inst)) = (e.project.tracks[i].id, e.project.tracks[i].instrument.clone()) else { continue };
        let saved = inst.state.as_ref().and_then(|name| e.states.get(name)).cloned();
        let unrestored = e.rack.slots.get(&id).and_then(|s| s.unrestored.clone());
        let bytes = match e.rack.loaded(id).cloned() {
            Some(loaded) => {
                let l = loaded.clone();
                // Before its settings are read, so a change made meanwhile counts again.
                let changed = loaded.counters().touched.swap(false, Relaxed);
                if unrestored.is_some() && !changed {
                    unrestored
                } else {
                    // A bug in here costs this one's settings, not the save, and they still count as unsaved.
                    let asked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.rack.on_main(move || l.state()).and_then(|r| r)));
                    match asked.unwrap_or_else(|fault| Err(DawError::caught(fault))) {
                        Ok(bytes) => {
                            if changed {
                                written.push((id, loaded));
                            }
                            Some(bytes)
                        }
                        Err(err) => {
                            loaded.counters().touched.fetch_or(changed, Relaxed);
                            diag::error(err.code, err.message.clone());
                            problems.push(format!("{}: {}'s settings were not saved: {}", err.code.id(), inst.name, err.message));
                            unrestored.or(saved)
                        }
                    }
                }
            }
            None => unrestored.or(saved),
        };
        if let Some(bytes) = bytes {
            let name = format!("track-{id}.vststate");
            if let Some(t) = e.project.tracks[i].instrument.as_mut() {
                t.state = Some(name.clone());
            }
            states.insert(name, bytes);
        }
    }
    (states, problems)
}

/// The save is done: what the person changed in these plugins has taken the place of the settings they
/// had refused.
pub(crate) fn saved(e: &mut Engine, written: &[(u32, host::Instance)]) {
    for (id, _) in written {
        if let Some(s) = e.rack.slots.get_mut(id) {
            s.unrestored = None;
        }
    }
}

/// The save that `save_states` was for failed: what it wrote down is not in the project's file.
pub(crate) fn still_changed(written: &[(u32, host::Instance)]) {
    for (_, i) in written {
        i.counters().touched.store(true, Relaxed);
    }
}

// ---------------------------------------------------------------- commands

fn item_json(p: &catalog::Item) -> serde_json::Value {
    json!({ "name": p.name, "vendor": p.vendor, "version": p.version, "category": p.category, "class_id": p.class_id, "instrument": p.is_instrument, "editor": p.has_editor, "path": p.path })
}

fn list_reply(cat: &catalog::Catalog, all: bool, head: String) -> Reply {
    let shown: Vec<&catalog::Item> = cat.each().filter(|p| all || p.is_instrument).collect();
    let mut text = head;
    for p in &shown {
        text.push_str(&format!("\n  {} by {} v{}{}", p.name, p.vendor, p.version, if all && !p.category.is_empty() { format!(" ({})", p.category) } else { String::new() }));
        for other in cat.also(p) {
            text.push_str(&format!(", also found at {}", other.display()));
        }
    }
    if shown.is_empty() {
        text.push_str(if cat.scanned.is_none() { "\n  not scanned yet: plugin.scan" } else { "\n  none" });
    }
    for f in &cat.failed {
        text.push_str(&format!("\n  could not be read: {} ({})", f.path.display(), f.why));
    }
    Reply::new(
        text,
        json!({
            "plugins": shown.iter().map(|p| { let mut j = item_json(p); j["also"] = json!(cat.also(p)); j }).collect::<Vec<_>>(), "others": cat.each().filter(|p| !p.is_instrument).count(),
            "asking": catalog::asking().map(|(n, of, name)| json!({ "n": n, "of": of, "name": name })),
            "failed": cat.failed.iter().map(|f| json!({ "path": f.path, "why": f.why })).collect::<Vec<_>>(),
            "folders": cat.folders.iter().map(|(f, there)| json!({ "folder": f, "exists": there })).collect::<Vec<_>>(), "scanned": cat.scanned,
        }),
    )
}

fn plugin_list(_: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let all = a.flag("all") == Some(true);
    Ok(list_reply(&catalog::load(), all, if all { "Plugins on this machine".to_string() } else { "Instruments on this machine".to_string() }))
}

/// `plugin.scan`, without an engine: a front end may run it while the engine does other things.
/// `all`: ask every plugin again; `retry`: those that could not be read.
pub fn scan(probe: &host::ProbeCommand, all: bool, retry: bool, timeout: Option<u64>) -> Result<Reply, DawError> {
    let ask = if all { catalog::Ask::All } else if retry { catalog::Ask::Failed } else { catalog::Ask::New };
    let (cat, done) = catalog::scan(probe, Duration::from_secs(timeout.unwrap_or(PROBE_SECONDS).max(1)), ask, &mut |i, n, b| diag::info(format!("plugin scan: {} of {n}: asking {}", i + 1, b.display())))?;
    let head = format!(
        "Looked in {}: {} plugin file(s), {} asked, {} already known, {} could not be read, in {:.1} s. Instruments:",
        cat.folders.iter().map(|(f, there)| format!("{}{}", f.display(), if *there { "" } else { " (not there)" })).collect::<Vec<_>>().join("; "),
        done.bundles,
        done.asked,
        done.kept,
        done.failed,
        done.seconds
    );
    let mut r = list_reply(&cat, false, head).logged();
    r.data["scan"] = json!(done);
    Ok(r)
}

/// `plugin.folder`, without an engine, like `scan`.
pub fn add_folder(probe: &host::ProbeCommand, folder: &Path) -> Result<Reply, DawError> {
    catalog::add_place(&bundle_of(folder))?;
    scan(probe, false, true, None)
}

fn plugin_folder(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    add_folder(e.rack.probe.as_ref().ok_or_else(no_probe)?, Path::new(a.need_text("folder")?))
}

/// A path inside a plugin's bundle (people point at the file deep inside it) is the bundle.
fn bundle_of(path: &Path) -> PathBuf {
    let is_bundle = |p: &&Path| p.is_dir() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3"));
    path.ancestors().find(is_bundle).unwrap_or(path).to_path_buf()
}

fn no_probe() -> DawError {
    DawError::new(Code::HostInitFailed, "this program was not told how to ask a plugin what it is")
}

fn plugin_scan(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    scan(e.rack.probe.as_ref().ok_or_else(no_probe)?, a.flag("all") == Some(true), a.flag("retry") == Some(true), a.int("timeout").map(|t| t.max(1) as u64))
}

fn instrument_track(e: &Engine, a: &Args) -> Result<usize, DawError> {
    // Any track takes an instrument (D-060).
    e.track_at(a, "track")
}

fn instrument_set(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = instrument_track(e, a)?;
    let what = a.need_text("plugin")?;
    let path = &bundle_of(Path::new(what));
    let by_path = path.extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3")) && path.exists();
    let item = if by_path {
        // A file the person pointed at (Browse): ask it what it is, and remember where it is.
        let found = catalog::add(path, e.rack.probe.as_ref().ok_or_else(no_probe)?, Duration::from_secs(PROBE_SECONDS))?;
        found.iter().find(|p| p.is_instrument).or(found.first()).cloned().ok_or_else(|| DawError::new(Code::PluginLoadFailed, format!("{}: no plugin in it", path.display())))?
    } else {
        catalog::load().find(what)?.clone()
    };
    let id = e.project.tracks[i].id;
    // Chosen by hand: tried, whatever it did the last time.
    host::suspects::forgive(&item.class_id, false);
    let same = |old: &&host::Instance| old.info().class_id.eq_ignore_ascii_case(&item.class_id);
    // Another copy of a plugin that is in use: the one that works is the one that is meant, also the next
    // time, until the new one has started.
    let works = e.rack.slots.keys().filter_map(|t| e.rack.loaded(*t)).filter(same).map(|old| old.info().path.clone()).find(|p| *p != item.path);
    if let Some(old) = &works {
        catalog::choose(&item.class_id, old)?;
    }
    // It is started before what is there goes: one that will not start costs nothing then. (Until
    // 2026-12-28 the old one went first, and another copy that failed left the track without either.)
    let there = e.rack.loaded(id).filter(same).is_some_and(|old| old.info().path == item.path);
    if !there {
        let (path, class, rate) = (item.path.clone(), item.class_id.clone(), e.project.sample_rate);
        e.rack.ready = Some((id, e.rack.on_main(move || host::Instance::load(&path, Some(&class), rate, LIVE_BLOCK))??));
    }
    if (by_path || works.is_some())
        && let Err(err) = catalog::choose(&item.class_id, &item.path)
    {
        diag::warn(err.code, err.message);
    }
    // The settings file on record belongs to the plugin that was there before.
    let state = e.project.tracks[i].instrument.as_ref().filter(|old| old.class_id.eq_ignore_ascii_case(&item.class_id)).and_then(|old| old.state.clone());
    e.project.tracks[i].instrument = Some(Instrument { class_id: item.class_id.clone(), name: item.name.clone(), vendor: item.vendor.clone(), version: item.version.clone(), state });
    // One that was missing or would not load gives up its place, as does another copy; its settings go
    // over to the new one.
    let again = !there && e.rack.slots.contains_key(&id);
    if again {
        e.rack.take_down(id);
    }
    sync(e);
    match e.rack.slots.get(&id).map(|s| &s.what) {
        Some(What::Loaded(inst)) => {
            let info = inst.info().clone();
            // The new instrument is the one the keyboards play.
            e.rack.live = vec![id];
            if again {
                // The project may be the same as before, and then nobody else tells the mixers.
                crate::play::after_command(e, false, true, true, false);
            }
            let mut text = format!("{} by {} is on '{}' (loaded in {:.1} s). The keyboards play it now.", info.name, info.vendor, e.project.tracks[i].name, info.load_seconds);
            if !item.is_instrument {
                text.push_str("\nNote: the plugin does not call itself an instrument; it may make no sound from notes.");
            }
            Ok(Reply::new(text, json!({ "track": id, "plugin": info })).logged())
        }
        // `run` puts the project back as it was, and the plugins follow it.
        Some(What::Failed(why)) => Err(DawError::new(Code::PluginLoadFailed, why.clone())),
        _ => Err(DawError::new(Code::PluginNotFound, format!("{} is not installed", item.name))),
    }
}

fn instrument_clear(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = instrument_track(e, a)?;
    let t = &mut e.project.tracks[i];
    match t.instrument.take() {
        Some(old) => Ok(Reply::text(format!("{} taken off '{}'", old.name, t.name))),
        None => Ok(Reply::text(format!("'{}' has no instrument", t.name))),
    }
}

fn need_loaded(e: &Engine, a: &Args) -> Result<(usize, host::Instance), DawError> {
    let i = instrument_track(e, a)?;
    let t = &e.project.tracks[i];
    match e.rack.slots.get(&t.id).map(|s| &s.what) {
        Some(What::Loaded(inst)) => Ok((i, inst.clone())),
        Some(What::Missing(why) | What::Failed(why)) => Err(DawError::new(Code::PluginLoadFailed, why.clone())),
        None => Err(DawError::new(Code::BadArgument, format!("'{}' has no instrument yet (instrument.set)", t.name))),
    }
}

fn instrument_show(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (i, inst) = need_loaded(e, a)?;
    if !inst.info().has_editor {
        return Err(DawError::new(Code::EditorFailed, format!("{} has no window of its own", inst.info().name)));
    }
    if e.rack.post.is_none() && !cfg!(test) {
        return Err(DawError::new(Code::EditorFailed, "a plugin's window needs Crucible's own window; this is the command-line program"));
    }
    let (shown, owner, name) = (inst.clone(), e.rack.owner, e.project.tracks[i].name.clone());
    e.rack.on_main(move || shown.show(owner, &name))??;
    Ok(Reply::new(format!("{}'s window is open ('{}')", inst.info().name, e.project.tracks[i].name), json!({ "track": e.project.tracks[i].id, "editor": true })).logged())
}

/// Close a plugin's window. One with a dialog of its own open is given a moment to close that.
fn hide(e: &Engine, inst: &host::Instance) -> Result<(), DawError> {
    for _ in 0..20 {
        let i = inst.clone();
        if e.rack.on_main(move || i.hide())? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(DawError::new(Code::PluginDialogOpen, format!("{} has a message or a file window open: close that first", inst.info().name)))
}

fn instrument_hide(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    if a.flag("all") == Some(true) {
        let all: Vec<host::Instance> = e.rack.serviced.lock().unwrap_or_else(|p| p.into_inner()).clone();
        // Each is tried, whatever the ones before it said.
        let failed: Vec<DawError> = all.iter().filter_map(|i| hide(e, i).err()).collect();
        return failed.into_iter().next().map_or(Ok(Reply::text("Every instrument's window is closed")), Err);
    }
    if a.text("track").is_none() {
        return Err(DawError::new(Code::BadArgument, "instrument.hide needs a track, or --all"));
    }
    let (i, inst) = need_loaded(e, a)?;
    hide(e, &inst)?;
    Ok(Reply::new(format!("{}'s window is closed", inst.info().name), json!({ "track": e.project.tracks[i].id, "editor": false })))
}

/// Load a track's instrument again: the one that was left out, or that was not there or would not
/// load when the project was opened. Those that were left out together with it come back too.
fn instrument_retry(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = instrument_track(e, a)?;
    let t = &e.project.tracks[i];
    let (id, Some(want)) = (t.id, t.instrument.clone()) else {
        return Err(DawError::new(Code::BadArgument, format!("'{}' has no instrument yet (instrument.set)", t.name)));
    };
    if e.rack.loaded(id).is_none() {
        host::suspects::forgive(&want.class_id, true);
        // This one gives up its place, and so do all that were left out: who is no longer blamed comes
        // back with it, the others are left out again.
        let gone: Vec<u32> = e.rack.slots.iter().filter(|(t, s)| **t == id || s.what.left_out()).map(|(t, _)| *t).collect();
        gone.into_iter().for_each(|t| e.rack.take_down(t));
        sync(e);
        crate::play::after_command(e, false, true, true, false);
    }
    let (_, inst) = need_loaded(e, a)?;
    Ok(Reply::new(format!("{} is on '{}'", inst.info().name, e.project.tracks[i].name), json!({ "track": id, "plugin": inst.info() })).logged())
}

fn db(bits: u32) -> Option<f64> {
    let x = f32::from_bits(bits);
    (x > 0.0).then(|| 20.0 * f64::from(x).log10())
}

/// Keyboards plugged in or pulled out are noticed here: from `instrument.status`, which the window asks
/// for a few times a second, and from `Engine::tend`, also while the window is hidden. `all`: as if
/// each had been away, after a sleep.
pub(crate) fn look_for_keyboards(e: &mut Engine, all: bool) {
    let now = e.now();
    if !e.rack.any_loaded() || !(all || e.rack.midi.looked.is_none_or(|t| now.saturating_duration_since(t) >= MIDI_LOOK)) {
        return;
    }
    let before: Vec<usize> = e.rack.midi.open.iter().map(|(i, _)| *i).collect();
    e.rack.midi.refresh(&e.rack.keys, now, all);
    if before != e.rack.midi.open.iter().map(|(i, _)| *i).collect::<Vec<_>>() {
        crate::play::live_update(e); // a track that listens to one keyboard by name
    }
}

fn instrument_status(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    crate::play::heal(e);
    look_for_keyboards(e, false);
    // What happened behind the scenes goes into the log when it is first seen (D-037): a
    // keyboard's first message, and blocks of an instrument's sound that were lost.
    for i in 0..e.rack.midi.names.len() {
        if !e.rack.midi.heard[i] && e.rack.midi.counts[i].load(Relaxed) > 0 {
            e.rack.midi.heard[i] = true;
            diag::event("MIDI", format!("first message from {}", e.rack.midi.names[i]));
        }
    }
    for (track, s) in e.rack.slots.iter_mut() {
        let What::Loaded(i) = &s.what else { continue };
        let (c, name) = (i.counters(), &i.info().name);
        let now = (c.busy.load(Relaxed), c.failed.load(Relaxed), c.bad.load(Relaxed));
        if (now.0, now.1) != (s.told.0, s.told.1) {
            diag::event("PLUGIN", format!("{name} on track #{track}: {} block(s) of silence because the plugin was busy with its settings or window, {} because it failed, of {} so far", now.0 - s.told.0, now.1 - s.told.1, c.blocks.load(Relaxed)));
        }
        if now.2 != s.told.2 {
            diag::warn(Code::PluginBadOutput, format!("{name} on track #{track}: {} sample(s) that were not numbers (NaN or infinity), played as silence", now.2 - s.told.2));
        }
        s.told = now;
        if c.hangs() && !std::mem::replace(&mut s.hangs, true) {
            diag::warn(Code::PluginProcessFailed, format!("{name} on track #{track}: {}", host::instance::HANGS));
        }
    }
    let crate::play::LiveLevels { tracks: meters, master, output } = crate::play::live_levels(e);
    let mut text = String::new();
    let mut list = Vec::new();
    for t in e.project.tracks.iter().filter(|t| t.instrument.is_some()) {
        let live = e.rack.live.contains(&t.id);
        let peak = meters.iter().find(|m| m.0 == t.id).map(|m| [db(m.1), db(m.2)]);
        let (state, why, extra) = match (e.rack.slots.get(&t.id).map(|s| &s.what), &t.instrument) {
            (Some(What::Loaded(i)), _) => {
                let c = i.counters();
                ("loaded", None, json!({ "plugin": i.info(), "editor": i.shown(), "busy_blocks": c.busy.load(Relaxed), "failed_blocks": c.failed.load(Relaxed), "lost_midi": c.lost_midi.load(Relaxed), "bad_samples": c.bad.load(Relaxed), "blocks": c.blocks.load(Relaxed), "unsaved": c.touched.load(Relaxed), "sound": i.sound() }))
            }
            (Some(What::Missing(w)), _) => ("missing", Some(w.clone()), json!({})),
            (Some(What::Failed(w)), _) => ("failed", Some(w.clone()), json!({})),
            (None, _) => ("none", None, json!({})),
        };
        let note = e.rack.slots.get(&t.id).and_then(|s| match (&s.what, &s.unrestored, &t.instrument) {
            (What::Loaded(i), ..) if i.counters().hangs() => Some(host::instance::HANGS.to_string()),
            (What::Loaded(i), Some(_), Some(want)) => {
                let made_by = if want.version == i.info().version { String::new() } else { format!(" (made with version {}, this is {})", want.version, i.info().version) };
                Some(format!("started with its default sound; the saved one is kept{made_by}"))
            }
            _ => None,
        });
        let sound = extra["sound"].as_str().map(|s| format!(", sound '{s}'")).unwrap_or_default();
        text.push_str(&format!("{}: {}{sound}{}{}\n", t.name, t.instrument.as_ref().map_or("no instrument".to_string(), |i| format!("{} by {}", i.name, i.vendor)), match state { "loaded" => if live { ", played by the keyboards" } else { "" }, "missing" => ", NOT INSTALLED", "failed" => ", DID NOT LOAD", _ => "" }, why.as_ref().or(note.as_ref()).map(|w| format!(" ({w})")).unwrap_or_default()));
        let left_out = e.rack.slots.get(&t.id).is_some_and(|s| s.what.left_out());
        let mut j = json!({ "track": t.id, "state": state, "why": why, "left_out": left_out, "note": note, "live": live, "peak": peak, "input": t.input, "channel": t.input_channel });
        if let (Some(a), Some(b)) = (j.as_object_mut(), extra.as_object()) {
            a.extend(b.clone());
        }
        list.push(j);
    }
    let m = &e.rack.midi;
    let keyboards: Vec<_> = m.open.iter().map(|(i, _)| json!({ "name": m.names[*i], "messages": m.counts[*i].load(Relaxed) })).collect();
    text.push_str(&match (m.open.len(), e.rack.any_loaded()) {
        (0, false) => "Keyboards: not opened (no instrument is loaded)".to_string(),
        (0, true) => "Keyboards: none connected".to_string(),
        _ => format!("Keyboards: {}", m.open.iter().map(|(i, _)| format!("{} ({} messages)", m.names[*i], m.counts[*i].load(Relaxed))).collect::<Vec<_>>().join(", ")),
    });
    for (name, why) in &m.refused {
        text.push_str(&format!("\nCould not open {name}: {why}"));
    }
    if let Some(s) = &e.rack.silent {
        text.push_str(&format!("\nNo sound: {s}"));
    }
    Ok(Reply::new(
        text,
        json!({
            "instruments": list, "keyboards": keyboards, "refused": m.refused.iter().map(|(n, w)| json!({ "name": n, "why": w })).collect::<Vec<_>>(), "midi_error": m.error,
            "output": output, "silent": e.rack.silent, "peak": master.map(|p| [db(p[0]), db(p[1])]), "unsaved": e.rack.touched(),
        }),
    ))
}

fn instrument_note(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (i, _) = need_loaded(e, a)?;
    let pitch = a.need_int("pitch")?;
    let velocity = a.int("velocity").unwrap_or(100);
    if !(0..=127).contains(&pitch) || !(1..=127).contains(&velocity) {
        return Err(DawError::new(Code::ValueOutOfRange, "pitch is 0 to 127 and velocity 1 to 127"));
    }
    let off = a.flag("off") == Some(true);
    let (track, pitch) = (e.project.tracks[i].id, pitch as u8);
    let (keys, timed) = (crate::play::keys_to(e, track), e.rack.timed.clone());
    let up = Key { track, source: 0, midi: host::Midi::note_off(0, 0, pitch) };
    // Pressed again before its time was up: it comes up now, and only at the end of the new press. The
    // first one's end came in the middle of the second (a note dragged up and back, 2026-12-29).
    let again = timed.lock().unwrap_or_else(|p| p.into_inner()).remove(&(track, pitch)).is_some();
    let lost = ((off || again) && !keys.push(up)) || (!off && !keys.push(Key { midi: host::Midi::note_on(0, 0, pitch, velocity as u8), ..up }));
    if lost {
        return Err(DawError::new(Code::StreamStartFailed, e.rack.silent.clone().unwrap_or_else(|| "no audio device is taking notes".to_string())));
    }
    // Released from here, not by a second command: that one may wait behind something slow. If the
    // instrument has changed hands by then, who has it now has let go already (`InstSource::fresh`).
    if let Some(s) = a.number("seconds").filter(|_| !off) {
        let ends = Instant::now() + Duration::from_secs_f64(s.clamp(0.01, 60.0));
        timed.lock().unwrap_or_else(|p| p.into_inner()).insert((track, pitch), ends);
        std::thread::spawn(move || {
            std::thread::sleep(ends.saturating_duration_since(Instant::now()));
            let mut timed = timed.lock().unwrap_or_else(|p| p.into_inner());
            if timed.get(&(track, pitch)) == Some(&ends) {
                timed.remove(&(track, pitch));
                keys.push(up);
            }
        });
    }
    Ok(Reply::text(format!("Key {pitch} {} on '{}'", if off { "released" } else { "pressed" }, e.project.tracks[i].name)))
}

fn track_live(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = instrument_track(e, a)?;
    let (id, name) = (e.project.tracks[i].id, e.project.tracks[i].name.clone());
    let on = a.text("state") != Some("off");
    if a.flag("only") == Some(true) {
        e.rack.live.clear();
    }
    e.rack.live.retain(|t| *t != id);
    if on {
        e.rack.live.push(id);
    }
    crate::play::live_update(e);
    Ok(Reply::new(format!("The keyboards {} '{name}'", if on { "play" } else { "no longer play" }), json!({ "live": e.rack.live })))
}

fn track_input(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = instrument_track(e, a)?;
    let keyboard = a.need_text("keyboard")?.trim();
    let channel = a.int("channel");
    if channel.is_some_and(|c| !(0..=16).contains(&c)) {
        return Err(DawError::new(Code::ValueOutOfRange, "MIDI channels are 1 to 16; 0 means all of them"));
    }
    let t = &mut e.project.tracks[i];
    t.input = (!keyboard.eq_ignore_ascii_case("all") && !keyboard.is_empty()).then(|| keyboard.to_string());
    if let Some(c) = channel {
        t.input_channel = c as u8;
    }
    Ok(Reply::text(format!("'{}' listens to {}, {}", t.name, t.input.as_deref().unwrap_or("every keyboard"), if t.input_channel == 0 { "every channel".to_string() } else { format!("channel {}", t.input_channel) })))
}

/// For tests: make the test instrument (`crucible-test-synth`) the one plugin this process
/// knows, in a plugin list of its own, and return its name.
#[cfg(test)]
pub(crate) fn test_synth() -> &'static str {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = crucible_diagnostics::test_folder("engine-synth");
        let _ = std::fs::remove_dir_all(&dir);
        let bundle = crucible_test_synth::bundle_into(&dir).expect("the test plugin");
        // SAFETY: set once, and every test that reads the plugin list comes through here first.
        unsafe { std::env::set_var(catalog::FILE_ENV, dir.join("plugins.json")) };
        let found = catalog::add_probed(&bundle, host::probe_in_process(&bundle)).expect("the plugin list");
        // A test run that was stopped in the middle is no reason to leave the plugin out of this one.
        found.iter().for_each(|i| host::suspects::forgive(&i.class_id, false));
    });
    crucible_test_synth::NAME
}

/// For tests: the loaded plugin on a track, to reach its settings directly.
#[cfg(test)]
pub(crate) fn test_instance(e: &Engine, track: u32) -> host::Instance {
    e.rack.loaded(track).expect("an instrument is loaded on the track").clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command;

    #[test]
    fn keys_keep_their_order_and_a_full_queue_refuses() {
        let q = Keys::new();
        for n in 0..1024u32 {
            assert!(q.push(Key { track: n % 7, source: (n % 5) as u16, midi: host::Midi::note_on(0, (n % 16) as u8, (n % 128) as u8, 100) }));
        }
        assert!(!q.push(Key { track: 0, source: 0, midi: host::Midi::default() }), "a full queue took another key");
        for n in 0..1024u32 {
            let k = q.pop().unwrap();
            assert_eq!((k.track, k.source, k.midi), (n % 7, (n % 5) as u16, host::Midi::note_on(0, (n % 16) as u8, (n % 128) as u8, 100)));
        }
        assert!(q.pop().is_none());
    }

    /// An instrument that was missing, or would not load, when the project was opened is tried again
    /// when it is chosen (which the window does after a scan that found it), with the settings the
    /// project has for it.
    #[test]
    fn an_instrument_found_later_loads_with_its_settings() {
        let dir = crucible_diagnostics::test_folder("rack-later");
        let _ = std::fs::remove_dir_all(&dir);
        let run = |e: &mut Engine, line: &str| {
            for tokens in crate::command::split_statements(line).unwrap() {
                e.execute(&tokens).unwrap_or_else(|err| panic!("{line}: {err}"));
            }
        };
        let mut e = Engine::new();
        run(&mut e, &format!("track.add Keys; instrument.set Keys \"{}\"", test_synth()));
        let i = test_instance(&e, 1);
        let mut state = i.state().unwrap();
        let at = state.windows(8).position(|w| w == 1.0f64.to_le_bytes()).unwrap();
        state[at..at + 8].copy_from_slice(&0.5f64.to_le_bytes());
        i.set_state(&state).unwrap();
        run(&mut e, &format!("project.save \"{}\"", dir.join("Song").display()));
        for what in [What::Missing("not here".into()), What::Failed("no licence".into())] {
            e.rack.slots.get_mut(&1).unwrap().what = what;
            e.rack.attic.clear();
            assert!(e.rack.loaded(1).is_none());
            let class = e.project().tracks[0].instrument.as_ref().unwrap().class_id.clone();
            run(&mut e, &format!("instrument.set #1 {class}"));
            assert_eq!(test_instance(&e, 1).state().unwrap(), state);
            assert!(!e.is_dirty(), "the project is as it was saved");
        }
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The main thread is at something (a message box that a plugin opened by itself, a window it takes long
    /// to draw). Whoever asks for the instruments ten times a second, as the window does, has the engine
    /// while it asks, so that must not wait: until 2026-12-28 neither Stop nor anything else was heard
    /// meanwhile.
    #[test]
    fn a_busy_main_thread_does_not_hold_the_engine() {
        let (post, jobs) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let mut e = Engine::new();
        let to = Mutex::new(post);
        e.set_main_thread(Arc::new(move |job| drop(to.lock().unwrap().send(job))));
        let name = test_synth();
        let commands = std::thread::spawn(move || {
            for t in command::split_statements(&format!("track.add Keys; instrument.set Keys \"{name}\"")).unwrap() {
                e.execute(&t).unwrap();
            }
            let (tell, busy) = mpsc::channel();
            let (over, wait) = mpsc::channel::<()>();
            e.rack.post.as_ref().unwrap().0(Box::new(move || {
                tell.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(3));
            }));
            busy.recv().unwrap();
            for line in ["instrument.status", "track.gain Keys -3", "undo", "transport.seek 4", "transport.stop"] {
                let t0 = Instant::now();
                e.execute(&command::split_statements(line).unwrap()[0]).unwrap();
                assert!(t0.elapsed() < Duration::from_millis(1_500), "{line} waited {:?}", t0.elapsed());
            }
            drop(over);
            e.close();
        });
        while let Ok(job) = jobs.recv() {
            job();
        }
        commands.join().unwrap();
    }

    #[test]
    fn clip_notes_become_presses_and_releases_in_time_order() {
        let mut e = Engine::new();
        for line in ["track.add Keys --kind instrument", "clip.add Keys 1 4", "note.add 1 60 0 1", "note.add 1 64 1 1", "note.add 1 60 1 1", "note.add 1 67 3.5 2"] {
            for tokens in crate::command::split_statements(line).unwrap() {
                e.execute(&tokens).unwrap_or_else(|err| panic!("{line}: {err}"));
            }
        }
        let (ev, id) = events(e.project(), 1);
        let fpb = 24_000u64; // 120 BPM at 48 kHz
        let got: Vec<(u64, u8, bool)> = ev.iter().map(|x| (x.frame, x.pitch, x.velocity > 0)).collect();
        // The clip starts at beat 1. The last note runs past the clip's end (beat 5) and is cut there.
        assert_eq!(got, vec![(fpb, 60, true), (2 * fpb, 60, false), (2 * fpb, 60, true), (2 * fpb, 64, true), (3 * fpb, 60, false), (3 * fpb, 64, false), (fpb * 9 / 2, 67, true), (5 * fpb, 67, false)]);
        assert_eq!(events(e.project(), 1).1, id, "the same notes must give the same number");
    }
}
