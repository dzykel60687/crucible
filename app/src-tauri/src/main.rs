//! Crucible's window. A thin Tauri 2 shell: the web UI sends command text, this runs it through
//! the same engine the `crucible` CLI uses and returns the replies plus the new project state.
//! No behaviour lives here or in the UI (D-022): every change is a command.
//!
//! The session log (D-037) gets every command with its outcome and timing, what the person did
//! and saw in the window (the UI sends `log.ui` commands), window events, and a warning when a
//! command runs for a long time, so a log sent from another machine tells the whole session.
//!
//! Portability: no OS-specific code. Tauri uses WebView2 on Windows, WebKit on macOS and Linux.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod door;
mod page;
mod show;
mod testing;

use crucible_diagnostics::{self as diag, Code, DawError};
use crucible_engine::{Engine, ProbeCommand, Progress, Reply, command, formats, trail};
use serde_json::{Value, json};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The engine, and what its long command is doing: that part is read and stopped without the lock.
struct Shared(Arc<Mutex<Engine>>, Arc<Progress>);

/// Whether the window is in front, for the once-a-second line.
static IN_FRONT: AtomicBool = AtomicBool::new(false);

impl Shared {
    /// A panic inside a command poisons the lock; the engine restores its own snapshot on
    /// errors, so carrying on with the inner value is safe.
    fn engine(&self) -> MutexGuard<'_, Engine> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The engine, if it comes free in that time: a plugin or a driver that hangs never gives it back.
    fn engine_within(&self, patience: Duration) -> Option<MutexGuard<'_, Engine>> {
        let since = Instant::now();
        loop {
            match self.0.try_lock() {
                Ok(e) => return Some(e),
                Err(std::sync::TryLockError::Poisoned(p)) => return Some(p.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) if since.elapsed() < patience => std::thread::sleep(Duration::from_millis(5)),
                Err(std::sync::TryLockError::WouldBlock) => return None,
            }
        }
    }
}

/// The commands running now, for the watchdog. Most often one; a look at the plugins or a report goes
/// on beside the one that holds the engine.
static RUNNING: Mutex<Vec<Running>> = Mutex::new(Vec::new());

struct Running {
    text: String,
    began: Instant,
    /// Whether it holds the engine, and everything else waits for it.
    engine: bool,
    /// How many times the log has said that it takes long.
    told: usize,
}

/// What the engine is busy with, in words.
fn busy_with() -> String {
    let running = RUNNING.lock().unwrap_or_else(|p| p.into_inner());
    running.iter().rfind(|r| r.engine).map_or("busy with a command".to_string(), |r| format!("busy for {:.1} s with: {}", r.began.elapsed().as_secs_f64(), r.text))
}

/// True at most four times a second: for events that arrive in a stream.
fn not_too_often() -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if last.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
        return false;
    }
    *last = Some(Instant::now());
    true
}

/// Marks a command as running until dropped, also when the command panics. One that is waiting for the
/// engine is not running yet: until 2026-12-23 a report asked for while a plugin hung was named in its
/// place.
struct Busy(Instant);

impl Busy {
    fn with(text: &str, engine: bool) -> Busy {
        let began = Instant::now();
        RUNNING.lock().unwrap_or_else(|p| p.into_inner()).push(Running { text: text.to_string(), began, engine, told: 0 });
        Busy(began)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        RUNNING.lock().unwrap_or_else(|p| p.into_inner()).retain(|r| r.began != self.0);
    }
}

/// One thread, once a second, for two jobs:
/// - It says so in the log when a command has been running for 5, 30, 120 and 600 seconds. If
///   the window ever hangs, the log's last such line names the command that never came back.
/// - While the log records everything (test builds), it writes an `ALIVE` line every second:
///   what the engine is doing, how playback did in that second, memory and processor use. The
///   log then fills steadily while the program runs, and the last line before a gap is the last
///   moment the program was well.
fn start_watchdog(engine: Arc<Mutex<Engine>>) {
    const AFTER: [u64; 4] = [5, 30, 120, 600];
    let spawned = std::thread::Builder::new().name("crucible watchdog".into()).spawn(move || {
        let mut process = diag::ProcessWatch::start();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if diag::everything() {
                // Never waits for the engine: a command that holds it is itself the news.
                let doing = match engine.try_lock() {
                    Ok(e) => e.alive(),
                    Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().alive(),
                    Err(std::sync::TryLockError::WouldBlock) => busy_with(),
                };
                let (memory, cpu) = process.as_mut().map_or((0.0, 0.0), |p| p.sample());
                let front = if IN_FRONT.load(Ordering::Relaxed) { "in front" } else { "in the background" };
                diag::event("ALIVE", format!("{doing} | window {front} | memory {memory:.0} MB, processor {cpu:.0}%"));
            }
            let mut slow = Vec::new();
            for r in RUNNING.lock().unwrap_or_else(|p| p.into_inner()).iter_mut() {
                if let Some(&limit) = AFTER.get(r.told)
                    && r.began.elapsed() >= Duration::from_secs(limit)
                {
                    r.told += 1;
                    slow.push(format!("still running after {limit} s: {}{}", r.text, if r.engine { "" } else { " (beside the engine)" }));
                }
            }
            slow.iter().for_each(|s| diag::warn(Code::SlowCommand, s));
        }
    });
    if let Err(e) = spawned {
        diag::info(format!("no watchdog for slow commands: {e}"));
    }
}

/// Four times a second the engine looks after its audio device and the keyboards, whatever the window
/// asks for: minimised, it asks for nothing. And it is told whether the person is in Crucible, or in one
/// of its plugins' windows, now.
fn look_after(engine: Arc<Mutex<Engine>>) {
    let spawned = std::thread::Builder::new().name("crucible device keeper".into()).spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let front = crucible_engine::program_in_front();
            // Never waits for a command: its turn comes again. A panic in one is no reason to stop.
            let mut e = match engine.try_lock() {
                Ok(e) => e,
                Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => continue,
            };
            let busy = Busy::with("looking after the audio device and the keyboards", true);
            let done = std::panic::catch_unwind(AssertUnwindSafe(|| {
                e.in_front(front);
                e.tend();
            }));
            drop((busy, e));
            // Nor is one in here, which is in the log now. (Until 2026-12-28 this thread ended with it.) If it
            // is there every time, the log is not filled with it.
            if done.is_err() {
                std::thread::sleep(Duration::from_secs(10));
            }
        }
    });
    if let Err(e) = spawned {
        diag::info(format!("the audio device is looked after only while the window is open: {e}"));
    }
}

/// Run one line of command text (statements split by `;`), each statement through `run`. Stops
/// at the first error, like `crucible -c`. A bug on the way is an answer too: until 2026-12-28 the
/// page got none, and everything it was asked for after that waited behind it.
fn run_line(line: &str, run: impl Fn(&[command::Token], &str) -> Result<Reply, DawError>) -> Vec<Value> {
    let statements = match command::split_statements(line) {
        Ok(s) => s,
        Err(e) => {
            diag::error(e.code, format!("{} | the line was: {line}", e.message));
            return vec![error_json(line, &e)];
        }
    };
    let mut replies = Vec::new();
    for tokens in statements {
        let text = command::join(&tokens);
        if let Some(reply) = testing::answer(&tokens[0].text, &text) {
            replies.push(reply);
            continue;
        }
        let stamp = trail::begin(&tokens);
        let result = match testing::refused(&text) {
            Some(e) => Err(e),
            None => std::panic::catch_unwind(AssertUnwindSafe(|| run(&tokens, &text))).unwrap_or_else(|p| Err(DawError::caught(p))),
        };
        trail::end(stamp, &result);
        match result {
            Ok(r) => replies.push(json!({ "ok": true, "command": text, "text": r.text, "data": r.data })),
            Err(e) => {
                diag::error(e.code, e.message.clone());
                replies.push(error_json(&text, &e));
                break;
            }
        }
    }
    replies
}

/// The program ends, unless this is dropped in time.
struct LastResort(Arc<AtomicBool>);

impl LastResort {
    fn start() -> LastResort {
        LastResort(crucible_plugin_host::instance::last_resort(busy_with))
    }
}

impl Drop for LastResort {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Run a line of commands for the window. Always returns the state afterwards so the UI can
/// redraw from the truth: only the clips that changed since revision `since`, or everything if
/// the UI holds an older one.
///
/// `async` puts it on Tauri's thread pool. A plain command runs on the main thread, which also
/// runs the window, so a slow command would freeze scrolling and painting until it finished.
#[tauri::command(async)]
fn exec(line: String, since: Option<u64>, shared: tauri::State<'_, Shared>, window: tauri::WebviewWindow) -> Value {
    testing::late(&line);
    let replies = run_line(&line, |tokens, text| match tokens[0].text.as_str() {
        "help" => Ok(Reply::text(help(tokens.get(1).map(|t| t.text.as_str())))),
        // The project file the program was started with (a double-click on a .crucible file,
        // D-046), given out once; and what else the page has to say when it comes up. `same`: it is the
        // file the page names, the song that is open, whatever path leads to it.
        "ui.startup_file" => {
            let file = STARTUP_FILE.lock().ok().and_then(|mut f| f.take());
            let real = |p: &std::path::Path| std::fs::canonicalize(p).ok();
            let same = tokens.get(1).zip(file.as_ref()).is_some_and(|(open, f)| real(open.text.as_ref()).is_some_and(|open| real(f) == Some(open)));
            let file = file.map(|f| f.to_string_lossy().into_owned());
            Ok(Reply::new(
                file.as_ref().map_or("Started with no file".to_string(), |f| format!("Started with {f}")),
                json!({ "file": file, "same": same, "administrator": AS_ADMINISTRATOR.swap(false, Ordering::Relaxed), "reloaded": page::was_reloaded() }),
            ))
        }
        // The window's quick questions too, though it asks many times a second: they look at the audio
        // device, and can wait for its driver. Until 2026-12-28 the log did not name them then.
        _ => beside(tokens, text, &shared, &window).unwrap_or_else(|| {
            // The last thing the page asks for before the window closes. A plugin that hangs in it has the
            // main thread, and the window could never be closed.
            let _end = (text == "instrument.hide --all").then(LastResort::start);
            let mut engine = shared.engine();
            let _busy = Busy::with(text, true);
            testing::trouble(text, &window);
            engine.execute(tokens)
        }),
    });
    let answer = json!({ "replies": replies, "state": shared.engine().sync(since) });
    testing::late(&line);
    answer
}

/// What waits for a person or for other programs and not for the engine, which is not held
/// meanwhile. None: `tokens` are the engine's business.
fn beside(tokens: &[command::Token], text: &str, shared: &Shared, window: &tauri::WebviewWindow) -> Option<Result<Reply, DawError>> {
    Some(match tokens[0].text.as_str() {
        // Waits for the person: nothing for the watchdog to say.
        t if t.starts_with(PICKERS) => pick(tokens, window),
        // Asking every plugin what it is can take minutes.
        "plugin.scan" | "plugin.folder" => {
            let _busy = Busy::with(text, false);
            scan(tokens)
        }
        // The file is read first, without the engine (`Ahead`): one that is only online comes down
        // meanwhile. Then it is a command like any other, with nothing left to read.
        "audio.peaks" | "audio.import" | "midi.import" => {
            let ahead = shared.engine().ahead(tokens);
            if let Some(a) = &ahead {
                let _busy = Busy::with(text, false);
                if let Err(e) = a.read() {
                    return Some(Err(e));
                }
            }
            let mut engine = shared.engine();
            let _busy = Busy::with(text, true);
            ahead.map_or(Ok(()), |a| engine.wants(&a)).and_then(|()| engine.execute(tokens))
        }
        // Asking every device what it takes: up to three seconds, measured 2026-12-23.
        "audio.devices" if tokens.iter().any(|t| t.is("--probe")) => {
            let asking = Busy::with(text, false);
            let modes = crucible_engine::exclusive_modes();
            drop(asking);
            let mut engine = shared.engine();
            let _busy = Busy::with(text, true);
            engine.exclusive_modes_are(modes);
            engine.execute(tokens)
        }
        "ui.show" => show::show(tokens),
        "ui.there" => show::there(tokens),
        "report" => {
            let out = tokens.iter().position(|t| t.is("--out")).and_then(|i| tokens.get(i + 1)).map(|t| PathBuf::from(&t.text));
            report(shared, out)
        }
        // The person's mark says when, so it does not wait for an export to end (2026-12-23).
        "mark" => {
            let since = Instant::now();
            loop {
                match shared.0.try_lock() {
                    Ok(mut e) => break e.execute(tokens),
                    Err(std::sync::TryLockError::Poisoned(p)) => break p.into_inner().execute(tokens),
                    // Most often it is one of the window's own quick questions.
                    Err(std::sync::TryLockError::WouldBlock) if since.elapsed() < Duration::from_millis(100) => std::thread::sleep(Duration::from_millis(2)),
                    Err(std::sync::TryLockError::WouldBlock) => break trail::mark_meanwhile(tokens, &busy_with()),
                }
            }
        }
        _ => return None,
    })
}

/// The commands of `beside` again, for the window's own use: it sends its commands one at a time,
/// and an open picker must not stand in that line. Until 2026-12-22 it did, and the playhead, the
/// meters and Stop stood still behind it. No state goes back with the answer: that would change
/// what the engine believes the window holds.
#[tauri::command(async)]
fn ask(line: String, shared: tauri::State<'_, Shared>, window: tauri::WebviewWindow) -> Value {
    testing::late(&line);
    json!({ "replies": run_line(&line, |tokens, text| beside(tokens, text, &shared, &window)
        .unwrap_or_else(|| Err(DawError::new(Code::UnknownCommand, format!("'{}' needs the engine and goes through exec", tokens[0].text))))) })
}

/// How far the export that runs now is, in frames, or a save that copies its audio files, in files,
/// asked without waiting for the engine, which it holds. With `stop` it ends early and leaves no file
/// behind. The window repeats `stop` until it has answered: one that is only starting has not begun to
/// listen yet.
#[tauri::command]
fn progress(stop: bool, shared: tauri::State<'_, Shared>) -> Value {
    if stop && !shared.1.cancel.swap(true, Ordering::Relaxed) {
        diag::event("UI", "did: asked the export or the copying to stop");
    }
    json!({ "done": shared.1.done.load(Ordering::Relaxed), "total": shared.1.total.load(Ordering::Relaxed) })
}

/// The page has heard that the window is to close, and sees to it (`page::close_asked`).
#[tauri::command]
fn heard() {
    page::heard();
}

/// The project file named on the command line, or handed over by a second start (`door.rs`), until the
/// window has asked for it.
static STARTUP_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Started with "Run as administrator", and the person has not been told what that costs.
static AS_ADMINISTRATOR: AtomicBool = AtomicBool::new(false);

/// What every picker command starts with.
const PICKERS: &str = "ui.pick_";

/// The pickers, all `[--title text] [--start folder]`: the system's own (Explorer's on Windows),
/// in front of the window, wherever a file or a folder is asked for (D-042).
/// `ui.pick_folder` answers the folder chosen (or none), `ui.pick_files` the audio and MIDI files (or
/// none); with `--project` it shows project files instead and takes one (D-046).
/// `ui.pick_save [--name file]` asks where to write a file and under which name (2026-12-22, for
/// Export); the system itself asks before an existing file is chosen.
/// The window has no file access of its own (D-022), so the picker is a command like any other
/// and lands in the log. It runs on a thread of its own, which the dialog needs for its COM
/// apartment on Windows, and it is not given the engine.
fn pick(tokens: &[command::Token], window: &tauri::WebviewWindow) -> Result<Reply, DawError> {
    let value = |name: &str| tokens.iter().position(|t| t.is(name)).and_then(|i| tokens.get(i + 1)).map(|t| t.text.clone());
    let has = |name: &str| tokens.iter().any(|t| t.is(name));
    // The answer's name in the reply, the test's variable, and the title when none is given.
    let (kind, test, plain) = match tokens[0].text.as_str() {
        "ui.pick_files" if has("--project") => ("project", "CRUCIBLE_TEST_PICK_PROJECT", "Open a project"),
        "ui.pick_files" => ("files", "CRUCIBLE_TEST_PICK_FILES", "Choose audio or MIDI files"),
        "ui.pick_save" => ("file", "CRUCIBLE_TEST_PICK_SAVE", "Save as"),
        "ui.pick_folder" => ("folder", "CRUCIBLE_TEST_PICK_FOLDER", "Choose a folder"),
        other => return Err(DawError::new(Code::UnknownCommand, format!("'{other}'"))),
    };
    let reply = |picked: Vec<PathBuf>, how: &str| {
        let text = match picked.as_slice() {
            [] => format!("Nothing chosen{how}"),
            [one] => format!("Chose {}{how}", one.display()),
            many => format!("Chose {} files{how}", many.len()),
        };
        // Lossy: a name on the disk need not be text, and JSON refuses such a one with a panic.
        let picked: Vec<_> = picked.iter().map(|p| p.to_string_lossy()).collect();
        Reply::new(text, match kind {
            "project" | "files" => json!({ "files": picked }),
            one => json!({ one: picked.first() }),
        })
    };
    // The GUI test (tools/gui-test.ts) cannot work the system's picker. It puts its answer in
    // the environment before it starts the window and gets it back here. With `--ask` the real
    // picker is shown all the same; the test checks that it appears, and closes it.
    if let Some(c) = std::env::var_os(test).filter(|_| !has("--ask")) {
        return Ok(reply(std::env::split_paths(&c).collect(), " (the test's answer; no picker was shown)"));
    }
    // One at a time: a second quick click on Browse must not stack a second picker on the first.
    static OPEN: AtomicBool = AtomicBool::new(false);
    if OPEN.swap(true, Ordering::AcqRel) {
        return Ok(reply(Vec::new(), ": a picker is already open"));
    }
    let (title, start, name, window) = (value("--title"), value("--start"), value("--name"), window.clone());
    let picked = std::thread::Builder::new()
        .name("crucible picker".into())
        .spawn(move || {
            let mut d = rfd::FileDialog::new().set_title(title.as_deref().unwrap_or(plain)).set_parent(&window);
            if let Some(s) = start.map(PathBuf::from).filter(|s| s.is_dir()) {
                d = d.set_directory(s);
            }
            match kind {
                "project" => d.add_filter("Crucible project (*.crucible)", &["crucible"]).add_filter("Projects from before 0.0.6 (project.json)", &["json"]).pick_file().into_iter().collect(),
                "files" => d.add_filter("Audio and MIDI", &[formats::AUDIO, formats::MIDI].concat()).add_filter("All files", &["*"]).pick_files().unwrap_or_default(),
                "file" => {
                    // The kind of the name offered comes first: a name typed without an ending gets it.
                    let mut kinds = [("WAV audio (*.wav)", "wav"), ("MP3 audio (*.mp3)", "mp3")];
                    if name.as_deref().is_some_and(|n| n.to_ascii_lowercase().ends_with(".mp3")) {
                        kinds.reverse();
                    }
                    for (label, ext) in kinds {
                        d = d.add_filter(label, &[ext]);
                    }
                    if let Some(n) = name {
                        d = d.set_file_name(n);
                    }
                    d.save_file().into_iter().collect::<Vec<PathBuf>>()
                }
                _ => d.pick_folder().into_iter().collect(),
            }
        })
        .map_err(|e| DawError::new(Code::Uncategorised, format!("the picker could not start: {e}")))
        .and_then(|t| t.join().map_err(|_| DawError::new(Code::Uncategorised, "the picker stopped unexpectedly")));
    OPEN.store(false, Ordering::Release);
    stay_home();
    Ok(reply(picked?, ""))
}

/// Work in the program's own folder. Windows lets nobody rename or delete a folder that some program works
/// in, nor eject its drive: a double-click on a project starts the program in the project's folder, and
/// Windows' file window moves it to the folder last looked at.
fn stay_home() {
    if let Some(home) = std::env::current_exe().ok().as_deref().and_then(std::path::Path::parent)
        && let Err(e) = std::env::set_current_dir(home)
    {
        diag::info(format!("{}: {e}; a folder may be held while Crucible runs", home.display()));
    }
}

/// The argument that makes this program ask one plugin what it is and end, instead of opening
/// a window. A scan starts one such child per plugin, so a plugin that crashes or hangs while
/// being asked takes only that child with it.
const PROBE_ARGUMENT: &str = "--probe-plugin";

fn probe_command() -> Result<ProbeCommand, DawError> {
    let exe = std::env::current_exe().map_err(|e| DawError::new(Code::FileRead, format!("cannot locate this program to ask plugins with: {e}")))?;
    Ok(ProbeCommand { exe, args_before_path: vec![PROBE_ARGUMENT.to_string()] })
}

/// `plugin.scan [--all] [--retry] [--timeout n]` and `plugin.folder <folder>`, without the engine.
fn scan(tokens: &[command::Token]) -> Result<Reply, DawError> {
    let probe = probe_command()?;
    if tokens[0].is("plugin.folder") {
        let folder = tokens.get(1).ok_or_else(|| DawError::new(Code::BadArgument, "plugin.folder needs a folder"))?;
        return crucible_engine::add_plugin_folder(&probe, std::path::Path::new(&folder.text));
    }
    let timeout = tokens.iter().position(|t| t.is("--timeout")).and_then(|i| tokens.get(i + 1)).and_then(|t| t.text.parse().ok());
    let given = |flag: &str| tokens.iter().any(|t| t.is(flag));
    crucible_engine::scan_plugins(&probe, given("--all"), given("--retry"), timeout)
}

/// Plugins must be loaded, asked for their settings and shown on the main thread, and their
/// windows need a look-in from it a few times a second (D-044). Commands run on other threads,
/// so the engine is told how to reach this one; a small thread asks for the look-in.
fn serve_plugins(app: &tauri::AppHandle, engine: &Arc<Mutex<Engine>>) {
    let mut e = engine.lock().unwrap_or_else(|p| p.into_inner());
    let handle = app.clone();
    e.set_main_thread(Arc::new(move |job| {
        // If the event loop has ended the job is dropped, and whoever waits for it is told.
        let _ = handle.run_on_main_thread(job);
    }));
    match probe_command() {
        Ok(p) => e.set_probe(p),
        Err(err) => diag::warn(err.code, err.message),
    }
    // Plugins' own windows float above this program's window. The handle comes through the
    // portable window-handle interface; today only its Windows kind is put to use (the engine's
    // plugin host says what macOS and Linux would need).
    {
        use tauri::Manager;
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Some(main) = app.webview_windows().values().next()
            && let Ok(handle) = main.window_handle()
            && let RawWindowHandle::Win32(w) = handle.as_raw()
        {
            e.set_main_window(w.hwnd.get());
        }
    }
    let (service, handle, page) = (e.plugin_service(), app.clone(), app.clone());
    drop(e);
    let waiting = Arc::new(AtomicBool::new(false));
    let spawned = std::thread::Builder::new().name("crucible plugin windows".into()).spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(33));
            // One look-in at a time: while the main thread is busy (loading a big instrument),
            // they must not queue up behind it.
            if waiting.swap(true, Ordering::AcqRel) {
                continue;
            }
            let (service, done, page) = (service.clone(), waiting.clone(), page.clone());
            let posted = handle.run_on_main_thread(move || {
                // Keys pressed in a plugin's window that the plugin has no use for: the page does with
                // them what it does with its own.
                for key in service.tick() {
                    diag::event("UI", format!("did: pressed {key} in a plugin's window"));
                    let _ = tauri::Emitter::emit(&page, "plugin-key", key);
                }
                done.store(false, Ordering::Release);
            });
            if posted.is_err() {
                return; // the program is closing
            }
        }
    });
    if let Err(e) = spawned {
        diag::warn(Code::EditorEventError, format!("plugin windows will not be looked after: {e}"));
    }
}

/// Crucible was started a second time: this window comes to the front and gets the file, which the
/// page asks for as it does at the start.
fn second_start(app: &tauri::AppHandle, file: Option<PathBuf>) {
    use tauri::{Emitter, Manager};
    if let (Some(file), Ok(mut f)) = (file, STARTUP_FILE.lock()) {
        *f = Some(file);
    }
    if let Some(w) = app.webview_windows().values().next() {
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    let _ = app.emit("second-start", ());
}

fn error_json(command: &str, e: &DawError) -> Value {
    json!({ "ok": false, "command": command, "code": e.code.id(), "message": e.message,
            "title": e.code.title(), "help": e.code.help() })
}

/// The engine's commands, plus the two the window itself answers. The CLI's machine commands
/// (diag, audio.devices, ...) are not in the window yet; run them with crucible.exe.
fn help(name: Option<&str>) -> String {
    let specs = Engine::specs();
    if let Some(n) = name
        && let Some(s) = command::find(specs, n)
    {
        return command::describe(s);
    }
    let mut out = String::from("Engine commands (machine checks such as diag are in crucible.exe):\n");
    for s in specs.iter().filter(|s| name.is_none_or(|n| s.name.starts_with(n))) {
        out.push_str(&format!("  {:<18} {}\n", s.name, s.help));
    }
    if name.is_none_or(|n| "report".starts_with(n)) {
        out.push_str(&format!("  {:<18} {}\n", "report [--out dir]", "Write ONE file to send when something went wrong (to the Desktop): the machine check and the recent logs."));
    }
    // plugin.scan and plugin.folder are in the engine's list; the window runs them itself so
    // that the engine stays free meanwhile.
    for (pick, what) in [("ui.pick_folder", "a folder"), ("ui.pick_files", "audio or MIDI files (or, with --project, one project file)"), ("ui.pick_save", "where to write a file [--name file]")] {
        if name.is_none_or(|n| pick.starts_with(n)) {
            out.push_str(&format!("  {pick:<18} Choose {what} with the system's picker [--title text] [--start folder].\n"));
        }
    }
    for (n, what) in [("ui.show", "Show a file in the system's file manager: ui.show <full path>. If it is gone, the nearest folder that is there."), ("ui.there", "Whether a file is there, within three seconds: ui.there <full path>.")] {
        if name.is_none_or(|w| n.starts_with(w)) {
            out.push_str(&format!("  {n:<18} {what}\n"));
        }
    }
    for n in testing::made_up().iter().filter(|n| command::find(specs, n).is_none()) {
        out.push_str(&format!("  {n:<18} (made up for a test)\n"));
    }
    out.trim_end().to_string()
}

/// The `crucible` command-line tool that ships with the window: beside the window program in
/// a build folder, in `tools` when installed, in `..\m0` in the staged test folder.
fn cli_tool() -> Result<PathBuf, DawError> {
    let name = format!("crucible{}", std::env::consts::EXE_SUFFIX);
    let here = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from)).unwrap_or_default();
    let places = [here.join(&name), here.join("tools").join(&name), here.join("..").join("m0").join(&name)];
    places.iter().find(|p| p.is_file()).cloned().ok_or_else(|| {
        DawError::new(Code::ReportHelperMissing, format!("looked for {}", places.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")))
    })
}

/// `report [--out <folder>]`: one file to send. The engine's state goes into this run's log
/// first; then crucible.exe, which owns the machine check, gathers that check and the recent
/// logs (this one included) into a file on the Desktop, or in the folder asked for. The engine
/// is not held while it works.
fn report(shared: &Shared, out: Option<PathBuf>) -> Result<Reply, DawError> {
    shared.engine().execute(&["log.snapshot".into()])?;
    let _busy = Busy::with("report", false);
    let tool = cli_tool()?;
    let mut cmd = diag::quiet_command(&tool);
    cmd.args(["--json", "report", "--no-plugins"]);
    if let Some(dir) = out.or_else(diag::report_dir) {
        cmd.arg("--out").arg(dir);
    }
    if let Some(log) = diag::log_path() {
        cmd.arg("--include").arg(log);
    }
    let failed = |why: String| DawError::new(Code::ReportHelperMissing, format!("{}: {why}", tool.display()));
    let out = cmd.output().map_err(|e| failed(format!("could not be started: {e}")))?;
    // With --json the tool prints one JSON line per command; anything else is progress text.
    let stdout = String::from_utf8_lossy(&out.stdout);
    let reply = stdout.lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok().filter(|v| v["ok"].is_boolean()));
    match reply {
        Some(v) if v["ok"] == true => Ok(Reply::new(v["text"].as_str().unwrap_or("Report written").to_string(), v["data"].clone())),
        Some(v) => {
            let code = v["code"].as_str().and_then(Code::from_id).unwrap_or(Code::Uncategorised);
            Err(DawError::new(code, v["message"].as_str().unwrap_or("the report failed").to_string()))
        }
        None => Err(failed(format!("ended with {} and no answer; its last words: {}", diag::describe_exit(&out.status), String::from_utf8_lossy(&out.stderr).trim()))),
    }
}

fn main() {
    // As a scan's child: ask the one plugin and end. As little as possible happens before the
    // plugin is loaded; a native crash is reported on stderr, which the parent collects.
    // (`args_os`: a file name that is no text ended the program here, before there was a log.)
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == PROBE_ARGUMENT) {
        diag::start_child();
        let code = match args.next() {
            Some(bundle) => crucible_plugin_host::run_probe_child(std::path::Path::new(&bundle)),
            None => 2,
        };
        std::process::exit(code);
    }
    // Before the log: a second start must not take the first one's away.
    let file = std::env::args_os().nth(1).map(PathBuf::from).filter(|p| p.is_file()).map(|p| std::path::absolute(&p).unwrap_or(p));
    let Some(_lock) = door::enter(file.as_deref()) else { return };
    diag::start("crucible-app", "window");
    AS_ADMINISTRATOR.store(diag::as_administrator() || testing::administrator(), Ordering::Relaxed);
    diag::info(format!("window: Tauri {}, web view {}", tauri::VERSION, tauri::webview_version().unwrap_or_else(|e| format!("unknown ({e})"))));
    // Started by a double-click on a project file (D-046): the window opens it once it is up.
    if let Some(file) = file {
        diag::info(format!("started with the file {}", file.display()));
        if let Ok(mut f) = STARTUP_FILE.lock() {
            *f = Some(file);
        }
    }
    stay_home();
    let mut engine = Engine::new();
    if let Some(dir) = diag::data_dir() {
        engine.keep_recent(dir.join("recent.json"));
    }
    let how_far = engine.progress();
    let engine = Arc::new(Mutex::new(engine));
    start_watchdog(engine.clone());
    look_after(engine.clone());
    let for_plugins = engine.clone();
    let app = tauri::Builder::default()
        .setup(move |app| {
            page::open(app)?;
            serve_plugins(app.handle(), &for_plugins);
            page::watch(app.handle(), second_start);
            Ok(())
        })
        .manage(Shared(engine, how_far))
        .invoke_handler(tauri::generate_handler![exec, ask, progress, heard])
        .build(tauri::generate_context!());
    match app {
        // Tauri ends the process itself when the last window closes, so the log is finished on
        // its Exit event; code after `run` never runs. Before 2026-11-22 logs had no end line.
        Ok(app) => app.run(|app, event| match event {
            tauri::RunEvent::WindowEvent { event, .. } => match event {
                tauri::WindowEvent::Focused(on) => {
                    IN_FRONT.store(on, Ordering::Relaxed);
                    diag::event("UI", format!("did: window {}", if on { "came to the front" } else { "went to the background" }));
                }
                // A resize or a move arrives as a stream of events: a few a second is the whole story.
                tauri::WindowEvent::Resized(size) if diag::everything() && not_too_often() => diag::event("UI", format!("saw: window is {}x{} pixels", size.width, size.height)),
                tauri::WindowEvent::Moved(at) if diag::everything() && not_too_often() => diag::event("UI", format!("saw: window moved to {},{}", at.x, at.y)),
                // The page listens for this too: with unsaved changes it keeps the window open and
                // asks Save, Don't save or Cancel; otherwise it closes the window itself.
                // A page that is gone does neither: then `page` sees to it.
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    diag::event("UI", "did: asked the window to close");
                    api.prevent_close();
                    page::close_asked(app);
                }
                tauri::WindowEvent::ScaleFactorChanged { scale_factor, .. } => diag::event("UI", format!("saw: display scale is now {scale_factor}")),
                _ => {}
            },
            tauri::RunEvent::Exit => {
                // Release the audio device and put playback's totals in the log, then remove an
                // unsaved project's folder (the window has already asked about saving it).
                use tauri::Manager;
                crucible_plugin_host::instance::last_resort(busy_with);
                page::closing();
                page::keep_place();
                // A command that is waiting for this thread gives up, so the engine comes free.
                Engine::closing();
                let shared = app.state::<Shared>();
                // An export under way ends early, leaving no half-written file. Asked until the engine
                // is free, for the same reason as in `progress`. A plugin or a driver that hangs never
                // gives it back: then the program ends all the same, and does not stay on unseen.
                let since = Instant::now();
                while matches!(shared.0.try_lock(), Err(std::sync::TryLockError::WouldBlock)) {
                    shared.1.cancel.store(true, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(5));
                    if since.elapsed() > Duration::from_secs(10) {
                        let why = DawError::new(Code::SlowCommand, format!("closed while the engine was {}", busy_with()));
                        diag::end_now(diag::finish(Err(why.into())));
                    }
                }
                let _ = shared.engine().execute(&["transport.stop".into()]);
                // "Don't save" has emptied the project by now. What is still here nobody was asked about:
                // Windows shuts down or restarts.
                shared.engine().keep_unsaved();
                shared.engine().close();
                crucible_plugin_host::instance::goodbye();
                let code = diag::finish(Ok(()));
                // The files of the plugins that were used are still loaded. Windows would let each of them
                // clean up now, and one that hangs or crashes at that is seen as Crucible's.
                if crucible_plugin_host::module_loader::any() {
                    diag::end_now(code);
                }
            }
            _ => {}
        }),
        Err(e) => std::process::exit(diag::finish(Err(anyhow::anyhow!("window failed: {e}")))),
    }
}
