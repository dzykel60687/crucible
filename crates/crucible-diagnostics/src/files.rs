//! Writing files. Whatever Crucible writes and somebody would miss goes through here: a project, a
//! crash journal, an export, a copied recording, this machine's settings. Two reasons (2026-12-28):
//!
//! - **A file in use is waited for.** A sync program, a virus scanner or an indexer holds a file for a
//!   moment, usually just after it was written. Until then one refused rename failed a save, and threw
//!   a finished export away. [`patiently`] tries again for [`PATIENCE`].
//! - **A test can make any one of these calls fail** ([`faults`]), so that every place where a disk can
//!   be full is tried, not only those somebody thought of. Not in the released program.
//!
//! Portability: std only. What the system's error numbers mean is in `platform_*.rs`.

use crate::platform;
use std::fs::{File, OpenOptions};
use std::io::{self, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a file that another program holds is waited for.
pub const PATIENCE: Duration = Duration::from_secs(2);

/// A file being written. Unbuffered.
#[derive(Debug)]
pub struct Out {
    file: File,
    path: PathBuf,
}

impl Out {
    /// When this returns the bytes are on the disk itself, where a power cut does not reach them.
    pub fn sync(&self) -> io::Result<()> {
        faults::pass("flush", &self.path)?;
        self.file.sync_all()
    }
}

impl Write for Out {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Err(e) = faults::pass("write", &self.path) {
            // A disk that fills up takes the first part.
            let _ = self.file.write_all(&buf[..buf.len() / 2]);
            return Err(e);
        }
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl io::Seek for Out {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

/// A new file, or the one that is there, emptied.
pub fn create(path: &Path) -> io::Result<Out> {
    faults::pass("create", path)?;
    Ok(Out { file: File::create(path)?, path: path.to_path_buf() })
}

/// To write at the end of a file, made if it is not there.
pub fn append(path: &Path) -> io::Result<Out> {
    faults::pass("append", path)?;
    Ok(Out { file: OpenOptions::new().create(true).append(true).open(path)?, path: path.to_path_buf() })
}

pub fn create_dir_all(path: &Path) -> io::Result<()> {
    faults::pass("make folder", path)?;
    std::fs::create_dir_all(path)
}

pub fn copy(from: &Path, to: &Path) -> io::Result<u64> {
    faults::pass("copy", to)?;
    std::fs::copy(from, to)
}

/// Give `tmp` the name `to`, in place of the file that has it: at every moment one of the two is there,
/// whole. If another program holds one of them, that is waited for.
pub fn replace(tmp: &Path, to: &Path) -> io::Result<()> {
    // Refused as well, but waiting changes nothing: a folder of that name, a file marked read-only.
    let for_good = std::fs::metadata(to).is_ok_and(|m| m.is_dir() || m.permissions().readonly());
    let once = || {
        faults::pass("rename", to)?;
        std::fs::rename(tmp, to)
    };
    if for_good { once() } else { patiently(once) }
}

/// Do this, and again a little later for [`PATIENCE`] while another program holds the file.
pub fn patiently<T>(f: impl Fn() -> io::Result<T>) -> io::Result<T> {
    let (began, mut wait) = (Instant::now(), Duration::from_millis(20));
    let patience = if faults::planned() { wait } else { PATIENCE }; // what a test holds is held for good
    loop {
        match f() {
            Err(e) if platform::is_held(&e) && began.elapsed() < patience => {
                std::thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_millis(320));
            }
            done => return done,
        }
    }
}

/// Write a whole file so that it is there whole or not at all: beside its place first, then into it.
pub fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    let tmp = PathBuf::from(name);
    let done = create(&tmp).and_then(|mut f| f.write_all(bytes)).and_then(|()| replace(&tmp, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// What `ask` finds out, if it does within this time: a drive that was pulled out or a share that is gone
/// takes half a minute to say so. The thread that asks is left to end by itself.
pub fn within<T: Send + 'static>(wait: Duration, ask: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("crucible look".into()).spawn(move || tx.send(ask())).ok()?;
    rx.recv_timeout(wait).ok()
}

/// Why a file could not be made at `path`, for a message: the system's own words, and where they lead
/// people the wrong way, what it may really be.
pub fn why(path: &Path, e: &io::Error) -> String {
    match platform::blocked_hint(e) {
        Some(hint) if path.parent().is_some_and(Path::is_dir) && !path.exists() => format!("{e}. {hint}"),
        _ => e.to_string(),
    }
}

/// For tests: have one of the calls above fail, on this thread.
#[doc(hidden)]
pub mod faults {
    use std::cell::RefCell;
    use std::io;
    use std::path::{Path, PathBuf};

    #[derive(Default)]
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    struct Plan {
        /// Which call fails, counted from 1. 0: none, they are only counted.
        at: usize,
        error: i32,
        /// What failed: the same thing on the same file goes on failing.
        failed: Option<(&'static str, PathBuf)>,
        seen: Vec<String>,
    }

    thread_local! {
        static PLAN: RefCell<Option<Plan>> = const { RefCell::new(None) };
    }

    /// Not an error of the system's but a panic, for `start`: a bug in Crucible at that place.
    pub const BUG: i32 = -1;

    /// From now on the `at`-th call fails with this error of the system's, and so does the same call
    /// on the same file after it.
    pub fn start(at: usize, error: i32) {
        PLAN.set(Some(Plan { at, error, ..Plan::default() }));
    }

    /// All calls work again. The ones made since `start`, in words.
    pub fn stop() -> Vec<String> {
        PLAN.take().map(|p| p.seen).unwrap_or_default()
    }

    pub(super) fn planned() -> bool {
        cfg!(debug_assertions) && PLAN.with_borrow(Option::is_some)
    }

    /// Nothing of this is in the released program.
    #[cfg(not(debug_assertions))]
    pub(super) fn pass(_: &'static str, _: &Path) -> io::Result<()> {
        Ok(())
    }

    #[cfg(debug_assertions)]
    pub(super) fn pass(what: &'static str, path: &Path) -> io::Result<()> {
        PLAN.with_borrow_mut(|plan| {
            let Some(p) = plan else { return Ok(()) };
            p.seen.push(format!("{what} {}", path.display()));
            if p.seen.len() == p.at {
                p.failed = Some((what, path.to_path_buf()));
            }
            match &p.failed {
                Some((w, f)) if *w == what && f == path => {
                    assert!(p.error != BUG, "a bug made up for the test");
                    Err(io::Error::from_raw_os_error(p.error))
                }
                _ => Ok(()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_ends_in_time() {
        let began = Instant::now();
        assert_eq!(within(Duration::from_secs(20), || Path::new("/").exists()), Some(true));
        let slow = || std::thread::sleep(Duration::from_secs(20));
        assert_eq!(within(Duration::from_millis(50), slow), None);
        assert!(began.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn a_file_is_saved_whole_or_not_at_all() {
        let dir = crate::test_folder("files-save");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.json");
        save(&file, b"first").unwrap();
        for n in 1..=4 {
            faults::start(n, 112);
            let done = save(&file, b"second, and longer");
            let calls = faults::stop();
            assert_eq!(done.is_err(), n < 4, "{calls:?}");
            assert_eq!(std::fs::read(&file).unwrap(), if n < 4 { &b"first"[..] } else { b"second, and longer" }, "{calls:?}");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is left beside it: {calls:?}");
        }
        // A folder has the name: told at once, not after waiting for it to go away.
        std::fs::create_dir(dir.join("b.json")).unwrap();
        let t0 = Instant::now();
        assert!(save(&dir.join("b.json"), b"x").is_err() && t0.elapsed() < PATIENCE / 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_that_may_be_closed_to_programs_is_named() {
        let dir = crate::test_folder("files-why");
        std::fs::create_dir_all(&dir).unwrap();
        let denied = io::Error::from_raw_os_error(5);
        let there = dir.join("there.txt");
        std::fs::write(&there, "x").unwrap();
        let hint = platform::blocked_hint(&denied).unwrap_or_default();
        assert_eq!(why(&dir.join("new.txt"), &denied).contains("Controlled folder access"), hint.contains("Controlled folder access"));
        assert_eq!(why(&there, &denied), denied.to_string(), "a file that is there is refused for another reason");
        assert_eq!(why(&dir.join("no/new.txt"), &denied), denied.to_string());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
