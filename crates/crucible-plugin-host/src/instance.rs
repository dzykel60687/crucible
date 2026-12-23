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

use crucible_diagnostics::{self as diag, Code, DawError};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};
use vst3_host::{AudioBuffers, MidiChannel, MidiEvent, Plugin, PluginWindow, ProcessMode, Vst3Host};

/// How long the audio half keeps trying for the plugin before it gives the block up.
const SPIN: Duration = Duration::from_micros(150);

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
}

type Shared = Arc<Mutex<Plugin>>;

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

thread_local! {
    /// Open editor windows, by instance. They hold native window handles, which belong to the
    /// thread that made them: the control thread.
    static WINDOWS: RefCell<HashMap<u64, (PluginWindow, Option<isize>)>> = RefCell::new(HashMap::new());
    /// Plugins taken down while an audio half somewhere still holds them. A plugin must be
    /// destroyed on its control thread, so the last hold is kept here until it is the last.
    static LEAVING: RefCell<Vec<Shared>> = const { RefCell::new(Vec::new()) };
}

/// Destroy the plugins that were taken down and that no audio half holds any more. Call it now
/// and then from the control thread (the regular `service` round does).
pub fn bury() {
    LEAVING.with_borrow_mut(|all| {
        if all.iter().all(|p| Arc::strong_count(p) > 1) {
            return;
        }
        // The process's memory before and after, in the log: whether a plugin gives back what it
        // took when it goes (Dzyan, 2026-11-28: about 400 MB stayed after Keyscape was removed).
        let (before, t0) = (diag::process_memory_mb(), Instant::now());
        let names: Vec<String> = all.iter().filter(|p| Arc::strong_count(p) == 1).map(|p| lock(p).info().name.clone()).collect();
        all.retain(|p| Arc::strong_count(p) > 1);
        let mb = |m: Option<f64>| m.map_or("?".to_string(), |m| format!("{m:.0} MB"));
        diag::info(format!(
            "{}: destroyed and its file let go in {:.0} ms | process memory {} before, {} after",
            names.join(", "),
            t0.elapsed().as_secs_f64() * 1000.0,
            mb(before),
            mb(diag::process_memory_mb())
        ));
    });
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
    /// The largest block the plugin was told to expect.
    block: usize,
}

fn lock(p: &Shared) -> MutexGuard<'_, Plugin> {
    p.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl Instance {
    /// Load a plugin from its bundle, ready to make sound at `rate` in blocks of up to `block`
    /// frames. `class_id` picks one plugin out of a bundle that holds several.
    pub fn load(bundle: &Path, class_id: Option<&str>, rate: u32, block: usize) -> Result<Instance, DawError> {
        let t0 = Instant::now();
        let fail = |what: &str, e: vst3_host::Error| DawError::new(Code::PluginLoadFailed, format!("{}: {what}: {e}", bundle.display()));
        let mut host = Vst3Host::builder().sample_rate(f64::from(rate)).block_size(block).build().map_err(|e| DawError::new(Code::HostInitFailed, e.to_string()))?;
        diag::info(format!("loading plugin {}{}", bundle.display(), class_id.map(|c| format!(" (class {c})")).unwrap_or_default()));
        // The host library reports each loading step through `log`; a plugin that crashes while
        // loading leaves the step it reached as the log's last words.
        diag::set_verbose(true);
        let loaded = match class_id {
            Some(c) => host.load_plugin_class(bundle, c),
            None => host.load_plugin(bundle),
        };
        diag::set_verbose(false);
        let mut plugin = loaded.map_err(|e| fail("it would not load", e))?;
        plugin.start_processing().map_err(|e| fail("it would not start", e))?;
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
        let new = Instance { id: NEXT_ID.fetch_add(1, Relaxed), plugin: Arc::new(Mutex::new(plugin)), info: Arc::new(info), counters: Arc::default(), down: Arc::default(), sound: Arc::default(), block };
        new.ask_sound(&lock(&new.plugin), true);
        if new.sound_now().program.is_none() {
            diag::event("PLUGIN", format!("{}: it has no program parameter, so it does not say which sound is chosen", new.info.name));
        }
        Ok(new)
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
        Processor { plugin: self.plugin.clone(), counters: self.counters.clone(), down: self.down.clone(), buf: AudioBuffers::new(0, 2, self.block, 48_000.0), block: self.block, pending: Vec::with_capacity(PENDING), only: None }
    }

    /// The plugin's settings as it wants them saved: an opaque block of bytes.
    pub fn state(&self) -> Result<Vec<u8>, DawError> {
        let t0 = Instant::now();
        let bytes = lock(&self.plugin).save_state().map_err(|e| DawError::new(Code::StateSaveFailed, format!("{}: {e}", self.info.name)))?;
        diag::info(format!("{}: settings read, {} bytes in {:.0} ms", self.info.name, bytes.len(), t0.elapsed().as_secs_f64() * 1000.0));
        Ok(bytes)
    }

    pub fn set_state(&self, bytes: &[u8]) -> Result<(), DawError> {
        let t0 = Instant::now();
        let mut p = lock(&self.plugin);
        p.load_state(bytes).map_err(|e| DawError::new(Code::StateRestoreFailed, format!("{} ({} bytes): {e}", self.info.name, bytes.len())))?;
        self.ask_sound(&p, false);
        drop(p);
        diag::info(format!("{}: settings restored, {} bytes in {:.0} ms", self.info.name, bytes.len(), t0.elapsed().as_secs_f64() * 1000.0));
        Ok(())
    }

    /// Open the plugin's own window, or bring it back in front if it is open already (restored
    /// if it was minimised). `owner` is the program's main window (its native handle): the
    /// plugin's window then floats above it.
    pub fn show(&self, owner: Option<isize>) -> Result<(), DawError> {
        if self.shown() {
            if let Some(native) = WINDOWS.with_borrow(|all| all.get(&self.id).and_then(|w| w.1)) {
                crate::editor_window::bring_forward(native);
                diag::info(format!("{}: window brought to the front", self.info.name));
            }
            return Ok(());
        }
        let mut w = PluginWindow::new(self.plugin.clone());
        w.open().map_err(|e| DawError::new(Code::EditorFailed, format!("{}: {e}", self.info.name)))?;
        let native = owner.and_then(|o| crate::editor_window::float_above(o).first().copied());
        WINDOWS.with_borrow_mut(|all| all.insert(self.id, (w, native)));
        diag::info(format!("{}: window opened{}", self.info.name, if native.is_some() { ", floating above the main window" } else { "" }));
        Ok(())
    }

    pub fn hide(&self) {
        self.sound_now().stale = true; // not every plugin says that another was chosen in there
        if WINDOWS.with_borrow_mut(|all| all.remove(&self.id)).is_some() {
            diag::info(format!("{}: window closed", self.info.name));
        }
    }

    pub fn shown(&self) -> bool {
        WINDOWS.with_borrow(|all| all.get(&self.id).is_some_and(|w| w.0.is_open()))
    }

    /// The regular look-in, a few times a second from the control thread: lets the window follow
    /// the plugin (a resize it asked for, a display with another scale), closes it when the
    /// person closed it, and notes whether the plugin's settings were changed from its window.
    /// Never waits for the audio half: what it cannot do now it does next time.
    pub fn service(&self) -> Serviced {
        let mut out = Serviced::default();
        WINDOWS.with_borrow_mut(|all| {
            let Some((w, _)) = all.get(&self.id) else { return };
            if w.closed_by_user() {
                all.remove(&self.id);
                out.closed = true;
            } else if let Err(e) = w.service_platform_events() {
                diag::warn(Code::EditorEventError, format!("{}: {e}", self.info.name));
            }
        });
        if out.closed {
            self.sound_now().stale = true;
            diag::info(format!("{}: window closed by the person", self.info.name));
        }
        let mut guard = match self.plugin.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return out,
        };
        if self.counters.unloaded.load(Relaxed) {
            return out;
        }
        use vst3_host::HostNotification::{DirtyChanged, ProgramListChanged};
        let p = &mut *guard;
        let edits = p.take_parameter_edits().len();
        let said = p.take_host_notifications();
        let dirty = said.iter().any(|n| matches!(n, DirtyChanged(true)));
        let restart = p.service_host_requests().ok().filter(|f| !f.is_empty());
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
            diag::info(format!("{}: asked the host to re-read it (restart flags {:#x})", self.info.name, f.bits()));
        }
        out
    }

    /// Switch between playing live and rendering a file. A plugin told it is offline may take as
    /// long as it needs per block, which is how sampled instruments avoid missing notes in an
    /// export. `block` is the largest block that will follow.
    pub fn set_offline(&self, offline: bool, block: usize, rate: u32) -> Result<(), DawError> {
        let mut p = lock(&self.plugin);
        let fail = |what: &str, e: vst3_host::Error| DawError::new(Code::PluginProcessFailed, format!("{}: {what}: {e}", self.info.name));
        p.stop_processing().map_err(|e| fail("it would not stop", e))?;
        if let Err(e) = p.set_process_mode(if offline { ProcessMode::Offline } else { ProcessMode::Realtime }) {
            diag::warn(Code::OfflineRefused, format!("{}: {e}", self.info.name));
        }
        p.reconfigure(f64::from(rate), block).map_err(|e| fail("it refused the new block size", e))?;
        p.start_processing().map_err(|e| fail("it would not start again", e))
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

    /// Take the plugin down. Its audio halves, wherever they are, make silence from here on.
    pub fn unload(&self) {
        self.hide();
        if self.counters.unloaded.swap(true, Relaxed) {
            return;
        }
        let _ = lock(&self.plugin).stop_processing();
        LEAVING.with_borrow_mut(|all| all.push(self.plugin.clone()));
        diag::info(format!("{}: unloaded", self.info.name));
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Serviced {
    /// The person closed the plugin's window.
    pub closed: bool,
    /// The plugin's settings were changed from its window.
    pub touched: bool,
}

/// MIDI messages kept for a plugin while it is busy. A few milliseconds of a keyboard's worth.
const PENDING: usize = 1024;

pub struct Processor {
    plugin: Shared,
    counters: Arc<Counters>,
    down: Arc<Down>,
    buf: AudioBuffers,
    block: usize,
    /// What arrived while the plugin was busy: handed over at the start of the next block that
    /// gets it. Until 2026-11-27 a busy block threw its keys away, so a released key could be
    /// lost and its note left sounding.
    pending: Vec<Midi>,
    /// See `keep_only`: to be done before anything else.
    only: Option<u128>,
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

    /// Play on where `old` stops: what the plugin was too busy to hear is not lost with it.
    /// (Until 2026-12-23 it was, so a key let go during a save could sound on.)
    pub fn follow(&mut self, old: &mut Processor) {
        if Arc::ptr_eq(&self.plugin, &old.plugin) {
            std::mem::swap(&mut self.pending, &mut old.pending);
            self.only = old.only.take();
        }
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
    /// takes. Live callers pass false and never wait longer than `SPIN`.
    pub fn process(&mut self, midi: &[Midi], l: &mut [f32], r: &mut [f32], wait: bool) -> bool {
        l.fill(0.0);
        r.fill(0.0);
        let mut guard = if wait {
            lock(&self.plugin)
        } else {
            let t0 = Instant::now();
            loop {
                match self.plugin.try_lock() {
                    Ok(g) => break g,
                    Err(TryLockError::Poisoned(p)) => break p.into_inner(),
                    Err(TryLockError::WouldBlock) if t0.elapsed() < SPIN => std::hint::spin_loop(),
                    Err(TryLockError::WouldBlock) => {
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
            }
        };
        if self.counters.unloaded.load(Relaxed) {
            self.pending.clear();
            return false;
        }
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
                r[at..at + k].copy_from_slice(&out.get(1).unwrap_or(&out[0])[..k]);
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
