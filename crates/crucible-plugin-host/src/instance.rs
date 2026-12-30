//! One loaded plugin, in two halves that live on different threads.
//!
//! - [`Instance`] is the **control** half: load, saved settings ("state"), the editor window,
//!   unload. VST3 wants every one of those calls on one thread, the thread that also runs the
//!   program's windows (`12-known-daw-problems.md` P3). Whoever owns an `Instance` calls it from
//!   that thread only. The thread that loaded a plugin is its control thread.
//! - [`Processor`] is the **audio** half: notes in, sound out. It may live on the audio device's
//!   own thread.
//!
//! Both halves reach the same plugin through one lock (the host library, vst3-host, keeps a
//! plugin's audio and control sides in one object). The audio half never waits for it: it tries
//! for a short moment (`SPIN`), and if the control half still holds it, that block is silence and
//! is counted. The control half holds it only for the length of one call. Short calls (the
//! regular `service`) fit inside the moment the audio half is willing to try; long ones (reading
//! or loading a big instrument's settings, opening its window) cost that one instrument a gap.
//! D-044 records this as the price of the host library, and what would remove it.
//!
//! Portability: none of this is OS code. The editor's native window is vst3-host's.

use crate::editor_window as win;
use crate::module_loader;
use crate::suspects::{FIRST_SOUNDS, Loading, WATCHED};
use crucible_diagnostics::{self as diag, Code, DawError};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};
use vst3_host::{AudioBuffers, MidiChannel, MidiEvent, Plugin, PluginWindow, ProcessMode, RestartFlags, TransportPosition, Vst3Host};

/// How long the audio half keeps trying for the plugin before it gives the block up.
const SPIN: Duration = Duration::from_micros(150);

/// How long the control half, whose thread runs the program's windows, waits for a plugin that is at a
/// block of sound.
const PATIENCE: Duration = Duration::from_secs(2);

/// One that has been at the same block for this long is not expected back. Some take seconds over one: they
/// load a big sound in there, or read it from a slow disk.
const GONE: Duration = Duration::from_secs(10);

/// What the person is told of a plugin that does not answer now, and of one that will not any more.
const BUSY: &str = "it is busy and does not answer. Wait a moment and try again";
pub const HANGS: &str = "it has stopped answering, so its last changes cannot be saved. The rest of the song can. Close Crucible and start it again";

/// The controller number of the sustain pedal.
pub const PEDAL: u8 = 64;

/// One MIDI message for a plugin: the three bytes a keyboard sends, and the sample inside the
/// block where it lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Midi {
    pub offset: u32,
    pub status: u8,
    pub a: u8,
    pub b: u8,
}

impl Midi {
    pub fn note_on(offset: u32, channel: u8, pitch: u8, velocity: u8) -> Midi {
        Midi { offset, status: 0x90 | (channel & 15), a: pitch & 127, b: velocity & 127 }
    }
    pub fn note_off(offset: u32, channel: u8, pitch: u8) -> Midi {
        Midi { offset, status: 0x80 | (channel & 15), a: pitch & 127, b: 0 }
    }
    /// 0 to 15.
    pub fn channel(&self) -> u8 {
        self.status & 15
    }

    fn event(&self) -> Option<MidiEvent> {
        let channel = MidiChannel::from_index(self.channel())?;
        let (a, b) = (self.a & 127, self.b & 127);
        Some(match self.status & 0xF0 {
            0x90 if b > 0 => MidiEvent::NoteOn { channel, note: a, velocity: b },
            0x80 | 0x90 => MidiEvent::NoteOff { channel, note: a, velocity: b },
            0xA0 => MidiEvent::PolyAftertouch { channel, note: a, pressure: b },
            0xB0 => MidiEvent::ControlChange { channel, controller: a, value: b },
            0xD0 => MidiEvent::ChannelAftertouch { channel, pressure: a },
            0xE0 => MidiEvent::PitchBend { channel, value: u16::from(a) | (u16::from(b) << 7) },
            // Program changes have no VST3 event (they go through the plugin's own program
            // lists); everything else is not a channel message.
            _ => return None,
        })
    }
}

/// What a plugin is told about the song at the start of a block. Arpeggiators, synced delays and drum
/// patterns go by it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Song {
    pub runs: bool,
    /// Where it is, or where it stands: the frame, and the same place in quarter notes.
    pub frame: u64,
    pub quarters: f64,
    /// Quarter notes a minute; beats in a bar and the note value of one.
    pub tempo: f64,
    pub signature: [u8; 2],
}

/// What a loaded plugin says about itself.
#[derive(Debug, Clone, Serialize)]
pub struct Loaded {
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub class_id: String,
    pub path: PathBuf,
    pub has_editor: bool,
    pub load_seconds: f64,
}

/// Counted by the audio half, read by anyone.
#[derive(Default)]
pub struct Counters {
    /// Blocks given up because the control half held the plugin.
    pub busy: AtomicU64,
    /// Blocks the plugin itself failed.
    pub failed: AtomicU64,
    /// Blocks processed.
    pub blocks: AtomicU64,
    /// MIDI messages lost: more arrived while the plugin was busy than could be kept for it.
    pub lost_midi: AtomicU64,
    /// Samples the plugin gave that were not numbers (NaN or infinity), made silence before they
    /// could reach an effect and silence the whole mix (review 2026-12-03, A1).
    pub bad: AtomicU64,
    /// The plugin's settings were changed from its own window since this was last cleared.
    pub touched: AtomicBool,
    /// The plugin was taken down: its audio halves make silence.
    pub unloaded: AtomicBool,
    /// When it was last asked for sound, in milliseconds of `CLOCK`. 0: never.
    asked: AtomicU64,
    /// It is at a block of sound at this moment.
    inside: AtomicBool,
    /// Until when the audio half leaves the plugin to the control half (`KeepOut`), in the same measure.
    wanted: AtomicU64,
    /// How many times in a row the regular look-in has found it at a block of sound.
    missed: AtomicU64,
    /// Its own window is open.
    shown: AtomicBool,
}

impl Counters {
    /// It hangs in a block of sound (`GONE`), and keeps whoever asked for it.
    pub fn hangs(&self) -> bool {
        self.inside.load(Acquire) && clock() > self.asked.load(Relaxed) + GONE.as_millis() as u64
    }

    /// The audio half begins no block for a moment, so that whoever comes back within it finds the plugin
    /// free: for the look-in, which never waits.
    fn make_way(&self) {
        self.wanted.fetch_max(clock() + 200, Relaxed);
    }
}

/// While this lives the audio half leaves the plugin alone. One that takes longer over a block than the
/// block lasts would hardly ever be free otherwise; and none can begin to hang in the middle of a call
/// that takes the lock several times over.
#[must_use]
pub struct KeepOut<'a>(&'a Counters);

impl KeepOut<'_> {
    fn new(c: &Counters) -> KeepOut<'_> {
        c.wanted.store(u64::MAX, Relaxed);
        KeepOut(c)
    }
}

impl Drop for KeepOut<'_> {
    fn drop(&mut self) {
        self.0.wanted.store(0, Relaxed);
    }
}

impl Counters {
    /// How long it has been at the block of sound it is at now. `None`: at none.
    pub fn at_a_block(&self) -> Option<Duration> {
        self.inside.load(Relaxed).then(|| CLOCK.elapsed().saturating_sub(Duration::from_millis(self.asked.load(Relaxed))))
    }
}

type Shared = Arc<Mutex<Plugin>>;

/// What `Counters::asked` counts from.
static CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);

fn clock() -> u64 {
    CLOCK.elapsed().as_millis() as u64
}

/// More than the host library can take in one piece (64 MiB), less a margin: what it does not take
/// is missing from the end, and a plugin that does not look says nothing.
const TOO_MUCH: usize = 60 << 20;

/// The keys and sustain pedals a plugin has down, by what it was sent. Whoever plays it may be gone
/// before they let go of them: the audio device pulled out, the song started in the middle of a
/// note (2026-12-23). Touched only by whoever holds the plugin.
#[derive(Default)]
struct Down {
    keys: [[AtomicU64; 2]; 16],
    pedals: AtomicU64,
}

impl Down {
    fn note(&self, m: &Midi) {
        let set = |word: &AtomicU64, bit: u32, down: bool| {
            if down { word.fetch_or(1 << bit, Relaxed) } else { word.fetch_and(!(1 << bit), Relaxed) };
        };
        let (kind, channel) = (m.status & 0xF0, m.channel());
        match kind {
            0x80 | 0x90 => set(&self.keys[usize::from(channel)][usize::from(m.a >> 6 & 1)], u32::from(m.a & 63), kind == 0x90 && m.b > 0),
            0xB0 if m.a == PEDAL => set(&self.pedals, u32::from(channel), m.b >= 64),
            _ => {}
        }
    }

    fn keys(&self, channel: u8) -> u128 {
        let [low, high] = &self.keys[usize::from(channel)];
        u128::from(low.load(Relaxed)) | u128::from(high.load(Relaxed)) << 64
    }
}

/// Which of its sounds a plugin has chosen, as far as it says (Dzyan, 2026-12-22: "what item in
/// the VST's library is playing", for any plugin). VST3 has one standard place for that: the
/// parameter a plugin marks as its program, whose text is the program's name. One that keeps its
/// library to itself marks none, or has only numbers there, and then nothing is known.
#[derive(Default)]
struct Sound {
    /// The parameter it marks.
    program: Option<u32>,
    name: Option<String>,
    /// To be asked again at the next look-in.
    stale: bool,
}

/// `ParameterInfo::kIsProgramChange`.
const IS_PROGRAM: u32 = 1 << 15;

/// What a plugin's program text says about its sound: nothing, if it is a number, its own name, or
/// words that would fit any other as well ("Program 1").
fn sound_name(text: &str, plugin: &str) -> Option<String> {
    const EMPTY: [&str; 10] = ["program", "prog", "preset", "patch", "slot", "bank", "midi", "channel", "default", "empty"];
    let words = |t: &str| t.to_lowercase().split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).map(str::to_string).collect::<Vec<_>>();
    let own = words(plugin);
    let says = words(text).iter().any(|w| !EMPTY.contains(&w.as_str()) && !own.contains(w));
    says.then(|| text.trim().chars().take(200).collect())
}

/// A plugin's open window: vst3-host's, its native handle, and the name it goes by.
struct Shown {
    window: PluginWindow,
    plugin: Shared,
    counters: Arc<Counters>,
    native: Option<isize>,
    title: String,
}

/// A plugin on its way out.
struct Leaving {
    of: Instance,
    stopped: bool,
}

thread_local! {
    /// Open editor windows, by instance. They hold native window handles, which belong to the
    /// thread that made them: the control thread. Never borrowed while a plugin is called: its code
    /// may run the message loop, and this module with it.
    static WINDOWS: RefCell<HashMap<u64, Shown>> = RefCell::new(HashMap::new());
    /// Where windows were when they were closed, by title, for as long as the program runs.
    static PLACES: RefCell<HashMap<String, (i32, i32)>> = RefCell::new(HashMap::new());
    /// Plugins taken down that cannot go yet: an audio half somewhere still holds them, and a
    /// plugin must be destroyed on its control thread; or they have a dialog open.
    static LEAVING: RefCell<Vec<Leaving>> = const { RefCell::new(Vec::new()) };
}

/// What is being asked of which plugin right now, for the log when it never answers.
static DOING: Mutex<Option<String>> = Mutex::new(None);

/// The call a plugin has not come back from, if there is one.
pub fn doing() -> Option<String> {
    DOING.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// The program is closing: whatever hangs from here on (a plugin being taken down, an audio driver), in 14
/// seconds it does end, and the log says what it was at, in `otherwise`'s words if it is no plugin.
/// Set what comes back to true if that is not needed after all. Until 2026-12-28 a program could stay on
/// unseen, holding the project and the sound device until Task Manager was used.
pub fn last_resort(otherwise: impl Fn() -> String + Send + 'static) -> Arc<AtomicBool> {
    let over = Arc::new(AtomicBool::new(false));
    let seen = over.clone();
    let _ = std::thread::Builder::new().name("crucible last resort".into()).spawn(move || {
        std::thread::sleep(Duration::from_secs(14));
        if !seen.load(Relaxed) {
            let what = doing().unwrap_or_else(otherwise);
            diag::end_now(diag::finish(Err(DawError::new(Code::PluginHeldTheEnd, format!("still at this 14 seconds after it was closed: {what}")).into())));
        }
    });
    over
}

fn ask<R>(plugin: &str, what: &str, call: impl FnOnce() -> R) -> R {
    let set = |to: Option<String>| std::mem::replace(&mut *DOING.lock().unwrap_or_else(|p| p.into_inner()), to);
    let before = set(Some(format!("{plugin}: {what}")));
    let answer = call();
    set(before);
    answer
}

/// The dialog a plugin with a window has open.
fn dialog_of(id: u64) -> Option<win::Dialog> {
    let native = WINDOWS.with_borrow(|all| all.get(&id).and_then(|w| w.native))?;
    win::dialog(native)
}

/// Close the plugin's window, if it is open. Remembers where it was.
fn close_window(id: u64, name: &str) -> bool {
    let Some(mut w) = WINDOWS.with_borrow_mut(|all| all.remove(&id)) else { return false };
    w.counters.shown.store(false, Relaxed);
    if let Some(at) = w.native.and_then(win::place) {
        PLACES.with_borrow_mut(|all| all.insert(std::mem::take(&mut w.title), at));
    }
    ask(name, "closing its window", || w.window.close());
    true
}

/// Windows is taking this window away together with the main one, whose it is. It is still there now: the
/// last moment to tell the plugin. (Until 2026-12-28 it was told when it was gone, and some crash at
/// that: a crash after a normal close.)
pub(crate) fn window_dies(native: isize) {
    let Some(id) = WINDOWS.with_borrow(|all| all.iter().find(|(_, w)| w.native == Some(native)).map(|(id, _)| *id)) else { return };
    let (plugin, counters) = WINDOWS.with_borrow(|all| (all[&id].plugin.clone(), all[&id].counters.clone()));
    let _turn = KeepOut::new(&counters);
    // It may be busy with a block of sound, but not if this very thread is in the middle of it.
    let free = (0..100).any(|_| !matches!(plugin.try_lock(), Err(TryLockError::WouldBlock)) || { std::thread::sleep(Duration::from_millis(1)); false });
    if free {
        let over = last_resort(String::new);
        close_window(id, "a plugin");
        over.store(true, Relaxed);
    }
}

/// Take down the plugins that were given up, as far as they can go: one with a dialog open waits
/// until that is closed (it is asked to), and one that an audio half still holds is destroyed
/// later: perhaps never, if it hangs. Call it now and then from the control thread (the regular
/// `service` round does).
pub fn bury() {
    // Taken out for the time being: a plugin that goes may run the message loop, and this again.
    let (mut stay, mut gone) = (Vec::new(), Vec::new());
    for mut p in LEAVING.take() {
        let name = p.of.info.name.clone();
        if let Some(d) = dialog_of(p.of.id) {
            win::close_dialog(d);
            stay.push(p);
            continue;
        }
        if !p.stopped {
            if matches!(p.of.plugin.try_lock(), Err(TryLockError::WouldBlock)) {
                if p.of.counters.inside.load(Relaxed) {
                    p.of.out_of_sight();
                }
                stay.push(p);
                continue;
            }
            close_window(p.of.id, &name);
            ask(&name, "stopping it", || drop(lock(&p.of.plugin).stop_processing()));
            p.stopped = true;
            diag::info(format!("{name}: unloaded"));
        }
        if Arc::strong_count(&p.of.plugin) > 1 { stay.push(p) } else { gone.push(p) }
    }
    LEAVING.with_borrow_mut(|all| all.extend(stay));
    for p in gone {
        // The process's memory before and after, in the log: whether a plugin gives back what it
        // took when it goes (Dzyan, 2026-11-28: about 400 MB stayed after Keyscape was removed).
        let (before, t0) = (diag::process_memory_mb(), Instant::now());
        let name = p.of.info.name.clone();
        ask(&name, "taking it down", || drop(p.of));
        let mb = |m: Option<f64>| m.map_or("?".to_string(), |m| format!("{m:.0} MB"));
        diag::info(format!("{name}: destroyed in {:.0} ms | process memory {} before, {} after", t0.elapsed().as_secs_f64() * 1000.0, mb(before), mb(diag::process_memory_mb())));
    }
}

/// The program ends: the last plugins go, and their files are told. On the control thread, when
/// nothing plays any more.
pub fn goodbye() {
    bury();
    if LEAVING.with_borrow(Vec::is_empty) {
        ask("the plugins' files", "their own clean-up at the end", module_loader::end);
    }
}

/// How a plugin that asks to be switched off and on is answered: once, and then less and less
/// often if it changes nothing. Some say so each time they are switched on (nih-plug does, as
/// Ardour found: docs/12, P4), and until 2026-12-28 that went on 30 times a second, for ever.
#[derive(Default)]
struct Restarts {
    last: Option<Instant>,
    /// How long the next one is put off, from the last.
    wait: Duration,
    /// What it asked for, as last put in the log.
    told: i32,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct Instance {
    id: u64,
    plugin: Shared,
    info: Arc<Loaded>,
    counters: Arc<Counters>,
    down: Arc<Down>,
    sound: Arc<Mutex<Sound>>,
    restarts: Arc<Mutex<Restarts>>,
    /// Until it has come through its first seconds (`suspects`), and when those began.
    loading: Arc<Mutex<Option<Loading>>>,
    since: Instant,
    /// The largest block the plugin was told to expect, and the sample rate.
    block: usize,
    rate: u32,
    /// It has one output channel, for both ears.
    mono: bool,
}

fn lock(p: &Shared) -> MutexGuard<'_, Plugin> {
    p.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// The main output and the notes' way in. The host library switches on what the plugin marks as on
/// from the start; one that marks nothing made no sound until 2026-12-28.
fn switch_on_main_output(p: &mut Plugin) {
    use vst3_host::{BusDirection, MediaType};
    if p.audio_bus_layout().is_ok_and(|l| l.outputs.first().is_some_and(|b| !b.active)) {
        for (media, direction) in [(MediaType::Audio, BusDirection::Output), (MediaType::Event, BusDirection::Input)] {
            if let Err(e) = p.set_bus_active(media, direction, 0, true) {
                diag::info(format!("{}: {e}", p.info().name));
            }
        }
    }
}

impl Instance {
    /// Load a plugin from its bundle, ready to make sound at `rate` in blocks of up to `block`
    /// frames. `class_id` picks one plugin out of a bundle that holds several.
    pub fn load(bundle: &Path, class_id: Option<&str>, rate: u32, block: usize) -> Result<Instance, DawError> {
        let t0 = Instant::now();
        let fail = |what: &str, e: vst3_host::Error| DawError::new(Code::PluginLoadFailed, format!("{}: {what}: {e}", bundle.display()));
        let mut host = Vst3Host::builder().sample_rate(f64::from(rate)).block_size(block).build().map_err(|e| DawError::new(Code::HostInitFailed, e.to_string()))?;
        diag::info(format!("loading plugin {}{}", bundle.display(), class_id.map(|c| format!(" (class {c})")).unwrap_or_default()));
        LazyLock::force(&CLOCK); // here, not on the audio thread
        let loading = class_id.and_then(|c| Loading::begin(c, bundle, "starting"));
        let name = bundle.file_stem().unwrap_or_default().to_string_lossy();
        ask(&name, "loading its file", || module_loader::keep(bundle)).map_err(|why| DawError::new(Code::PluginLoadFailed, format!("{}: {why}", bundle.display())))?;
        // The host library reports each loading step through `log`; a plugin that crashes while
        // loading leaves the step it reached as the log's last words.
        diag::set_verbose(true);
        let loaded = ask(&name, "loading it", || match class_id {
            Some(c) => host.load_plugin_class(bundle, c),
            None => host.load_plugin(bundle),
        });
        diag::set_verbose(false);
        let mut plugin = loaded.map_err(|e| fail("it would not load", e))?;
        switch_on_main_output(&mut plugin);
        ask(&name, "starting it", || plugin.start_processing()).map_err(|e| fail("it would not start", e))?;
        let i = plugin.info();
        let info = Loaded {
            name: i.name.clone(),
            vendor: i.vendor.clone(),
            version: i.version.clone(),
            class_id: i.uid.clone(),
            path: bundle.to_path_buf(),
            has_editor: plugin.has_editor(),
            load_seconds: t0.elapsed().as_secs_f64(),
        };
        diag::info(format!("loaded {} by {} v{} in {:.2} s (class {}, {} output channels, editor: {})", info.name, info.vendor, info.version, info.load_seconds, info.class_id, plugin.output_channel_count(), info.has_editor));
        let mono = plugin.output_channel_count() == 1;
        let new = Instance {
            id: NEXT_ID.fetch_add(1, Relaxed),
            plugin: Arc::new(Mutex::new(plugin)),
            info: Arc::new(info),
            counters: Arc::default(),
            down: Arc::default(),
            sound: Arc::default(),
            restarts: Arc::default(),
            loading: Arc::new(Mutex::new(loading)),
            since: Instant::now(),
            block,
            rate,
            mono,
        };
        new.watched(FIRST_SOUNDS);
        new.ask_sound(&lock(&new.plugin), true);
        if new.sound_now().program.is_none() {
            diag::event("PLUGIN", format!("{}: it has no program parameter, so it does not say which sound is chosen", new.info.name));
        }
        Ok(new)
    }

    /// Its first seconds are over: it is watched no longer (`suspects`), unless it is at something that
    /// it has not come back from.
    fn came_through(loading: &Mutex<Option<Loading>>, counters: &Counters) -> bool {
        let mut l = loading.lock().unwrap_or_else(|p| p.into_inner());
        let through = l.as_ref().is_none_or(Loading::only_sounds) && !counters.inside.load(Relaxed);
        if through {
            drop(l.take());
        }
        through
    }

    /// For a program without the regular look-in (`service`), the command line: a clock that ends the
    /// watch. Until 2026-12-28 nothing did there, and Ctrl+C in a long export left every instrument blamed.
    pub fn watch_alone(&self) {
        let (loading, counters) = (self.loading.clone(), self.counters.clone());
        let _ = std::thread::Builder::new().name("crucible first sounds".into()).spawn(move || {
            std::thread::sleep(WATCHED);
            while !Self::came_through(&loading, &counters) {
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }

    /// What it is doing now, while it is still watched (`suspects`).
    fn watched(&self, what: &str) {
        if let Some(l) = self.loading.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            l.doing(what);
        }
    }

    /// A call for its settings, watched also later on: a plugin that brings Crucible down at every
    /// save would keep the project from ever being saved.
    fn for_settings<R>(&self, what: &str, call: impl FnOnce() -> R) -> R {
        let mut loading = self.loading.lock().unwrap_or_else(|p| p.into_inner());
        let young = loading.is_some();
        match loading.as_mut() {
            Some(l) => l.doing(what),
            None => *loading = Loading::begin(&self.info.class_id, &self.info.path, what),
        }
        drop(loading);
        let answer = ask(&self.info.name, what, call);
        if young {
            self.watched(FIRST_SOUNDS);
        } else {
            drop(self.loading.lock().unwrap_or_else(|p| p.into_inner()).take());
        }
        answer
    }

    fn sound_now(&self) -> MutexGuard<'_, Sound> {
        self.sound.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The name of the sound the plugin has chosen, if it says. From any thread.
    pub fn sound(&self) -> Option<String> {
        self.sound_now().name.clone()
    }

    /// Ask it: two short calls. To `look` for the parameter first takes two for each it has, so
    /// that is done only at the start and when it says its list has changed.
    fn ask_sound(&self, p: &Plugin, look: bool) {
        let mut s = self.sound_now();
        if look {
            s.program = p.get_parameters().ok().and_then(|all| all.iter().find(|x| x.flags & IS_PROGRAM != 0).map(|x| x.id));
        }
        s.stale = false;
        let said = s.program.and_then(|id| p.format_parameter(id, p.get_parameter(id).ok()?).ok());
        let name = said.as_deref().and_then(|t| sound_name(t, &self.info.name));
        if name != s.name || (look && said.is_some()) {
            diag::event("PLUGIN", format!("{}: its sound is {} (it says '{}')", self.info.name, name.as_deref().unwrap_or("not named"), said.as_deref().unwrap_or_default().trim()));
        }
        s.name = name;
    }

    pub fn info(&self) -> &Loaded {
        &self.info
    }

    pub fn counters(&self) -> &Arc<Counters> {
        &self.counters
    }

    /// An audio half for this plugin. Allocates its buffers here, so `process` never does.
    pub fn processor(&self) -> Processor {
        Processor { plugin: self.plugin.clone(), counters: self.counters.clone(), down: self.down.clone(), buf: AudioBuffers::new(0, 2, self.block, 48_000.0), block: self.block, mono: self.mono, pending: Vec::with_capacity(PENDING), only: None, song: None, until: None, given_up: None }
    }

    /// The control half's turn with the plugin. The audio half has it for one block at a time, and a
    /// plugin that hangs there keeps the lock for good: until 2026-12-28 the next save waited for it on the
    /// thread that runs the program's windows, and nothing could be clicked any more, not even the X.
    fn turn(&self, code: Code) -> Result<(MutexGuard<'_, Plugin>, KeepOut<'_>), DawError> {
        let (t0, out) = (Instant::now(), KeepOut::new(&self.counters));
        loop {
            match self.plugin.try_lock() {
                Ok(p) => return Ok((p, out)),
                Err(TryLockError::Poisoned(p)) => return Ok((p.into_inner(), out)),
                Err(TryLockError::WouldBlock) if t0.elapsed() < PATIENCE && !self.counters.hangs() => std::thread::sleep(Duration::from_micros(500)),
                Err(TryLockError::WouldBlock) => return Err(DawError::new(code, format!("{}: {}", self.info.name, if self.counters.hangs() { HANGS } else { BUSY }))),
            }
        }
    }

    /// Before a call that there is no second try for: wait until the plugin is out of the block of sound it
    /// is at, unless it hangs, and keep the audio half out. On the thread that asks for the call and not on
    /// the control thread, so that the windows go on meanwhile.
    pub fn wait_out(&self) -> KeepOut<'_> {
        let (t0, out) = (Instant::now(), KeepOut::new(&self.counters));
        while matches!(self.plugin.try_lock(), Err(TryLockError::WouldBlock)) && !self.counters.hangs() && t0.elapsed() < GONE {
            std::thread::sleep(Duration::from_millis(1));
        }
        out
    }

    /// The plugin's settings as it wants them saved: an opaque block of bytes.
    pub fn state(&self) -> Result<Vec<u8>, DawError> {
        let t0 = Instant::now();
        let (mut p, _turn) = self.turn(Code::StateSaveFailed)?;
        let asked = self.counters.asked.load(Relaxed);
        let quiet = asked == 0 || clock() > asked + 100;
        let given = self.for_settings("giving its settings", || {
            // What was turned in its window reaches the half that is asked here together with sound. With
            // no audio device open there is none, and until 2026-12-28 the old setting was saved.
            if quiet {
                let _ = p.process_audio(&mut AudioBuffers::new(0, 2, 32.min(self.block), 48_000.0));
            }
            p.save_state()
        });
        let bytes = given.map_err(|e| DawError::new(Code::StateSaveFailed, format!("{}: {e}", self.info.name)))?;
        drop(p);
        if bytes.len() > TOO_MUCH {
            return Err(DawError::new(Code::StateTooLarge, format!("{}: {} MB came, and what is over 64 MB is cut off", self.info.name, bytes.len() >> 20)));
        }
        diag::info(format!("{}: settings read, {} bytes in {:.0} ms", self.info.name, bytes.len(), t0.elapsed().as_secs_f64() * 1000.0));
        Ok(bytes)
    }

    pub fn set_state(&self, bytes: &[u8]) -> Result<(), DawError> {
        let t0 = Instant::now();
        let (mut p, _turn) = self.turn(Code::StateRestoreFailed)?;
        let done = self.for_settings("getting its saved settings back", || p.load_state(bytes));
        done.map_err(|e| DawError::new(Code::StateRestoreFailed, format!("{} ({} bytes): {e}", self.info.name, bytes.len())))?;
        self.ask_sound(&p, false);
        drop(p);
        diag::info(format!("{}: settings restored, {} bytes in {:.0} ms", self.info.name, bytes.len(), t0.elapsed().as_secs_f64() * 1000.0));
        Ok(())
    }

    /// Open the plugin's own window, or bring it back in front if it is open already (restored
    /// if it was minimised). `owner` is the program's main window (its native handle): the
    /// plugin's window then floats above it. `track` is the name of the track it plays, which tells
    /// two windows of one plugin apart; each opens where it was when it was closed.
    pub fn show(&self, owner: Option<isize>, track: &str) -> Result<(), DawError> {
        let title = format!("{track}: {}", self.info.name);
        if WINDOWS.with_borrow(|all| all.get(&self.id).is_some_and(|w| w.window.is_open())) {
            if let Some(native) = WINDOWS.with_borrow(|all| all.get(&self.id).and_then(|w| w.native)) {
                win::rename(native, &title);
                win::bring_forward(native);
                diag::info(format!("{}: window brought to the front", self.info.name));
            }
            return Ok(());
        }
        let (p, turn) = self.turn(Code::EditorFailed)?;
        drop(p); // the host library takes it itself
        close_window(self.id, &self.info.name); // one whose X was clicked a moment ago
        let mut window = PluginWindow::new(self.plugin.clone());
        ask(&self.info.name, "opening its window", || window.open()).map_err(|e| DawError::new(Code::EditorFailed, format!("{}: {e}", self.info.name)))?;
        let resizable = lock(&self.plugin).attached_editor_can_resize() == Some(true);
        drop(turn);
        let place = PLACES.with_borrow(|all| all.get(&title).copied());
        let native = win::adopt(owner, &title, resizable, place);
        WINDOWS.with_borrow_mut(|all| all.insert(self.id, Shown { window, plugin: self.plugin.clone(), counters: self.counters.clone(), native, title }));
        self.counters.shown.store(true, Relaxed);
        diag::info(format!("{}: window opened{}", self.info.name, if owner.is_some() && native.is_some() { ", floating above the main window" } else { "" }));
        Ok(())
    }

    /// Close its window. False: not now, the plugin has a dialog of its own open, which has been
    /// asked to close. Ask again in a moment.
    pub fn hide(&self) -> bool {
        self.sound_now().stale = true; // not every plugin says that another was chosen in there
        if let Some(d) = dialog_of(self.id) {
            win::close_dialog(d);
            return false;
        }
        if !WINDOWS.with_borrow(|all| all.contains_key(&self.id)) {
            return true;
        }
        match self.turn(Code::EditorFailed) {
            Ok((p, _turn)) => {
                drop(p);
                close_window(self.id, &self.info.name);
                diag::info(format!("{}: window closed", self.info.name));
            }
            Err(_) => self.out_of_sight(),
        }
        true
    }

    /// Its window is to go, and the plugin cannot be told now: nobody sees it any more, and the regular
    /// look-in closes it when the plugin is back.
    fn out_of_sight(&self) {
        if self.counters.shown.swap(false, Relaxed)
            && let Some(native) = WINDOWS.with_borrow(|all| all.get(&self.id).and_then(|w| w.native))
        {
            win::out_of_sight(native);
        }
    }

    /// Whether its window is open. From any thread.
    pub fn shown(&self) -> bool {
        self.counters.shown.load(Relaxed)
    }

    /// Its window's part of the regular look-in: a size the plugin asked for or the person gave it,
    /// a display with another scale, and the person closing it (true).
    fn service_window(&self) -> bool {
        // Out of the list meanwhile, because the plugin is called.
        let Some(w) = WINDOWS.with_borrow_mut(|all| all.remove(&self.id)) else { return false };
        if let Err(e) = w.window.service_platform_events() {
            diag::warn(Code::EditorEventError, format!("{}: {e}", self.info.name));
        }
        if let (Some(native), Ok(mut p)) = (w.native, self.plugin.try_lock()) {
            let seen = win::pulled(native);
            if seen.size
                && let Ok(Some(own)) = p.attached_editor_size()
            {
                let inside = win::inner_size(native);
                let to = if seen.by_hand && inside != own && inside.0 > 0 && inside.1 > 0 { p.resize_editor(inside.0, inside.1).unwrap_or(own) } else { own };
                drop(p);
                // Not against the hand that still pulls.
                if !seen.now {
                    win::fit(native, to);
                }
            }
        }
        let closed = w.window.closed_by_user();
        WINDOWS.with_borrow_mut(|all| all.insert(self.id, w));
        // Not while the plugin is at something on this very thread: its lock is then taken for good,
        // or it has a dialog open.
        if !closed || dialog_of(self.id).is_some() {
            return false;
        }
        if matches!(self.plugin.try_lock(), Err(TryLockError::WouldBlock)) {
            // The audio half has it. (Until 2026-12-28 one that was too slow for its sound never got here.)
            if self.counters.inside.load(Relaxed) {
                self.out_of_sight();
                self.counters.make_way();
            }
            return false;
        }
        let Ok((p, _turn)) = self.turn(Code::EditorFailed) else { return false };
        drop(p);
        close_window(self.id, &self.info.name)
    }

    /// The regular look-in, a few times a second from the control thread: lets the window follow
    /// the plugin (a resize it asked for, a display with another scale), closes it when the
    /// person closed it, and notes whether the plugin's settings were changed from its window.
    /// Never waits for the audio half: what it cannot do now it does next time. One that is too slow for its
    /// sound would never be free: after three seconds of that it loses a block for it.
    pub fn service(&self) -> Serviced {
        if self.since.elapsed() > WATCHED {
            Self::came_through(&self.loading, &self.counters);
        }
        let mut out = Serviced { closed: self.service_window(), ..Serviced::default() };
        if out.closed {
            self.sound_now().stale = true;
            diag::info(format!("{}: window closed by the person", self.info.name));
        }
        let mut guard = match self.plugin.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => {
                if self.counters.inside.load(Relaxed) && self.counters.missed.fetch_add(1, Relaxed) >= 90 {
                    self.counters.make_way();
                }
                return out;
            }
        };
        self.counters.missed.store(0, Relaxed);
        // It has had its way, unless somebody else waits for the plugin.
        let _ = self.counters.wanted.try_update(Relaxed, Relaxed, |until| (until < u64::MAX).then_some(0));
        if self.counters.unloaded.load(Relaxed) {
            return out;
        }
        use vst3_host::HostNotification::{DirtyChanged, ProgramListChanged};
        let p = &mut *guard;
        let edits = p.take_parameter_edits().len();
        let said = p.take_host_notifications();
        let dirty = said.iter().any(|n| matches!(n, DirtyChanged(true)));
        let restart = self.answer_requests(p);
        // Another sound, perhaps: plugins say so in one of several ways, or in none.
        if edits > 0 || !said.is_empty() || restart.is_some() || self.sound_now().stale {
            let relisted = said.iter().any(|n| matches!(n, ProgramListChanged { .. })) || restart.is_some_and(|f| f.param_titles_changed() || f.reload_component());
            self.ask_sound(p, relisted);
        }
        drop(guard);
        if edits > 0 || dirty {
            self.counters.touched.store(true, Relaxed);
            out.touched = true;
        }
        if let Some(f) = restart {
            out.restarted = f.latency_changed() || f.io_changed();
            let mut r = self.restarts.lock().unwrap_or_else(|p| p.into_inner());
            if r.told != f.bits() {
                r.told = f.bits();
                diag::info(format!("{}: asked the host to re-read it (restart flags {:#x}; said once)", self.info.name, f.bits()));
            }
        }
        out
    }

    /// What the plugin asked for since the last look-in ("my latency changed", "I have other
    /// outputs"), answered by the host library: for those two it switches the plugin off and on.
    fn answer_requests(&self, p: &mut Plugin) -> Option<RestartFlags> {
        let mut r = self.restarts.lock().unwrap_or_else(|p| p.into_inner());
        if r.last.is_some_and(|t| t.elapsed() < r.wait) {
            return None; // it keeps: the host library adds up what is asked for
        }
        let before = p.latency_samples();
        let flags = match p.service_host_requests() {
            Ok(f) => f,
            Err(e) => {
                diag::warn(Code::PluginProcessFailed, format!("{}: it would not be switched off and on as it asked: {e}", self.info.name));
                let _ = p.start_processing();
                RestartFlags::default()
            }
        };
        if flags.latency_changed() || flags.io_changed() {
            // Said while it was being switched on: that is this restart, not the next.
            let again = p.take_restart_flags();
            let channels = |p: &Plugin| p.audio_bus_layout().map(|l| l.outputs.iter().filter(|b| b.active).map(|b| b.channel_count).sum::<usize>()).unwrap_or_default();
            if again.io_changed() && channels(p) != p.output_channel_count() {
                let _ = p.stop_processing().and_then(|()| p.reconfigure(f64::from(self.rate), self.block));
            }
            if p.audio_bus_layout().is_ok_and(|l| l.outputs.first().is_some_and(|b| !b.active)) {
                let _ = p.stop_processing();
                switch_on_main_output(p);
            }
            if !p.is_processing() {
                let _ = p.start_processing();
            }
            let soon = r.last.is_some_and(|t| t.elapsed() < r.wait * 2);
            r.wait = if soon && p.latency_samples() == before { (r.wait * 2).min(Duration::from_secs(60)) } else { Duration::from_secs(1) };
            r.last = Some(Instant::now());
        }
        Some(flags).filter(|f| !f.is_empty())
    }

    /// Switch between playing live and rendering a file. A plugin told it is offline may take as
    /// long as it needs per block, which is how sampled instruments avoid missing notes in an
    /// export. `block` is the largest block that will follow.
    pub fn set_offline(&self, offline: bool, block: usize, rate: u32) -> Result<(), DawError> {
        let (mut p, _turn) = self.turn(Code::PluginProcessFailed)?;
        let fail = |what: &str, e: vst3_host::Error| DawError::new(Code::PluginProcessFailed, format!("{}: {what}: {e}", self.info.name));
        p.stop_processing().map_err(|e| fail("it would not stop", e))?;
        if let Err(e) = p.set_process_mode(if offline { ProcessMode::Offline } else { ProcessMode::Realtime }) {
            diag::warn(Code::OfflineRefused, format!("{}: {e}", self.info.name));
        }
        // Started again whatever it said: refused is no reason to stay silent.
        let set = p.reconfigure(f64::from(rate), block).map_err(|e| fail("it refused the new block size", e));
        let started = p.start_processing().map_err(|e| fail("it would not start again", e));
        set.and(started)
    }

    /// For tests: turn one of the plugin's controls, as its own window would.
    #[doc(hidden)]
    pub fn turn_for_test(&self, id: u32, value: f64) {
        lock(&self.plugin).set_parameter(id, value).expect("a control of the test plugin");
    }

    /// For tests: hold the plugin for `how_long`, as a long settings call would, saying when.
    #[doc(hidden)]
    pub fn hold_for_test(&self, how_long: Duration, holding: std::sync::mpsc::Sender<()>) {
        let _g = lock(&self.plugin);
        let _ = holding.send(());
        std::thread::sleep(how_long);
    }

    /// Take the plugin down. Its audio halves, wherever they are, make silence from here on. One
    /// with a dialog of its own open stays until that is closed; see `bury`.
    pub fn unload(&self) {
        if self.counters.unloaded.swap(true, Relaxed) {
            return;
        }
        // One that hangs in its first seconds keeps its note for as long as it is here: until the program ends.
        if !self.counters.inside.load(Relaxed) {
            drop(self.loading.lock().unwrap_or_else(|p| p.into_inner()).take());
        }
        LEAVING.with_borrow_mut(|all| all.push(Leaving { of: self.clone(), stopped: false }));
        bury();
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Serviced {
    /// The person closed the plugin's window.
    pub closed: bool,
    /// The plugin's settings were changed from its window.
    pub touched: bool,
    /// It was switched off and on because it asked for that.
    pub restarted: bool,
}

/// MIDI messages kept for a plugin while it is busy. A few milliseconds of a keyboard's worth.
const PENDING: usize = 1024;
/// A note this late is still better than none; see `drop_what_is_over`.
const LATE: Duration = Duration::from_millis(50);

pub struct Processor {
    plugin: Shared,
    counters: Arc<Counters>,
    down: Arc<Down>,
    buf: AudioBuffers,
    block: usize,
    mono: bool,
    /// What arrived while the plugin was busy: handed over at the start of the next block that
    /// gets it. Until 2026-11-27 a busy block threw its keys away, so a released key could be
    /// lost and its note left sounding. See `drop_what_is_over`.
    pending: Vec<Midi>,
    /// See `keep_only`: to be done before anything else.
    only: Option<u128>,
    /// Until when a busy plugin is waited for (`patient`).
    until: Option<Instant>,
    /// Since when it is not back by then. It gets no more time until it has answered: whoever waits for it at
    /// every block has no time left for the rest of the song.
    given_up: Option<Instant>,
    /// See `tell`.
    song: Option<Song>,
}

/// A key coming up, or a controller (the sustain pedal among them): what must never be lost.
fn is_release(m: &Midi) -> bool {
    matches!(m.status & 0xF0, 0x80 | 0xB0) || (m.status & 0xF0 == 0x90 && m.b == 0)
}

impl Processor {
    /// At the next block every key the plugin has down goes up, and so does every pedal, but for
    /// `keys` on the first channel. For whoever begins to play a plugin that somebody else played.
    pub fn keep_only(&mut self, keys: u128) {
        self.only = Some(keys);
    }

    /// For whoever makes sound ahead of time: there is time until then for a plugin that is busy, giving
    /// its settings to a save for instance. `None` in the device's own callback, which has none.
    pub fn patient(&mut self, until: Option<Instant>) {
        self.until = until;
    }

    /// Where the song is at the start of the next block. (Until 2026-12-28 every plugin was told 120 BPM,
    /// always running, from a place counted since it was loaded.)
    pub fn tell(&mut self, song: Song) {
        self.song = Some(song);
    }

    /// Play on where `old` stops: what the plugin was too busy to hear is not lost with it.
    /// (Until 2026-12-23 it was, so a key let go during a save could sound on.) False if `old` is
    /// another plugin: nothing of that one is this one's.
    pub fn follow(&mut self, old: &mut Processor) -> bool {
        let same = Arc::ptr_eq(&self.plugin, &old.plugin);
        if same {
            std::mem::swap(&mut self.pending, &mut old.pending);
            self.only = old.only.take();
            self.given_up = old.given_up;
        }
        same
    }

    /// The keys the plugin has down on the first channel, for whoever plays it from now on: whoever
    /// did before has let go of it.
    pub fn keys_down(&self) -> u128 {
        self.down.keys(0)
    }

    /// Notes that began and ended while the plugin was busy are not struck any more, but for those that the
    /// pedal holds. Until 2026-12-29 all that a slow save had missed was struck after it, as one hit.
    fn drop_what_is_over(pending: &mut Vec<Midi>, down: &Down) {
        let (mut up, mut pedals) = ([0u128; 16], down.pedals.load(Relaxed));
        pending.iter().filter(|m| m.status & 0xF0 == 0xB0 && m.a == PEDAL && m.b >= 64).for_each(|m| pedals |= 1 << m.channel());
        pending.reverse(); // from the last one back: what came up later is known
        pending.retain(|m| {
            let (channel, key) = (usize::from(m.channel()), 1u128 << (m.a & 127));
            match m.status & 0xF0 {
                0x90 if m.b > 0 => up[channel] & key == 0 || pedals & (1 << channel) != 0,
                0x80 | 0x90 => {
                    up[channel] |= key;
                    true
                }
                _ => true,
            }
        });
        pending.reverse();
    }

    fn send(down: &Down, p: &mut Plugin, m: &Midi, at: i32) {
        if let Some(e) = m.event() {
            down.note(m);
            let _ = p.send_midi_event_at(e, at);
        }
    }

    /// One block: `midi` in (sorted by offset), sound out, replacing what `l` and `r` held.
    /// False when the block is silence because the plugin was busy, gone or failed.
    ///
    /// `wait` is for renders that are not live (an export): wait for the plugin as long as it
    /// takes, unless it hangs. Live callers pass false and never wait longer than `SPIN`.
    pub fn process(&mut self, midi: &[Midi], l: &mut [f32], r: &mut [f32], wait: bool) -> bool {
        l.fill(0.0);
        r.fill(0.0);
        let t0 = Instant::now();
        let mut guard = loop {
            let wanted = self.counters.wanted.load(Relaxed);
            let free = if wanted > 0 && wanted > clock() { Err(TryLockError::WouldBlock) } else { self.plugin.try_lock() };
            match free {
                Ok(g) => break g,
                Err(TryLockError::Poisoned(p)) => break p.into_inner(),
                Err(TryLockError::WouldBlock) if t0.elapsed() < SPIN => std::hint::spin_loop(),
                Err(TryLockError::WouldBlock) if (wait && !self.counters.hangs()) || (self.given_up.is_none() && self.until.is_some_and(|u| Instant::now() < u)) => std::thread::sleep(Duration::from_micros(500)),
                Err(TryLockError::WouldBlock) => {
                    self.given_up.get_or_insert(t0);
                    self.counters.busy.fetch_add(1, Relaxed);
                    // Kept for the next block. A release always finds room: a press makes way.
                    for m in midi {
                        if self.pending.len() == self.pending.capacity()
                            && is_release(m)
                            && let Some(i) = self.pending.iter().rposition(|p| !is_release(p))
                        {
                            self.pending.remove(i);
                        }
                        if self.pending.len() < self.pending.capacity() {
                            self.pending.push(Midi { offset: 0, ..*m });
                        } else {
                            self.counters.lost_midi.fetch_add(1, Relaxed);
                        }
                    }
                    return false;
                }
            }
        };
        if self.given_up.take().is_some_and(|since| since.elapsed() > LATE) {
            Self::drop_what_is_over(&mut self.pending, &self.down);
        }
        if self.counters.unloaded.load(Relaxed) {
            self.pending.clear();
            return false;
        }
        self.counters.asked.store(clock().max(1), Relaxed);
        self.counters.inside.store(true, Release); // after the time that goes with it
        let p = &mut *guard;
        if let Some(keep) = self.only.take() {
            for channel in 0..16 {
                let mut up = self.down.keys(channel) & !(if channel == 0 { keep } else { 0 });
                while up != 0 {
                    Self::send(&self.down, p, &Midi::note_off(0, channel, up.trailing_zeros() as u8), 0);
                    up &= up - 1;
                }
                if self.down.pedals.load(Relaxed) & (1 << channel) != 0 {
                    Self::send(&self.down, p, &Midi { offset: 0, status: 0xB0 | channel, a: PEDAL, b: 0 }, 0);
                }
            }
        }
        // At every block, as several take turns with one plugin (the device's callback, the feeder, an
        // export) and none knows what another has told it. It is numbers only: nothing allocates.
        if let Some(s) = self.song.take() {
            let _ = p.set_tempo(s.tempo);
            // The host library knows no beats of a thirty-second; a sixteenth is the nearest.
            let _ = p.set_time_signature(i32::from(s.signature[0]), i32::from(s.signature[1].min(16)));
            let _ = p.set_playing(s.runs);
            let _ = p.set_transport_position(TransportPosition { samples: s.frame as i64, quarter_notes: s.quarters });
        }
        for m in self.pending.drain(..) {
            Self::send(&self.down, p, &m, 0);
        }
        let (n, mut at, mut next, mut ok) = (l.len().min(r.len()), 0usize, 0usize, true);
        while at < n {
            let k = self.block.min(n - at);
            while next < midi.len() && (midi[next].offset as usize) < at + k {
                Self::send(&self.down, p, &midi[next], (midi[next].offset as usize).saturating_sub(at) as i32);
                next += 1;
            }
            for ch in &mut self.buf.outputs {
                ch.resize(k, 0.0); // within what `processor` allocated: no allocation
                ch.fill(0.0);
            }
            self.buf.block_size = k;
            if p.process_audio(&mut self.buf).is_ok() {
                let out = &self.buf.outputs;
                l[at..at + k].copy_from_slice(&out[0][..k]);
                // One channel is for both ears. (Until 2026-12-28 it was heard on the left only.)
                r[at..at + k].copy_from_slice(&out[usize::from(!self.mono)][..k]);
                let mut bad = 0;
                for v in l[at..at + k].iter_mut().chain(r[at..at + k].iter_mut()) {
                    if !v.is_finite() {
                        *v = 0.0;
                        bad += 1;
                    }
                }
                if bad > 0 {
                    self.counters.bad.fetch_add(bad, Relaxed);
                }
            } else {
                self.counters.failed.fetch_add(1, Relaxed);
                ok = false;
            }
            self.counters.blocks.fetch_add(1, Relaxed);
            at += k;
        }
        self.counters.inside.store(false, Relaxed);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::sound_name;

    /// A name is shown only if it says something about the sound.
    #[test]
    fn only_a_real_name_counts_as_a_sound() {
        let said = |t, plugin| sound_name(t, plugin).unwrap_or_default();
        assert_eq!(said(" LA Custom C7 ", "Keyscape"), "LA Custom C7");
        assert_eq!(said("001: Warm Pad", "Synth"), "001: Warm Pad");
        assert_eq!(said("ピアノ 1", "Synth"), "ピアノ 1");
        for nothing in ["", "  ", "0", "12", "Program 1", "PRESET 003", "Slot 5", "Kontakt MIDI channel 0 program 0", "Default", "-"] {
            assert_eq!(said(nothing, "Kontakt 8"), "", "'{nothing}'");
        }
    }
}
