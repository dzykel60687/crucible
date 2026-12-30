//! What this copy of the test instrument does wrong, on request.
//!
//! Real plugins crash, hang, refuse and lie, and none of them does it when a test asks. So the
//! faults are asked for in a file, `faults.txt` beside the plugin's own binary: each test lays out a
//! bundle of its own (`bundle_with`) and gets a copy with its own faults, in this process as well as
//! in a scan's child process.
//!
//! One line of words, separated by spaces: `place:what`, or `place:what@n` for the n-th call and
//! every later one, `place:what#n` for the n-th alone, or a switch.
//!
//! - Places are the plugin's own functions, by the names used below: `initdll`, `exitdll`,
//!   `factory`, `create`, `initialize`, `terminate`, `setup`, `active`, `inactive`, `processing`,
//!   `process`, `getState`, `setState`, `setComponentState`, `createView`, `attached`, `removed`.
//! - What: `crash` (a real access violation), `hang`, `false`, `notimpl`, `invalid`, `slow=ms`; in
//!   `process` also `nan`, `inf` and `silence`.
//! - Switches: `out=0|32` (channels, in stereo pairs of which the first is the main one), `state=bytes` (so
//!   much more in its settings), `dormant` (its outputs are not marked as on from the start), `deaf` (does not look whether its settings were written),
//!   `latency` (says "my latency changed" whenever it is switched on), `storm` (threads of its own
//!   that call the host all the time, and calls from inside `process`), `leakthread` (a thread that
//!   goes on after the plugin was taken down), `resize` (its window asks for another size all the
//!   time), `sizes` (its window can be given another size), `box` (its window opens a message box a
//!   moment after it appears), `twice` (the same class id twice in one file), `second` (an effect comes first in the file, the instrument
//!   second), `helper=seconds` (starts a program that goes on without it).
//!
//! It also watches what the host does to it, all the time and without a sound: a call on the wrong
//! thread, sound asked of it while it is switched off, a window gone before it was told. Real plugins
//! forgive some of that and crash at the rest. What it saw is in `violations.txt` beside its binary
//! (`violations`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;
use std::time::Duration;
use vst3::{ComPtr, ComRef, Steinberg::Vst::*, Steinberg::*};

const FILE: &str = "faults.txt";
const SEEN: &str = "violations.txt";

struct Fault {
    place: String,
    what: String,
    from: u32,
    once: bool,
    calls: AtomicU32,
}

fn all() -> &'static [Fault] {
    static ALL: OnceLock<Vec<Fault>> = OnceLock::new();
    ALL.get_or_init(|| {
        let text = crate::own_file().and_then(|f| std::fs::read_to_string(f.with_file_name(FILE)).ok()).unwrap_or_default();
        text.split_whitespace()
            .map(|word| {
                let (place, what) = word.split_once([':', '=']).unwrap_or((word, ""));
                let (what, from) = what.split_once(['@', '#']).map_or((what, 1), |(w, n)| (w, n.parse().unwrap_or(1)));
                Fault { place: place.into(), what: what.into(), from, once: word.contains('#'), calls: AtomicU32::new(0) }
            })
            .collect()
    })
}

/// The test instrument under `dir` with these faults, as `bundle_into` lays out a healthy one.
pub fn bundle_with(dir: &Path, faults: &str) -> std::io::Result<PathBuf> {
    let bundle = crate::bundle_into(dir)?;
    std::fs::write(crate::binary_in(&bundle).with_file_name(FILE), faults)?;
    Ok(bundle)
}

/// The rules of VST3 that the host broke with this copy of the plugin.
pub fn violations(bundle: &Path) -> Vec<String> {
    std::fs::read_to_string(crate::binary_in(bundle).with_file_name(SEEN)).unwrap_or_default().lines().map(String::from).collect()
}

/// The host did something it must not do. Said once each.
pub(crate) fn broken(rule: &str) {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|p| p.into_inner());
    if !said.iter().any(|s| s == rule) {
        said.push(rule.to_string());
        if let Some(f) = crate::own_file() {
            let _ = std::fs::write(f.with_file_name(SEEN), said.join("\n"));
        }
    }
}

/// `at`, for the half that makes the sound, with an eye on the host: the order its calls come in, and
/// the thread.
pub(crate) fn by<T>(who: &T, place: &str) -> Option<tresult> {
    struct Life {
        who: usize,
        thread: ThreadId,
        active: bool,
    }
    static ALL: Mutex<Vec<Life>> = Mutex::new(Vec::new());
    let (who, here) = (std::ptr::from_ref(who) as usize, std::thread::current().id());
    {
        let mut all = ALL.lock().unwrap_or_else(|p| p.into_inner());
        if place == "initialize" {
            all.retain(|l| l.who != who);
            all.push(Life { who, thread: here, active: false });
        }
        match all.iter().position(|l| l.who == who) {
            None => broken(&format!("{place} came before initialize or after terminate")),
            Some(i) => {
                let l = &mut all[i];
                if here != l.thread && !matches!(place, "process" | "processing") {
                    broken(&format!("{place} came on another thread than initialize"));
                }
                if l.active && matches!(place, "active" | "setup" | "terminate") {
                    broken(&format!("{place} came while it was switched on"));
                }
                if !l.active && matches!(place, "process" | "processing") {
                    broken(&format!("{place} came while it was switched off"));
                }
                l.active &= place != "inactive";
                if place == "terminate" {
                    all.remove(i);
                }
            }
        }
    }
    let answer = at(place);
    // One that refused to be switched on is off.
    if place == "active" && answer.is_none() {
        ALL.lock().unwrap_or_else(|p| p.into_inner()).iter_mut().filter(|l| l.who == who).for_each(|l| l.active = true);
    }
    answer
}

/// Whether a switch is set.
pub(crate) fn has(switch: &str) -> bool {
    all().iter().any(|f| f.place == switch)
}

/// A switch's number.
pub(crate) fn number(switch: &str) -> Option<usize> {
    all().iter().find(|f| f.place == switch)?.what.parse().ok()
}

/// What `process` puts into its sound instead of sound.
pub(crate) fn bad_sample() -> Option<f32> {
    let f = all().iter().find(|f| f.place == "process" && f.calls.load(Relaxed) >= f.from)?;
    match f.what.as_str() {
        "nan" => Some(f32::NAN),
        "inf" => Some(f32::INFINITY),
        "silence" => Some(0.0),
        _ => None,
    }
}

/// Called at the top of each of the plugin's functions: goes wrong there as asked, or answers what
/// the function is to answer instead of doing its work.
pub(crate) fn at(place: &str) -> Option<tresult> {
    let f = all().iter().find(|f| f.place == place)?;
    let call = f.calls.fetch_add(1, Relaxed) + 1;
    if call < f.from || (f.once && call > f.from) {
        return None;
    }
    match f.what.split_once('=').unwrap_or((&f.what, "")) {
        // SAFETY: none, on purpose: no program may write to this address.
        ("crash", _) => unsafe { std::ptr::write_volatile(16 as *mut u32, 1) },
        ("hang", _) => loop {
            std::thread::sleep(Duration::from_secs(1));
        },
        ("slow", ms) => std::thread::sleep(Duration::from_millis(ms.parse().unwrap_or(100))),
        ("false", _) => return Some(kResultFalse),
        ("notimpl", _) => return Some(kNotImplemented),
        ("invalid", _) => return Some(kInvalidArgument),
        _ => {}
    }
    None
}

// ---------------------------------------------------------------- calls to the host

/// The host's side of the last controller made, for calls that come from anywhere but it.
static HOST: AtomicUsize = AtomicUsize::new(0);

/// The controller was given its host.
///
/// # Safety
/// `handler` is null or the host's live interface.
pub(crate) unsafe fn host_is(handler: *mut IComponentHandler) {
    if let Some(h) = unsafe { ComRef::from_raw(handler) } {
        // Held for good: whoever calls it may outlive the plugin.
        HOST.store(h.to_com_ptr().into_raw() as usize, Relaxed);
        if has("storm") {
            for _ in 0..4 {
                std::thread::spawn(|| {
                    for _ in 0..2000 {
                        call_host(RestartFlags_::kParamValuesChanged | RestartFlags_::kLatencyChanged | RestartFlags_::kIoChanged);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                });
            }
        }
    }
}

/// Everything a plugin can say to its host, at once.
pub(crate) fn call_host(restart: i32) {
    let host = HOST.load(Relaxed) as *mut IComponentHandler;
    // SAFETY: null or an interface this module holds a reference to for good.
    if let Some(h) = unsafe { ComRef::from_raw(host) } {
        unsafe {
            h.restartComponent(restart);
            if has("storm") {
                h.beginEdit(crate::PARAM_SUSTAIN);
                h.performEdit(crate::PARAM_SUSTAIN, 0.0);
                h.endEdit(crate::PARAM_SUSTAIN);
            }
        }
    }
}

/// The plugin was started: the threads and programs it leaves behind.
pub(crate) fn started() {
    if has("leakthread") {
        std::thread::spawn(|| {
            static TURNS: AtomicU32 = AtomicU32::new(0);
            for _ in 0..500 {
                std::thread::sleep(Duration::from_millis(10));
                TURNS.fetch_add(1, Relaxed);
            }
        });
    }
    if let Some(seconds) = number("helper") {
        // It holds whatever this process was given to write to, as a plugin's licence service does.
        let mut ping = std::process::Command::new("ping");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut ping, 0x0800_0000); // no console window
        let _ = ping.args(["-n", &(seconds + 1).to_string(), "127.0.0.1"]).spawn();
    }
}

/// A plug-in frame as the host gave it, kept by the window.
pub(crate) type Frame = ComPtr<IPlugFrame>;
