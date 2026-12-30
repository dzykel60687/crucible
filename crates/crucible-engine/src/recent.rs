//! The songs opened and saved last, for the window's menu. One small file of this computer, never part of
//! a song. Only the window keeps it: neither the command line nor a test changes anybody's list.
//!
//! Portability: std file I/O only.

use crate::Engine;
use crate::command::{Args, Effect, Kind, Reply, Spec, req};
use crucible_diagnostics::{self as diag, DawError, files};
use crucible_project as store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MOST: usize = 20;

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "project.recent",
        args: &[],
        help: "The songs opened and saved last in the window, newest first. None of them is looked for.",
        effect: Effect::Read,
        run: |e, _| Ok(listed(e)),
    },
    Spec {
        name: "project.recent_remove",
        args: &[req("file", Kind::Text, "the song's file, as project.recent gives it")],
        help: "Take a song off that list. The song itself is not touched.",
        effect: Effect::System,
        run: project_recent_remove,
    },
];

pub(crate) struct Song {
    file: PathBuf,
    /// When, as the clock showed it.
    at: String,
}

/// The list in this file, newest first. One that cannot be read is empty, and written anew the next time. A line that
/// names no file, but nothing, a drive or a folder, is left out: the window can show nothing of it.
pub(crate) fn read(list: &Path) -> Vec<Song> {
    let Ok(bytes) = std::fs::read(list) else { return Vec::new() };
    let all: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    match all["songs"].as_array().filter(|_| all["version"] == 1) {
        Some(songs) => songs
            .iter()
            .filter_map(|s| Some(Song { file: s["file"].as_str()?.into(), at: s["at"].as_str().unwrap_or_default().into() }))
            .filter(|s| s.file.file_name().is_some())
            .take(MOST)
            .collect(),
        None => {
            diag::info(format!("the list of recent songs cannot be read, so it is empty: {}", list.display()));
            Vec::new()
        }
    }
}

/// Never fails what it is called from: that a song was opened or saved matters more than this list.
fn write(list: &Path, songs: &[Song]) {
    let all: Vec<Value> = songs.iter().map(|s| json!({ "file": s.file, "at": s.at })).collect();
    let text = serde_json::to_string_pretty(&json!({ "version": 1, "songs": all })).unwrap_or_default();
    if let Err(err) = files::save(list, text.as_bytes()) {
        diag::info(format!("the list of recent songs could not be written: {}: {err}", list.display()));
    }
}

/// By the path alone: a drive that is gone takes half a minute to say so.
fn same(a: &Path, b: &Path) -> bool {
    store::path_key(a) == store::path_key(b)
}

/// `file` was opened or saved. `was`: the name it had until this save.
///
/// The list is read again each time, so that two windows lose nothing of each other's.
pub(crate) fn note(list: &Path, file: &Path, was: Option<&Path>) {
    // The command line takes a path as it is typed; tomorrow that would open nothing.
    let full = |f: &Path| std::path::absolute(f).unwrap_or_else(|_| f.to_path_buf());
    let (file, was) = (full(file), was.map(full));
    let mut songs = read(list);
    songs.retain(|s| !same(&s.file, &file) && !was.as_ref().is_some_and(|w| same(&s.file, w)));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
    songs.insert(0, Song { file, at: diag::local_time(now) });
    songs.truncate(MOST);
    write(list, &songs);
}

impl Engine {
    /// Keep the songs opened and saved from now on in this file.
    pub fn keep_recent(&mut self, list: PathBuf) {
        self.recent = Some(list);
    }

    pub(crate) fn note_recent(&self, file: &Path, was: Option<&Path>) {
        if let Some(list) = self.recent.as_ref().filter(|_| !self.replaying) {
            note(list, file, was);
        }
    }
}

/// The song's name. Before format 8 its file was always called project.json, and the folder had the name;
/// a drive has none.
fn name(file: &Path) -> String {
    let old = file.file_name().is_some_and(|n| n == store::PROJECT_FILE);
    let folder = file.parent().filter(|_| old).and_then(Path::file_name);
    folder.or(file.file_stem()).unwrap_or_default().to_string_lossy().into_owned()
}

fn listed(e: &Engine) -> Reply {
    let Some(list) = &e.recent else { return Reply::new("No list is kept here.", json!({ "songs": [] })) };
    let songs = read(list);
    let text = songs.iter().map(|s| format!("{}  {}", s.at, s.file.display())).collect::<Vec<_>>().join("\n");
    let of = |s: &Song| json!({ "file": s.file, "name": name(&s.file), "folder": s.file.parent(), "at": s.at });
    Reply::new(if songs.is_empty() { "No song yet.".into() } else { text }, json!({ "songs": songs.iter().map(of).collect::<Vec<_>>() }))
}

fn project_recent_remove(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let file = Path::new(a.need_text("file")?);
    if let Some(list) = &e.recent {
        let mut songs = read(list);
        songs.retain(|s| !same(&s.file, file));
        write(list, &songs);
    }
    Ok(listed(e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chaos::{Place, ok, run};

    fn names(e: &mut Engine) -> Vec<String> {
        ok(e, "project.recent").data["songs"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn newest_first_and_once() {
        let at = Place::new("recent-order");
        let list = at.0.join("recent.json");
        let mut e = Engine::new();
        e.keep_recent(list.clone());
        assert!(names(&mut e).is_empty());
        for n in ["One", "Two", "Three"] {
            ok(&mut e, &format!("project.new; project.save {}", at.q(n)));
        }
        assert_eq!(names(&mut e), ["Three", "Two", "One"]);
        let first = ok(&mut e, "project.recent").data["songs"][0].clone();
        assert!(Path::new(first["file"].as_str().unwrap()).is_file() && first["folder"].as_str().unwrap().ends_with("Three") && first["at"].as_str().unwrap().len() == 16, "{first}");
        // The same file spelled in another way, and opened as the command line may name it.
        ok(&mut e, &format!("project.open {}", at.q("One/One.crucible").to_uppercase()));
        assert_eq!(names(&mut e).len(), 3);
        ok(&mut e, "project.save");
        assert_eq!(names(&mut e)[0].to_lowercase(), "one");
        // A song that is only made, or asked for and not there, is not on it.
        ok(&mut e, "project.new Four");
        assert!(run(&mut e, &format!("project.open {}", at.q("Nowhere.crucible"))).is_err());
        assert_eq!(names(&mut e).len(), 3);
        // Taken off; the song itself stays. One that is not on it is no error.
        let two = at.0.join("Two/Two.crucible");
        for _ in 0..2 {
            let r = ok(&mut e, &format!("project.recent_remove \"{}\"", two.display()));
            assert_eq!(r.data["songs"].as_array().unwrap().len(), 2);
        }
        assert!(two.is_file());
        for n in 0..30 {
            note(&list, &at.0.join(format!("{n}.crucible")), None);
        }
        assert_eq!((read(&list).len(), names(&mut e)[0].as_str()), (20, "29"));
    }

    #[test]
    fn a_renamed_song_keeps_its_place() {
        let at = Place::new("recent-rename");
        let mut e = Engine::new();
        e.keep_recent(at.0.join("recent.json"));
        ok(&mut e, &format!("project.new; project.save {}; project.rename Better; project.save", at.q("Idea")));
        assert_eq!(names(&mut e), ["Better"], "the file of the old name is gone, and so is its line");
        ok(&mut e, &format!("project.save {}", at.q("Copy/Best.crucible")));
        assert_eq!(names(&mut e), ["Best", "Better"], "after a Save as both are there");
    }

    /// A folder of before format 8: its file is always called project.json, and goes with its first save.
    #[test]
    fn a_song_of_the_old_layout_has_its_folders_name() {
        let at = Place::new("recent-old");
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; project.save {}", at.q("Old Song")));
        ok(&mut e, "project.new");
        let folder = at.0.join("Old Song");
        std::fs::rename(folder.join("Old Song.crucible"), folder.join(store::PROJECT_FILE)).unwrap();
        e.keep_recent(at.0.join("recent.json"));
        ok(&mut e, &format!("project.open {}", at.q("Old Song")));
        assert_eq!(names(&mut e), ["Old Song"]);
        ok(&mut e, "track.add A; project.save");
        assert_eq!(names(&mut e), ["Old Song"], "its old file was moved away");
        assert!(ok(&mut e, "project.recent").data["songs"][0]["file"].as_str().unwrap().ends_with("Old Song.crucible"));
    }

    #[test]
    fn a_broken_list_is_empty() {
        let at = Place::new("recent-broken");
        let list = at.0.join("recent.json");
        for text in ["", "{", "[]", "{\"version\":2,\"songs\":[{\"file\":\"C:/x.crucible\"}]}", "{\"version\":1,\"songs\":7}"] {
            std::fs::write(&list, text).unwrap();
            assert!(read(&list).is_empty(), "{text}");
            note(&list, &at.0.join("a.crucible"), None);
            assert_eq!(read(&list).len(), 1, "and it is begun again");
        }
        // What a later version may add is no reason to lose it.
        std::fs::write(&list, "{\"version\":1,\"more\":1,\"songs\":[{\"file\":\"C:/x.crucible\",\"pinned\":true},{\"at\":\"\"}]}").unwrap();
        assert_eq!(read(&list).len(), 1);
        // A line that names no file is left out, and every other one has a name and a folder: the window's menu
        // is made of them.
        let lines = ["C:/Songs/Good.crucible", "", "C:/", "C:/Songs/..", "E:/project.json"].map(|f| json!({ "file": f, "at": "" }));
        std::fs::write(&list, json!({ "version": 1, "songs": lines }).to_string()).unwrap();
        let mut e = Engine::new();
        e.keep_recent(list.clone());
        assert_eq!(names(&mut e), ["Good", "project"]);
        assert!(ok(&mut e, "project.recent").data["songs"].as_array().unwrap().iter().all(|s| s["folder"].is_string()));
        // One that cannot be written holds up nothing: a folder is in its place.
        let mut e = Engine::new();
        std::fs::create_dir(at.0.join("folder")).unwrap();
        e.keep_recent(at.0.join("folder"));
        ok(&mut e, &format!("project.new; project.save {}", at.q("Song")));
        assert!(names(&mut e).is_empty());
    }

    #[test]
    fn nothing_is_kept_unless_asked() {
        let at = Place::new("recent-none");
        let mut e = Engine::new();
        let r = ok(&mut e, &format!("project.new; project.save {}; project.recent", at.q("Song")));
        assert_eq!((r.text.as_str(), r.data), ("No list is kept here.", json!({ "songs": [] })));
        ok(&mut e, "project.recent_remove x");
    }

    #[test]
    fn copies_and_versions_stay_off() {
        let at = Place::new("recent-copies");
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; project.save {}; track.add A; project.save; track.add B; project.save", at.q("Song")));
        let version = ok(&mut e, "project.versions").data["versions"][0]["file"].as_str().unwrap().to_string();
        e.keep_recent(at.0.join("recent.json"));
        ok(&mut e, &format!("project.open \"{version}\"; project.open {} --as-copy --discard", at.q("Song")));
        assert!(names(&mut e).is_empty());
        // Nor what lies in a temporary folder: a mail's attachment is gone tomorrow.
        let temp = diag::temp_dir().join("crucible-recent-test");
        std::fs::create_dir_all(&temp).unwrap();
        ok(&mut e, &format!("project.save \"{}\"", temp.join("Mail").display()));
        assert!(names(&mut e).is_empty());
        ok(&mut e, "project.new");
        let _ = std::fs::remove_dir_all(crate::side_of(&temp.join("Mail/Mail.crucible")));
        let _ = std::fs::remove_dir_all(&temp);
        ok(&mut e, &format!("project.open {}", at.q("Song")));
        assert_eq!(names(&mut e), ["Song"]);
    }
}
