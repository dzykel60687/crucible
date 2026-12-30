//! The window around the page: where it was last time, whether the page in it still answers, and what
//! happens to the song when it does not.
//!
//! The page is drawn by processes of their own (WebView2 on Windows). When one of them ends (the
//! graphics driver, no memory, a security program) the engine does not notice: until 2026-12-28 the
//! song played on behind a blank window that could not be closed. So the page is asked for a sign of
//! life once a second. Without one it is loaded again, and takes up the song where the engine has it.
//! If that does not help, Crucible asks with the system's own question whether to save a copy.
//!
//! Portability: Tauri and rfd only. It asks instead of listening for WebView2's own event, which
//! would need a library of its own and exists on Windows alone.

use crate::Shared;
use crucible_diagnostics::{self as diag, Code};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::Duration;
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

// ---------------------------------------------------------------- where the window is

/// Where the window is when it is not filling the screen, in the screens' own pixels, and whether it
/// is filling one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    full: bool,
}

/// A screen without the taskbar: left, top, width, height.
type Screen = (i32, i32, u32, u32);

static PLACE: Mutex<Option<Place>> = Mutex::new(None);

fn place_file() -> Option<PathBuf> {
    diag::data_dir().map(|d| d.join("window.json"))
}

fn read_place(v: &Value) -> Option<Place> {
    let n = |k: &str| v[k].as_i64();
    Some(Place { x: n("x")?.try_into().ok()?, y: n("y")?.try_into().ok()?, w: n("w")?.try_into().ok()?, h: n("h")?.try_into().ok()?, full: v["full"] == true })
}

/// That place, if the window can be taken hold of there by its title bar on one of the screens there
/// are now, and no larger than that screen. The monitor it was on can be gone.
fn fits(p: Place, screens: &[Screen]) -> Option<Place> {
    let (x, y) = (i64::from(p.x), i64::from(p.y));
    // As wide as it will be there, not as it was.
    let shown = |s: &&Screen| (x + i64::from(p.w.min(s.2))).min(i64::from(s.0) + i64::from(s.2)) - x.max(i64::from(s.0));
    let s = screens.iter().filter(|s| y >= i64::from(s.1) - 10 && y + 40 <= i64::from(s.1) + i64::from(s.3)).max_by_key(shown)?;
    (shown(&s) >= 160).then(|| Place { w: p.w.min(s.2).max(400), h: p.h.min(s.3).max(300), ..p })
}

/// Make the window: where it was the last time, else in the middle of the screen, as large as fits
/// (tauri.conf.json). It is shown once it is there.
pub fn open(app: &tauri::App) -> tauri::Result<WebviewWindow> {
    let conf = app.config().app.windows.first().cloned().unwrap_or_default();
    let w = tauri::WebviewWindowBuilder::from_config(app, &conf)?.visible(false).build()?;
    let kept = place_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).and_then(|v| read_place(&v));
    let screens: Vec<Screen> = w.available_monitors()?.iter().map(|m| m.work_area()).map(|a| (a.position.x, a.position.y, a.size.width, a.size.height)).collect();
    if let Some(p) = kept.and_then(|p| fits(p, &screens)) {
        w.set_position(PhysicalPosition::new(p.x, p.y))?;
        w.set_size(PhysicalSize::new(p.w, p.h))?;
        if p.full {
            w.maximize()?;
        }
        *PLACE.lock().unwrap_or_else(|p| p.into_inner()) = Some(p);
    }
    w.show()?;
    Ok(w)
}

/// Note where the window is now. On the main thread, when it is at rest there.
pub fn note_place(w: &WebviewWindow) {
    if w.is_minimized().unwrap_or(true) || !w.is_visible().unwrap_or(false) {
        return;
    }
    let full = w.is_maximized().unwrap_or(false);
    let mut place = PLACE.lock().unwrap_or_else(|p| p.into_inner());
    if full {
        // Filling the screen it says nothing about the size it goes back to.
        if let Some(p) = place.as_mut() {
            p.full = true;
        } else {
            *place = Some(Place { x: 80, y: 80, w: 1200, h: 750, full });
        }
    } else if let (Ok(at), Ok(size)) = (w.outer_position(), w.inner_size()) {
        *place = Some(Place { x: at.x, y: at.y, w: size.width, h: size.height, full });
    }
}

/// The program ends: remember the place for the next start.
pub fn keep_place() {
    if let (Some(p), Some(f)) = (*PLACE.lock().unwrap_or_else(|p| p.into_inner()), place_file()) {
        let _ = std::fs::write(f, json!({ "x": p.x, "y": p.y, "w": p.w, "h": p.h, "full": p.full }).to_string());
    }
}

// ---------------------------------------------------------------- whether the page answers

/// It has answered since the last look.
static ANSWERED: AtomicBool = AtomicBool::new(false);
/// Looks in a row without an answer; times it was loaded again without coming back.
static SILENT: AtomicU32 = AtomicU32::new(0);
static TRIED: AtomicU32 = AtomicU32::new(0);
/// It was loaded again, and the person has not been told yet (`was_reloaded`).
static RELOADED: AtomicBool = AtomicBool::new(false);
static CLOSING: AtomicBool = AtomicBool::new(false);

/// Looks without an answer before a page counts as lost. Only looks that the main thread had time
/// for count, so a plugin that takes a minute to load does not make them. (A page that ended and one
/// that is busy look the same from here.) As many seconds when the window is to close.
const PATIENCE: u32 = 6;

/// Look after the window, once a second, on a thread of its own; `given` gets the file of a second
/// start (`door.rs`), four times a second.
pub fn watch(app: &AppHandle, given: fn(&AppHandle, Option<PathBuf>)) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("crucible window".into()).spawn(move || {
        // One look at a time: behind a main thread that is busy they would queue up, run all at once,
        // and find a page that had no chance to answer.
        let (waiting, opening) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        for n in 1u32.. {
            std::thread::sleep(Duration::from_millis(250));
            if CLOSING.load(Relaxed) {
                return;
            }
            // The main thread answers a second start. That is the one a plugin hangs, and while it does the
            // second start waits, and asks. (Answered here, every one of them ended without a word.)
            if crate::door::knocked() && !opening.swap(true, Relaxed) {
                let (on_main, done) = (app.clone(), opening.clone());
                let _ = app.run_on_main_thread(move || {
                    if let Some(file) = crate::door::look() {
                        diag::event("UI", format!("did: started Crucible again{}", file.as_ref().map_or(String::new(), |f| format!(" with {}", f.display()))));
                        given(&on_main, file);
                    }
                    done.store(false, Relaxed);
                });
            }
            if n.is_multiple_of(4) && !waiting.swap(true, Relaxed) {
                let (on_main, done) = (app.clone(), waiting.clone());
                let posted = app.run_on_main_thread(move || {
                    on_main.webview_windows().values().next().into_iter().for_each(look);
                    done.store(false, Relaxed);
                });
                if posted.is_err() {
                    return;
                }
            }
        }
    });
    if let Err(e) = spawned {
        diag::warn(Code::WindowLost, format!("the window is not looked after: {e}"));
    }
}

fn look(w: &WebviewWindow) {
    note_place(w);
    if ANSWERED.swap(false, Relaxed) {
        SILENT.store(0, Relaxed);
        TRIED.store(0, Relaxed);
    } else {
        SILENT.fetch_add(1, Relaxed);
    }
    let _ = w.eval_with_callback("1", |_| ANSWERED.store(true, Relaxed));
    if SILENT.load(Relaxed) < PATIENCE {
        return;
    }
    SILENT.store(0, Relaxed);
    match TRIED.fetch_add(1, Relaxed) {
        0 | 1 => {
            // (One that hangs does not hear this. Then the third try asks the person.)
            diag::error(Code::WindowReloaded, "the page stopped answering");
            RELOADED.store(true, Relaxed);
            if let Err(e) = w.reload() {
                diag::error(Code::WindowLost, format!("the page cannot be loaded: {e}"));
            }
        }
        2 => {
            diag::error(Code::WindowLost, "loading the page again did not help");
            let app = w.app_handle().clone();
            std::thread::spawn(move || ask_without_page(&app, false));
        }
        _ => {}
    }
}

/// Whether the page was loaded again since this was last asked, for the page to say so.
pub fn was_reloaded() -> bool {
    RELOADED.swap(false, Relaxed)
}

// ---------------------------------------------------------------- closing

/// The page has the question of closing in hand (`heard` in main.rs).
static HEARD: AtomicBool = AtomicBool::new(false);
pub fn heard() {
    HEARD.store(true, Relaxed);
}

/// The window was asked to close. The page sees to it: it asks about unsaved changes, and closes the
/// window. One that does not even say it has heard is not waited for longer than `PATIENCE`. What it says
/// comes through the main thread, so only time that one had is counted: between two big instruments
/// being loaded there is a moment for the X, and then none for the answer.
pub fn close_asked(app: &AppHandle) {
    static WAITING: AtomicBool = AtomicBool::new(false);
    app.webview_windows().values().for_each(note_place);
    HEARD.store(false, Relaxed);
    if WAITING.swap(true, Relaxed) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let mut left = 20 * PATIENCE.saturating_sub(SILENT.load(Relaxed)); // it may have been silent before
        while !HEARD.load(Relaxed) && left > 0 {
            let (its_turn, came) = mpsc::channel();
            let _ = app.run_on_main_thread(move || its_turn.send(()).unwrap_or_default());
            let _ = came.recv();
            std::thread::sleep(Duration::from_millis(50));
            left -= 1;
        }
        if !HEARD.load(Relaxed) {
            diag::event("UI", "saw: the page does not answer the window's X");
            ask_without_page(&app, true);
        }
        WAITING.store(false, Relaxed);
    });
}

/// The program is on its way out: no more looks.
pub fn closing() {
    CLOSING.store(true, Relaxed);
}

/// The page is gone and the song is not: ask with the system's own window, and end the program.
/// Cancel leaves everything as it is; the window's X asks again. With nothing to save there is nothing
/// to ask: then it ends if the person wanted to close it, and is left to them otherwise. Nor is there
/// with a page that has answered after all.
fn ask_without_page(app: &AppHandle, closing: bool) {
    static ASKING: Mutex<()> = Mutex::new(());
    let Ok(_one) = ASKING.try_lock() else { return };
    let shared = app.state::<Shared>();
    let run = |line: &[&str]| -> Result<(Value, bool), String> {
        let mut e = shared.engine_within(Duration::from_secs(10)).ok_or_else(|| format!("Crucible is {}.", crate::busy_with()))?;
        let tokens: Vec<_> = line.iter().map(|t| (*t).into()).collect();
        let reply = e.execute(&tokens).map_err(|e| e.to_string())?;
        Ok((reply.data, e.is_dirty()))
    };
    let now = run(&["transport.status"]);
    let back = if closing { &HEARD } else { &ANSWERED };
    if back.load(Relaxed) {
        return;
    }
    let song = match now {
        // A take under way is worth keeping as well.
        Ok((now, false)) if now["recording"].is_null() => {
            if closing {
                app.exit(0);
            }
            return;
        }
        Ok(_) => "your song is still there, with changes that are not saved.".to_string(),
        Err(why) => format!("your song is still there. {why} Until that is done it cannot say whether everything is saved."),
    };
    let mut trouble = String::new();
    loop {
        let text = format!("Crucible's window has stopped working, but {song}\n\nSave a copy of it before Crucible closes?\n\nYes: choose where to save the copy.\nNo: close without saving.\nCancel: wait; the window's X asks again.{trouble}");
        let mut d = rfd::MessageDialog::new().set_title("Crucible").set_description(text).set_level(rfd::MessageLevel::Warning).set_buttons(rfd::MessageButtons::YesNoCancel);
        let window = app.webview_windows().into_values().next();
        if let Some(w) = &window {
            d = d.set_parent(w);
        }
        match d.show() {
            rfd::MessageDialogResult::Yes => {
                let Some(to) = choose_copy(&shared, window.as_ref()) else { continue };
                // Stop first: it makes a clip of a take.
                match run(&["transport.stop"]).and_then(|_| run(&["project.save", &to.to_string_lossy(), "--replace"])) {
                    Ok((saved, _)) => {
                        diag::info(format!("saved a copy of the song as {}", to.display()));
                        match left_out(&saved) {
                            None => return app.exit(0),
                            Some(what) => trouble = format!("\n\nThe copy is saved, but not all of it: {what}\nYes tries again. No closes without that part."),
                        }
                    }
                    Err(why) => trouble = format!("\n\nThe copy could not be saved: {why}"),
                }
            }
            rfd::MessageDialogResult::No => {
                // As the page's own "Don't save": left in the crash journal, what was refused came back
                // at the next opening.
                diag::event("UI", "did: closing without saving");
                let _ = run(&["project.new", "--discard"]);
                return app.exit(0);
            }
            _ => return,
        }
    }
}

/// What a save could not put into the file (a plugin that does not give its settings), in words. The page
/// stays open then, too.
fn left_out(saved: &Value) -> Option<String> {
    let lost: Vec<&str> = saved["problems"].as_array()?.iter().filter_map(Value::as_str).collect();
    (!lost.is_empty()).then(|| lost.join("\n"))
}

/// Where the copy goes: beside the project, under another name, unless the person says otherwise.
fn choose_copy(shared: &Shared, window: Option<&WebviewWindow>) -> Option<PathBuf> {
    if let Some(answer) = std::env::var_os("CRUCIBLE_TEST_PICK_COPY") {
        return Some(answer.into());
    }
    let (name, folder) = shared.engine_within(Duration::from_secs(10)).map(|e| (e.project().name.clone(), e.folder().and_then(|f| f.parent()).map(PathBuf::from))).unwrap_or_default();
    let mut d = rfd::FileDialog::new().set_title("Save a copy of the song").add_filter("Crucible project (*.crucible)", &["crucible"]).set_file_name(format!("{name} copy.crucible"));
    if let Some(f) = folder {
        d = d.set_directory(f);
    }
    if let Some(w) = window {
        d = d.set_parent(w);
    }
    d.save_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_that_lacks_something_is_no_reason_to_end() {
        assert_eq!(left_out(&json!({ "problems": [], "notes": ["W5036: no matter"] })), None);
        assert_eq!(left_out(&json!({ "problems": ["E4007: one", "E4022: two"] })).as_deref(), Some("E4007: one\nE4022: two"));
    }

    #[test]
    fn the_window_comes_back_where_it_was_if_that_can_still_be_seen() {
        let laptop: Screen = (0, 0, 1536, 816);
        let left: Screen = (-1920, 0, 1920, 1040);
        let at = |x, y, w, h| Place { x, y, w, h, full: false };
        let p = at(100, 60, 1200, 700);
        assert_eq!(fits(p, &[laptop]), Some(p));
        assert_eq!(fits(at(-1800, 100, 1200, 700), &[laptop, left]), Some(at(-1800, 100, 1200, 700)), "on the second screen");
        assert_eq!(fits(at(-1800, 100, 1200, 700), &[laptop]), None, "which is unplugged now");
        assert_eq!(fits(at(1500, 60, 1200, 700), &[laptop]), None, "all but a corner is off the screen");
        assert_eq!(fits(at(100, 800, 1200, 700), &[laptop]), None, "its title bar is under the taskbar");
        assert_eq!(fits(at(100, -400, 1200, 700), &[laptop]), None, "or above the screen");
        assert_eq!(fits(at(-8, 0, 3840, 2080), &[laptop]), Some(at(-8, 0, 1536, 816)), "from a larger screen");
        assert_eq!(fits(at(-2000, 0, 3840, 2080), &[laptop]), None, "made to fit, nothing of it would be left on the screen");
        assert_eq!(fits(at(i32::MIN, 0, u32::MAX, 5), &[laptop, left]), None);
        assert_eq!(fits(p, &[]), None);
        let v = json!({ "x": -1800, "y": 100, "w": 1200, "h": 700, "full": true });
        assert_eq!(read_place(&v), Some(Place { full: true, ..at(-1800, 100, 1200, 700) }));
        assert_eq!(read_place(&json!({ "x": 1e12, "y": 0, "w": 1, "h": 1 })), None);
        assert_eq!(read_place(&json!("nonsense")), None);
    }
}
