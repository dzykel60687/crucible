//! `ui.show` and `ui.there`: a file in the system's file manager, and whether one is there at all.
//!
//! Neither waits for the engine, nor longer than a person does: a drive that was pulled out or a share that
//! is gone takes half a minute to say so. Nothing is ever started or opened here, only shown.

use crate::testing;
use crucible_diagnostics::{self as diag, Code, DawError, files};
use crucible_engine::{Reply, command};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

const LOOK: Duration = Duration::from_secs(3);

/// The path after the command, if it is a full one, and the folder it is in.
fn asked(tokens: &[command::Token]) -> Result<(PathBuf, String), DawError> {
    let path = tokens.get(1).and_then(|t| diag::showable(Path::new(&t.text)));
    let path = path.ok_or_else(|| DawError::new(Code::BadArgument, format!("{} needs the full path of a file", tokens[0].text)))?;
    let folder = path.parent().unwrap_or(&path).display().to_string();
    Ok((path, folder))
}

/// `ui.there <path>`: `there`, `gone` or `silent`, and whether at least its folder is there.
pub fn there(tokens: &[command::Token]) -> Result<Reply, DawError> {
    let (path, folder) = asked(tokens)?;
    let found = files::within(LOOK, move || (path.is_file(), path.parent().is_some_and(Path::is_dir)));
    let (state, words) = match found {
        Some((true, _)) => ("there", "It is there.".into()),
        Some((false, true)) => ("gone", format!("It is not in {folder}.")),
        Some((false, false)) => ("gone", format!("{folder} is not there.")),
        None => ("silent", format!("{folder} does not answer.")),
    };
    Ok(Reply::new(words, json!({ "state": state, "folder": found.is_some_and(|f| f.1) })))
}

/// `ui.show <path>`: its folder with the file marked; if it is gone, the nearest folder that is there.
pub fn show(tokens: &[command::Token]) -> Result<Reply, DawError> {
    let (path, folder) = asked(tokens)?;
    let not = |why: String| DawError::new(Code::NotShown, why);
    let Nearest { instead, mark, shown } = files::within(LOOK, move || nearest(&path))
        .ok_or_else(|| not(format!("{folder} does not answer.")))?
        .ok_or_else(|| not(format!("{folder} is not there. If it is on a drive that is not plugged in, plug it in and try again.")))?;
    if !testing::shown(&mark) {
        files::within(Duration::from_secs(5), move || diag::show_in_folder(&mark)).unwrap_or_else(|| Err("it does not answer".into())).map_err(|why| not(format!("{}: the system's file manager could not show it: {why}.", shown.display())))?;
    }
    Ok(Reply::new(format!("Shown: {}", shown.display()), json!({ "shown": shown.to_string_lossy(), "instead": instead })))
}

/// What is shown for a file, whether it is there or not.
struct Nearest {
    shown: PathBuf,
    /// Something in the folder that opens, or the folder itself.
    mark: PathBuf,
    /// The file is not there.
    instead: bool,
}

fn nearest(path: &Path) -> Option<Nearest> {
    let there = path.ancestors().find(|p| p.exists())?;
    let shown = there.ancestors().find(|p| takes(p))?.to_path_buf();
    // A folder opens when something in it is marked. An empty one is marked itself.
    let mark = if shown == path { None } else { std::fs::read_dir(&shown).ok().and_then(|mut all| all.next()?.ok()).map(|f| f.path()).filter(|f| takes(f)) };
    Some(Nearest { instead: there != path, mark: mark.unwrap_or_else(|| shown.clone()), shown })
}

fn takes(path: &Path) -> bool {
    path.to_string_lossy().encode_utf16().count() <= diag::LONGEST_SHOWN
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_or_the_nearest_folder_that_is_there() {
        let root = std::env::temp_dir().join(format!("crucible-show-{}", std::process::id()));
        let songs = root.join("Songs");
        let of = |p: &Path| nearest(p).map(|n| (n.shown, n.mark, n.instead)).unwrap();
        // Long in bytes, not in characters.
        let deep = songs.join("\u{66F2}".repeat(60)).join("\u{66F2}".repeat(30));
        std::fs::create_dir_all(&deep).unwrap();
        let file = deep.join("\u{66F2}.wav");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(of(&file), (file.clone(), file.clone(), false));
        // Gone: its folder, by something in it; and with that gone too, the next one up.
        assert_eq!(of(&deep.join("gone.wav")), (deep.clone(), file.clone(), true));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(of(&file), (deep.clone(), deep.clone(), true), "an empty folder is marked itself");
        assert_eq!(of(&root.join("No/such/a.wav")), (root.clone(), songs, true));
        // Longer than the system's file manager takes: as deep as it goes.
        let long = root.join("a".repeat(200)).join("b".repeat(200));
        std::fs::create_dir_all(&long).unwrap();
        assert_eq!(of(&long).0, root.join("a".repeat(200)));
        // PLATFORM: a drive's letter that no computer of ours has.
        #[cfg(windows)]
        assert!(nearest(Path::new(r"Q:\Songs\a.wav")).is_none() || Path::new(r"Q:\").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
