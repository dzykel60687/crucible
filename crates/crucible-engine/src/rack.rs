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
use crate::{Effect, Engine};
use crucible_diagnostics::{self as diag, Code, DawError};
use crucible_midi_io as midi;
use crucible_plugin_host::{self as host, catalog};
use crucible_project::{Content, Instrument, Project, STATE_DIR, Track};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Relaxed};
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
    Spec { name: "instrument.hide", args: &[crate::TRACK], help: "Close the instrument's own window.", effect: Effect::System, run: instrument_hide },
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
}

impl Keys {
    pub(crate) fn new() -> Keys {
        Keys { buf: (0..1024).map(|_| AtomicU64::new(0)).collect(), head: AtomicUsize::new(0), tail: AtomicUsize::new(0), write: Mutex::new(()) }
    }

    /// False when the queue is full (nothing is reading: no audio device is open).
    pub(crate) fn push(&self, k: Key) -> bool {
        let _one_writer = self.write.lock().unwrap_or_else(|p| p.into_inner());
        let h = self.head.load(Relaxed);
        if h - self.tail.load(std::sync::atomic::Ordering::Acquire) >= self.buf.len() {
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
    /// Keys held down right now, as bits: by the clips, and by the keyboards on each MIDI channel.
    clip_on: u128,
    key_on: [u128; 16],
    /// The channels on which a keyboard holds the sustain pedal down, as bits.
    pedal: u16,
    /// Let go of the clips' notes, or the keyboards', at the next block.
    drop_clip: bool,
    drop_keys: bool,
    midi: Vec<host::Midi>,
    /// An export waits for the plugin; live playing never does.
    wait: bool,
    /// Taken over from the feeder mid-song (D-056): the frame from which this one plays the
    /// plugin, `u64::MAX` until the feeder has let go of it. Before it: silence, the plugin left
    /// alone. `None`: no hand-over, play at once.
    from: Option<Arc<AtomicU64>>,
    /// The hand-over has happened: this one plays the plugin now.
    taken: bool,
    /// While waiting: the frame expected next, to tell a jump (a seek) from the song running on.
    waited: u64,
    /// It has not played yet, and follows no other in the same place. Whoever had the plugin before
    /// may have left with keys down: the device pulled out, the song started during a test note. They
    /// go up first (2026-12-23: they sounded for ever).
    fresh: bool,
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
    /// sample while the song runs (`rolling`); `keys` is what was played since the last block.
    pub(crate) fn fill(&mut self, start: u64, rolling: bool, keys: &[Key], l: &mut [f32], r: &mut [f32]) {
        if self.from.is_some() && !self.taken {
            let n = l.len() as u64;
            let let_go = self.from.as_ref().map_or(0, |a| a.load(Acquire));
            // A jump after the feeder let go: nobody else plays this stretch, so start here.
            let jumped = let_go != u64::MAX && rolling && self.waited != u64::MAX && start != self.waited;
            let h = if jumped { start } else { let_go };
            if h == u64::MAX || !rolling || start + n <= h {
                // Still the feeder's, or its sound up to `h` is already in the queue.
                self.waited = if rolling { start + n } else { u64::MAX };
                l.fill(0.0);
                r.fill(0.0);
                return;
            }
            self.take_over(let_go, h);
            let o = (h.max(start) - start) as usize;
            l[..o].fill(0.0);
            r[..o].fill(0.0);
            return self.play(h.max(start), rolling, keys, &mut l[o..], &mut r[o..]);
        }
        self.play(start, rolling, keys, l, r);
    }

    /// Begin playing the plugin at frame `h`. The feeder let go of it at `let_go`; the notes the
    /// clips hold there were struck by the feeder and are still sounding. Without a jump
    /// (`h == let_go`) they are noted as held, so their releases come from here and a Stop lets
    /// them go. After a jump they are let go at once, as any jump does.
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
        self.drop_clip = h != let_go;
        self.cursor = self.events.partition_point(|e| e.frame < h);
        (self.next, self.rolling) = (h, true);
    }

    /// A mixer for the callback that takes this track over from the feeder mid-song (D-056).
    pub(crate) fn take_over_at(&mut self, at: Arc<AtomicU64>) {
        self.from = Some(at);
    }

    fn play(&mut self, start: u64, rolling: bool, keys: &[Key], l: &mut [f32], r: &mut [f32]) {
        let n = l.len() as u64;
        self.midi.clear();
        let jumped = rolling && (!self.rolling || start != self.next);
        if self.drop_clip || jumped || (self.rolling && !rolling) {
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
            if jumped {
                self.cursor = self.events.partition_point(|e| e.frame < start);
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
        self.rolling = rolling;
        self.proc.process(&self.midi, l, r, self.wait);
    }

    /// Take over from the same track's instrument in the mixer this one replaces: what is
    /// sounding carries on. Notes whose clips changed are let go, as are held keys the track no
    /// longer listens to. No allocation.
    pub(crate) fn adopt(&mut self, old: &mut InstSource) {
        self.proc.follow(&mut old.proc);
        self.fresh = old.fresh;
        (self.clip_on, self.key_on, self.pedal, self.rolling, self.next) = (old.clip_on, old.key_on, old.pedal, old.rolling, old.next);
        (self.taken, self.waited) = (old.taken || old.from.is_none(), old.waited);
        if self.events_id == old.events_id {
            self.cursor = old.cursor;
        } else {
            (self.drop_clip, self.next) = (true, u64::MAX);
        }
        self.drop_keys = self.route != old.route;
    }

    pub(crate) fn track(&self) -> u32 {
        self.track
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

/// A track's MIDI clips as one list of key presses and releases in time order. A note that
/// starts before its clip's left edge does not sound; one that runs past the right edge is cut
/// there. At the same instant releases come first, so a repeated note is struck again.
fn events(p: &Project, track: u32) -> (Vec<Ev>, u64) {
    let fpt = p.frames_per_tick();
    let frame = |tick: i64| (tick.max(0) as f64 * fpt).round() as u64;
    let mut out = Vec::new();
    for c in p.clips.iter().filter(|c| c.track == track) {
        let Content::Midi { notes } = &c.content else { continue };
        for n in notes.iter().filter(|n| n.start >= c.offset && n.start < c.offset + c.length) {
            let on = c.start + (n.start - c.offset);
            let off = (on + n.length).min(c.end());
            out.push(Ev { frame: frame(on), pitch: n.pitch & 127, velocity: n.velocity.clamp(1, 127) });
            out.push(Ev { frame: frame(off).max(frame(on) + 1), pitch: n.pitch & 127, velocity: 0 });
        }
    }
    out.sort_by_key(|e| (e.frame, e.velocity > 0, e.pitch));
    // FNV-1a over the list: the same notes give the same number.
    let id = out.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, e| (h ^ (e.frame << 16 | u64::from(e.pitch) << 8 | u64::from(e.velocity))).wrapping_mul(0x0100_0000_01b3));
    (out, id)
}

// ---------------------------------------------------------------- the keyboards

/// The MIDI inputs of this session. A keyboard keeps its place in `names` for as long as the
/// program runs, also while it is unplugged, so the audio thread can tell them apart by number.
#[derive(Default)]
struct MidiIn {
    names: Vec<String>,
    counts: Vec<Arc<AtomicU64>>,
    /// Keyboards whose first message is in the log.
    heard: Vec<bool>,
    open: Vec<(usize, midi::Connection)>,
    /// Keyboards that would not open, with why (usually: another program has it).
    refused: Vec<(String, String)>,
    /// When those were last tried.
    tried: Option<Instant>,
    error: Option<String>,
    looked: Option<Instant>,
}

impl MidiIn {
    /// Open every keyboard that is connected and not open yet; let go of the ones that left.
    fn refresh(&mut self, keys: &Arc<Keys>) {
        self.looked = Some(Instant::now());
        let report = midi::enumerate_inputs();
        self.error = report.error;
        self.open.retain(|(i, c)| {
            let still = report.inputs.iter().any(|p| p.id == c.id);
            if !still {
                diag::event("MIDI", format!("keyboard disconnected: {}", self.names[*i]));
                let_go(keys, *i as u16);
            }
            still
        });
        // One that another program had is tried again every few seconds: that program may have
        // closed. (Until 2026-12-22 it stayed dead until it was unplugged.)
        self.refused.retain(|(name, _)| report.inputs.iter().any(|p| p.name == *name));
        let again = self.tried.is_none_or(|t| t.elapsed() > Duration::from_secs(5));
        for p in &report.inputs {
            let refused = self.refused.iter().position(|(n, _)| *n == p.name);
            if self.open.iter().any(|(_, c)| c.id == p.id) || (refused.is_some() && !again) {
                continue;
            }
            let i = self.names.iter().position(|n| *n == p.name).unwrap_or_else(|| {
                self.names.push(p.name.clone());
                self.counts.push(Arc::new(AtomicU64::new(0)));
                self.heard.push(false);
                self.names.len() - 1
            });
            let (keys, count) = (keys.clone(), self.counts[i].clone());
            let opened = midi::connect(&p.id, move |bytes| {
                count.fetch_add(1, Relaxed);
                keys.push(Key { track: 0, source: i as u16, midi: host::Midi { offset: 0, status: bytes[0], a: bytes.get(1).copied().unwrap_or(0), b: bytes.get(2).copied().unwrap_or(0) } });
            });
            match opened {
                Ok(c) => {
                    diag::event("MIDI", format!("keyboard connected: {}", p.name));
                    self.open.push((i, c));
                    if let Some(r) = refused {
                        self.refused.remove(r);
                    }
                }
                Err(e) => {
                    self.tried = Some(Instant::now());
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

    fn close(&mut self) {
        if !self.open.is_empty() {
            diag::event("MIDI", format!("{} keyboard(s) let go", self.open.len()));
        }
        self.open.clear();
        self.refused.clear();
        (self.looked, self.tried) = (None, None);
    }

    /// The place of the keyboard whose name contains `text`, among those open now.
    fn index_of(&self, text: &str) -> u16 {
        let t = text.to_lowercase();
        self.open.iter().map(|(i, _)| *i).find(|i| self.names[*i].to_lowercase().contains(&t)).map_or(u16::MAX, |i| i as u16)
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

struct Slot {
    class_id: String,
    rate: u32,
    what: What,
    /// Blocks lost (the plugin was busy, the plugin failed) and samples that were not numbers,
    /// as last put in the log.
    told: (u64, u64, u64),
}

pub(crate) struct Rack {
    post: Option<(MainThread, ThreadId)>,
    pub(crate) probe: Option<host::ProbeCommand>,
    slots: HashMap<u32, Slot>,
    /// Settings of plugins that were taken down this session, by track and class id, so undoing
    /// the removal brings the sound back as it was; and whether they were changed since the save.
    attic: HashMap<(u32, String), (Vec<u8>, bool)>,
    /// The tracks the keyboards play.
    live: Vec<u32>,
    midi: MidiIn,
    pub(crate) keys: Arc<Keys>,
    /// The program's main window (its native handle): plugins' windows float above it.
    pub(crate) owner: Option<isize>,
    /// The loaded plugins, for the main thread's regular look-in (`PluginService`).
    serviced: Arc<Mutex<Vec<host::Instance>>>,
    /// Why the instruments cannot be heard, when the audio device would not open.
    pub(crate) silent: Option<String>,
}

/// What a front end calls from its main thread a few times a second, without the engine: keeps
/// the plugins' windows alive and notices settings changed in them.
#[derive(Clone)]
pub struct PluginService(Arc<Mutex<Vec<host::Instance>>>);

impl PluginService {
    pub fn tick(&self) {
        let all = self.0.lock().unwrap_or_else(|p| p.into_inner()).clone();
        for i in &all {
            i.service();
        }
        host::instance::bury();
    }
}

impl Rack {
    pub(crate) fn new() -> Rack {
        Rack { post: None, probe: None, slots: HashMap::new(), attic: HashMap::new(), live: Vec::new(), midi: MidiIn::default(), keys: Arc::new(Keys::new()), owner: None, serviced: Arc::default(), silent: None }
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
        Some(Box::new(InstSource { proc: inst.processor(), track: t.id, route, events, events_id, cursor: 0, next: u64::MAX, rolling: false, clip_on: 0, key_on: [0; 16], pedal: 0, drop_clip: false, drop_keys: false, midi: Vec::with_capacity(MIDI_ROOM + 16), wait: export, from: None, taken: false, waited: u64::MAX, fresh: true }))
    }

    /// Tell every loaded plugin that an export begins or has ended.
    pub(crate) fn offline(&self, offline: bool, rate: u32) {
        for (track, inst) in self.slots.iter().filter_map(|(t, s)| match &s.what {
            What::Loaded(i) => Some((*t, i.clone())),
            _ => None,
        }) {
            match self.on_main(move || inst.set_offline(offline, LIVE_BLOCK, rate)) {
                Ok(Ok(())) => {}
                Ok(Err(e)) | Err(e) => diag::warn(e.code, format!("track #{track}: {}", e.message)),
            }
        }
    }

    fn take_down(&mut self, track: u32) {
        let Some(slot) = self.slots.remove(&track) else { return };
        let What::Loaded(inst) = slot.what else { return };
        let i = inst.clone();
        // Its settings are kept for this session, so undoing the removal restores the sound.
        match self.on_main(move || {
            let changed = i.counters().touched.load(Relaxed);
            let state = i.state();
            i.unload();
            state.map(|bytes| (bytes, changed))
        }) {
            Ok(Ok(kept)) => {
                self.attic.insert((track, slot.class_id.to_lowercase()), kept);
            }
            Ok(Err(e)) | Err(e) => diag::warn(e.code, format!("{}: its settings could not be kept: {}", inst.info().name, e.message)),
        }
    }

    fn put_up(&mut self, track: u32, want: &Instrument, rate: u32, cat: &catalog::Catalog, saved: Option<PathBuf>) {
        let what = match cat.plugins.iter().find(|p| p.class_id.eq_ignore_ascii_case(&want.class_id)) {
            None => {
                let why = format!("{} by {} is not among the plugins found on this machine. Install it and scan again; its saved settings are kept.", want.name, want.vendor);
                diag::warn(Code::PluginNotFound, format!("track #{track}: {why}"));
                What::Missing(why)
            }
            Some(item) => {
                let (path, class) = (item.path.clone(), item.class_id.clone());
                match self.on_main(move || host::Instance::load(&path, Some(&class), rate, LIVE_BLOCK)) {
                    Ok(Ok(inst)) => {
                        let from_file = || saved.and_then(|f| std::fs::read(&f).map_err(|e| diag::warn(Code::StateRestoreFailed, format!("{}: {e}", f.display()))).ok()).map(|bytes| (bytes, false));
                        if let Some((bytes, changed)) = self.attic.remove(&(track, want.class_id.to_lowercase())).or_else(from_file) {
                            let i = inst.clone();
                            if let Ok(Err(e)) | Err(e) = self.on_main(move || i.set_state(&bytes)) {
                                diag::warn(e.code, e.message);
                            }
                            // What was not saved before it was taken down still is not.
                            inst.counters().touched.store(changed, Relaxed);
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
        self.slots.insert(track, Slot { class_id: want.class_id.clone(), rate, what, told: (0, 0, 0) });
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

fn state_file(e: &Engine, i: &Instrument) -> Option<PathBuf> {
    Some(e.side()?.join(STATE_DIR).join(i.state.as_ref()?))
}

/// Bring the loaded plugins in step with the project. Called after every command that is not a
/// read. Returns true when a plugin was loaded or taken down.
pub(crate) fn sync(e: &mut Engine) -> bool {
    let rate = e.project.sample_rate;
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
            let saved = state_file(e, inst);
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
        r.midi.refresh(&r.keys);
    } else {
        r.midi.close();
    }
    let _ = r.on_main(host::instance::bury);
    true
}

/// Write every loaded plugin's settings into `target` (the project's working folder, D-046) and
/// note the file in the project, for `project.save`, which then puts them inside the project's
/// file. A plugin that is not loaded keeps the file it had; saving somewhere new takes that file
/// along from `from`, the working folder until now. Returns what could not be saved, in words.
/// Each with its code. The plugins written down count as unchanged from here on and go into `written`: if the save
/// fails after all, `still_changed` takes that back.
pub(crate) fn save_states(e: &mut Engine, target: &Path, from: Option<&Path>, written: &mut Vec<host::Instance>) -> Vec<String> {
    let mut problems = Vec::new();
    let dir = target.join(STATE_DIR);
    for i in 0..e.project.tracks.len() {
        let (id, Some(inst)) = (e.project.tracks[i].id, e.project.tracks[i].instrument.clone()) else { continue };
        match e.rack.loaded(id).cloned() {
            Some(loaded) => {
                let l = loaded.clone();
                // Before its settings are read, so a change made meanwhile counts again.
                let changed = loaded.counters().touched.swap(false, Relaxed);
                let done = e.rack.on_main(move || l.state()).and_then(|r| r).and_then(|bytes| {
                    let file = format!("track-{id}.vststate");
                    let fail = |err: std::io::Error| DawError::new(Code::StateSaveFailed, format!("{}: {err}", dir.join(&file).display()));
                    std::fs::create_dir_all(&dir).map_err(fail)?;
                    let tmp = dir.join(format!("{file}.part"));
                    std::fs::write(&tmp, &bytes).map_err(fail)?;
                    std::fs::rename(&tmp, dir.join(&file)).map_err(fail)?;
                    Ok(file)
                });
                match done {
                    Ok(file) => {
                        if let Some(t) = e.project.tracks[i].instrument.as_mut() {
                            t.state = Some(file);
                        }
                        if changed {
                            written.push(loaded);
                        }
                    }
                    Err(err) => {
                        loaded.counters().touched.fetch_or(changed, Relaxed);
                        diag::error(err.code, err.message.clone());
                        problems.push(format!("{}: {}'s settings were not saved: {}", err.code.id(), inst.name, err.message));
                    }
                }
            }
            None => {
                if let (Some(file), Some(from)) = (&inst.state, from.filter(|f| *f != target))
                    && from.join(STATE_DIR).join(file).is_file()
                    && let Err(err) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::copy(from.join(STATE_DIR).join(file), dir.join(file)))
                {
                    problems.push(format!("{}: {}'s saved settings could not be copied: {err}", Code::StateSaveFailed.id(), inst.name));
                }
            }
        }
    }
    problems
}

/// The save that `save_states` was for failed: what it wrote down is not in the project's file.
pub(crate) fn still_changed(written: &[host::Instance]) {
    for i in written {
        i.counters().touched.store(true, Relaxed);
    }
}

// ---------------------------------------------------------------- commands

fn item_json(p: &catalog::Item) -> serde_json::Value {
    json!({ "name": p.name, "vendor": p.vendor, "version": p.version, "category": p.category, "class_id": p.class_id, "instrument": p.is_instrument, "editor": p.has_editor, "path": p.path })
}

fn list_reply(cat: &catalog::Catalog, all: bool, head: String) -> Reply {
    let shown: Vec<&catalog::Item> = cat.plugins.iter().filter(|p| all || p.is_instrument).collect();
    let mut text = head;
    for p in &shown {
        text.push_str(&format!("\n  {} by {} v{}{}", p.name, p.vendor, p.version, if all && !p.category.is_empty() { format!(" ({})", p.category) } else { String::new() }));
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
            "plugins": shown.iter().map(|p| item_json(p)).collect::<Vec<_>>(), "others": cat.plugins.len() - cat.plugins.iter().filter(|p| p.is_instrument).count(),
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
    let item = if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3")) && path.exists() {
        // A file the person pointed at (Browse): ask it what it is, and remember where it is.
        let found = catalog::add(path, e.rack.probe.as_ref().ok_or_else(no_probe)?, Duration::from_secs(PROBE_SECONDS))?;
        found.iter().find(|p| p.is_instrument).or(found.first()).cloned().ok_or_else(|| DawError::new(Code::PluginLoadFailed, format!("{}: no plugin in it", path.display())))?
    } else {
        catalog::load().find(what)?.clone()
    };
    let id = e.project.tracks[i].id;
    // The settings file on record belongs to the plugin that was there before.
    let state = e.project.tracks[i].instrument.as_ref().filter(|old| old.class_id.eq_ignore_ascii_case(&item.class_id)).and_then(|old| old.state.clone());
    e.project.tracks[i].instrument = Some(Instrument { class_id: item.class_id.clone(), name: item.name.clone(), vendor: item.vendor.clone(), version: item.version.clone(), state });
    // One that was missing or would not load is tried again: it may have been installed since.
    if e.rack.slots.get(&id).is_some_and(|s| !matches!(s.what, What::Loaded(_))) {
        e.rack.slots.remove(&id);
    }
    sync(e);
    match e.rack.slots.get(&id).map(|s| &s.what) {
        Some(What::Loaded(inst)) => {
            let info = inst.info().clone();
            // The new instrument is the one the keyboards play.
            e.rack.live = vec![id];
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
    let (shown, owner) = (inst.clone(), e.rack.owner);
    e.rack.on_main(move || shown.show(owner))??;
    Ok(Reply::new(format!("{}'s window is open ('{}')", inst.info().name, e.project.tracks[i].name), json!({ "track": e.project.tracks[i].id, "editor": true })).logged())
}

fn instrument_hide(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (i, inst) = need_loaded(e, a)?;
    let hidden = inst.clone();
    e.rack.on_main(move || hidden.hide())?;
    Ok(Reply::new(format!("{}'s window is closed", inst.info().name), json!({ "track": e.project.tracks[i].id, "editor": false })))
}

fn db(bits: u32) -> Option<f64> {
    let x = f32::from_bits(bits);
    (x > 0.0).then(|| 20.0 * f64::from(x).log10())
}

fn instrument_status(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    crate::play::heal(e);
    // Keyboards plugged in or pulled out are noticed here: the window asks a few times a second.
    if e.rack.any_loaded() && e.rack.midi.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
        let before: Vec<usize> = e.rack.midi.open.iter().map(|(i, _)| *i).collect();
        e.rack.midi.refresh(&e.rack.keys);
        if before != e.rack.midi.open.iter().map(|(i, _)| *i).collect::<Vec<_>>() {
            crate::play::live_update(e); // a track that listens to one keyboard by name
        }
    }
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
    }
    let shown: Vec<(u32, host::Instance)> = e.rack.slots.iter().filter_map(|(t, s)| match &s.what {
        What::Loaded(i) => Some((*t, i.clone())),
        _ => None,
    }).collect();
    let open: HashMap<u32, bool> = e.rack.on_main(move || shown.iter().map(|(t, i)| (*t, i.shown())).collect()).unwrap_or_default();
    let crate::play::LiveLevels { tracks: meters, master, output } = crate::play::live_levels(e);
    let mut text = String::new();
    let mut list = Vec::new();
    for t in e.project.tracks.iter().filter(|t| t.instrument.is_some()) {
        let live = e.rack.live.contains(&t.id);
        let peak = meters.iter().find(|m| m.0 == t.id).map(|m| [db(m.1), db(m.2)]);
        let (state, why, extra) = match (e.rack.slots.get(&t.id).map(|s| &s.what), &t.instrument) {
            (Some(What::Loaded(i)), _) => {
                let c = i.counters();
                ("loaded", None, json!({ "plugin": i.info(), "editor": open.get(&t.id).copied().unwrap_or(false), "busy_blocks": c.busy.load(Relaxed), "failed_blocks": c.failed.load(Relaxed), "lost_midi": c.lost_midi.load(Relaxed), "bad_samples": c.bad.load(Relaxed), "blocks": c.blocks.load(Relaxed), "unsaved": c.touched.load(Relaxed), "sound": i.sound() }))
            }
            (Some(What::Missing(w)), _) => ("missing", Some(w.clone()), json!({})),
            (Some(What::Failed(w)), _) => ("failed", Some(w.clone()), json!({})),
            (None, _) => ("none", None, json!({})),
        };
        let sound = extra["sound"].as_str().map(|s| format!(", sound '{s}'")).unwrap_or_default();
        text.push_str(&format!("{}: {}{sound}{}{}\n", t.name, t.instrument.as_ref().map_or("no instrument".to_string(), |i| format!("{} by {}", i.name, i.vendor)), match state { "loaded" => if live { ", played by the keyboards" } else { "" }, "missing" => ", NOT INSTALLED", "failed" => ", DID NOT LOAD", _ => "" }, why.as_ref().map(|w| format!(" ({w})")).unwrap_or_default()));
        let mut j = json!({ "track": t.id, "state": state, "why": why, "live": live, "peak": peak, "input": t.input, "channel": t.input_channel });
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
    let midi = if off { host::Midi::note_off(0, 0, pitch as u8) } else { host::Midi::note_on(0, 0, pitch as u8, velocity as u8) };
    let track = e.project.tracks[i].id;
    let keys = crate::play::keys_to(e, track);
    if !keys.push(Key { track, source: 0, midi }) {
        return Err(DawError::new(Code::StreamStartFailed, e.rack.silent.clone().unwrap_or_else(|| "no audio device is taking notes".to_string())));
    }
    // Released from here, not by a second command: that one may wait behind something slow. If the
    // instrument has changed hands by then, who has it now has let go already (`InstSource::fresh`).
    if let Some(s) = a.number("seconds").filter(|_| !off) {
        let after = Duration::from_secs_f64(s.clamp(0.01, 60.0));
        std::thread::spawn(move || {
            std::thread::sleep(after);
            keys.push(Key { track, source: 0, midi: host::Midi::note_off(0, 0, pitch as u8) });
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
        catalog::add_probed(&bundle, host::probe_in_process(&bundle)).expect("the plugin list");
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
