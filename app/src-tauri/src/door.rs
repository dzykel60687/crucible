//! One Crucible for each person (decided 2026-12-28; docs/12, O5). A second start, which is what a
//! double-click on a project is, hands its file to the Crucible that is open and ends. Until then it
//! opened a second one, which got neither the audio interface nor the keyboards, and took the first
//! one's log away.
//!
//! In the per-user folder: `running.lock`, held for as long as the window is there; `running.pid`,
//! whose it is; `second-start.txt`, the file handed over, taken away by the one that is open. The
//! scan's child never comes here, and the tests have a folder of their own.
//!
//! Portability: std only; the one system call is `let_in_front` in crucible-diagnostics.

use crucible_diagnostics as diag;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const NOTE: &str = "second-start.txt";

/// Before anything else: be the one Crucible, or hand `file` to the one that is there. `None`: that
/// is done, and this program ends. The lock, if there is one, is to be kept.
pub fn enter(file: Option<&Path>) -> Option<Option<File>> {
    let Some(dir) = diag::data_dir() else { return Some(None) };
    enter_at(&dir, file, Duration::from_secs(5), || {
        let text = "Crucible is open already, but it does not answer: it is loading something big, or it hangs.\n\nStart another one beside it? The two cannot use the same audio interface.";
        rfd::MessageDialog::new().set_title("Crucible").set_description(text).set_level(rfd::MessageLevel::Warning).set_buttons(rfd::MessageButtons::YesNo).show() == rfd::MessageDialogResult::Yes
    })
}

fn enter_at(dir: &Path, file: Option<&Path>, patience: Duration, start_all_the_same: impl FnOnce() -> bool) -> Option<Option<File>> {
    let _ = std::fs::create_dir_all(dir);
    let (note, pid) = (dir.join(NOTE), dir.join("running.pid"));
    // A folder that cannot be written is no reason not to start.
    let Ok(lock) = OpenOptions::new().create(true).write(true).truncate(false).open(dir.join("running.lock")) else { return Some(None) };
    let mine = || {
        let _ = std::fs::remove_file(&note); // from a start that nobody answered
        let _ = std::fs::write(&pid, std::process::id().to_string());
    };
    match lock.try_lock() {
        Ok(()) => {
            mine();
            return Some(Some(lock));
        }
        Err(TryLockError::WouldBlock) => {}
        Err(TryLockError::Error(_)) => return Some(None),
    }
    if let Some(p) = std::fs::read_to_string(&pid).ok().and_then(|p| p.parse().ok()) {
        diag::let_in_front(p);
    }
    let file = file.and_then(|f| std::path::absolute(f).ok()).map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    // Written aside and renamed: the other one never reads half a name.
    let aside = dir.join(format!("second-start.{}", std::process::id()));
    if std::fs::write(&aside, file).and_then(|()| std::fs::rename(&aside, &note)).is_err() {
        let _ = std::fs::remove_file(&aside);
        return Some(None);
    }
    let since = Instant::now();
    while note.exists() {
        // It was just closing: this one takes its place.
        if lock.try_lock().is_ok() {
            mine();
            return Some(Some(lock));
        }
        if since.elapsed() > patience {
            let anyway = start_all_the_same();
            // It came free meanwhile and has the file: then that is done, whatever the answer.
            if std::fs::remove_file(&note).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
                return None;
            }
            return anyway.then(|| lock.try_lock().is_ok().then(|| {
                mine();
                lock
            }));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Whether a second start is waiting for an answer.
pub fn knocked() -> bool {
    diag::data_dir().is_some_and(|d| d.join(NOTE).exists())
}

/// What a second start has handed over since the last look: nothing, or that there was one, with its
/// file if it had one. For the thread that would open the file: taking the note is the answer.
pub fn look() -> Option<Option<PathBuf>> {
    look_at(&diag::data_dir()?)
}

fn look_at(dir: &Path) -> Option<Option<PathBuf>> {
    let note = dir.join(NOTE);
    let file = std::fs::read_to_string(&note).ok()?;
    std::fs::remove_file(&note).ok()?;
    Some((!file.is_empty()).then(|| PathBuf::from(file)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_second_start_hands_its_file_over_and_ends() {
        let dir = diag::test_folder("door");
        let never = || panic!("the one that is open answers");
        let first = enter_at(&dir, None, Duration::from_secs(5), never).expect("the first one starts").expect("and holds the lock");
        assert_eq!(look_at(&dir), None);
        let (song, done) = (dir.join("Söng #1; take 2.crucible"), AtomicBool::new(false));
        std::thread::scope(|s| {
            let open = s.spawn(|| {
                let mut had = Vec::new();
                while !done.load(Ordering::Relaxed) {
                    had.extend(look_at(&dir));
                    std::thread::sleep(Duration::from_millis(10));
                }
                had
            });
            assert!(enter_at(&dir, Some(&song), Duration::from_secs(5), never).is_none(), "the second one ends");
            assert!(enter_at(&dir, None, Duration::from_secs(5), never).is_none(), "also without a file");
            done.store(true, Ordering::Relaxed);
            assert_eq!(open.join().unwrap(), [Some(song.clone()), None]);
        });
        // One that hangs: the person says whether to start another.
        let short = Duration::from_millis(120);
        assert!(enter_at(&dir, None, short, || false).is_none());
        assert!(enter_at(&dir, None, short, || true).is_some_and(|l| l.is_none()), "beside it, without the lock");
        assert_eq!(look_at(&dir), None, "nothing is left lying there");
        // One that comes free while the question is there has the file: no other one starts, also with a Yes.
        assert!(enter_at(&dir, Some(&song), short, || look_at(&dir) == Some(Some(song.clone()))).is_none());
        // One that was just closing: the next start is an ordinary one.
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                drop(first);
            });
            assert!(enter_at(&dir, None, Duration::from_secs(5), never).is_some_and(|l| l.is_some()));
        });
    }
}
