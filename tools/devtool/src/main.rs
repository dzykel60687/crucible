//! Crucible's development tool. Everything the tests and the release steps need besides cargo and
//! the window's own build, in Rust, so the repository holds two languages (D-048, Dzyan
//! 2026-11-29: "As few languages as we can manage"). Never shipped.
//!
//! ```text
//! devtool icon                                  draw the app icons; print the top-bar logo's SVG
//! devtool notices                               write THIRD-PARTY-NOTICES.txt
//! devtool close-window <title>                  close a top-level window by its exact title
//! devtool close-window --pid <id>               close a program's main window, as its X does
//! devtool size-window --pid <id> <w> <h>        make a program's main window this big, in pixels
//! devtool size-window --pid <id> maximize       or as big as the screen
//! devtool hidden <program> [arguments]          run it, and all it starts, on a desktop nobody sees
//! devtool answer-picker <title> <text>          type into Windows' own file window and press its button
//! devtool press <title> <yes|no|cancel>         answer the system's own question with this title
//! devtool window <title> [--minimize]           is it there, minimised, with a minimise button
//! devtool place --pid <id>                      where a program's main window is, in pixels
//! devtool wheel --pid <id> <x> <y> <delta>      turn the wheel over that point of its page, in pixels; 120 is a notch
//! devtool freeze-thread <pid> <thread name> <seconds> <freeze ms> <every ms>
//! devtool memory <exe> [seconds]                start a program, wait, sum what its processes use
//! devtool window <title> --space                the space bar, pressed in the window with this title
//! ```
//!
//! All but the first two are Windows calls (`platform_windows.rs`); the GUI test (`tools/gui-test.ts`)
//! uses all but `memory`.

mod icon;
mod notices;
#[cfg(windows)]
mod platform_windows;

use std::path::PathBuf;
use std::process::ExitCode;

/// The repository: two folders up from this crate.
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match words.as_slice() {
        ["icon"] => icon::run(&root()),
        ["notices"] => notices::run(&root()),
        #[cfg(windows)]
        [cmd, rest @ ..] if matches!(*cmd, "hidden" | "answer-picker" | "close-window" | "size-window" | "press" | "place" | "wheel" | "window" | "freeze-thread" | "memory") => platform_windows::run(cmd, rest),
        _ => {
            eprintln!("{}", include_str!("main.rs").lines().skip_while(|l| !l.starts_with("//! ```text")).skip(1).take_while(|l| !l.starts_with("//! ```")).map(|l| l.trim_start_matches("//! ")).collect::<Vec<_>>().join("\n"));
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("devtool: {e}");
            ExitCode::FAILURE
        }
    }
}
