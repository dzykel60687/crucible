//! For the window's own tests (tools/gui-*.ts), and only while their variables are set in the
//! environment. Nothing here can happen in the hands of a person.
//!
//! - `CRUCIBLE_TEST_SLOW=<seed>`: answers come late and in another order, and now and then a command
//!   is refused. On a fast PC every answer is there within 3 ms, so no test met what a slow one does.
//! - `CRUCIBLE_TEST_ANSWERS=<file>`: a JSON file of commands and the reply each is to get, without
//!   the engine: `{"audio.devices": {"ok": true, "data": {...}}}`.
//! - `CRUCIBLE_TEST_PANIC`: `test.panic` fails the way a bug does, with the engine in its hands, and
//!   `test.hold <seconds> ...` keeps the main thread busy, as a plugin does that hangs or loads for
//!   long; with several numbers again and again, each asked for two seconds after the one before.
//! - `CRUCIBLE_TEST_SLOW_OPEN`: opening a project takes three seconds, as with big instruments in it.
//! - `CRUCIBLE_TEST_SHOW=<file>`: what Show in Explorer would mark is written into that file, and no
//!   window opens: Explorer's come up on the desktop of the person even when the test's own do not.
//! - `CRUCIBLE_TEST_ADMINISTRATOR`: the window believes that it was started as administrator.

use crucible_diagnostics::{Code, DawError};
use serde_json::Value;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

fn given(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

fn answers() -> Option<Value> {
    let file = std::env::var_os("CRUCIBLE_TEST_ANSWERS")?;
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

/// Whether it is only written down what would be shown, also if that fails.
pub fn shown(path: &std::path::Path) -> bool {
    let file = std::env::var_os("CRUCIBLE_TEST_SHOW");
    file.as_ref().map(|file| std::fs::write(file, path.to_string_lossy().as_bytes())).is_some()
}

/// The commands that have a reply made up for them, for `help`.
pub fn made_up() -> Vec<String> {
    answers().and_then(|a| a.as_object().map(|a| a.keys().cloned().collect())).unwrap_or_default()
}

/// The reply made up for this command, if there is one, as the page gets it.
pub fn answer(command: &str, text: &str) -> Option<Value> {
    let mut a = answers()?.get(command)?.clone();
    a["command"] = text.into();
    Some(a)
}

/// What goes wrong before this command runs, with the engine held.
pub fn trouble(command: &str, window: &tauri::WebviewWindow) {
    if command.starts_with("project.open") && given("CRUCIBLE_TEST_SLOW_OPEN") {
        std::thread::sleep(Duration::from_secs(3));
    }
    if !given("CRUCIBLE_TEST_PANIC") {
        return;
    }
    assert!(command != "test.panic", "a bug made up for the test");
    if let Some(times) = command.strip_prefix("test.hold ") {
        let (window, times) = (window.clone(), times.split(' ').filter_map(|s| s.parse().ok()).collect::<Vec<u64>>());
        std::thread::spawn(move || {
            for s in times {
                let _ = window.run_on_main_thread(move || std::thread::sleep(Duration::from_secs(s)));
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }
}

pub fn administrator() -> bool {
    given("CRUCIBLE_TEST_ADMINISTRATOR")
}

/// The next throw of the seeded dice, or None in ordinary use.
fn dice() -> Option<u64> {
    static SEED: OnceLock<Option<u64>> = OnceLock::new();
    static THROWS: AtomicU64 = AtomicU64::new(1);
    let seed = (*SEED.get_or_init(|| std::env::var("CRUCIBLE_TEST_SLOW").ok().map(|s| s.parse().unwrap_or(1))))?;
    // SplitMix64.
    let mut z = seed.wrapping_add(THROWS.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    Some(z ^ (z >> 31))
}

/// What the window asks for many times a second by itself.
fn often(line: &str) -> bool {
    ["transport.status", "log.", "instrument.status", "input.status", "audio.changes"].iter().any(|c| line.starts_with(c))
}

/// Before a command runs and before its answer goes back: mostly up to 50 ms, one time in ten up to
/// a second and a half (not for what is asked all the time, or nothing else would get its turn).
pub fn late(line: &str) {
    let Some(z) = dice() else { return };
    let ms = if z % 10 == 0 && !often(line) { 300 + (z >> 8) % 1200 } else { (z >> 8) % 50 };
    std::thread::sleep(Duration::from_millis(ms));
}

/// One command in two hundred is refused. Not what the window starts with.
pub fn refused(command: &str) -> Option<DawError> {
    let z = dice()?;
    (z % 200 == 0 && !often(command) && !["help", "project.info", "project.state", "ui.", "fx.kinds"].iter().any(|c| command.starts_with(c)))
        .then(|| DawError::new(Code::BadArgument, "refused, made up for the test"))
}
