//! Where a project that was never saved lives (D-042).
//!
//! Most programs let you work first and ask where to save later. Until the first save such a project
//! has a folder of its own, `<per-user folder>\unsaved\<process>-<n>`, made with its first change. It
//! holds the crash journal, as the working folder of a saved project does; the project it began as, if
//! that was not an empty one (`<name>.crucible`); and files the project makes or brings along itself
//! (a recording dragged out of an archive). Saving copies those files into the folder chosen, and this
//! one is removed; so it is when the project is replaced or its changes are dropped.
//!
//! If the program ends any other way, by a crash, a power cut, or Windows restarting for an update, the
//! folder stays, and `project.unsaved` lists it at the next start. It is opened or deleted when the
//! person says so, never by itself. (Until 2026-12-28 the journal began with the first save: an evening's
//! work on a song without a name was gone.)
//!
//! A lock file is held open while the folder is in use. Another Crucible can then tell a folder that
//! was left behind from one whose project is still open.
//!
//! Portability: std only (file locks have been in std since Rust 1.89).

use crate::{LOCK, command, lock_soon};
use crucible_diagnostics::{self as diag, Code, DawError};
use crucible_project as store;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

pub(crate) struct Scratch {
    pub(crate) dir: PathBuf,
    lock: Option<File>,
    /// What is in it is to be offered at the next start: it stays when this goes.
    pub(crate) keep: bool,
}

fn root() -> Result<PathBuf, DawError> {
    Ok(diag::data_dir().ok_or_else(|| DawError::new(Code::JournalOff, "this system has no per-user folder to hold an unsaved project's files"))?.join("unsaved"))
}

impl Scratch {
    pub(crate) fn new() -> Result<Scratch, DawError> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let root = root()?;
        sweep(&root);
        let fail = |dir: &Path, e: &dyn std::fmt::Display| DawError::new(Code::JournalOff, format!("the unsaved project's folder {}: {e}", dir.display()));
        std::fs::create_dir_all(&root).map_err(|e| fail(&root, &e))?;
        loop {
            let dir = root.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            // One that is there is an earlier program's: Windows gives the same numbers out again.
            match std::fs::create_dir(&dir) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                r => r.map_err(|e| fail(&dir, &e))?,
            }
            let lock = match File::create(dir.join(LOCK)) {
                // Another Crucible that starts just now took it for one left behind.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                r => r.map_err(|e| fail(&dir, &e))?,
            };
            lock_soon(&lock).map_err(|e| fail(&dir, &e))?;
            diag::info(format!("the project is not saved yet: until it is, its changes are written down in {}", dir.display()));
            return Ok(Scratch { dir, lock: Some(lock), keep: false });
        }
    }

    /// One that was left behind. Only the folders made here can be named: what is given up is deleted.
    pub(crate) fn left(dir: &Path) -> Result<Scratch, DawError> {
        let refuse = |why: &str| DawError::new(Code::BadArgument, format!("{}: {why}", dir.display()));
        let root = root()?;
        let dir = dir.file_name().map(|n| root.join(n)).filter(|d| store::path_key(d) == store::path_key(dir) && d.is_dir()).ok_or_else(|| refuse("no unsaved project is there; project.unsaved lists them"))?;
        let lock = File::create(dir.join(LOCK)).map_err(|e| refuse(&e.to_string()))?;
        lock_soon(&lock).map_err(|_| DawError::new(Code::ProjectInUse, "another Crucible has this project open"))?;
        Ok(Scratch { dir, lock: Some(lock), keep: true })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Windows removes no folder while a file in it is open.
        drop(self.lock.take());
        if self.keep {
            return diag::info(format!("what was not saved is kept in {}", self.dir.display()));
        }
        // Emptied first: a folder that cannot go just yet must not be offered at the next start.
        let _ = store::clear_journal(&self.dir);
        match std::fs::remove_dir_all(&self.dir) {
            Ok(()) => diag::info(format!("removed the unsaved project's folder {}", self.dir.display())),
            Err(e) => diag::info(format!("the unsaved project's folder {} could not be removed yet ({e}); it is removed the next time one is needed", self.dir.display())),
        }
    }
}

/// The folders whose lock nobody holds.
fn free_folders(root: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).filter(|dir| {
        dir.is_dir()
            && match OpenOptions::new().write(true).open(dir.join(LOCK)) {
                // The handle closes at the end of this arm, before anything is done with the folder.
                Ok(f) => lock_soon(&f).is_ok(),
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            }
    })
}

/// Remove the folders left behind that hold no work.
fn sweep(root: &Path) {
    for dir in free_folders(root) {
        if store::read_journal(&dir).is_ok_and(|j| j.lines.is_empty()) && std::fs::remove_dir_all(&dir).is_ok() {
            diag::info(format!("removed {}, an unsaved project's folder with nothing in it", dir.display()));
        }
    }
}

/// A project that was never saved, whose program ended without a word.
pub(crate) struct Left {
    pub dir: PathBuf,
    pub name: String,
    /// When it was last worked on, in seconds since 1970.
    pub changed: u64,
    pub changes: usize,
}

/// Those there are, the one worked on last first.
pub(crate) fn left() -> Vec<Left> {
    let Ok(root) = root() else { return Vec::new() };
    let mut all: Vec<Left> = free_folders(&root).filter_map(|dir| {
        let journal = store::read_journal(&dir).ok().filter(|j| !j.lines.is_empty())?;
        let changed = store::look(&dir.join(store::JOURNAL_FILE)).map_or(0, |(_, t)| t / 1_000_000_000);
        // The name it was given last, else the one it began with.
        let name = journal.lines.iter().rev().find_map(|l| named_by(l)).or_else(|| Some(store::find(&dir).ok()?.file_stem()?.to_string_lossy().into_owned()));
        Some(Left { name: name.unwrap_or_else(|| "Untitled".into()), changed, changes: journal.changes(), dir })
    }).collect();
    all.sort_by_key(|l| std::cmp::Reverse(l.changed));
    all
}

/// The name a line of the journal gives the project, if it does.
fn named_by(line: &str) -> Option<String> {
    if let Some(name) = store::name_in_change(line) {
        return Some(name);
    }
    let words = command::split_statements(line).ok()?;
    let words = words.first()?;
    (words.first()?.text == "project.rename").then(|| words.last().map(|t| t.text.clone()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_folder_is_kept_and_a_left_one_is_removed() {
        let held = Scratch::new().unwrap();
        // Folders as crashed sessions leave them: a lock file that nobody holds. One has work in it.
        let left = |n: u32, journal: &str| {
            let d = held.dir.with_file_name(format!("{}-left-{n}", std::process::id()));
            std::fs::create_dir_all(d.join("audio")).unwrap();
            File::create(d.join(LOCK)).unwrap();
            std::fs::write(d.join(store::JOURNAL_FILE), journal).unwrap();
            d
        };
        let (empty, work) = (left(1, "!for 0\n"), left(2, "!for 0\ntrack.add --name A\n"));
        let other = Scratch::new().unwrap();
        assert!(held.dir.is_dir(), "a folder still in use is kept");
        assert!(!empty.exists(), "a folder with nothing in it is removed");
        assert!(work.exists(), "a folder that holds work is kept");
        assert!(matches!(Scratch::left(&held.dir), Err(e) if e.code == Code::ProjectInUse));
        for nowhere in [held.dir.parent().unwrap(), &std::env::temp_dir(), &held.dir.join("..").join("..")] {
            assert!(matches!(Scratch::left(nowhere), Err(e) if e.code == Code::BadArgument), "{}", nowhere.display());
        }
        let mut taken = Scratch::left(&work).unwrap();
        taken.keep = false;
        drop(taken);
        assert!(!work.exists());
        let (a, b) = (held.dir.clone(), other.dir.clone());
        drop(held);
        drop(other);
        assert!(!a.exists() && !b.exists(), "dropping removes the folder");
    }
}
