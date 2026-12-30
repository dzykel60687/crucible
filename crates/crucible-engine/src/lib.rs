//! Crucible's headless engine: the project model, every command that edits it, undo, redo and
//! the crash journal (D-022).
//!
//! Today this is the editing core only. Transport, the render graph and the audio thread come
//! with the rest of M2 (docs/06-roadmap.md), after M0 has passed on real hardware.
//!
//! How an edit runs ([`Engine::run`]):
//! 1. Track arguments are resolved to stable ids (`#7`), so history and journal lines mean the
//!    same thing after tracks are renamed or reordered.
//! 2. The project is copied, the command runs, and on any error the copy is put back. A failed
//!    command never leaves a half-made change.
//! 3. If the project changed: the copy goes on the undo stack and the command's exact text goes
//!    to the journal.
//!
//! Undo keeps whole copies of the project model. The model is small plain data (audio lives in
//! files, never in it), so this is simpler and safer than writing an inverse for every command.
//!
//! Portability: no OS-specific code, no UI or Tauri dependency.

mod again;
mod audio;
#[cfg(test)]
mod budget;
#[cfg(test)]
mod chaos;
mod click;
mod clips;
mod crew;
mod devices;
#[cfg(test)]
mod disk;
#[cfg(test)]
mod fuzz;
pub mod formats;
mod fx;
#[cfg(test)]
mod keeping;
mod laps;
mod listen;
mod mp4;
mod notes;
mod ogg;
#[cfg(test)]
mod oracle;
mod play;
mod rack;
mod recent;
mod record;
mod scratch;
mod smf;
mod takes;
#[cfg(test)]
mod faults;
pub mod trail;
mod wav;

/// Test builds count heap allocations and frees per thread, so a test can prove that code meant for the
/// audio thread allocates nothing (04-audio-quality.md, "No allocation").
#[cfg(test)]
pub(crate) mod alloc_count {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    thread_local! {
        static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
    }

    struct Counting;

    fn bump() {
        let _ = COUNT.try_with(|c| {
            if let Some(n) = c.get() {
                c.set(Some(n + 1));
            }
        });
    }

    // SAFETY: every call is passed straight to the system allocator; counting only touches a
    // const-initialised thread-local Cell, which never allocates.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            bump();
            unsafe { System.alloc(l) }
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            bump(); // a free on the audio thread is as bad as an allocation (review A7)
            unsafe { System.dealloc(p, l) }
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
            bump();
            unsafe { System.realloc(p, l, size) }
        }
    }

    #[global_allocator]
    static A: Counting = Counting;

    /// Allocations and frees made on this thread while `f` runs.
    pub fn during(f: impl FnOnce()) -> usize {
        COUNT.with(|c| c.set(Some(0)));
        f();
        COUNT.with(|c| c.replace(None)).unwrap_or(0)
    }
}
pub mod command;

pub use audio::Ahead;
pub use command::{Args, Effect, Kind, Reply, Spec, Value};
pub use crucible_audio_io::program_in_front;
pub use crucible_plugin_host::ProbeCommand;
pub use devices::exclusive_modes;
pub use rack::{MainThread, PluginService, add_folder as add_plugin_folder, scan as scan_plugins};
use command::{opt, req};
use crucible_audio_io as io;
use crucible_diagnostics::{self as diag, Code, DawError, files};
use crucible_project::{self as store, Clip, Content, Journal, Project};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, atomic::Ordering::Relaxed};

const UNDO_LIMIT: usize = 1000;
const MAX_TRACKS: usize = 512;
const GAIN_RANGE: (f64, f64) = (-144.0, 24.0);

/// How far a long command is, for whoever cannot wait for the engine: the command holds it
/// meanwhile. An export reports here, and a save that copies audio files.
#[derive(Default)]
pub struct Progress {
    /// Frames mixed, and frames to mix; or files. Both 0 when nothing long runs.
    pub done: std::sync::atomic::AtomicU64,
    pub total: std::sync::atomic::AtomicU64,
    /// Set it, and the command ends early and leaves no file behind.
    pub cancel: std::sync::atomic::AtomicBool,
}

pub struct Engine {
    project: Project,
    /// Where the project was last saved or opened from. `None` until the first save.
    folder: Option<PathBuf>,
    /// The project's file there, `<name>.crucible` (D-046), as last opened or saved; an old
    /// folder's `project.json` until its first save.
    file: Option<PathBuf>,
    /// Opened from the layout before format 8: the next save tidies the folder.
    old_layout: bool,
    /// That file as this program read or wrote it last: Save looks whether somebody else has since.
    stamp: Option<store::Stamp>,
    /// The instruments' settings as the project's file has them, by the names the project knows them
    /// under (D-046). In memory: they are the only copy when a plugin is not here, or refuses them.
    states: store::States,
    /// Until the first save, the project's own folder (D-042): its crash journal, and files it makes
    /// or brings along itself. Made with its first change.
    scratch: Option<scratch::Scratch>,
    /// What was copied out of the system's temporary folder in this session: where it was, where it is.
    /// The question whether to convert it takes a person a moment, and it can be gone from there by then.
    brought: HashMap<PathBuf, PathBuf>,
    /// The project as last saved or opened, to tell whether there are unsaved changes.
    saved: Project,
    undo: Vec<Step>,
    redo: Vec<Step>,
    journal: Option<Journal>,
    /// Why it cannot be written, if it cannot (W5024).
    journal_off: Option<String>,
    /// There is one that could not be read, nor moved aside: it is left alone.
    journal_unread: bool,
    /// It is being replayed, so nothing is written into it.
    replaying: bool,
    /// Which journal of this session it is: counted up whenever one begins (a save, another
    /// project). What came before it began, the journal cannot repeat; see `repeats`.
    journal_no: u64,
    /// The lock on the project's working folder, and which folder that is; see `claim`.
    lock: Option<(PathBuf, File)>,
    /// Every non-read command run this session, in canonical form.
    history: Vec<String>,
    /// Clips copied with edit.copy or edit.cut. Shared by every front end.
    clipboard: clips::Clipboard,
    /// How often each file was found changed on disk (`audio::refresh`): the window fetches its
    /// outline again when the number moves.
    outlines: HashMap<String, u32>,
    /// The last state sent by `sync`: its revision number and the project as it was then.
    seen: Option<(u64, Project)>,
    /// Starts at the clock time in microseconds, so a front end that outlives an engine (the dev
    /// bridge restarts it) can never hold a revision number the new engine also uses.
    revision: u64,
    /// Live playback, while it runs. Not part of the project: never saved, undone or journaled.
    player: Option<play::Player>,
    /// The keys played since Record was pressed (D-047), until Stop makes clips of them.
    take: Option<record::Take>,
    /// The part of the song that plays again and again. This session's, and this project's.
    lap: laps::Lap,
    /// The metronome, shared with the audio callback.
    metro: Arc<click::Metro>,
    /// This machine's audio output choice, read from its settings file on first use.
    output: Option<play::OutputChoice>,
    /// Why playback last stopped by itself, until `transport.status` has reported it.
    stop_note: Option<String>,
    /// What the audio devices were when one was last opened, or tried (`play::heal`).
    again: play::Again,
    /// The interface whose inputs were heard last, by its name: no other's are heard in their place
    /// until an input or a device is chosen anew.
    inputs_on: Option<String>,
    /// The audio devices as last listed, and the watch for changes. Started on first use.
    devices: Option<devices::Devices>,
    /// Sound held in memory (compressed files decoded, other rates converted), by file.
    sources: audio::Sources,
    /// The audio device, kept open between Stop and Play while an instrument is loaded, so the
    /// keyboards always sound (D-044). While the song plays, `player` holds it.
    standby: Option<play::Rig>,
    /// Tests: whether the instruments and inputs get the stand-in device between Stop and Play.
    #[cfg(test)]
    pub(crate) plugged: bool,
    /// The instruments: loaded plugins, by track, and the keyboards that play them.
    rack: rack::Rack,
    /// See [`Engine::progress`].
    progress: Arc<Progress>,
    /// Where the songs opened and saved are noted, if at all (`recent.rs`).
    recent: Option<PathBuf>,
}


/// Microseconds since 1970: unique per engine, and below 2^53, so JavaScript reads it exactly.
fn first_revision() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_micros() as u64)
}

struct Step {
    command: String,
    before: Project,
    /// A fader drag still under way gathers into this step (review D10): which control, as
    /// `command track`. `None` once the drag has ended, and for every other step.
    drag: Option<String>,
    /// The journal (`journal_no`) that holds the command.
    journal: u64,
}

impl Default for Engine {
    fn default() -> Self {
        Engine::new()
    }
}

impl Engine {
    pub fn new() -> Self {
        Engine {
            project: Project::default(),
            folder: None,
            file: None,
            old_layout: false,
            stamp: None,
            states: store::States::new(),
            scratch: None,
            brought: HashMap::new(),
            saved: Project::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            journal: None,
            journal_off: None,
            journal_unread: false,
            replaying: false,
            journal_no: 1,
            lock: None,
            history: Vec::new(),
            clipboard: clips::Clipboard::default(),
            outlines: HashMap::new(),
            seen: None,
            revision: first_revision(),
            player: None,
            output: None,
            stop_note: None,
            again: play::Again::default(),
            inputs_on: None,
            take: None,
            lap: laps::Lap::default(),
            metro: Arc::new(click::Metro::new()),
            devices: None,
            sources: audio::Sources::default(),
            standby: None,
            #[cfg(test)]
            plugged: false,
            rack: rack::Rack::new(),
            progress: Arc::default(),
            recent: None,
        }
    }

    /// How far the long command that runs now is, and the way to stop it, without the engine.
    pub fn progress(&self) -> Arc<Progress> {
        self.progress.clone()
    }

    /// Tell the engine how to run something on the main thread, the one that runs the program's
    /// windows. Call it from that thread. Plugins are loaded, asked for their settings and shown
    /// there (VST3 requires it). Without this the engine makes those calls on whatever thread
    /// runs the command, which is right for a program whose commands run on its main thread.
    pub fn set_main_thread(&mut self, post: MainThread) {
        self.rack.set_main_thread(post);
    }

    /// Tell the engine which window is the program's main one, by its native handle (an `HWND`
    /// on Windows). Plugins' own windows then float above it instead of standing apart.
    pub fn set_main_window(&mut self, handle: isize) {
        self.rack.owner = Some(handle);
    }

    /// Tell the engine how to start a child process that asks one plugin what it is: a program
    /// and the arguments that come before the plugin's path. Scanning needs it.
    pub fn set_probe(&mut self, probe: ProbeCommand) {
        self.rack.probe = Some(probe);
    }

    /// For the front end's main thread to call a few times a second, without the engine: it
    /// keeps the plugins' own windows working.
    pub fn plugin_service(&self) -> PluginService {
        self.rack.service()
    }

    /// The program is closing. Call this before waiting for the engine: a command that is
    /// waiting for the main thread then gives up instead of waiting for ever.
    pub fn closing() {
        rack::closing();
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    /// The folder the project's audio is in: where it was saved, or, before the first save, the
    /// unsaved project's own folder (D-042), if it has needed one yet.
    pub(crate) fn work(&self) -> Option<&Path> {
        self.folder.as_deref().or(self.scratch.as_ref().map(|s| s.dir.as_path()))
    }

    /// The project's file, once it has one.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Where the project's working files are (D-046): its crash journal, waveform cache and older
    /// versions. Out of sight in the per-user folder for a saved project; the unsaved project's own
    /// folder before the first save.
    pub(crate) fn side(&self) -> Option<PathBuf> {
        match &self.file {
            Some(f) => Some(side_of(f)),
            None => self.work().map(Path::to_path_buf),
        }
    }

    /// Like [`Engine::work`], making the unsaved project's folder if there is none yet.
    pub(crate) fn work_folder(&mut self) -> Result<PathBuf, DawError> {
        if self.work().is_none() {
            self.scratch = Some(scratch::Scratch::new()?);
        }
        Ok(self.work().map(Path::to_path_buf).unwrap_or_default())
    }

    /// The window is going, and nobody has said that a project never saved may go with it: Windows is
    /// shutting down, or installing an update. Its folder stays, to be offered at the next start. Call it
    /// before `close`. (A saved project's journal stays in any case.)
    pub fn keep_unsaved(&mut self) {
        if let Some(s) = &mut self.scratch {
            s.keep = self.project != self.saved || self.take.is_some();
        }
    }

    /// The program is ending: remove the unsaved project's folder, if it has one. A front end
    /// calls this after stopping playback. A save the person declined is not made here.
    pub fn close(&mut self) {
        // A take still running goes into the project as Stop would put it, and so into the crash
        // journal: the machine shutting down must not cost a performance.
        if self.take.is_some() {
            let _ = self.execute(&["transport.stop".to_string().into()]);
        }
        // With nothing unsaved the journal holds what came to nothing: an edit and its undo, a clip that was
        // copied. Left there, the next opening told of a crash and of changes that came back.
        let nothing = !self.is_dirty() && !self.journal_unread;
        play::release(self, "the program is closing");
        self.rack.clear();
        self.journal = None; // its file is in that folder
        if nothing
            && let Some(f) = &self.file
            && let Err(err) = store::clear_journal(&side_of(f))
        {
            diag::warn(err.code, &err.message);
        }
        self.scratch = None;
        self.lock = None;
    }

    /// Unsaved changes: to the project, or to an instrument's settings made in its own window.
    pub fn is_dirty(&self) -> bool {
        self.project != self.saved || self.rack.touched()
    }

    /// Everything a front end needs to draw: the model, where it lives, and what undo/redo would
    /// do. Sends only what changed when it can, because a big project is megabytes of JSON.
    ///
    /// The front end says which revision it holds (`since`). If that is the last one sent, `clips`
    /// holds only the clips added or changed since then, `order` lists every clip id in model
    /// order, and `full` is false: the front end keeps its own copies of the others. Otherwise
    /// (first call, a reload, anything unexpected) the whole model goes out with `full: true`.
    ///
    /// Changed clips are found by address. An edited clip is always a new allocation (see
    /// crucible-project, "Cheap copies"), and keeping the sent project here keeps every address in
    /// it alive, so no address can be reused by a different clip.
    pub fn sync(&mut self, since: Option<u64>) -> serde_json::Value {
        let base = self.seen.as_ref().filter(|(rev, _)| since == Some(*rev)).map(|(_, p)| p);
        let full = base.is_none();
        let sent: HashSet<usize> = base.map(|p| p.clips.iter().map(|c| Arc::as_ptr(c) as usize).collect()).unwrap_or_default();
        let clips: Vec<&Clip> = self.project.clips.iter().filter(|c| !sent.contains(&(Arc::as_ptr(c) as usize))).map(|c| &**c).collect();
        let mut project = serde_json::to_value(Project { clips: Vec::new(), ..self.project.clone() }).unwrap_or_default();
        project["clips"] = json!(clips);
        let order: Vec<u32> = if full { Vec::new() } else { self.project.clips.iter().map(|c| c.id).collect() };
        self.revision += 1;
        let state = json!({
            "revision": self.revision,
            "full": full,
            "order": order,
            "project": project,
            "folder": self.folder,
            "file": self.file,
            "dirty": self.is_dirty(),
            "undo": self.undo.last().map(|s| &s.command),
            "redo": self.redo.last().map(|s| &s.command),
            // On, or on from the first change. Off: why.
            "journal": self.journal_off.is_none(),
            "journal_off": self.journal_off,
            "missing": audio::missing(&self.project, &self.sources),
            "outlines": self.outlines,
            "loop": self.lap.json(),
            "metronome": self.metro.json(),
        });
        self.seen = Some((self.revision, self.project.clone()));
        state
    }

    /// One phrase saying what the engine is doing right now, for the once-a-second line a
    /// front end writes into the log while it records everything (D-037).
    pub fn alive(&self) -> String {
        let doing = match play::alive(self) {
            Some(playing) => format!("playing {playing}"),
            None => format!(
                "idle | {}: {} tracks, {} clips{}",
                self.project.name,
                self.project.tracks.len(),
                self.project.clips.len(),
                if self.is_dirty() { ", unsaved changes" } else { "" }
            ),
        };
        match self.sources.megabytes() {
            mb if mb > 0.0 => format!("{doing} | audio in memory {mb:.0} MB"),
            _ => doing,
        }
    }

    pub fn specs() -> &'static [Spec<Engine>] {
        &ALL_SPECS
    }

    /// Parse and run one command given as tokens, name first.
    pub fn execute(&mut self, tokens: &[command::Token]) -> Result<Reply, DawError> {
        let name = &tokens.first().ok_or_else(|| DawError::new(Code::UnknownCommand, "empty command"))?.text;
        let spec = command::find(&ALL_SPECS, name).ok_or_else(|| command::unknown(name, ALL_SPECS.iter().map(|s| s.name)))?;
        let args = command::parse(spec, &tokens[1..])?;
        let done = self.run(spec, args);
        // In a test a bug is no answer: a random command that may be refused would hide it.
        #[cfg(test)]
        if let Err(e) = &done {
            assert!(e.code != Code::Panic, "{} panicked: {}", spec.name, e.message);
        }
        done
    }

    /// Run a parsed command. See the module docs for what happens around it.
    pub fn run(&mut self, spec: &Spec<Engine>, mut args: Args) -> Result<Reply, DawError> {
        for a in spec.args.iter().filter(|a| a.kind == Kind::Track) {
            if let Some(raw) = args.text(a.name) {
                let id = self.resolve_track(raw)?;
                args.set(a.name, Value::Text(format!("#{id}")));
            }
        }
        // A fader drag (review D10) is heard as it moves: the window sends the value with
        // `--drag` many times a second. All of it is one undo step, and the journal and the
        // history get one line, from the command that ends the drag (the same one without
        // `--drag`) or, if that never comes, from whatever command comes next.
        let control = matches!(spec.name, "track.gain" | "track.pan" | "master.gain").then(|| format!("{} {}", spec.name, args.text("track").unwrap_or_default()));
        let dragging = control.is_some() && args.flag("drag") == Some(true);
        let line = command::canonical(spec, &args).replace(" --drag on", "").replace(" --drag off", "");
        if spec.effect != Effect::Read {
            self.end_drag(control.as_deref());
        }
        self.refuse_while_recording(spec.name, &args)?;
        let was_off = self.journal_off.is_some();
        let repeats = self.repeats(spec.name);
        let before = (spec.effect != Effect::Read).then(|| self.project.clone());
        // An export can take minutes with nobody at the keyboard: the computer stays awake, and at full
        // speed behind another window. (Playback asks for the same: `play.rs`.)
        let _awake = (spec.name == "project.export").then(|| [io::Need::Awake, io::Need::FullSpeed].map(io::hold));
        // A fault of ours is an answer too (E9002), and undoes an edit it was in the middle of, as a refusal
        // does. A save and the recovery of a crash see to that themselves (`project_save`, `recover`).
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (spec.run)(self, &args))).unwrap_or_else(|fault| Err(DawError::caught(fault)));
        let mut reply = match done {
            Ok(r) => r,
            Err(e) => {
                if spec.effect == Effect::Edit
                    && let Some(b) = before
                {
                    self.project = b;
                    // An instrument that would not load is gone again; what was there is back.
                    if rack::sync(self) {
                        play::live_update(self);
                    }
                }
                return Err(e);
            }
        };
        if let Some(before) = before {
            let changed = self.project != before;
            if self.project.sample_rate != before.sample_rate {
                self.sources.keep_rate(self.project.sample_rate);
                play::stop_for(self, "the project's sample rate changed");
            }
            // Only this control's own drag can still be open here (`end_drag` above).
            let open = self.undo.last().is_some_and(|s| s.drag.is_some());
            if dragging {
                if changed {
                    match self.undo.last_mut().filter(|_| open) {
                        Some(s) => s.command = line.clone(),
                        None => self.push_undo(Step { command: line.clone(), before, drag: control.clone(), journal: self.journal_no }),
                    }
                    self.redo.clear();
                }
            } else {
                self.history.push(line.clone());
                if changed {
                    audio::release_unused(self, &before);
                }
                let result = (!repeats && changed && !self.replaying).then(|| store::change_line(&before, &self.project, (spec.effect == Effect::Edit).then_some(line.as_str())));
                // What the journal must hold: this command's change, or the whole drag it ends.
                let mut moved = changed;
                if open {
                    let s = self.undo.last_mut().expect("an open drag is the last step");
                    (s.drag, s.command) = (None, line.clone());
                    moved = self.project != s.before;
                    if !moved {
                        self.undo.pop(); // dragged away and back: nothing to undo
                    }
                    if changed {
                        self.redo.clear();
                    }
                } else if spec.effect == Effect::Edit && changed {
                    match self.undo.last_mut().filter(|_| args.flag("join") == Some(true)) {
                        Some(s) => s.command = line.clone(),
                        None => self.push_undo(Step { command: line.clone(), before, drag: None, journal: self.journal_no }),
                    }
                    self.redo.clear();
                }
                if (matches!(spec.effect, Effect::Edit | Effect::History) && moved) || spec.effect == Effect::Clipboard {
                    self.write_journal(result.as_deref().unwrap_or(&line));
                }
            }
            // The plugins follow the project (D-044), and playback follows every edit (D-034).
            // Only another project stops it: saving or importing during playback used to stop it
            // too (until 2026-11-26).
            let file = matches!(spec.name, "project.new" | "project.open" | "project.recover");
            let plugins = rack::sync(self);
            play::after_command(self, file, changed, plugins, control.is_some());
        }
        if !self.replaying {
            for n in self.rack.news.drain(..) {
                reply.text.push_str(&format!("\n{n}"));
            }
            if let Some(why) = self.journal_off.as_ref().filter(|_| !was_off && !reply.text.contains("W5024")) {
                reply.text.push_str(&format!("\n{}", off_text(why)));
            }
        }
        Ok(reply)
    }

    /// Whether the crash journal can hold this command as its line alone: run again on what the
    /// journal gives, it would do the same. Not an undo of something done before the journal
    /// began, nor a paste of something copied before it; nor a command that reads a file or loads
    /// a plugin, as either may be gone when it counts. For those it holds what became of the
    /// project (`store::change_line`).
    fn repeats(&self, command: &str) -> bool {
        let known = |s: Option<&Step>| s.is_none_or(|s| s.journal == self.journal_no);
        match command {
            "undo" => known(self.undo.last()),
            "redo" => known(self.redo.last()),
            "edit.paste" | "notes.paste" => self.clipboard.journal == self.journal_no,
            "clip.place" | "midi.place" | "audio.locate" | "fx.file" | "project.rate" | "instrument.set" => false,
            _ => true,
        }
    }

    /// Take a project's working folder for this program alone: a second Crucible on the same
    /// project replayed the first one's crash journal as if that one had crashed, wrote into it,
    /// and saved over its work (until 2026-12-22; a double-click on the file is enough). `None`
    /// is no reason to refuse: the folder cannot be written, so there is no journal either.
    fn claim(&mut self, side: &Path, project: &Path) -> Result<Option<(PathBuf, File)>, DawError> {
        if self.lock.as_ref().is_some_and(|(held, _)| held == side) {
            return Ok(self.lock.take());
        }
        let in_use = || DawError::new(Code::ProjectInUse, "another Crucible has this project open");
        // By another path to the same file it has another working folder.
        let mine = self.lock.as_ref().map(|(held, _)| held.as_path());
        if store::others(side).any(|dir| Some(dir.as_path()) != mine && is_locked(&dir) && store::is_of(&dir, project)) {
            return Err(in_use());
        }
        let path = side.join(LOCK);
        let file = match std::fs::create_dir_all(side).and_then(|()| std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&path)) {
            Ok(f) => f,
            Err(e) => {
                diag::info(format!("{}: {e}; two windows on this project would not notice each other", path.display()));
                return Ok(None);
            }
        };
        match lock_soon(&file) {
            Ok(()) => Ok(Some((side.to_path_buf(), file))),
            Err(std::fs::TryLockError::WouldBlock) => Err(in_use()),
            Err(std::fs::TryLockError::Error(e)) => {
                diag::info(format!("{}: {e}; two windows on this project would not notice each other", path.display()));
                Ok(None)
            }
        }
    }

    fn push_undo(&mut self, step: Step) {
        self.undo.push(step);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
    }

    /// A drag still open on another control than `unless` ends here: the window lost the
    /// release, or another command came first. Its last value goes into the history and the
    /// journal, as the command that ends a drag would have put it.
    fn end_drag(&mut self, unless: Option<&str>) {
        let Some(s) = self.undo.last_mut().filter(|s| s.drag.is_some() && s.drag.as_deref() != unless) else { return };
        s.drag = None;
        let line = s.command.clone();
        self.history.push(line.clone());
        self.write_journal(&line);
    }

    pub(crate) fn write_journal(&mut self, line: &str) {
        if self.replaying {
            return;
        }
        let written = match &mut self.journal {
            Some(j) => j.append(line),
            None => self.begin_journal(line),
        };
        match written {
            Ok(()) if self.journal_off.take().is_some() => diag::info("the crash journal can be written again; it holds every change since the last save"),
            Ok(()) => {}
            Err(e) => self.no_journal(e),
        }
    }

    /// There is no crash journal just now. Said once, not at every change while the disk stays full.
    fn no_journal(&mut self, e: DawError) {
        self.journal = None;
        if self.journal_off.as_ref() != Some(&e.message) {
            diag::warn(Code::JournalOff, &e.message);
        }
        self.journal_off = Some(e.message);
    }

    /// The journal of a project never saved begins with its first change, `line`, in a folder of its
    /// own. One that could not be written begins again with what the project has become since the last
    /// save. (Until 2026-12-28 there was none for the first, and the second stayed off until the next
    /// save, which only the log knew.)
    fn begin_journal(&mut self, line: &str) -> Result<(), DawError> {
        if self.journal_unread {
            return Err(DawError::new(Code::JournalOff, self.journal_off.clone().unwrap_or_default()));
        }
        let dir = match &self.file {
            Some(f) => side_of(f),
            None => self.work_folder()?,
        };
        // It is replayed on an empty project, unless this one began as another, which is there then.
        if self.file.is_none() && (self.saved != Project::default() || !self.states.is_empty()) && store::find(&dir).is_err() {
            store::write(&self.saved, &store::file_in(&dir, &self.saved.name), &self.states)?;
        }
        // (One that holds something is never begun over, whatever else is believed about it.)
        if self.file.is_none() && self.journal_off.is_none() && store::read_journal(&dir).is_ok_and(|l| l.lines.is_empty()) {
            let mut j = Journal::start(&dir, 0)?;
            j.append(line)?;
            self.journal = Some(j);
            return Ok(());
        }
        self.journal_anew(&dir)
    }

    /// A journal that says in one line what the project has become since the last save, and after it what
    /// was heard of a take that runs: written in one piece, so it is there whole or not at all.
    fn journal_anew(&mut self, dir: &Path) -> Result<(), DawError> {
        self.journal = None;
        std::fs::create_dir_all(dir).map_err(|e| DawError::new(Code::JournalOff, format!("{}: {e}", dir.display())))?;
        let mut lines = vec![store::change_line(&self.saved, &self.project, None)];
        lines.extend(record::lines(&mut self.take, true));
        self.journal = Some(Journal::start_with(dir, self.stamp.map_or(0, |s| s.print), &lines.join("\n"))?);
        self.journal_no += 1; // the steps before it are not in it
        Ok(())
    }

    /// A track by `#id`, by 1-based position, or by name (case-insensitive).
    fn resolve_track(&self, raw: &str) -> Result<u32, DawError> {
        let tracks = &self.project.tracks;
        let not_found = |what: String| DawError::new(Code::TrackNotFound, what);
        if let Some(id) = raw.strip_prefix('#') {
            let id: u32 = id.parse().map_err(|_| not_found(format!("'{raw}' is not a track id")))?;
            return self.project.track_index(id).map(|_| id).ok_or_else(|| not_found(format!("no track has id #{id}")));
        }
        if let Ok(pos) = raw.parse::<usize>() {
            return tracks
                .get(pos.wrapping_sub(1))
                .map(|t| t.id)
                .ok_or_else(|| not_found(format!("no track at position {pos}; there are {}", tracks.len())));
        }
        let hits: Vec<(usize, u32)> =
            tracks.iter().enumerate().filter(|(_, t)| t.name.eq_ignore_ascii_case(raw)).map(|(i, t)| (i + 1, t.id)).collect();
        match hits.as_slice() {
            [(_, id)] => Ok(*id),
            [] => {
                let names: Vec<&str> = tracks.iter().take(12).map(|t| t.name.as_str()).collect();
                Err(not_found(format!("no track is named '{raw}'. Tracks: {}", if names.is_empty() { "none".into() } else { names.join(", ") })))
            }
            many => Err(DawError::new(
                Code::TrackAmbiguous,
                format!("'{raw}' names the tracks at positions {}", many.iter().map(|(p, _)| p.to_string()).collect::<Vec<_>>().join(", ")),
            )),
        }
    }

    /// Index of a track argument that `run` already resolved to `#id`.
    fn track_at(&self, args: &Args, name: &str) -> Result<usize, DawError> {
        let id: u32 = args.need_text(name)?.trim_start_matches('#').parse().map_err(|_| DawError::new(Code::TrackNotFound, "bad track id"))?;
        self.project.track_index(id).ok_or_else(|| DawError::new(Code::TrackNotFound, format!("no track has id #{id}")))
    }

    /// Another project takes this one's place. What was not saved is dropped, on the person's word,
    /// and with it the crash journal: until 2026-12-22 changes left with "Don't save" came back as
    /// recovered the next time the project was opened.
    fn reset(&mut self, project: Project, file: Option<PathBuf>) {
        self.journal = None;
        if let Some(old) = self.file.take()
            && !self.journal_unread
            && let Err(err) = store::clear_journal(&side_of(&old))
        {
            diag::warn(err.code, &err.message);
        }
        if let Some(t) = self.take.take() {
            diag::event("RECORD", format!("the take of {} keys was dropped with its project", t.presses()));
        }
        play::stop_for(self, "another project was loaded"); // the take has gone before, so it cannot land in the wrong one
        self.lap = laps::Lap::default();
        self.rack.clear();
        self.lock = None;
        // The sound and the outlines held for the old project. Others, not these emptied: what is still being
        // read for that one (`Ahead`) lands where nobody has it. The next project looks for its files itself.
        self.sources = audio::Sources::default();
        self.saved = project.clone();
        self.project = project;
        self.folder = file.as_deref().map(store::project_folder);
        self.file = file;
        self.old_layout = false;
        self.states.clear();
        self.stamp = None;
        self.outlines.clear();
        self.brought.clear();
        if let Some(s) = &mut self.scratch {
            s.keep = false; // dropped on the person's word
        }
        self.scratch = None;
        self.undo.clear();
        self.redo.clear();
        (self.journal_off, self.journal_unread) = (None, false);
        self.journal_no += 1;
    }

    /// A take is timed by the song's clock and belongs to this project: neither may change under
    /// it. (Moving the play position is refused in `play.rs`.)
    fn refuse_while_recording(&self, name: &str, args: &Args) -> Result<(), DawError> {
        if self.take.is_none() {
            return Ok(());
        }
        let clock = |p: &Project| (p.sample_rate, p.tempo_bpm.to_bits());
        let moves = |s: Option<&Step>| s.is_some_and(|s| clock(&s.before) != clock(&self.project));
        let what = match name {
            "project.tempo" => "the tempo cannot change",
            "midi.place" if args.flag("tempo") == Some(true) => "the tempo cannot change",
            "project.rate" => "the sample rate cannot change",
            "undo" if moves(self.undo.last()) => "the tempo or the sample rate cannot change",
            "redo" if moves(self.redo.last()) => "the tempo or the sample rate cannot change",
            "project.new" | "project.open" | "project.recover" if args.flag("discard") != Some(true) => "the project cannot change",
            // It takes the instruments away from the keyboards while it runs.
            "project.export" => "nothing can be exported",
            _ => return Ok(()),
        };
        Err(DawError::new(Code::WhileRecording, format!("press Stop first; {what} during a take")))
    }

    fn refuse_if_dirty(&self, args: &Args) -> Result<(), DawError> {
        if self.is_dirty() && args.flag("discard") != Some(true) {
            return Err(DawError::new(Code::UnsavedChanges, format!("'{}' has changes that are not saved", self.project.name)));
        }
        Ok(())
    }

    /// Go on with the journal in `folder`.
    fn go_on_with(&mut self, folder: &Path) {
        let r = std::fs::create_dir_all(folder).map_err(|e| DawError::new(Code::JournalOff, format!("{}: {e}", folder.display())));
        match r.and_then(|()| Journal::open(folder, self.stamp.map_or(0, |s| s.print))) {
            Ok(j) => self.journal = Some(j),
            Err(e) => self.no_journal(e),
        }
    }

    /// Replay a crashed session's journal. How many of its changes came back; why not all of them, if so
    /// (W5010); and what came back of a take that was running.
    fn recover(&mut self, folder: &Path, lines: &[String]) -> (usize, Option<String>, Option<String>) {
        self.replaying = true;
        let (mut done, mut take, mut failed) = (0, None, None);
        let short = |line: &str| line.chars().take(200).collect::<String>();
        let mut good: Vec<&str> = Vec::new();
        for (n, line) in lines.iter().enumerate() {
            if line.starts_with(store::TAKE) {
                // Nothing builds on it, so what comes after it is not lost with it.
                match record::read_back(&mut take, line) {
                    true => good.push(line),
                    false => failed = Some((n, format!("'{}' is damaged, so some of what was played is missing", short(line)))),
                }
                continue;
            }
            // A bug of ours is a line that failed, like any other: what came back before it stays, and the
            // journal goes on. (Until 2026-12-28 it stayed off for the rest of the session, unsaid.)
            let before = self.project.clone();
            let replay = || match store::read_change(line, &self.project) {
                Some(r) => r.map(|(step, project)| self.becomes(step, project)).map_err(|why| DawError::new(Code::BadArgument, why)),
                None => command::split_statements(line).and_then(|stmts| {
                    // One a line is written. Of two, by damage, the first was done, and with the second the line
                    // counted as failed: what it had done stood in the song and not in the journal that goes on.
                    let tokens = match stmts.as_slice() {
                        [] => return Ok(()),
                        [one] => one,
                        _ => return Err(DawError::new(Code::BadArgument, "it is damaged: two commands in one line")),
                    };
                    let name = tokens.first().map_or("", |t| t.text.as_str());
                    let spec = command::find(&ALL_SPECS, name)
                        .filter(|s| matches!(s.effect, Effect::Edit | Effect::History | Effect::Clipboard))
                        .ok_or_else(|| DawError::new(Code::BadArgument, format!("'{name}' cannot appear in a journal")))?;
                    self.run(spec, command::parse(spec, &tokens[1..])?).map(|_| ())
                }),
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(replay)).unwrap_or_else(|fault| {
                self.project = before;
                Err(DawError::caught(fault))
            });
            if let Err(e) = result {
                failed = Some((n, format!("'{}' failed: {e}", short(line))));
                break;
            }
            good.push(line);
            done += usize::from(store::is_change(line));
        }
        self.replaying = false;
        let mut missing = None;
        match failed {
            None => self.go_on_with(folder),
            Some((n, why)) => {
                // Not in the folder of a project never saved: that one goes with the first save.
                let into = if self.file.is_some() { folder } else { folder.parent().unwrap_or(folder) };
                let why = match store::set_journal_aside(folder, into) {
                    // What was replayed is journaled again, so it is still safe from a crash.
                    Ok(kept) => {
                        match Journal::start_with(folder, self.stamp.map_or(0, |s| s.print), &good.join("\n")) {
                            Ok(j) => self.journal = Some(j),
                            Err(e) => self.no_journal(e),
                        }
                        format!("journal line {} {why}. Full journal kept as {}", n + 1, kept.display())
                    }
                    Err(e) => {
                        self.leave_journal(e);
                        format!("journal line {} {why}. The full journal is still in {}", n + 1, folder.display())
                    }
                };
                diag::warn(Code::RecoveryIncomplete, &why);
                missing = Some(format!("W5010: {}", why.replace('\n', " ")));
            }
        }
        (done, missing, take.and_then(|t| record::bring_back(self, t)))
    }

    /// The journal in the way cannot be read or moved: nothing is written over it.
    fn leave_journal(&mut self, e: DawError) {
        self.no_journal(e);
        self.journal_unread = true;
    }

    /// A journal line said what the project became, and by which command if that is an undo step.
    fn becomes(&mut self, step: Option<String>, project: Project) {
        let before = std::mem::replace(&mut self.project, project);
        if let Some(command) = step {
            self.history.push(command.clone());
            // As `run` does it: `--join` is the last argument of the commands that have it.
            match self.undo.last_mut().filter(|_| command.ends_with(" --join on")) {
                Some(s) => s.command = command,
                None => self.push_undo(Step { command, before, drag: None, journal: self.journal_no }),
            }
            self.redo.clear();
        }
    }
}

// ---------------------------------------------------------------- the command table

/// Held open in a project's working folder by the program that has the project open.
pub(crate) const LOCK: &str = "in-use.lock";
const KINDS: &[&str] = &["audio", "instrument"];
pub(crate) const ON_OFF: &[&str] = &["on", "off"];
const DISCARD: command::Arg = opt("discard", Kind::Bool, "drop unsaved changes instead of refusing");
/// The last argument of a command that has it (`Engine::becomes`).
pub(crate) const JOIN: command::Arg = opt("join", Kind::Bool, "make it part of the undo step before it");
/// For the commands that write a file the person named (2026-12-22): never over one silently.
pub(crate) const REPLACE: command::Arg = opt("replace", Kind::Bool, "write over a file of that name instead of refusing");
pub(crate) const TRACK: command::Arg = req("track", Kind::Track, "name, position (1, 2, ...) or id (#3)");
/// For the commands a fader or knob sends while it is dragged (review D10).
const DRAG: command::Arg = opt("drag", Kind::Bool, "sent by the window while a fader is dragged: heard at once; the whole drag is one undo step, kept by the same command without it");

/// The engine's command table: the rows below plus the clip, note and clipboard rows in clips.rs.
static ALL_SPECS: LazyLock<Vec<Spec<Engine>>> = LazyLock::new(|| {
    [
        SPECS,
        recent::SPECS,
        clips::SPECS,
        takes::SPECS,
        notes::SPECS,
        audio::SPECS,
        smf::SPECS,
        fx::SPECS,
        play::SPECS,
        click::SPECS,
        laps::SPECS,
        rack::SPECS,
        listen::SPECS,
        devices::SPECS,
        trail::SPECS,
    ]
    .into_iter()
    .flatten()
    .map(|s| Spec { ..*s })
    .collect()
});

static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "project.new",
        args: &[opt("name", Kind::Text, "project name (default Untitled)"), DISCARD],
        help: "Start a new, empty project. Refuses if the current one has unsaved changes.",
        effect: Effect::File,
        run: project_new,
    },
    Spec {
        name: "project.open",
        args: &[
            req("folder", Kind::Text, "the project's .crucible file, or its folder"),
            DISCARD,
            opt("no-recover", Kind::Bool, "set a crash journal aside instead of replaying it"),
            opt("as-copy", Kind::Bool, "open it as a new project that is not saved yet, as one of project.versions, or one out of a ZIP file, always is"),
        ],
        help: "Open a project. Unsaved changes from a crash are replayed from its journal.",
        effect: Effect::File,
        run: project_open,
    },
    Spec {
        name: "project.versions",
        args: &[opt("file", Kind::Text, "another project's file, which may be damaged or gone (default: the project that is open)")],
        help: "What the project's file held before its last saves: the last ten, and one a day for two weeks. Open one with project.open; the project's file stays as it is.",
        effect: Effect::Read,
        run: project_versions,
    },
    Spec {
        name: "project.unsaved",
        args: &[],
        help: "Projects that were never saved and whose session ended without a word (a crash, a restart of Windows).",
        effect: Effect::Read,
        run: project_unsaved,
    },
    Spec {
        name: "project.recover",
        args: &[req("folder", Kind::Text, "its folder, as project.unsaved gives it"), DISCARD],
        help: "Open a project that was never saved, with everything that was done to it.",
        effect: Effect::File,
        run: project_recover,
    },
    Spec {
        name: "project.forget",
        args: &[req("folder", Kind::Text, "its folder, as project.unsaved gives it")],
        help: "Delete a project that was never saved.",
        effect: Effect::System,
        run: project_forget,
    },
    Spec {
        name: "project.save",
        args: &[
            opt("folder", Kind::Text, "the folder to save in (or a .crucible file there); needed the first time, or to save a copy elsewhere"),
            opt("copy-audio", Kind::Bool, "copy the audio files from other folders into the project's folder, and use the copies (for taking it to another machine)"),
            REPLACE,
        ],
        help: "Save the project as <name>.crucible. Its audio files are used where they are unless --copy-audio. Atomic: a crash mid-save keeps the previous save. Refuses to write over another project unless --replace.",
        effect: Effect::File,
        run: project_save,
    },
    Spec { name: "project.info", args: &[], help: "Show the project's settings and state.", effect: Effect::Read, run: project_info },
    Spec {
        name: "project.state",
        args: &[],
        help: "The whole project model plus undo/redo state, as data. Front ends redraw from this.",
        effect: Effect::Read,
        run: project_state,
    },
    Spec {
        name: "project.sync",
        args: &[opt("since", Kind::Int, "the revision the front end holds")],
        help: "Like project.state, but only the clips that changed since that revision.",
        effect: Effect::Read,
        run: project_sync,
    },
    Spec {
        name: "project.rename",
        args: &[req("name", Kind::Text, "new project name")],
        help: "Rename the project. Its file takes the new name at the next save; the folder keeps its name.",
        effect: Effect::Edit,
        run: project_rename,
    },
    Spec {
        name: "project.tempo",
        args: &[req("bpm", Kind::Number, "beats per minute, 20 to 999")],
        help: "Set the tempo.",
        effect: Effect::Edit,
        run: project_tempo,
    },
    Spec {
        name: "project.signature",
        args: &[req("beats", Kind::Int, "beats per bar, 1 to 32"), req("unit", Kind::Int, "beat note value: 1, 2, 4, 8, 16 or 32")],
        help: "Set the time signature, e.g. project.signature 6 8.",
        effect: Effect::Edit,
        run: project_signature,
    },
    Spec {
        name: "project.rate",
        args: &[req("hz", Kind::Int, "44100, 48000, 88200, 96000, 176400 or 192000"), opt("convert", Kind::Bool, "agree to convert audio at other rates while it plays"), JOIN],
        help: "Set the project sample rate. Audio at other rates is refused unless --convert is given.",
        effect: Effect::Edit,
        run: project_rate,
    },
    Spec {
        name: "project.end",
        args: &[req("beat", Kind::Number, "where the song ends, in beats; 0 = at the last sound")],
        help: "Move the song's end past the last sound: playback stops there and exports run to it.",
        effect: Effect::Edit,
        run: project_end,
    },
    Spec {
        name: "master.gain",
        args: &[req("db", Kind::Number, "gain in dB, -144 to +24"), DRAG],
        help: "Set the master gain. Heard at once, also while the song plays.",
        effect: Effect::Edit,
        run: master_gain,
    },
    Spec {
        name: "track.add",
        args: &[
            opt("name", Kind::Text, "track name (default: Audio, Instrument or Input and a number)"),
            opt("kind", Kind::Choice(KINDS), "only names the track: audio (default) or instrument. Any track holds audio and MIDI clips, an input and an instrument (D-060)"),
            opt("input", Kind::Text, "a track that hears the interface's input live: 1, 2, ... or a pair such as 1-2 (D-057)"),
            JOIN,
        ],
        help: "Add a track at the end.",
        effect: Effect::Edit,
        run: track_add,
    },
    Spec { name: "track.remove", args: &[TRACK], help: "Remove a track.", effect: Effect::Edit, run: track_remove },
    Spec {
        name: "track.rename",
        args: &[TRACK, req("name", Kind::Text, "new name")],
        help: "Rename a track.",
        effect: Effect::Edit,
        run: track_rename,
    },
    Spec {
        name: "track.move",
        args: &[TRACK, req("position", Kind::Int, "new position, 1 = top")],
        help: "Move a track to another position.",
        effect: Effect::Edit,
        run: track_move,
    },
    Spec {
        name: "track.gain",
        args: &[TRACK, req("db", Kind::Number, "gain in dB, -144 to +24"), DRAG],
        help: "Set a track's gain. Heard at once, also while the song plays.",
        effect: Effect::Edit,
        run: track_gain,
    },
    Spec {
        name: "track.pan",
        args: &[TRACK, req("pan", Kind::Number, "-100 = full left, 0 = centre, 100 = full right"), DRAG],
        help: "Set a track's pan. Heard at once, also while the song plays.",
        effect: Effect::Edit,
        run: track_pan,
    },
    Spec {
        name: "track.mute",
        args: &[TRACK, opt("state", Kind::Choice(ON_OFF), "on (default) or off")],
        help: "Mute or unmute a track.",
        effect: Effect::Edit,
        run: track_mute,
    },
    Spec {
        name: "track.solo",
        args: &[TRACK, opt("state", Kind::Choice(ON_OFF), "on (default) or off")],
        help: "Solo or unsolo a track.",
        effect: Effect::Edit,
        run: track_solo,
    },
    Spec { name: "track.list", args: &[], help: "List tracks with position, id and mix settings.", effect: Effect::Read, run: track_list },
    Spec { name: "undo", args: &[], help: "Undo the last edit.", effect: Effect::History, run: undo },
    Spec { name: "redo", args: &[], help: "Redo the last undone edit.", effect: Effect::History, run: redo },
    Spec { name: "history", args: &[], help: "List this session's commands and the undo position.", effect: Effect::Read, run: history },
];

// ---------------------------------------------------------------- helpers

fn range(what: &str, v: f64, lo: f64, hi: f64, unit: &str) -> Result<f64, DawError> {
    if (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        Err(DawError::new(Code::ValueOutOfRange, format!("{what} {v}{unit} is outside {lo}{unit} to {hi}{unit}")))
    }
}

fn clean_name(raw: &str) -> Result<String, DawError> {
    let n = raw.trim();
    if n.is_empty() || n.chars().count() > 100 || n.chars().any(char::is_control) {
        return Err(DawError::new(Code::BadArgument, format!("'{raw}' is not a usable name: 1 to 100 characters, no control characters")));
    }
    Ok(n.to_string())
}

/// A project's name is its file's name (D-046), so it must be able to be one.
fn project_name(raw: &str) -> Result<String, DawError> {
    let n = clean_name(raw)?;
    match store::name_problem(&n) {
        Some(why) => Err(DawError::new(Code::BadArgument, why)),
        None => Ok(n),
    }
}

/// E5029: nothing is written over unless told to.
pub(crate) fn already_there(file: &Path) -> DawError {
    DawError::new(Code::FileExists, file.display().to_string())
}

fn db(v: f64) -> String {
    format!("{v:+.1} dB")
}

fn pan_text(p: f64) -> String {
    let pct = (p * 100.0).round() as i64;
    match pct {
        0 => "C".into(),
        n if n < 0 => format!("L{}", -n),
        n => format!("R{n}"),
    }
}

fn track_json(p: &Project, i: usize) -> serde_json::Value {
    let t = &p.tracks[i];
    json!({ "position": i + 1, "id": t.id, "name": t.name, "has": has_text(t),
            "gain_db": t.gain_db, "pan": (t.pan * 100.0).round(), "mute": t.mute, "solo": t.solo })
}

fn track_reply(e: &Engine, i: usize, text: String) -> Reply {
    Reply::new(text, track_json(&e.project, i))
}

// ---------------------------------------------------------------- project commands

fn project_new(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    e.refuse_if_dirty(a)?;
    let name = a.text("name").map(project_name).transpose()?.unwrap_or_else(|| "Untitled".into());
    e.reset(Project { name: name.clone(), ..Default::default() }, None);
    Ok(Reply::new(format!("New project '{name}' (not saved yet)"), json!({ "name": name })))
}

/// W5024 for a reply.
fn off_text(why: &str) -> String {
    format!("W5024: {why}. Until it can be written, a crash loses what was changed since the last save.")
}

/// Whether a program has this working folder's project open.
fn is_locked(side: &Path) -> bool {
    File::open(side.join(LOCK)).is_ok_and(|f| matches!(lock_soon(&f), Err(std::fs::TryLockError::WouldBlock)))
}

/// Lock it, if nobody has it. Another program that only looks whether it is locked has it for a moment
/// too, which does not count.
pub(crate) fn lock_soon(file: &File) -> Result<(), std::fs::TryLockError> {
    for _ in 0..4 {
        match file.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(15)),
            r => return r,
        }
    }
    file.try_lock()
}

/// Whether a file is where programs put what may be cleared away at any time. By its path alone: every
/// save asks this of every recording, and a share that is gone takes half a minute to say so.
pub(crate) fn is_temporary(file: &Path) -> bool {
    let plain = |p: &Path| p.to_string_lossy().to_lowercase().replace('\\', "/");
    // Windows gives the folder in its short form (LONGNA~1) or in full; files come with either.
    static TEMP: LazyLock<[PathBuf; 2]> = LazyLock::new(|| {
        let temp = diag::temp_dir();
        [std::fs::canonicalize(&temp).unwrap_or_else(|_| temp.clone()), temp]
    });
    let file = plain(file);
    TEMP.iter().any(|t| file.strip_prefix(plain(t).trim_start_matches("//?/").trim_end_matches('/')).is_some_and(|rest| rest.starts_with('/')))
}

fn project_open(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    e.refuse_if_dirty(a)?;
    let path = PathBuf::from(a.need_text("folder")?);
    let loaded = store::load(&path).map_err(|mut err| {
        let kept = if err.code == Code::ProjectReadFailed { store::versions_of(&path).len() } else { 0 };
        if kept > 0 {
            err.message.push_str(&format!(". {kept} earlier version{} of it {} kept", if kept == 1 { "" } else { "s" }, if kept == 1 { "is" } else { "are" }));
        }
        err
    })?;
    let temporary = is_temporary(&loaded.file);
    if a.flag("as-copy") == Some(true) || store::version_of(&loaded.file).is_some() || temporary && !store::is_known(&loaded.file, loaded.stamp.print) {
        return open_copy(e, loaded);
    }
    let (file, folder) = (loaded.file.clone(), store::project_folder(&loaded.file));
    let side = side_of(&file);
    // Opened again over itself, its journal holds what is being discarded, not a crash.
    let own = e.lock.as_ref().is_some_and(|(held, _)| *held == side);
    let lock = e.claim(&side, &file)?;
    // An old folder's journal moves into the working folder, once. Left there (until 2026-12-23) its
    // changes came back at every opening, also when they had been dropped.
    if loaded.old_layout && side != folder && store::pending_journal(&side).is_empty() && !store::pending_journal(&folder).is_empty() {
        let from = folder.join(store::JOURNAL_FILE);
        match std::fs::create_dir_all(&side).and_then(|()| std::fs::copy(&from, side.join(store::JOURNAL_FILE))) {
            Ok(_) => match store::set_journal_aside(&folder, &folder) {
                Ok(p) => diag::info(format!("the old folder's crash journal was taken over; it is kept as {}", p.display())),
                Err(err) => diag::info(format!("the old folder's crash journal was taken over, but could not be renamed: {err}")),
            },
            // Said out loud (review A8): the unsaved changes are not replayed, but the journal is kept.
            Err(err) => diag::warn(Code::RecoveryIncomplete, format!("the old crash journal could not be moved beside the project ({err}); it is still at {}", from.display())),
        }
    }
    let mut text = String::new();
    let mut left = files::patiently(|| store::read_journal(&side));
    // Under another path to this project there may be what a crash left, and its older versions.
    let mut there = if own { Vec::new() } else { store::under_other_paths(&file, loaded.stamp.print) };
    there.retain(|t| !is_locked(&t.dir));
    let left_there = there.iter().find(|t| left.as_ref().is_ok_and(|l| l.lines.is_empty()) && store::left_for(t, &file, &side)).cloned();
    if let Some(t) = &left_there {
        match store::bring_journal(t, &side) {
            Ok(()) => diag::info(format!("the crash journal was in {}, for {}", t.dir.display(), t.was.display())),
            Err(err) => {
                let why = format!("the unsaved changes of an earlier session are in {} and could not be brought here: {err}", t.dir.join(store::JOURNAL_FILE).display());
                diag::warn(Code::RecoveryIncomplete, &why);
                text.push_str(&format!("\nW5010: {why}"));
            }
        }
        left = store::read_journal(&side);
    }
    for t in &there {
        store::bring_versions(t, &side);
    }
    // What a crash left behind was made on the file as it was then. If somebody else has saved it
    // since (another computer on a share, or a backup put back), their work stays as it is.
    let (changes, older, mut in_the_way) = match &left {
        Ok(l) => (l.changes(), l.print.is_some_and(|print| print != loaded.stamp.print), None),
        Err(err) => (0, false, Some(err.to_string())),
    };
    let pending = left.is_ok_and(|l| l.lines.iter().any(|l| store::is_change(l) || l.starts_with(store::TAKE))) && !own;
    if let Some(why) = &mut in_the_way {
        *why = match store::set_journal_aside(&side, &side) {
            Ok(to) => format!("the journal of the changes an earlier session did not save cannot be read ({why}); it is kept as {}", to.display()),
            Err(_) => format!("the journal of the changes an earlier session did not save cannot be read ({why}); it is still in {}", side.display()),
        };
        diag::warn(Code::RecoveryIncomplete, &*why);
        text.push_str(&format!("\nW5010: {why}"));
    }
    let aside = if pending && (older || a.flag("no-recover") == Some(true)) { Some(store::set_journal_aside(&side, &side)?) } else { None };
    if older
        && !pending
        && let Err(err) = Journal::start(&side, loaded.stamp.print)
    {
        // It holds no change, only the version it was begun for: what is done now belongs to this one.
        diag::warn(err.code, &err.message);
    }
    let name = loaded.project.name.clone();
    e.reset(loaded.project, Some(file.clone()));
    e.lock = lock;
    e.stamp = Some(loaded.stamp);
    e.states = loaded.states;
    e.old_layout = loaded.old_layout;
    e.history.clear();
    if let Some(why) = in_the_way.filter(|_| side.join(store::JOURNAL_FILE).exists()) {
        e.leave_journal(DawError::new(Code::JournalOff, why));
    }

    text.insert_str(0, &format!("Opened '{name}' from {}", file.display()));
    match aside {
        Some(aside) if older => {
            let why = format!("Crucible ended without saving {changes} change{} to this project, and the file has been saved since, perhaps on another computer. They were made on the older version, so they were left out; they are kept in {}", if changes == 1 { "" } else { "s" }, aside.display());
            diag::warn(Code::RecoveryIncomplete, &why);
            text.push_str(&format!("\nW5010: {why}"));
        }
        Some(aside) => text.push_str(&format!("\nThe unsaved changes from an earlier session were set aside in {}", aside.display())),
        None => {}
    }
    // Read again: opened over itself, it has just been emptied.
    let lines = store::pending_journal(&side);
    let (recovered, pending, take) = take_up(e, &side, &lines, &mut text);
    // Not surely this very project: whoever opens a copy must know whose changes these are.
    let from = left_there.as_ref().filter(|t| !t.sure && (pending > 0 || take.is_some())).map(|t| &t.was);
    if let Some(was) = from {
        text.push_str(&format!("\nThe unsaved changes were made in {}, which is not there now.", was.display()));
    }
    // The file has another name since the crash: that one counts, not the one the journal knows, or the
    // next save would move the file back to its old name. And with its folder the recordings moved that
    // the journal names by their old place.
    if let Some(t) = &left_there {
        let old = t.was.file_stem().map(|n| n.to_string_lossy().into_owned()).filter(|n| *n != name && *n == e.project.name);
        let moved = audio::moved_along(e, &t.was, &[&folder]);
        if old.is_some() || !moved.is_empty() {
            if old.is_some() {
                e.project.name.clone_from(&name);
            }
            store::rename_files(&mut e.project, |f| moved.get(f).cloned());
            follow_save(e, old.as_deref().unwrap_or(&name), &moved);
            if let Err(err) = e.journal_anew(&side) {
                e.no_journal(err);
            }
        }
    }
    if e.journal.is_none() && e.journal_off.is_none() {
        // No journal is no reason not to open the project: said, and gone on (W5024).
        e.go_on_with(&side);
    }
    if temporary {
        text.push_str("\nThis project is in a temporary folder, which is cleared away by itself. Save it in another one with Save as to keep it.");
    }
    let missing = say_files(e, &mut text);
    if !temporary {
        e.note_recent(&file, None);
    }
    Ok(Reply::new(text, json!({ "name": name, "folder": folder, "file": file, "recovered": recovered, "pending": pending, "recovered_from": from, "take": take, "missing": missing, "temporary": temporary })))
}

/// Replay what a crash left behind, and say what came of it: how many changes came back, of how many, and
/// what of a take that was running.
fn take_up(e: &mut Engine, folder: &Path, lines: &[String], text: &mut String) -> (usize, usize, Option<String>) {
    if lines.is_empty() {
        return (0, 0, None);
    }
    let mut pending = lines.iter().filter(|l| store::is_change(l)).count();
    let (mut recovered, missing, take) = e.recover(folder, lines);
    if recovered == pending && e.project == e.saved {
        (recovered, pending) = (0, 0); // an edit and its undo: nothing to save, and nothing to tell
    }
    if pending > 0 {
        text.push_str(&format!("\nRecovered {recovered} of {pending} unsaved changes from an earlier session that did not save. Save to keep them, or undo them."));
    }
    for s in missing.iter().chain(&take) {
        text.push_str(&format!("\n{s}"));
    }
    (recovered, pending, take)
}

/// Audio is used where it is (D-049): say what is not there, so it can be found, and what will have to
/// be fetched. Returns the missing ones.
fn say_files(e: &mut Engine, text: &mut String) -> Vec<String> {
    let missing = audio::missing(&e.project, &e.sources);
    if !missing.is_empty() {
        diag::warn(Code::AudioMissing, format!("{} audio file(s) missing: {}", missing.len(), missing.join(", ")));
        text.push_str(&format!(
            "\nE5018: {} audio file{} missing, so {} clips play as silence: {}",
            missing.len(),
            if missing.len() == 1 { " is" } else { "s are" },
            if missing.len() == 1 { "its" } else { "their" },
            missing.join(", ")
        ));
    }
    let online: Vec<String> = store::audio_files(&e.project).into_iter().filter(|f| e.sources.there(f) && diag::only_online(Path::new(f))).collect();
    if !online.is_empty() {
        let why = format!("{} audio file{} only online; Windows fetches {} when first read: {}", online.len(), if online.len() == 1 { " is" } else { "s are" }, if online.len() == 1 { "it" } else { "each" }, online.join(", "));
        diag::warn(Code::OnlyOnline, &why);
        text.push_str(&format!("\nW5035: {why}"));
    }
    missing
}

/// `project.open --as-copy`, and an older version always: a new project, not saved yet, that has
/// everything of that one. Its folder holds what it began as, so a crash does not lose it either.
///
/// So is one out of the system's temporary folder (a double-click inside a ZIP file or a mail): nobody
/// chose that place, and it is cleared away. (Opened there, it was saved there as well, and what a crash
/// left of it was kept for a file that nobody opens a second time.) Not one that somebody has saved there.
fn open_copy(e: &mut Engine, loaded: store::Loaded) -> Result<Reply, DawError> {
    let (name, temporary) = (loaded.project.name.clone(), is_temporary(&loaded.file));
    e.reset(Project::default(), None);
    (e.project, e.states) = (loaded.project, loaded.states);
    e.history.clear();
    let mut text = format!("Opened a copy of '{name}', not saved yet, from {}", loaded.file.display());
    if temporary {
        // Its folder is made with its first change (`begin_journal`). Until then there is nothing to save:
        // it is still where it came from.
        e.saved = e.project.clone();
        text.push_str("\nThis project was opened out of a ZIP file, a mail or another temporary folder, which is cleared away by itself. Saving will ask for a folder.");
    } else {
        let begun = e.work_folder().and_then(|dir| {
            store::write(&e.project, &store::file_in(&dir, &name), &e.states)?;
            Journal::start(&dir, 0)
        });
        match begun {
            Ok(j) => e.journal = Some(j),
            Err(err) => e.no_journal(err),
        }
    }
    let missing = say_files(e, &mut text);
    Ok(Reply::new(text, json!({ "name": name, "folder": null, "file": null, "copy_of": loaded.file, "recovered": 0, "pending": 0, "missing": missing, "temporary": temporary })))
}

fn project_versions(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let all = match a.text("file") {
        Some(f) => store::versions_of(Path::new(f)),
        None => e.file.as_deref().map(|f| store::versions(&side_of(f))).unwrap_or_default(),
    };
    let mut text = if all.is_empty() { "No older versions yet: one is kept at every save from the second on".to_string() } else { format!("{} older version{}, the newest first", all.len(), if all.len() == 1 { "" } else { "s" }) };
    for v in &all {
        text.push_str(&format!("\n  {}  {:>7} KB  {}", diag::local_time(v.saved), v.size.div_ceil(1024), v.file.display()));
    }
    Ok(Reply::new(text, json!({ "versions": all.iter().map(|v| json!({ "file": v.file, "saved_unix": v.saved, "size": v.size })).collect::<Vec<_>>() })))
}

fn project_unsaved(_: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    let all = scratch::left();
    let mut text = if all.is_empty() { "No project was left behind without having been saved".to_string() } else { "Never saved, from sessions that ended without a word".to_string() };
    for l in &all {
        text.push_str(&format!("\n  {}  '{}', {} change{}  {}", diag::local_time(l.changed), l.name, l.changes, if l.changes == 1 { "" } else { "s" }, l.dir.display()));
    }
    Ok(Reply::new(text, json!({ "unsaved": all.iter().map(|l| json!({ "folder": l.dir, "name": l.name, "changed_unix": l.changed, "changes": l.changes })).collect::<Vec<_>>() })))
}

fn project_recover(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    e.refuse_if_dirty(a)?;
    let left = scratch::Scratch::left(Path::new(a.need_text("folder")?))?;
    let dir = left.dir.clone();
    let journal = store::read_journal(&dir).map_err(|err| DawError::new(Code::ProjectReadFailed, format!("{}: {err}", dir.join(store::JOURNAL_FILE).display())))?;
    // It began as an empty project, or as the one that is kept there.
    let began = store::find(&dir).ok().map(|f| store::load(&f)).transpose()?;
    e.reset(Project::default(), None);
    e.scratch = Some(left);
    e.history.clear();
    if let Some(l) = began {
        (e.project, e.states) = (l.project, l.states);
    }
    let mut text = String::new();
    // (It stays marked to be kept until it is saved or dropped: `project.recover` was all a command line did.)
    let (recovered, pending, take) = take_up(e, &dir, &journal.lines, &mut text);
    let name = e.project.name.clone();
    text.insert_str(0, &format!("Opened '{name}', which was never saved. Save it to keep it"));
    let missing = say_files(e, &mut text);
    Ok(Reply::new(text, json!({ "name": name, "folder": null, "file": null, "recovered": recovered, "pending": pending, "take": take, "missing": missing })))
}

fn project_forget(_: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let mut left = scratch::Scratch::left(Path::new(a.need_text("folder")?))?;
    left.keep = false;
    let dir = left.dir.clone();
    drop(left);
    Ok(Reply::text(format!("Deleted {}", dir.display())))
}

fn project_save(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    // A save that fails leaves the project as it was (review 2026-12-03, A4): not renamed, and
    // after --copy-audio not pointing at the copies. A save is not an edit, so `run` does not
    // roll it back by itself. Nothing after the file is written can fail (see `save_to`). A bug of ours on
    // the way is a save that failed too: the plugins' new sounds counted as saved after one. So is one that
    // was stopped while it copied.
    let before = e.project.clone();
    let mut made = Made::default();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| save_to(e, a, &mut made))).unwrap_or_else(|fault| Err(DawError::caught(fault)));
    if !made.written {
        e.project = before;
        made.undo();
    }
    r
}

/// What a save has done before the project's file is in place, to be undone if it fails. Left
/// there (until 2026-12-22), copies of audio made the next try to the same new folder fail too:
/// "already holds other files".
#[derive(Default)]
struct Made {
    /// Folders that were not there before, the innermost first.
    folders: Vec<PathBuf>,
    files: Vec<PathBuf>,
    /// Plugins whose changed settings were written down, by track.
    plugins: Vec<(u32, crucible_plugin_host::Instance)>,
    /// The new place's working folder, taken for this program (`claim`).
    lock: Option<(PathBuf, File)>,
    /// The project's file is in place: nothing is undone any more.
    written: bool,
}

impl Made {
    fn undo(self) {
        for f in &self.files {
            let _ = std::fs::remove_file(f);
        }
        for d in &self.folders {
            let _ = std::fs::remove_dir(d); // only an empty one goes
        }
        rack::still_changed(&self.plugins);
    }
}

/// After a save that named the project or copied its audio in: every step of undo and redo has
/// the new name and the copies too. Otherwise undoing one brought the old name back, and the next
/// save moved the project's file to it; or it pointed the clips at files the project had left.
fn follow_save(e: &mut Engine, old_name: &str, moved: &HashMap<String, String>) {
    let name = e.project.name.clone();
    // The steps share their clips (see crucible-project, "Cheap copies"), and still do after this:
    // each clip that changes is made once. Holding the old one keeps its address its own.
    let mut made: HashMap<usize, (Arc<Clip>, Arc<Clip>)> = HashMap::new();
    // What was copied before the save is pasted into the project after it.
    for (_, _, c) in &mut e.clipboard.items {
        if let Content::Audio { source, .. } = &mut c.content
            && let Some(to) = moved.get(source)
        {
            source.clone_from(to);
        }
    }
    for p in e.undo.iter_mut().chain(&mut e.redo).map(|s| &mut s.before) {
        if p.name == old_name {
            p.name.clone_from(&name);
        }
        if moved.is_empty() {
            continue;
        }
        for c in &mut p.clips {
            let Content::Audio { source, .. } = &c.content else { continue };
            let Some(to) = moved.get(source) else { continue };
            let new = &made.entry(Arc::as_ptr(c) as usize).or_insert_with(|| {
                let mut n = Clip::clone(c);
                if let Content::Audio { source, .. } = &mut n.content {
                    source.clone_from(to);
                }
                (c.clone(), Arc::new(n))
            }).1;
            *c = new.clone();
        }
        for f in p.tracks.iter_mut().flat_map(|t| &mut t.effects) {
            if let Some(to) = f.file.as_ref().and_then(|x| moved.get(x)) {
                f.file = Some(to.clone());
            }
        }
    }
}

/// The audio files that the project uses no more and undo, redo or the clipboard still do.
fn only_in_steps(e: &Engine) -> Vec<String> {
    let copied = e.clipboard.items.iter().filter_map(|(_, _, c)| match &c.content {
        Content::Audio { source, .. } => Some(source.clone()),
        _ => None,
    });
    let used = store::audio_files(&e.project);
    let all: HashSet<String> = e.undo.iter().chain(&e.redo).flat_map(|s| store::audio_files(&s.before)).chain(copied).collect();
    all.into_iter().filter(|f| !used.contains(f)).collect()
}

fn save_to(e: &mut Engine, a: &Args, made: &mut Made) -> Result<Reply, DawError> {
    let named = e.project.name.clone();
    let target = match a.text("folder") {
        // A .crucible file names the folder it is in and the project.
        Some(f) if Path::new(f).extension().is_some_and(|x| x.eq_ignore_ascii_case(store::EXTENSION)) => {
            if let Some(stem) = Path::new(f).file_stem() {
                e.project.name = clean_name(&stem.to_string_lossy())?;
            }
            Path::new(f).parent().map(Path::to_path_buf).unwrap_or_default()
        }
        Some(f) if Path::new(f).file_name().is_some_and(|n| n == store::PROJECT_FILE) => Path::new(f).parent().map(Path::to_path_buf).unwrap_or_default(),
        Some(f) => PathBuf::from(f),
        None => {
            let folder = e.folder.clone().ok_or_else(|| DawError::new(Code::BadArgument, "this project has never been saved; give a folder: project.save <folder>"))?;
            // Only a folder the person has just named is made. (Until 2026-12-28 one that had been
            // renamed in Explorer was made again, and the newest work went where nobody looked.)
            folder_there(&folder)?;
            folder
        }
    };
    // A new project takes the folder's name, so files and titles agree.
    if e.project.name == "Untitled"
        && let Some(n) = target.file_name()
    {
        e.project.name = n.to_string_lossy().into_owned();
    }
    // The file's name, and those of the folders that will be made for it.
    made.folders = target.ancestors().take_while(|p| !p.as_os_str().is_empty() && !p.exists()).map(Path::to_path_buf).collect();
    let new_folders = made.folders.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
    if let Some(why) = std::iter::once(e.project.name.clone()).chain(new_folders).find_map(|n| store::name_problem(&n)) {
        return Err(DawError::new(Code::ProjectSaveFailed, why));
    }
    store::check_target(&target)?;
    // Another project of that name there is somebody's work, not an older copy of this one.
    let file = store::file_in(&target, &e.project.name);
    // Nor is its own file, once somebody else has saved it: another computer on a share, or this one
    // by another name for the same place. The lock (`claim`) can see neither.
    let theirs = e.file.as_deref().is_some_and(|own| e.stamp.is_some_and(|s| s.outdated(own)));
    if file.exists() && a.flag("replace") != Some(true) {
        if !e.file.as_deref().is_some_and(|own| same_file(own, &file)) {
            return Err(already_there(&file));
        }
        if theirs {
            return Err(DawError::new(Code::ProjectChanged, format!("{} was saved by another computer or program since it was opened here", file.display())));
        }
    }
    let side = side_of(&file);
    if !e.lock.as_ref().is_some_and(|(held, _)| *held == side) {
        // Taken before anything is written, and given up again if the save fails.
        made.lock = e.claim(&side, &file)?;
    }
    // Audio is used where it is (D-049). --copy-audio brings it into the project's folder, for
    // taking the project to another machine. A file in the unsaved project's own folder always
    // comes along, as that folder goes once the project is saved; and one in the system's temporary
    // folder, which goes when it likes.
    let all = a.flag("copy-audio") == Some(true);
    // (One that is gone from there already was told of when the project was opened; until 2026-12-28 every
    // save complained of it.)
    let scratch = e.scratch.as_ref().map(|s| s.dir.clone());
    let stays = is_temporary(&target);
    let goes = |f: &Path| scratch.as_deref().is_some_and(|s| f.starts_with(s)) || (!stays && is_temporary(f) && f.is_file());
    // With that folder would go what only undo, redo or the clipboard still use: a clip cut before the first
    // save was red and silent when it was pasted after it.
    let also = if scratch.is_some() { only_in_steps(e).into_iter().filter(|f| Path::new(f).is_file() && goes(Path::new(f))).collect() } else { Vec::new() };
    let gathered = audio::gather(e, &target, &mut made.files, also, |f| all || goes(f));
    e.progress.done.store(0, Relaxed);
    e.progress.total.store(0, Relaxed);
    let Some(audio::Gathered { bytes, moved, missing }) = gathered? else {
        return Ok(Reply::new("Stopped; nothing was saved", json!({ "cancelled": true })));
    };
    let copied = match made.files.len() {
        0 => String::new(),
        n => format!(" ({n} audio file{} copied into its folder, {:.1} MB)", if n == 1 { "" } else { "s" }, bytes as f64 / 1_048_576.0),
    };
    // The instruments' settings go into the project's file with it (D-046).
    let (states, mut problems) = rack::save_states(e, &mut made.plugins);
    // Said, but nothing of this project is missing in its file.
    let mut notes: Vec<String> = Vec::new();
    // What the file holds now is kept first, whoever wrote it.
    let not_kept = |err: std::io::Error| {
        diag::warn(Code::VersionNotKept, format!("{}: {err}", side.display()));
        format!("{}: what the file held before this save could not be kept in {}: {err}", Code::VersionNotKept.id(), side.display())
    };
    notes.extend(store::keep_version(&file, &side).err().map(not_kept));
    let was_in = e.side();
    let stamp = store::write(&e.project, &file, &states)?;
    made.written = true;
    // Saved. Nothing after this line may fail the save: 0.0.4 returned an error here when the
    // journal could not be reset, and the window kept saying the project was unsaved.
    let before = e.file.replace(file.clone());
    e.stamp = Some(stamp);
    e.states = states;
    rack::saved(e, &made.plugins);
    if let Some(lock) = made.lock.take() {
        e.lock = Some(lock);
    }
    follow_save(e, &named, &moved);
    e.folder = Some(target.clone());
    e.saved = e.project.clone();
    let mut renamed = None;
    // The project was given a new name (project.rename): its old file would be a second, stale project
    // there. What it held is kept, with its older versions. Not after a Save as: until 2026-12-28 that
    // deleted the snapshot somebody had just opened. Not when only the case of a letter changed: that is
    // the file just written. And not when somebody else has saved it since: that is their work.
    if let Some(old) = before.as_deref().filter(|o| a.text("folder").is_none() && !theirs && !same_file(o, &file) && o.extension().is_some_and(|x| x.eq_ignore_ascii_case(store::EXTENSION))) {
        store::move_versions(&side_of(old), &side, false);
        renamed = Some(old);
        match store::keep_version(old, &side) {
            Ok(()) => {
                if let Err(err) = std::fs::remove_file(old) {
                    diag::warn(Code::ProjectSaveFailed, format!("the project's file under its old name, {}, could not be removed: {err}", old.display()));
                }
            }
            Err(err) => notes.push(not_kept(err)),
        }
    }
    // A folder from before format 8 has its old files moved aside by its first save. Only that: other
    // programs have files with those names too.
    if e.old_layout && before.as_deref().and_then(Path::parent).is_some_and(|d| same_folder(d, &target)) {
        for p in store::retire_old_layout(&target) {
            diag::warn(Code::ProjectSaveFailed, &p);
        }
        renamed = before.as_deref();
    }
    e.old_layout = false;
    if stays {
        notes.push("It is in a temporary folder, which is cleared away by itself: save it in another one with Save as to keep it.".into());
    }
    // Let go of the old journal before starting the new one, so no handle of ours holds the file.
    e.journal = None;
    e.journal_no += 1;
    e.journal_off = None;
    // One that could not be read when the project was opened may be free to be moved by now.
    let unread = std::mem::take(&mut e.journal_unread) && was_in.as_deref().is_some_and(|d| store::set_journal_aside(d, d).is_err());
    let here = was_in.as_deref() == Some(side.as_path());
    if unread && here {
        e.leave_journal(DawError::new(Code::JournalOff, format!("{} cannot be read or moved", side.join(store::JOURNAL_FILE).display())));
    } else {
        match std::fs::create_dir_all(&side).map_err(|err| DawError::new(Code::JournalOff, format!("{}: {err}", side.display()))).and_then(|()| Journal::start(&side, stamp.print)) {
            Ok(j) => {
                e.journal = Some(j);
                record::write_down(e, true); // a take goes on through a save
            }
            Err(err) => e.no_journal(err),
        }
    }
    // Save as, or a new name: the old file's unsaved changes went into the new one, so they
    // must not come back into the old project the next time it opens.
    if let Some(old) = was_in.filter(|_| !here && !unread)
        && let Err(err) = store::clear_journal(&old)
    {
        diag::warn(err.code, &err.message);
    }
    // The unsaved project's folder is no longer needed. Playback may still be reading from it;
    // then it goes when the project is replaced or the program closes.
    if let Some(s) = &mut e.scratch {
        s.keep = false;
    }
    if e.player.is_none() {
        e.scratch = None;
    }
    let mut text = format!("Saved '{}' to {}{copied}", e.project.name, file.display());
    problems.extend(missing.iter().map(|m| format!("{}: {m}", Code::AudioMissing.id())));
    for p in problems.iter().chain(&notes) {
        text.push_str(&format!("\n{p}"));
    }
    if let Some(why) = &e.journal_off {
        text.push_str(&format!("\n{}", off_text(why)));
    }
    if !stays {
        e.note_recent(&file, renamed);
    }
    Ok(Reply::new(text, json!({ "name": e.project.name, "folder": target, "file": file, "problems": problems, "notes": notes, "temporary": stays, "journal_off": e.journal_off })))
}

/// A project file's working folder (D-046): out of sight in the per-user folder, or, on a system
/// without one, the project's own folder as before format 8.
pub(crate) fn side_of(file: &Path) -> PathBuf {
    store::side_dir(file).unwrap_or_else(|| store::project_folder(file))
}

/// E5033 if the project's folder is gone: nothing goes into it, or it would be made again.
pub(crate) fn folder_there(folder: &Path) -> Result<(), DawError> {
    if folder.is_dir() {
        return Ok(());
    }
    Err(DawError::new(Code::ProjectFolderGone, format!("{} is not there any more: it was moved or renamed, or its drive is not connected. Save the project in another place with Save as", folder.display())))
}

/// Whether two paths name the same folder. A folder that does not exist yet is never the same.
fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Whether two paths name the same file. One that is not there now counts if it is spelled the
/// same, whatever the case of its letters.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    store::path_key(a) == store::path_key(b) || same_folder(a, b)
}

/// D-043. The end is only ever further out than the last clip: nearer than that means "at the
/// last sound", which is also where it goes back to when clips later reach past it.
fn project_end(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let t = clips::ticks(a.need_number("beat")?.max(0.0))?;
    let last = e.project.clips.iter().map(|c| c.start + c.length).max().unwrap_or(0);
    e.project.end = if t > last { t } else { 0 };
    let text = match e.project.end {
        0 => "The song ends at its last sound".to_string(),
        t => format!("The song now ends at beat {:.2}", clips::beats(t)),
    };
    Ok(Reply::new(text, json!({ "end": clips::beats(e.project.end) })))
}

fn project_info(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    let p = &e.project;
    let folder = e.folder.as_ref().map(|f| f.display().to_string()).unwrap_or_else(|| "not saved yet".into());
    let text = format!(
        "Project : {} ({folder}){}\nSettings: {} Hz, {} BPM, {}/{}, master {}\nTracks  : {}\nUndo    : {} steps, redo {}\nJournal : {}",
        p.name,
        if e.is_dirty() { "  [unsaved changes]" } else { "" },
        p.sample_rate,
        p.tempo_bpm,
        p.time_signature[0],
        p.time_signature[1],
        db(p.master_gain_db),
        p.tracks.len(),
        e.undo.len(),
        e.redo.len(),
        e.journal_off.as_ref().map_or("on (crash recovery)".to_string(), |why| format!("off: {why}")),
    );
    let data = json!({ "name": p.name, "folder": e.folder, "dirty": e.is_dirty(), "sample_rate": p.sample_rate,
        "tempo_bpm": p.tempo_bpm, "time_signature": p.time_signature, "master_gain_db": p.master_gain_db,
        "tracks": p.tracks.len(), "undo": e.undo.len(), "redo": e.redo.len(), "journal": e.journal_off.is_none(), "journal_off": e.journal_off });
    Ok(Reply::new(text, data))
}

fn project_rename(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    e.project.name = project_name(a.need_text("name")?)?;
    Ok(Reply::new(format!("Project renamed to '{}'", e.project.name), json!({ "name": e.project.name })))
}

fn project_tempo(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    set_tempo(e, range("tempo", a.need_number("bpm")?, 20.0, 999.0, " BPM")?);
    Ok(Reply::new(format!("Tempo {} BPM", e.project.tempo_bpm), json!({ "tempo_bpm": e.project.tempo_bpm })))
}

/// Audio keeps its real length: see `clips::retime`.
fn set_tempo(e: &mut Engine, bpm: f64) {
    let old = e.project.frames_per_tick();
    e.project.tempo_bpm = bpm;
    let (new, rate) = (e.project.frames_per_tick(), e.project.sample_rate);
    for i in 0..e.project.clips.len() {
        if e.project.clips[i].has_audio_file() {
            let c = e.project.clip_mut(i);
            clips::retime(c, old, new, rate, c.start);
        }
    }
}

fn project_signature(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let beats = range("beats per bar", a.need_int("beats")? as f64, 1.0, 32.0, "")? as u8;
    let unit = a.need_int("unit")?;
    if ![1, 2, 4, 8, 16, 32].contains(&unit) {
        return Err(DawError::new(Code::ValueOutOfRange, format!("beat unit {unit} must be 1, 2, 4, 8, 16 or 32")));
    }
    e.project.time_signature = [beats, unit as u8];
    Ok(Reply::new(format!("Time signature {beats}/{unit}"), json!({ "time_signature": e.project.time_signature })))
}

fn project_rate(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let hz = a.need_int("hz")?;
    if !store::SAMPLE_RATES.iter().any(|r| i64::from(*r) == hz) {
        return Err(DawError::new(Code::ValueOutOfRange, format!("{hz} Hz is not one of {:?}", store::SAMPLE_RATES)));
    }
    // Clips whose files are at another rate are converted while they play, if agreed to. What
    // that costs in memory is said up front: about 4 bytes per sample, two channels assumed.
    let mut others: Vec<(String, u32, f64)> = Vec::new();
    for c in &e.project.clips {
        if let Content::Audio { source, rate, frames, .. } = &c.content
            && *frames > 0
            && i64::from(*rate) != hz
            && !others.iter().any(|o| o.0 == *source)
        {
            others.push((source.clone(), *rate, *frames as f64 / f64::from(*rate)));
        }
    }
    // Impulse responses too (review D2): at another rate than the new one, they need the same yes.
    // One chosen before format 10 has no rate recorded; its file says. A missing one is skipped:
    // it is asked about when it is found again.
    let mut irs: Vec<(usize, usize, u32)> = Vec::new();
    for (ti, t) in e.project.tracks.iter().enumerate() {
        for (fi, f) in t.effects.iter().enumerate() {
            let Some(file) = f.file.as_deref() else { continue };
            let Some(i) = fx::check_ir(Path::new(file)).ok() else { continue };
            let r = if f.rate != 0 { f.rate } else { i.rate };
            if i64::from(r) != hz {
                irs.push((ti, fi, r));
                if !others.iter().any(|o| o.0 == file) {
                    others.push((file.to_string(), r, i.frames as f64 / f64::from(i.rate)));
                }
            }
        }
    }
    let memory_mb: f64 = others.iter().map(|o| o.2 * hz as f64 * 2.0 * 4.0 / 1_048_576.0).sum();
    if !others.is_empty() && a.flag("convert") != Some(true) {
        let list = others.iter().take(3).map(|o| format!("{} ({} Hz)", o.0, o.1)).collect::<Vec<_>>().join(", ");
        return Err(DawError::new(
            Code::SampleRateMismatch,
            format!("{} file(s) in this project are at other rates: {list}{}. Add --convert to convert them to {hz} Hz while they play (about {memory_mb:.0} MB of memory; the files stay as they are)", others.len(), if others.len() > 3 { ", ..." } else { "" }),
        ));
    }
    // The yes, recorded on each impulse response it covers.
    for (ti, fi, r) in irs {
        e.project.tracks[ti].effects[fi].rate = r;
    }
    e.project.sample_rate = hz as u32;
    let mut text = format!("Sample rate {hz} Hz");
    if !others.is_empty() {
        text.push_str(&format!("; {} file(s) are converted to it while they play (about {memory_mb:.0} MB of memory)", others.len()));
    }
    Ok(Reply::new(text, json!({ "sample_rate": hz, "converted": others.len(), "memory_mb": memory_mb })))
}

fn master_gain(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    e.project.master_gain_db = range("gain", a.need_number("db")?, GAIN_RANGE.0, GAIN_RANGE.1, " dB")?;
    Ok(Reply::new(format!("Master {}", db(e.project.master_gain_db)), json!({ "master_gain_db": e.project.master_gain_db })))
}

// ---------------------------------------------------------------- track commands

fn track_add(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    if e.project.tracks.len() >= MAX_TRACKS {
        return Err(DawError::new(Code::ValueOutOfRange, format!("a project holds at most {MAX_TRACKS} tracks")));
    }
    // A track that hears one of the interface's inputs from the start (D-057).
    let input = match a.text("input") {
        None => Vec::new(),
        Some(s) => listen::parse_inputs(s).ok_or_else(|| DawError::new(Code::BadArgument, format!("'{s}' is not an input: give one number (1, 2, ...) or a pair (1-2)")))?,
    };
    let name = match a.text("name") {
        Some(n) => clean_name(n)?,
        None => {
            // Every track is the same kind of thing (D-060); `--kind` only names it.
            let base = if !input.is_empty() { "Input" } else if a.text("kind") == Some("instrument") { "Instrument" } else { "Audio" };
            let mut n = e.project.tracks.iter().filter(|t| t.name.starts_with(base)).count() + 1;
            while e.project.tracks.iter().any(|t| t.name == format!("{base} {n}")) {
                n += 1;
            }
            format!("{base} {n}")
        }
    };
    let id = e.project.add_track(name);
    let i = e.project.tracks.len() - 1;
    e.project.tracks[i].sound_in = input;
    Ok(track_reply(e, i, format!("Added track '{}' at position {} (id #{id})", e.project.tracks[i].name, i + 1)))
}

/// What a track has besides clips, in a few words: its instrument and its input (D-060).
fn has_text(t: &store::Track) -> String {
    let mut parts = Vec::new();
    if let Some(i) = &t.instrument {
        parts.push(i.name.clone());
    }
    if !t.sound_in.is_empty() {
        parts.push(t.sound_in_text());
    }
    if parts.is_empty() { "-".to_string() } else { parts.join(", ") }
}

fn track_remove(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = e.track_at(a, "track")?;
    let data = track_json(&e.project, i);
    let t = e.project.tracks.remove(i);
    let before = e.project.clips.len();
    e.project.clips.retain(|c| c.track != t.id);
    let gone = before - e.project.clips.len();
    let clips = if gone > 0 { format!(" and its {gone} clip(s)") } else { String::new() };
    Ok(Reply::new(format!("Removed track '{}' (id #{}){clips}", t.name, t.id), data))
}

fn track_rename(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = e.track_at(a, "track")?;
    e.project.tracks[i].name = clean_name(a.need_text("name")?)?;
    Ok(track_reply(e, i, format!("Track {} renamed to '{}'", i + 1, e.project.tracks[i].name)))
}

fn track_move(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = e.track_at(a, "track")?;
    let count = e.project.tracks.len();
    let to = range("position", a.need_int("position")? as f64, 1.0, count as f64, "")? as usize - 1;
    let t = e.project.tracks.remove(i);
    e.project.tracks.insert(to, t);
    Ok(track_reply(e, to, format!("Moved '{}' to position {}", e.project.tracks[to].name, to + 1)))
}

fn track_gain(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = e.track_at(a, "track")?;
    e.project.tracks[i].gain_db = range("gain", a.need_number("db")?, GAIN_RANGE.0, GAIN_RANGE.1, " dB")?;
    Ok(track_reply(e, i, format!("'{}' gain {}", e.project.tracks[i].name, db(e.project.tracks[i].gain_db))))
}

fn track_pan(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = e.track_at(a, "track")?;
    e.project.tracks[i].pan = range("pan", a.need_number("pan")?, -100.0, 100.0, "")? / 100.0;
    Ok(track_reply(e, i, format!("'{}' pan {}", e.project.tracks[i].name, pan_text(e.project.tracks[i].pan))))
}

fn track_mute(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = e.track_at(a, "track")?;
    e.project.tracks[i].mute = a.text("state") != Some("off");
    let t = &e.project.tracks[i];
    Ok(track_reply(e, i, format!("'{}' {}", t.name, if t.mute { "muted" } else { "unmuted" })))
}

fn track_solo(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = e.track_at(a, "track")?;
    e.project.tracks[i].solo = a.text("state") != Some("off");
    let t = &e.project.tracks[i];
    Ok(track_reply(e, i, format!("'{}' {}", t.name, if t.solo { "soloed" } else { "unsoloed" })))
}

fn project_state(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    let text = format!("{} ({} tracks){}", e.project.name, e.project.tracks.len(), if e.is_dirty() { ", unsaved" } else { "" });
    Ok(Reply::new(text, e.sync(None)))
}

fn project_sync(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let state = e.sync(a.number("since").map(|n| n as u64));
    let text = if state["full"] == true { "Full state".to_string() } else { format!("{} changed", clips::plural(state["project"]["clips"].as_array().map_or(0, Vec::len), "clip")) };
    Ok(Reply::new(format!("Revision {}: {text}", state["revision"]), state))
}

fn track_list(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    let p = &e.project;
    if p.tracks.is_empty() {
        return Ok(Reply::new("No tracks. Add one with track.add.", json!([])));
    }
    let mut text = format!("{:>3}  {:>4}  {:<24} {:<10} {:>9}  {:>4}  M S\n", "pos", "id", "name", "has", "gain", "pan");
    for (i, t) in p.tracks.iter().enumerate() {
        let name: String = t.name.chars().take(24).collect();
        text.push_str(&format!(
            "{:>3}  {:>4}  {:<24} {:<10} {:>9}  {:>4}  {} {}\n",
            i + 1,
            format!("#{}", t.id),
            name,
            has_text(t),
            db(t.gain_db),
            pan_text(t.pan),
            if t.mute { "M" } else { "." },
            if t.solo { "S" } else { "." },
        ));
    }
    let data: Vec<_> = (0..p.tracks.len()).map(|i| track_json(p, i)).collect();
    Ok(Reply::new(text.trim_end().to_string(), json!(data)))
}

// ---------------------------------------------------------------- history

fn undo(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    let Some(step) = e.undo.pop() else {
        return Ok(Reply::new("Nothing to undo", json!({ "undone": null })));
    };
    let current = std::mem::replace(&mut e.project, step.before);
    e.redo.push(Step { command: step.command.clone(), before: current, drag: None, journal: step.journal });
    Ok(Reply::new(format!("Undid: {}", step.command), json!({ "undone": step.command })))
}

fn redo(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    let Some(step) = e.redo.pop() else {
        return Ok(Reply::new("Nothing to redo", json!({ "redone": null })));
    };
    let current = std::mem::replace(&mut e.project, step.before);
    e.undo.push(Step { command: step.command.clone(), before: current, drag: None, journal: step.journal });
    Ok(Reply::new(format!("Redid: {}", step.command), json!({ "redone": step.command })))
}

fn history(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    let mut text = if e.history.is_empty() { "No commands yet this session.".to_string() } else { String::new() };
    for (i, l) in e.history.iter().enumerate() {
        text.push_str(&format!("{:>4}  {l}\n", i + 1));
    }
    text.push_str(&format!("Undo: {} steps available, redo: {}", e.undo.len(), e.redo.len()));
    Ok(Reply::new(text, json!({ "commands": e.history, "undo": e.undo.len(), "redo": e.redo.len() })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crucible_project::{Content, PPQ};

    fn run(e: &mut Engine, line: &str) -> Result<Reply, DawError> {
        let mut last = Reply::text("");
        for t in command::split_statements(line).unwrap() {
            last = e.execute(&t)?;
        }
        Ok(last)
    }

    fn temp(name: &str) -> PathBuf {
        let d = crucible_diagnostics::test_folder(&format!("engine-test-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// Remove a saved project's working folder (D-046), so the tests leave nothing behind.
    fn tidy(e: &Engine) {
        if let Some(f) = e.file() {
            let _ = std::fs::remove_dir_all(side_of(f));
        }
    }

    /// Until 2026-12-28 a bug in one command left the window waiting for its answer for ever.
    #[test]
    fn a_panic_in_a_command_is_an_answer_and_changes_nothing() {
        static HALFWAY: Spec<Engine> = Spec {
            name: "test.panic",
            args: &[],
            help: "",
            effect: Effect::Edit,
            run: |e, _| {
                e.project.tracks.clear();
                panic!("a bug halfway")
            },
        };
        let mut e = Engine::new();
        run(&mut e, "track.add Piano").unwrap();
        let before = e.project().clone();
        let err = e.run(&HALFWAY, command::parse(&HALFWAY, &[]).unwrap()).unwrap_err();
        assert_eq!((err.code, err.message.as_str()), (Code::Panic, "a bug halfway"));
        assert_eq!(e.project(), &before, "what it had begun is taken back");
        run(&mut e, "track.gain Piano -6; undo; undo").unwrap();
        assert!(e.project().tracks.is_empty(), "the engine goes on, and its undo is whole");
    }

    #[test]
    fn edits_undo_redo_and_failed_commands_change_nothing() {
        let mut e = Engine::new();
        run(&mut e, "track.add Piano --kind instrument; track.add Bass; track.gain Bass -6; track.pan 1 -50").unwrap();
        assert_eq!(e.project().tracks[1].gain_db, -6.0);
        assert_eq!(e.project().tracks[0].pan, -0.5);
        let snapshot = e.project().clone();
        assert_eq!(run(&mut e, "track.gain Bass 99").unwrap_err().code, Code::ValueOutOfRange);
        assert_eq!(run(&mut e, "track.gain Drums 0").unwrap_err().code, Code::TrackNotFound);
        assert_eq!(e.project(), &snapshot, "failed commands must not change the project");
        run(&mut e, "undo; undo").unwrap();
        assert_eq!(e.project().tracks[1].gain_db, 0.0);
        assert_eq!(e.project().tracks[0].pan, 0.0);
        run(&mut e, "redo").unwrap(); // the last undone edit was the gain change
        assert_eq!((e.project().tracks[1].gain_db, e.project().tracks[0].pan), (-6.0, 0.0));
        run(&mut e, "track.mute 2; track.mute 2 off; track.mute 2").unwrap();
        assert!(e.project().tracks[1].mute);
        assert_eq!(run(&mut e, "redo").unwrap().text, "Nothing to redo", "a new edit clears redo");
    }

    #[test]
    fn tracks_resolve_by_name_position_and_id() {
        let mut e = Engine::new();
        run(&mut e, "track.add A; track.add B; track.add a").unwrap();
        assert_eq!(run(&mut e, "track.mute A").unwrap_err().code, Code::TrackAmbiguous);
        run(&mut e, "track.move #1 3; track.rename 1 First").unwrap();
        let names: Vec<_> = e.project().tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["First", "a", "A"]);
        assert_eq!(run(&mut e, "track.remove #99").unwrap_err().code, Code::TrackNotFound);
        assert!(e.history.iter().all(|l| !l.contains("--track A")), "history stores ids: {:?}", e.history);
    }

    #[test]
    fn save_open_and_dirty_guard() {
        let dir = temp("save");
        let mut e = Engine::new();
        assert_eq!(run(&mut e, "project.save").unwrap_err().code, Code::BadArgument);
        run(&mut e, &format!("track.add Keys; project.tempo 96; project.save \"{}\"", dir.display())).unwrap();
        assert!(!e.is_dirty());
        assert_eq!(e.project().name, dir.file_name().unwrap().to_string_lossy());
        run(&mut e, "track.add Extra").unwrap();
        assert_eq!(run(&mut e, "project.new").unwrap_err().code, Code::UnsavedChanges);
        run(&mut e, "project.new Fresh --discard").unwrap();
        run(&mut e, &format!("project.open \"{}\"", dir.display())).unwrap();
        assert_eq!(e.project().tempo_bpm, 96.0);
        assert_eq!(e.project().tracks.len(), 1, "what was discarded stays discarded (2026-12-22)");
        // A crash is another matter: the unsaved change was journaled and comes back.
        run(&mut e, "track.add Extra").unwrap();
        drop(e);
        let mut e = Engine::new();
        run(&mut e, &format!("project.open \"{}\"", dir.display())).unwrap();
        assert_eq!(e.project().tracks.len(), 2, "journal replayed");
        tidy(&e);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-046 (Dzyan, 2026-11-28: "project as one crucible file"): a saved project is one file
    /// named after it, with nothing else beside it but its audio; it opens by the file or by the
    /// folder; a new name moves the file; an old folder is tidied by its first save.
    #[test]
    fn a_project_is_one_file() {
        let dir = temp("onefile");
        let mut e = Engine::new();
        let r = run(&mut e, &format!("track.add Keys; project.save \"{}\"", dir.display())).unwrap();
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let file = dir.join(format!("{name}.crucible"));
        assert_eq!(e.file(), Some(file.as_path()));
        assert!(r.text.contains(".crucible"), "{}", r.text);
        let listing = |d: &Path| { let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|x| x.unwrap().file_name().to_string_lossy().into_owned()).collect(); v.sort(); v };
        assert_eq!(listing(&dir), [format!("{name}.crucible")], "one file, no journal or cache beside it");
        run(&mut e, "track.add Bass").unwrap();
        assert_eq!(listing(&dir), [format!("{name}.crucible")], "an unsaved change is journaled out of sight");
        assert_eq!(store::pending_journal(&side_of(&file)).len(), 1);
        tidy(&e);
        drop(e);

        // By the file itself, as a double-click gives it.
        let mut e = Engine::new();
        let r = run(&mut e, &format!("project.open \"{}\" --no-recover", file.display())).unwrap();
        assert_eq!(r.data["file"], file.display().to_string());
        assert_eq!(e.project().tracks.len(), 1);

        // A new name: the file follows on the next save, and the old one does not stay behind.
        run(&mut e, "project.rename Second; project.save").unwrap();
        assert_eq!(listing(&dir), ["Second.crucible"]);
        // Saving to a named file: the file's name is the project's. The one it came from stays.
        run(&mut e, &format!("project.save \"{}\"", dir.join("Third.crucible").display())).unwrap();
        assert_eq!((e.project().name.as_str(), listing(&dir)), ("Third", vec!["Second.crucible".to_string(), "Third.crucible".into()]));
        tidy(&e);

        // A folder from before format 8, with unsaved changes in its journal.
        let old = temp("onefile-old");
        std::fs::create_dir_all(&old).unwrap();
        let mut p = Project { name: "Old".into(), format: 7, ..Default::default() };
        p.add_track("Drums".into());
        std::fs::write(old.join(store::PROJECT_FILE), serde_json::to_string(&p).unwrap()).unwrap();
        std::fs::write(old.join(store::JOURNAL_FILE), "track.add --name Vox\n").unwrap();
        let mut e = Engine::new();
        let r = run(&mut e, &format!("project.open \"{}\"", old.display())).unwrap();
        assert_eq!((r.data["recovered"].as_u64(), e.project().tracks.len()), (Some(1), 2), "{}", r.text);
        run(&mut e, "project.save").unwrap();
        assert_eq!(listing(&old), ["Old.crucible".to_string(), store::OLD_LAYOUT_DIR.to_string()]);
        assert!(old.join(store::OLD_LAYOUT_DIR).join(store::PROJECT_FILE).is_file(), "the old file is kept, moved aside");
        let again = store::load(&old).unwrap();
        assert!(!again.old_layout && again.project.tracks.len() == 2 && again.project.format == store::FORMAT);
        tidy(&e);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&old);
    }

    /// Dzyan, 2026-11-28, on a network share: the second save said E5009, every save after it
    /// too, though each had written the project. The journal is emptied in place now, and a
    /// journal that cannot be written never fails a save that has landed.
    #[test]
    fn saving_again_keeps_journaling_and_a_bad_journal_never_fails_a_save() {
        let dir = temp("resave");
        let mut e = Engine::new();
        run(&mut e, &format!("track.add A; project.save \"{}\"", dir.display())).unwrap();
        run(&mut e, "track.add B; project.save; track.add C; project.save; track.add D").unwrap();
        let side = e.side().unwrap();
        let pending = store::pending_journal(&side);
        assert!(pending.len() == 1 && pending[0].contains(" D"), "journal after two saves: {pending:?}");
        run(&mut e, "project.save").unwrap();
        assert!(store::pending_journal(&side).is_empty());

        // Another program holds the journal open, and it cannot be written: the save still counts.
        drop(e);
        let mut e = Engine::new();
        run(&mut e, &format!("project.open \"{}\"", dir.display())).unwrap();
        e.journal = None;
        std::fs::remove_file(side.join(store::JOURNAL_FILE)).unwrap();
        std::fs::create_dir(side.join(store::JOURNAL_FILE)).unwrap();
        let r = run(&mut e, "track.add E; project.save").unwrap();
        assert!(!e.is_dirty(), "saved");
        assert!(r.text.contains("W5024"), "{}", r.text);
        assert!(store::load(&dir).unwrap().project.tracks.iter().any(|t| t.name == "E"));
        std::fs::remove_dir(side.join(store::JOURNAL_FILE)).unwrap();

        // Save as: the old folder's unsaved changes went with the copy and do not come back.
        let copy = temp("resave-copy");
        run(&mut e, "project.save").unwrap();
        run(&mut e, &format!("track.add F; project.save \"{}\"", copy.display())).unwrap();
        assert!(store::pending_journal(&side).is_empty(), "the old project's journal emptied");
        assert_ne!(e.side().unwrap(), side, "the copy has working files of its own");
        tidy(&e);
        let _ = std::fs::remove_dir_all(&side);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&copy);
    }

    #[test]
    fn crash_recovery_replays_the_journal() {
        let dir = temp("crash");
        let mut e = Engine::new();
        run(&mut e, &format!("track.add Drums; project.save \"{}\"", dir.display())).unwrap();
        run(&mut e, "track.add Vox; track.gain Vox -3; undo; track.solo Drums").unwrap();
        let expected = e.project().clone();
        drop(e); // "crash": no save

        let mut e2 = Engine::new();
        let r = run(&mut e2, &format!("project.open \"{}\"", dir.display())).unwrap();
        assert_eq!(r.data["recovered"], 4, "{}", r.text);
        assert_eq!(e2.project(), &expected);
        assert!(e2.is_dirty());
        run(&mut e2, "project.save").unwrap();
        let side = e2.side().unwrap();
        assert!(store::pending_journal(&side).is_empty());
        drop(e2);

        // A damaged journal line: replay stops there, keeps the journal, and reports it.
        std::fs::write(side.join(store::JOURNAL_FILE), "track.add Ok\ntrack.gain --track #999 --db 1\ntrack.add Lost\n").unwrap();
        let mut e3 = Engine::new();
        let r = run(&mut e3, &format!("project.open \"{}\"", dir.display())).unwrap();
        assert_eq!(r.data["recovered"], 1);
        assert!(side.join("journal-set-aside-1.log").exists());
        assert_eq!(store::pending_journal(&side).len(), 1, "replayed part re-journaled");
        tidy(&e3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A project on a share, with a second computer (2026-12-23). What the other one saved is never
    /// written over without a yes, and never changed by what a crash left behind here.
    #[test]
    fn what_another_computer_saved_is_kept() {
        let dir = temp("two-computers");
        let mut e = Engine::new();
        run(&mut e, &format!("track.add Drums; clip.add Drums 0 4; project.save \"{}\"", dir.display())).unwrap();
        let file = e.file().unwrap().to_path_buf();
        // The other computer: it reads and writes the same file and knows nothing of our lock.
        let theirs = |track: &str| {
            let mut l = store::load(&file).unwrap();
            l.project.add_track(track.into());
            store::write(&l.project, &file, &l.states).unwrap();
        };
        let names = |p: &Project| p.tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        theirs("Bass");
        run(&mut e, "track.add Vox").unwrap();
        assert_eq!(run(&mut e, "project.save").unwrap_err().code, Code::ProjectChanged);
        assert_eq!((names(&store::load(&file).unwrap().project), e.is_dirty()), (vec!["Drums".to_string(), "Bass".into()], true), "nothing was written");
        // A new name makes a file of its own, and theirs is not removed with the old name.
        run(&mut e, "project.rename Mine; project.save").unwrap();
        assert_eq!(names(&store::load(&file).unwrap().project), ["Drums", "Bass"]);
        assert_eq!(names(&store::load(&dir.join("Mine.crucible")).unwrap().project), ["Drums", "Vox"]);
        run(&mut e, "track.add Keys; project.save").unwrap(); // its own file, as it left it: no question
        tidy(&e);

        // A crash here, then a save there: what was lost here is told of and kept, but not put in.
        let mut e = Engine::new();
        run(&mut e, &format!("project.open \"{}\"", file.display())).unwrap();
        run(&mut e, "track.add Lost; undo; redo; edit.copy #1; edit.paste 1 8").unwrap();
        let side = e.side().unwrap();
        drop(e);
        theirs("Strings");
        let mut e = Engine::new();
        let r = run(&mut e, &format!("project.open \"{}\"", file.display())).unwrap();
        assert_eq!(names(e.project()), ["Drums", "Bass", "Strings"]);
        assert!(r.text.contains("W5010") && r.data["pending"] == 0 && !e.is_dirty(), "{}", r.text);
        assert!(side.join("journal-set-aside-1.log").is_file() && store::pending_journal(&side).is_empty());
        // From here on a crash is a crash again.
        run(&mut e, "track.add New").unwrap();
        drop(e);
        let mut e = Engine::new();
        let r = run(&mut e, &format!("project.open \"{}\"", file.display())).unwrap();
        assert_eq!((r.data["recovered"].as_u64(), names(e.project()).len()), (Some(1), 4), "{}", r.text);
        // Told to, it saves over the other version.
        theirs("Late");
        run(&mut e, "project.save --replace").unwrap();
        assert_eq!(names(&store::load(&file).unwrap().project), ["Drums", "Bass", "Strings", "New"]);
        // To and fro between two computers: this one was closed with nothing unsaved, and its journal,
        // begun for the version it saved, must not disown what is done on theirs.
        drop(e);
        theirs("There");
        let mut e = Engine::new();
        run(&mut e, &format!("project.open \"{}\"; track.add Here", file.display())).unwrap();
        drop(e);
        let mut e = Engine::new();
        let r = run(&mut e, &format!("project.open \"{}\"", file.display())).unwrap();
        assert_eq!((r.data["recovered"].as_u64(), names(e.project()).len()), (Some(1), 6), "{}", r.text);
        tidy(&e);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder from before format 8 with changes a crash left in it: told not to bring them back,
    /// or dropped once, they stay away (2026-12-23: they came back at every opening).
    #[test]
    fn an_old_folder_gives_its_journal_once() {
        let old = temp("old-journal");
        std::fs::create_dir_all(&old).unwrap();
        let mut p = Project { name: "Old".into(), format: 7, ..Default::default() };
        p.add_track("Drums".into());
        std::fs::write(old.join(store::PROJECT_FILE), serde_json::to_string(&p).unwrap()).unwrap();
        let leave = || std::fs::write(old.join(store::JOURNAL_FILE), "track.add --name Vox\n").unwrap();
        let tracks = |line: &str| {
            let mut e = Engine::new();
            run(&mut e, &format!("project.open \"{}\"{line}", old.display())).unwrap();
            let n = e.project().tracks.len();
            run(&mut e, "project.new --discard").unwrap();
            n
        };
        leave();
        assert_eq!(tracks(" --no-recover"), 1);
        assert_eq!(tracks(""), 1);
        leave();
        assert_eq!((tracks(""), tracks("")), (2, 1), "dropped with the project, they do not come back");
        assert!(old.join("journal-set-aside-1.log").is_file(), "kept all the same");
        let _ = std::fs::remove_dir_all(side_of(&old.join(store::PROJECT_FILE)));
        let _ = std::fs::remove_dir_all(&old);
    }

    #[test]
    fn every_command_has_help_and_unique_name() {
        let mut names = std::collections::HashSet::new();
        for s in ALL_SPECS.iter() {
            assert!(names.insert(s.name), "{} twice", s.name);
            assert!(!s.help.is_empty() && s.args.iter().all(|a| !a.help.is_empty()), "{}", s.name);
        }
    }

    fn clip(e: &Engine, id: u32) -> &crucible_project::Clip {
        &e.project().clips[e.project().clip_index(id).expect("clip exists")]
    }

    #[test]
    fn clip_edits_are_single_undo_steps_and_refuse_bad_results() {
        let mut e = Engine::new();
        run(&mut e, "project.demo").unwrap();
        assert_eq!(e.project().clips.len(), 9);
        assert_eq!(run(&mut e, "project.demo").unwrap_err().code, Code::ClipEditRefused, "needs an empty project");

        // Two clips move together; one undo puts both back.
        let before = e.project().clone();
        run(&mut e, "clip.move #1,#2 --by 4").unwrap();
        assert_eq!((clip(&e, 1).start, clip(&e, 2).start), (4 * PPQ, 36 * PPQ));
        run(&mut e, "undo").unwrap();
        assert_eq!(e.project(), &before);

        // Audio may land on any track (D-060); a clip moved before bar 1 is refused, nothing changes.
        run(&mut e, "clip.move #1 --tracks 1").unwrap();
        run(&mut e, "undo").unwrap();
        assert_eq!(run(&mut e, "clip.move #1 --by -1").unwrap_err().code, Code::ClipEditRefused, "before bar 1");
        assert_eq!(e.project(), &before);

        // Trim: Vox take 3 (#8) starts at 16 and shows its source from beat 2, so 2 beats can be revealed.
        run(&mut e, "clip.trim #8 --start 15").unwrap();
        assert_eq!((clip(&e, 8).start, clip(&e, 8).offset, clip(&e, 8).length), (15 * PPQ, PPQ, 17 * PPQ));
        assert_eq!(run(&mut e, "clip.trim #8 --start 13").unwrap_err().code, Code::ClipEditRefused, "past the source start");
        assert_eq!(run(&mut e, "clip.trim #8 --end 15").unwrap_err().code, Code::ClipEditRefused, "no length left");

        // Split a MIDI clip: notes are shared out, none lost or duplicated.
        let notes = |e: &Engine, id: u32| match &clip(e, id).content {
            Content::Midi { notes } => notes.len(),
            Content::Audio { .. } => 0,
        };
        let total = notes(&e, 5);
        let r = run(&mut e, "clip.split #5 16").unwrap();
        let right = r.data["created"][0].as_u64().unwrap() as u32;
        assert_eq!(notes(&e, 5) + notes(&e, right), total);
        assert_eq!((clip(&e, 5).end(), clip(&e, right).start), (16 * PPQ, 16 * PPQ));

        // Copy with no position goes right after the original.
        let r = run(&mut e, "clip.copy #9").unwrap();
        let dup = r.data["created"][0].as_u64().unwrap() as u32;
        assert_eq!(clip(&e, dup).start, clip(&e, 9).end());

        // Removing a track removes its clips.
        run(&mut e, "track.remove Vox").unwrap();
        assert!(e.project().clip_index(9).is_none() && e.project().clip_index(dup).is_none());
        assert_eq!(run(&mut e, "clip.gain #9 -3").unwrap_err().code, Code::ClipNotFound);
    }

    #[test]
    fn notes_and_quantize() {
        let mut e = Engine::new();
        run(&mut e, "track.add Keys --kind instrument; clip.add Keys 8 4").unwrap();
        run(&mut e, "note.add #1 60 0.1 1; note.add #1 64 1.9 0.5 --velocity 90").unwrap();
        assert_eq!(run(&mut e, "note.add #1 200 0 1").unwrap_err().code, Code::ValueOutOfRange);
        run(&mut e, "note.edit #1 60 0.1 --to-pitch 62 --length 2").unwrap();
        assert_eq!(run(&mut e, "note.remove #1 60 0.1").unwrap_err().code, Code::NoteNotFound);
        run(&mut e, "clip.quantize #1 --grid 1").unwrap();
        let Content::Midi { notes } = &clip(&e, 1).content else { panic!() };
        assert_eq!(notes.iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>(), vec![(62, 0), (64, 2 * PPQ)]);
        run(&mut e, "note.remove #1 64 2").unwrap();
        assert_eq!(run(&mut e, "clip.add Keys 0 0").unwrap_err().code, Code::ClipEditRefused, "zero length");
    }

    #[test]
    fn clipboard_paste_survives_a_crash() {
        let dir = temp("clipboard");
        let mut e = Engine::new();
        assert_eq!(run(&mut e, "edit.paste 1 0").unwrap_err().code, Code::TrackNotFound);
        run(&mut e, "project.demo").unwrap();
        assert_eq!(run(&mut e, "edit.paste 1 0").unwrap_err().code, Code::ClipboardEmpty);
        run(&mut e, &format!("project.save \"{}\"", dir.display())).unwrap();
        // Copy two clips on different tracks; paste keeps their spacing in time and across tracks.
        run(&mut e, "edit.copy #3,#5; edit.paste Bass 64").unwrap();
        let pasted: Vec<_> = e.project().clips.iter().filter(|c| c.start >= 64 * PPQ).map(|c| (c.track, c.start)).collect();
        assert_eq!(pasted, vec![(2, 72 * PPQ), (3, 64 * PPQ)]);
        let expected = e.project().clone();
        drop(e); // "crash": nothing saved since the copy and paste

        let mut again = Engine::new();
        run(&mut again, &format!("project.open \"{}\"", dir.display())).unwrap();
        assert_eq!(again.project(), &expected, "journal replays the copy, then the paste");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review D10: a fader drag sends its value many times a second. All of it is one undo step,
    /// one line of history and one line in the crash journal, written by the command that ends
    /// the drag, or by whatever command comes next if the window never sent it.
    #[test]
    fn a_fader_drag_is_one_undo_step_and_one_journal_line() {
        let dir = temp("drag");
        let mut e = Engine::new();
        run(&mut e, &format!("track.add A; track.add B; project.save \"{}\"", dir.display())).unwrap();
        let (undo, history) = (e.undo.len(), e.history.len());
        run(&mut e, "track.gain A -1 --drag; track.gain A -2 --drag; track.gain A -3.5 --drag").unwrap();
        assert_eq!((e.undo.len(), e.history.len()), (undo + 1, history), "one step so far, nothing in the history yet");
        assert_eq!(e.project().tracks[0].gain_db, -3.5, "the project follows the drag");
        run(&mut e, "track.gain A -3.5").unwrap(); // the release: the same value, without --drag
        assert_eq!((e.undo.len(), e.history.len()), (undo + 1, history + 1));
        assert_eq!(e.history.last().unwrap(), "track.gain --track #1 --db -3.5");
        // A second drag of the same fader is its own step.
        run(&mut e, "track.gain A -9 --drag; track.gain A -10").unwrap();
        assert_eq!(e.undo.len(), undo + 2);
        run(&mut e, "undo").unwrap();
        assert_eq!(e.project().tracks[0].gain_db, -3.5, "undo: back to where the second drag began");
        run(&mut e, "undo").unwrap();
        assert_eq!(e.project().tracks[0].gain_db, 0.0, "undo: back to where the first drag began");
        run(&mut e, "redo; redo").unwrap();
        // Dragged away and back: nothing to undo.
        let undo = e.undo.len();
        run(&mut e, "track.pan B 40 --drag; track.pan B 0 --drag; track.pan B 0").unwrap();
        assert_eq!(e.undo.len(), undo);
        // The window never sent the release: the next command ends the drag and keeps its value.
        run(&mut e, "master.gain -4 --drag; master.gain -5 --drag; track.mute B").unwrap();
        assert_eq!(e.undo.len(), undo + 2, "the drag and the mute");
        assert!(e.history.iter().any(|l| l == "master.gain --db -5"), "{:?}", e.history);
        // Two faders in turn, each its own step.
        run(&mut e, "track.gain A -20 --drag; track.gain B -30 --drag; track.gain B -31").unwrap();
        assert_eq!(e.undo.len(), undo + 4);
        let expected = e.project().clone();
        drop(e); // "crash": nothing saved since the drags

        let mut again = Engine::new();
        run(&mut again, &format!("project.open \"{}\"", dir.display())).unwrap();
        assert_eq!(again.project(), &expected, "the journal holds every drag's last value");
        assert_eq!((again.project().tracks[0].gain_db, again.project().tracks[1].gain_db, again.project().master_gain_db), (-20.0, -31.0, -5.0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-050: a recorded take's notes are in ticks. A crash journal from before format 10 wrote
    /// them in 960ths with no --ppq; they still replay where they were played.
    #[test]
    fn a_take_from_an_old_crash_journal_lands_where_it_was_played() {
        let mut e = Engine::new();
        run(&mut e, "track.add Keys --kind instrument").unwrap();
        run(&mut e, "clip.take --track Keys --start 0 --length 2 --notes 60:480:960:100").unwrap();
        run(&mut e, &format!("clip.take --track Keys --start 4 --length 2 --notes 60:{}:{PPQ}:100 --ppq {PPQ}", PPQ / 2)).unwrap();
        for c in &e.project().clips {
            let Content::Midi { notes } = &c.content else { panic!("a MIDI clip") };
            assert_eq!((notes[0].start, notes[0].length), (PPQ / 2, PPQ), "half a beat in, one beat long");
        }
        assert_eq!(run(&mut e, "clip.take Keys 8 1 60:0:1:100 --ppq 0").unwrap_err().code, Code::ValueOutOfRange);
    }

    #[test]
    fn sync_sends_only_changed_clips_and_rebuilds_the_same_project() {
        let mut e = Engine::new();
        run(&mut e, "project.demo").unwrap();
        let first = e.sync(None);
        assert_eq!(first["full"], true);
        let total = e.project().clips.len();
        assert_eq!(first["project"]["clips"].as_array().unwrap().len(), total);
        let rev = first["revision"].as_u64().unwrap();

        // One clip edited, one removed: the change list holds just the edited one.
        let a = e.project().clips[0].id;
        let b = e.project().clips[1].id;
        run(&mut e, &format!("clip.move #{a} --by 1; clip.remove #{b}")).unwrap();
        let delta = e.sync(Some(rev));
        assert_eq!(delta["full"], false);
        let changed: Vec<u64> = delta["project"]["clips"].as_array().unwrap().iter().map(|c| c["id"].as_u64().unwrap()).collect();
        assert_eq!(changed, vec![a as u64]);
        let order: Vec<u64> = delta["order"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
        assert_eq!(order.len(), total - 1);
        assert!(!order.contains(&(b as u64)));

        // Undo brings the old clips back; they are the old allocations, so they count as changed
        // relative to what was last sent, and the front end gets them.
        let rev = delta["revision"].as_u64().unwrap();
        run(&mut e, "undo; undo").unwrap();
        let back = e.sync(Some(rev));
        let changed = back["project"]["clips"].as_array().unwrap().len();
        assert_eq!(changed, 2, "the moved clip back in place and the removed one restored");

        // A stale revision gets everything.
        assert_eq!(e.sync(Some(rev))["full"], true);
        assert_eq!(e.sync(Some(9999))["full"], true);
    }
}
