//! Which plugin took the program down the last time it was loaded.
//!
//! Plugins run inside Crucible (D-016), so one that crashes while a project opens takes Crucible
//! with it, and until 2026-12-28 it did so again at every try: the project could not be opened any
//! more (`12-known-daw-problems.md` O6). So each plugin has a small file while it is being loaded
//! and for its first seconds after, which says what it was doing. When it has come through, the
//! file goes. One whose writer is no longer there names the plugin, and that plugin is not loaded
//! until the person says so, or its file has been replaced by another. Several plugins that were only
//! making their first sounds are named together: it may have been any of them, or none (the audio
//! driver, somebody in Task Manager).
//!
//! The file is held locked by the program that wrote it, so a second Crucible loading the same
//! plugin at this moment is not taken for a crash.
//!
//! Portability: std only.

use crate::catalog;
use crucible_diagnostics as diag;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// What a plugin does after it was loaded: it is asked for sound for the first time. The one
/// whose turn it is to be loaded is a likelier cause than this.
pub(crate) const FIRST_SOUNDS: &str = "making its first sounds";
/// How long that is watched.
pub(crate) const WATCHED: Duration = Duration::from_secs(5);

#[derive(Serialize, Deserialize)]
struct Note {
    /// The program that wrote it, one run of it.
    run: String,
    class_id: String,
    stamp: (u64, u64),
    doing: String,
    when: String,
}

/// A plugin being loaded. Dropped, it has come through.
pub(crate) struct Loading {
    file: Option<File>,
    path: PathBuf,
    note: Note,
}

fn folder() -> Option<PathBuf> {
    Some(diag::data_dir()?.join("plugin-loading"))
}

/// What is known of a plugin that was at work when its program ended.
#[derive(Debug, PartialEq, Eq)]
pub struct Blame {
    pub doing: String,
    /// So many other plugins were making their first sounds as well, and are as likely as this one.
    pub others: usize,
}

impl Loading {
    pub(crate) fn begin(class_id: &str, bundle: &Path, doing: &str) -> Option<Loading> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        static RUN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let run = RUN.get_or_init(|| format!("{}-{}", diag::file_stamp(), std::process::id())).clone();
        let dir = folder()?;
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!("{run}-{}.json", NEXT.fetch_add(1, Relaxed)));
        let file = OpenOptions::new().create_new(true).read(true).write(true).open(&path).ok()?;
        file.try_lock().ok()?;
        let mut new = Loading { file: Some(file), path, note: Note { run, class_id: class_id.to_uppercase(), stamp: catalog::stamp(bundle), doing: String::new(), when: diag::file_stamp() } };
        new.doing(doing);
        Some(new)
    }

    /// It is at nothing but its first sounds.
    pub(crate) fn only_sounds(&self) -> bool {
        self.note.doing == FIRST_SOUNDS
    }

    pub(crate) fn doing(&mut self, what: &str) {
        self.note.doing = what.to_string();
        if let (Some(f), Ok(text)) = (&mut self.file, serde_json::to_string(&self.note)) {
            // On the disk's side before the plugin is called: a crash of this program loses nothing
            // that was handed to the system.
            let _ = f.seek(SeekFrom::Start(0)).and_then(|_| f.set_len(0)).and_then(|()| f.write_all(text.as_bytes()));
        }
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        // Emptied while it is still held: between letting go and removing it, somebody else may look.
        if let Some(f) = self.file.take() {
            let _ = f.set_len(0);
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The notes nobody holds any more: their writers are gone.
fn left() -> Vec<(PathBuf, Note)> {
    let mut all = Vec::new();
    for path in folder().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten().map(|e| e.path()) {
        let Ok(mut f) = OpenOptions::new().read(true).write(true).open(&path) else { continue };
        if f.try_lock().is_err() {
            continue;
        }
        let mut text = String::new();
        let note = f.read_to_string(&mut text).ok().and_then(|_| serde_json::from_str(&text).ok());
        drop(f);
        match note {
            Some(n) => all.push((path, n)),
            // Nothing is said in it: about to be written or removed by somebody, unless it is old.
            None if path.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a > Duration::from_secs(60))) => drop(std::fs::remove_file(path)),
            None => {}
        }
    }
    all
}

/// Whether this plugin took the program down when it was last loaded, or may have, and what it was
/// doing then.
pub fn blamed(class_id: &str, bundle: &Path) -> Option<Blame> {
    let all = left();
    let mut found = None;
    for (path, n) in all.iter().filter(|(_, n)| n.class_id.eq_ignore_ascii_case(class_id)) {
        let run = || all.iter().map(|(_, o)| o).filter(|o| o.run == n.run && n.doing == FIRST_SOUNDS);
        if run().any(|o| o.doing != FIRST_SOUNDS) || n.stamp != catalog::stamp(bundle) {
            let _ = std::fs::remove_file(path); // another one was at work, or it has been replaced since
        } else {
            let others: HashSet<&str> = run().map(|o| o.class_id.as_str()).filter(|c| !c.eq_ignore_ascii_case(class_id)).collect();
            found = Some(Blame { doing: n.doing.clone(), others: others.len() });
        }
    }
    found
}

/// The person wants it tried again. `together`: and with it all that were left out for the same reason.
pub fn forgive(class_id: &str, together: bool) {
    let all = left();
    let this = |n: &Note| n.class_id.eq_ignore_ascii_case(class_id);
    for (path, n) in &all {
        let with = |o: &Note| this(o) && o.run == n.run && o.doing == FIRST_SOUNDS && n.doing == FIRST_SOUNDS;
        if this(n) || (together && all.iter().any(|(_, o)| with(o))) {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Who is blamed: the one that was at work when its program ended. Not one that is being loaded
    /// now, by this program or another; not one that only happened to be there; not one that has been
    /// replaced since; and none any more once the person said so. Several that all did nothing but make
    /// their first sounds share it, and are let in again together or one by one.
    #[test]
    fn only_the_culprit_is_blamed() {
        let dir = diag::test_folder("suspects");
        std::fs::create_dir_all(&dir).unwrap();
        let bundle = dir.join("a.vst3");
        std::fs::write(&bundle, "one").unwrap();
        // As a program that is gone leaves it: written, and held by nobody.
        let left_by = |run: &str, class: &str, doing: &str| {
            let n = Note { run: run.into(), class_id: class.into(), stamp: catalog::stamp(&bundle), doing: doing.into(), when: String::new() };
            std::fs::write(folder().unwrap().join(format!("{run}-{class}.json")), serde_json::to_string(&n).unwrap()).unwrap();
        };
        let now = Loading::begin("SUSPECT-A", &bundle, "starting").unwrap();
        assert_eq!(blamed("suspect-a", &bundle), None, "it is being loaded at this moment");
        drop(now);
        assert_eq!(blamed("SUSPECT-A", &bundle), None, "it came through");
        left_by("1", "SUSPECT-A", FIRST_SOUNDS);
        left_by("1", "SUSPECT-B", "starting");
        assert_eq!(blamed("SUSPECT-A", &bundle), None, "it played while the other one started");
        let blame = |doing: &str, others| Some(Blame { doing: doing.into(), others });
        assert_eq!(blamed("SUSPECT-B", &bundle), blame("starting", 0));
        assert_eq!(blamed("SUSPECT-B", &bundle), blame("starting", 0), "and stays so");
        forgive("SUSPECT-B", false);
        assert_eq!(blamed("SUSPECT-B", &bundle), None);
        // Two tracks have A, and two others play as well.
        let several = || ["SUSPECT-A", "SUSPECT-B", "SUSPECT-C"].map(|c| left_by("2", c, FIRST_SOUNDS));
        several();
        std::fs::copy(folder().unwrap().join("2-SUSPECT-A.json"), folder().unwrap().join("2-SUSPECT-A2.json")).unwrap();
        assert_eq!(blamed("SUSPECT-A", &bundle), blame(FIRST_SOUNDS, 2));
        forgive("SUSPECT-A", false);
        assert_eq!((blamed("SUSPECT-A", &bundle), blamed("SUSPECT-B", &bundle)), (None, blame(FIRST_SOUNDS, 1)), "chosen by itself");
        several();
        left_by("3", "SUSPECT-D", "starting");
        forgive("SUSPECT-A", true);
        assert_eq!(["SUSPECT-A", "SUSPECT-B", "SUSPECT-C"].map(|c| blamed(c, &bundle)), [None, None, None]);
        assert_eq!(blamed("SUSPECT-D", &bundle), blame("starting", 0), "that was another time");
        forgive("SUSPECT-D", true);
        left_by("4", "SUSPECT-A", FIRST_SOUNDS);
        assert_eq!(blamed("SUSPECT-A", &bundle), blame(FIRST_SOUNDS, 0), "alone it is the likeliest");
        std::fs::write(&bundle, "another version").unwrap();
        assert_eq!(blamed("SUSPECT-A", &bundle), None, "another file has taken its place");
        let _ = std::fs::remove_dir_all(dir);
    }
}
