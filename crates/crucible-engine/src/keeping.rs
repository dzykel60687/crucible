//! No work is ever lost: each way it was, found by reading and by trying, kept as a check
//! (2026-12-28).

use crate::chaos::{Place, level, ok, run, turn_level};
use crate::{Engine, side_of};
use crucible_diagnostics as diag;
use crucible_diagnostics::Code;
use crucible_project as store;
use std::path::Path;

/// The program dies: nothing is tidied up, and the system lets go of its files.
pub(crate) fn crash(mut e: Engine) {
    e.lock = None;
    e.journal = None;
    if let Some(s) = &mut e.scratch {
        s.keep = true;
    }
    e.scratch = None;
    std::mem::forget(e);
}

/// An empty folder in what counts as the system's temporary one. The test removes it.
fn in_temp(name: &str) -> std::path::PathBuf {
    let dir = diag::temp_dir().join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The pitches of all notes in the project, clip by clip.
fn pitches(e: &Engine) -> Vec<u8> {
    e.project().clips.iter().flat_map(|c| match &c.content { store::Content::Midi { notes } => notes.iter().map(|n| n.pitch).collect(), _ => Vec::new() }).collect()
}

/// Until the song has really begun to move: a key pressed before that belongs to no take.
pub(crate) fn rolls(e: &mut Engine) {
    let t0 = std::time::Instant::now();
    while ok(e, "transport.status").data["frame"].as_u64() == Some(0) {
        assert!(t0.elapsed().as_secs() < 10, "the song does not move");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// Until the take has heard this many keys.
pub(crate) fn heard(e: &mut Engine, keys: usize) {
    let t0 = std::time::Instant::now();
    while e.take.as_ref().is_some_and(|t| t.presses() < keys) {
        ok(e, "transport.status");
        let s = ok(e, "transport.status").text;
        assert!(t0.elapsed().as_secs() < 10, "{keys} keys are not heard: {} {s}", e.take.as_ref().map_or(0, |t| t.presses()));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn names(e: &Engine) -> Vec<String> {
    e.project().tracks.iter().map(|t| t.name.clone()).collect()
}

/// The loudest sample of the first beat of an export.
fn loud(e: &mut Engine, at: &Place) -> f32 {
    ok(e, &format!("project.export {} --bits 32f --end 1 --replace", at.q("mix.wav")));
    hound::WavReader::open(at.0.join("mix.wav")).unwrap().samples::<f32>().map(|s| s.unwrap().abs()).fold(0.0, f32::max)
}

/// The project's folder is renamed in Explorer while it is open. Save made the old one again, without a
/// word, and the newest work was in a folder nobody looks into.
#[test]
fn a_folder_that_is_gone_is_not_made_again() {
    let at = Place::new("gone");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}; track.add Two", at.q("Song")));
    std::fs::rename(at.0.join("Song"), at.0.join("Song final")).unwrap();
    let err = run(&mut e, "project.save").expect_err("the folder is gone");
    assert_eq!((err.code.id(), at.files("")), ("E5033", vec!["Song final".to_string()]), "{err}");
    assert!(e.is_dirty());
    // Named by the person, a folder is made as ever; put back, Save works as ever.
    std::fs::rename(at.0.join("Song final"), at.0.join("Song")).unwrap();
    ok(&mut e, "project.save");
    std::fs::rename(at.0.join("Song"), at.0.join("Song final")).unwrap();
    // Nor is it made for a recording dragged out of an archive, which would open the way for Save again.
    let temp = in_temp("gone");
    at.wav("take.wav");
    std::fs::rename(at.0.join("take.wav"), temp.join("take.wav")).unwrap();
    let err = run(&mut e, &format!("audio.import \"{}\"", temp.join("take.wav").display())).expect_err("the folder is gone");
    std::fs::remove_dir_all(&temp).unwrap();
    assert_eq!((err.code.id(), at.files("")), ("E5033", vec!["Song final".to_string()]), "{err}");
    ok(&mut e, &format!("project.save {}", at.q("New/Song")));
    assert!(!e.is_dirty() && at.0.join("New/Song/Song.crucible").is_file());
}

/// A snapshot made by renaming the file, opened, then Save as under the first name in the same folder: the
/// snapshot was deleted. Only a project that was renamed in Crucible moves its file.
#[test]
fn save_as_never_removes_the_file_it_came_from() {
    let at = Place::new("snapshot");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}; project.new", at.q("Song/Song.crucible")));
    std::fs::rename(at.0.join("Song/Song.crucible"), at.0.join("Song/Song v1.crucible")).unwrap();
    ok(&mut e, &format!("project.open {}; track.add Two; project.save {}", at.q("Song/Song v1.crucible"), at.q("Song/Song.crucible")));
    assert_eq!(at.files("Song"), ["Song v1.crucible", "Song.crucible"]);
    assert_eq!(store::load(&at.0.join("Song/Song v1.crucible")).unwrap().project.tracks.len(), 1);
}

/// The settings of one instrument in a project's file, changed there so that the plugin refuses them (as
/// an older version of it does, or one without its sound library).
fn spoil(file: &Path) -> Vec<u8> {
    let mut l = store::load(file).unwrap();
    let bytes = l.states.values_mut().next().unwrap();
    bytes[0] ^= 0xFF;
    let bytes = bytes.clone();
    store::write(&l.project, file, &l.states).unwrap();
    bytes
}

/// A plugin that refuses its saved settings plays its default sound, and the next save wrote that over
/// the only copy there was.
#[test]
fn settings_a_plugin_refuses_are_kept() {
    let at = Place::new("refused");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; instrument.set One \"{}\"", crate::rack::test_synth()));
    turn_level(&e, 1, 0.5);
    ok(&mut e, &format!("project.save {}; project.new", at.q("Song")));
    let file = at.0.join("Song/Song.crucible");
    let saved = spoil(&file);
    let kept = || store::load(&file).unwrap().states.into_values().collect::<Vec<_>>();
    let r = ok(&mut e, &format!("project.open {}", at.q("Song")));
    assert_eq!(level(&e, 1), 1.0, "it has its default sound");
    assert!(r.text.contains("W4006"), "and that is said: {}", r.text);
    assert!(!e.is_dirty(), "nothing was changed");
    ok(&mut e, "track.add Two; project.save");
    assert!(kept() == [saved.clone()], "a save keeps them");
    ok(&mut e, "instrument.clear One; undo; project.save");
    assert!(kept() == [saved.clone()], "and so they are after the instrument was taken off and put back");
    ok(&mut e, &format!("project.save {}", at.q("Copy")));
    assert!(store::load(&at.0.join("Copy")).unwrap().states.into_values().collect::<Vec<_>>() == [saved], "in a copy too");
    // The person chooses another sound: that one counts from now on.
    turn_level(&e, 1, 0.25);
    ok(&mut e, "project.save; track.add Three; project.save; project.new");
    ok(&mut e, &format!("project.open {}", at.q("Copy")));
    assert_eq!((level(&e, 1), e.is_dirty()), (0.25, false));
    e.close();
}

/// The settings went from the project's file to the plugin and back through loose files in the per-user
/// folder. With that disk full, or the folder cleaned out, a save left them out of the project's file.
#[test]
fn settings_do_not_depend_on_the_working_folder() {
    let at = Place::new("loose");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; instrument.set One \"{}\"", crate::rack::test_synth()));
    turn_level(&e, 1, 0.5);
    ok(&mut e, &format!("project.save {}; project.new", at.q("Song")));
    let file = at.0.join("Song/Song.crucible");
    let side = side_of(&file);
    // Nothing can be written there: a file is in the way of the folder.
    let _ = std::fs::remove_dir_all(side.join(store::STATE_DIR));
    std::fs::write(side.join(store::STATE_DIR), "in the way").unwrap();
    ok(&mut e, &format!("project.open {}", at.q("Song")));
    assert_eq!((level(&e, 1), e.is_dirty()), (0.5, false));
    let _ = std::fs::remove_file(side.join(store::STATE_DIR));
    // A plugin this computer does not have, and the folder is cleaned out while the project is open.
    let text = std::fs::read_to_string(&file).unwrap();
    let id = e.project().tracks[0].instrument.as_ref().unwrap().class_id.clone();
    ok(&mut e, "project.new");
    std::fs::write(&file, text.replace(&id, "00000000000000000000000000000BAD")).unwrap();
    let states = store::load(&file).unwrap().states;
    ok(&mut e, &format!("project.open {}", at.q("Song")));
    let _ = std::fs::remove_dir_all(side.join(store::STATE_DIR));
    ok(&mut e, "track.add Two; project.save");
    assert!(!states.is_empty() && store::load(&file).unwrap().states == states);
    e.close();
}

/// A recording dragged out of an archive or a mail is in the system's temporary folder, and gone when the
/// other program closes.
#[test]
fn a_file_from_the_temporary_folder_is_brought_along() {
    let at = Place::new("from-temp");
    let temp = diag::temp_dir().join(format!("from-temp-{}", std::process::id()));
    std::fs::create_dir_all(&temp).unwrap();
    at.wav("take.wav");
    std::fs::rename(at.0.join("take.wav"), temp.join("take.wav")).unwrap();
    let mut e = Engine::new();
    let r = ok(&mut e, &format!("project.new; track.add One; audio.import \"{}\"", temp.join("take.wav").display()));
    std::fs::remove_dir_all(&temp).unwrap(); // the archive program is closed
    ok(&mut e, &format!("clip.place One 0 \"{}\"", r.data["source"].as_str().unwrap()));
    assert!(loud(&mut e, &at) > 0.05);
    ok(&mut e, &format!("project.save {}", at.q("Song")));
    assert_eq!(at.files("Song"), ["Song.crucible", "take.wav"]);
    assert!(loud(&mut e, &at) > 0.05);
}

/// A crash, and then the project's folder has another path: moved, or the stick has another letter.
/// The unsaved changes were on the disk, and nobody said so.
#[test]
fn a_crash_is_recovered_under_another_path() {
    let at = Place::new("moved");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.tempo 93.5; project.save {}; track.add Two", at.q("Song")));
    let old_side = e.side().unwrap();
    crash(e);
    std::fs::rename(at.0.join("Song"), at.0.join("Elsewhere")).unwrap();
    let mut e = Engine::new();
    let r = ok(&mut e, &format!("project.open {}", at.q("Elsewhere")));
    assert_eq!((names(&e), r.data["recovered"].as_u64()), (vec!["One".to_string(), "Two".into()], Some(1)), "{}", r.text);
    // They belong to this path now: a second crash finds them here.
    crash(e);
    let mut e = Engine::new();
    ok(&mut e, &format!("project.open {}", at.q("Elsewhere")));
    assert_eq!(names(&e).len(), 2);
    let _ = std::fs::remove_dir_all(old_side);
}

/// Stems of one session exported to one folder for each mix: same names, same length. Finding the first
/// one gave its file to the other clip as well.
#[test]
fn a_found_file_is_not_given_to_two_clips() {
    let at = Place::new("locate");
    for d in ["old/Mix1", "old/Mix2", "old/Mix2/more"] {
        std::fs::create_dir_all(at.0.join(d)).unwrap();
    }
    let files = [at.wav("old/Mix1/Vocals.wav"), at.wav("old/Mix2/Vocals.wav"), at.wav("old/Mix2/more/Bass.wav")];
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {}; clip.place One 4 {}; clip.place One 8 {}", files[0], files[1], files[2]));
    std::fs::rename(at.0.join("old"), at.0.join("gone")).unwrap();
    ok(&mut e, &format!("project.save {}; project.open {}", at.q("Song"), at.q("Song")));
    let gone = format!("\"{}\"", store::audio_files(e.project())[0]); // as the project names it
    // Only Mix1 is there again.
    std::fs::create_dir_all(at.0.join("new/Mix1")).unwrap();
    std::fs::copy(at.0.join("gone/Mix1/Vocals.wav"), at.0.join("new/Mix1/Vocals.wav")).unwrap();
    let r = ok(&mut e, &format!("audio.locate {} {}", gone, at.q("new/Mix1/Vocals.wav")));
    assert_eq!((r.data["found"].as_u64(), r.data["missing"].as_array().map(Vec::len)), (Some(1), Some(2)), "{}", r.text);
    // All of it: the folders that moved together are found together, the one inside another too.
    ok(&mut e, "undo");
    std::fs::create_dir_all(at.0.join("new/Mix2/more")).unwrap();
    for f in ["Mix2/Vocals.wav", "Mix2/more/Bass.wav"] {
        std::fs::copy(at.0.join("gone").join(f), at.0.join("new").join(f)).unwrap();
    }
    let r = ok(&mut e, &format!("audio.locate {} {}", gone, at.q("new/Mix1/Vocals.wav")));
    let used: Vec<String> = store::audio_files(e.project()).into_iter().map(|f| f.replace('\\', "/").split("/new/").nth(1).unwrap_or("?").to_string()).collect();
    assert_eq!(used, ["Mix1/Vocals.wav", "Mix2/Vocals.wav", "Mix2/more/Bass.wav"], "{}", r.text);
}

/// The commonest place for a song is the folder its recordings are in.
#[test]
fn a_project_can_be_saved_where_its_recordings_are() {
    let at = Place::new("demo");
    std::fs::create_dir_all(at.0.join("Demo/takes")).unwrap();
    std::fs::write(at.0.join("Demo/desktop.ini"), "x").unwrap();
    let (one, two) = (at.wav("Demo/one.wav"), at.wav("Demo/takes/two.wav"));
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {one}; clip.place One 4 {two}"));
    ok(&mut e, &format!("project.save {} --copy-audio", at.q("Demo/Demo.crucible")));
    // What is in the project's folder is there already, however deep: nothing is copied twice.
    assert_eq!(at.files("Demo"), ["Demo.crucible", "desktop.ini", "one.wav", "takes"]);
    assert!(std::fs::read_to_string(at.0.join("Demo/Demo.crucible")).unwrap().contains("\"takes/two.wav\""));
}

/// Files of other programs have the names an old Crucible used: a save moved them away.
#[test]
fn a_save_moves_nothing_that_is_not_ours() {
    let at = Place::new("foreign");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}", at.q("Song")));
    std::fs::create_dir(at.0.join("Song/cache")).unwrap();
    std::fs::write(at.0.join("Song/project.json"), "another program's").unwrap();
    ok(&mut e, "track.add Two; project.save");
    assert_eq!(at.files("Song"), ["Song.crucible", "cache", "project.json"]);
}

/// A crash journal with a byte that is no text counted as empty: nothing was said, and the next save
/// emptied it.
#[test]
fn a_journal_with_a_bad_byte_gives_what_it_can() {
    let at = Place::new("bad-byte");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; project.save {}; track.add One; track.add Two; track.add Three", at.q("Song")));
    let side = e.side().unwrap();
    crash(e);
    let journal = side.join(store::JOURNAL_FILE);
    let mut bytes = std::fs::read(&journal).unwrap();
    let n = bytes.windows(3).position(|w| w == b"Two").unwrap();
    bytes[n] = 0xE4;
    std::fs::write(&journal, &bytes).unwrap();
    let mut e = Engine::new();
    let r = ok(&mut e, &format!("project.open {}", at.q("Song")));
    assert!(names(&e)[0] == "One" && r.data["pending"] == 3, "{}", r.text);
}

/// A crash journal of the version before holds the project with that version's number. The song went on
/// under it, and a muted clip was saved in a file the older version opens and plays aloud.
#[test]
fn a_journal_of_the_version_before_makes_no_file_of_it() {
    let at = Place::new("old-number");
    let wav = at.wav("take.wav");
    let begin = |song: &str, to: u32| {
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; track.add One; project.save {}; clip.place One 0 {wav}", at.q(song)));
        let journal = e.side().unwrap().join(store::JOURNAL_FILE);
        crash(e);
        let lines = std::fs::read_to_string(&journal).unwrap();
        let (now, then) = (format!("\"format\":{}", store::FORMAT), format!("\"format\":{to}"));
        assert!(lines.contains(&now), "{lines}");
        std::fs::write(&journal, lines.replace(&now, &then)).unwrap();
        let mut e = Engine::new();
        let r = ok(&mut e, &format!("project.open {}", at.q(song)));
        (e, r.text)
    };
    let (mut e, said) = begin("Before", store::FORMAT - 1);
    assert_eq!(e.project().clips.len(), 1, "{said}");
    ok(&mut e, "clip.mute #1; project.save");
    let file = std::fs::read_to_string(at.0.join("Before/Before.crucible")).unwrap();
    assert!(file.contains(&format!("\"format\": {}", store::FORMAT)) && file.contains("\"mute\": true"), "{file}");
    // One of a later version holds what this one does not know: it is kept beside, not half understood.
    let (e, said) = begin("After", store::FORMAT + 1);
    assert!(e.project().clips.is_empty() && said.contains("W5010") && said.contains("newer Crucible"), "{said}");
}

/// A sync program or a virus scanner has the file for a moment, just when it is to be replaced.
#[test]
fn a_file_that_is_busy_for_a_moment_is_waited_for() {
    let at = Place::new("busy");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {wav}; project.save {}; track.add Two", at.q("Song")));
    let briefly = |file: std::path::PathBuf| {
        let held = diag::hold_for_test(&file).unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            drop(held);
        })
    };
    let t = briefly(at.0.join("Song/Song.crucible"));
    ok(&mut e, "project.save");
    t.join().unwrap();
    assert_eq!(store::load(&at.0.join("Song")).unwrap().project.tracks.len(), 2);
    assert_eq!(at.files("Song"), ["Song.crucible"]);
    assert_eq!(ok(&mut e, "project.versions").data["versions"].as_array().map(Vec::len), Some(1), "what it held is kept as well");
    // The mix is finished, and then its name is not to be had: until now the mix was thrown away.
    ok(&mut e, &format!("project.export {}", at.q("mix.wav")));
    let t = briefly(at.0.join("mix.wav"));
    ok(&mut e, &format!("project.export {} --replace", at.q("mix.wav")));
    t.join().unwrap();
}

/// Another program has the mix's name and keeps it: the finished mix is beside it.
#[test]
fn a_finished_export_is_never_thrown_away() {
    let at = Place::new("kept-mix");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {wav}; project.export {}", at.q("mix.wav")));
    let good = std::fs::read(at.0.join("mix.wav")).unwrap();
    // It is taken while the mix is made: from the second call on, the first being the look beforehand.
    diag::files::faults::start(0, 0);
    ok(&mut e, &format!("project.export {} --replace", at.q("mix.wav")));
    let calls = diag::files::faults::stop();
    let rename = calls.iter().position(|c| c.starts_with("rename")).unwrap() + 1;
    diag::files::faults::start(rename, 32);
    let r = ok(&mut e, &format!("project.export {} --replace", at.q("mix.wav")));
    diag::files::faults::stop();
    assert!(r.text.contains("W5034") && r.data["file"].as_str().unwrap().ends_with("mix 2.wav"), "{}", r.text);
    assert_eq!(at.files(""), ["mix 2.wav", "mix.wav", "take.wav"]);
    assert!(std::fs::read(at.0.join("mix.wav")).unwrap() == good && std::fs::read(at.0.join("mix 2.wav")).unwrap() == good);
}

/// Work on a song that has no name yet, and the program or Windows goes: it was all gone. Now it is offered
/// at the next start, and only then opened or deleted.
#[test]
fn a_project_never_saved_is_offered_after_a_crash() {
    let at = Place::new("never-saved");
    let wav = at.wav("take.wav");
    let synth = crate::rack::test_synth();
    // Only this run's own: others make such folders at the same time.
    let named = |n: u32| format!("Nameless {n} of {}", std::process::id());
    let mine = |e: &mut Engine, n: u32| {
        let all = ok(e, "project.unsaved").data["unsaved"].as_array().unwrap().clone();
        all.into_iter().filter(|u| u["name"] == named(n)).collect::<Vec<_>>()
    };
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new \"{}\"", named(1)));
    assert!(e.work().is_none(), "nothing is written before there is a change");
    ok(&mut e, &format!("project.tempo 91; track.add Keys; instrument.set Keys \"{synth}\"; clip.place Keys 4 {wav}; track.add Gone; undo; redo; project.rename \"{}\"; clip.move 1 --by 1", named(2)));
    let end = e.project().clone();
    let mut other = Engine::new();
    assert!(mine(&mut other, 2).is_empty(), "it is open, so it is not offered");
    crash(e);
    let left = mine(&mut other, 2);
    assert_eq!((left.len(), left[0]["changes"].as_u64()), (1, Some(9)), "{left:?}");
    assert!(left[0]["changed_unix"].as_u64().unwrap() > 1_700_000_000);
    let folder = left[0]["folder"].as_str().unwrap().to_string();
    // Never into another project unasked, and never over unsaved work.
    ok(&mut other, "track.add Mine");
    assert_eq!(run(&mut other, &format!("project.recover \"{folder}\"")).unwrap_err().code, Code::UnsavedChanges);
    let r = ok(&mut other, &format!("project.recover \"{folder}\" --discard"));
    assert!(*other.project() == end && other.is_dirty() && other.file().is_none(), "{}", r.text);
    assert_eq!((r.data["recovered"].as_u64(), r.data["pending"].as_u64()), (Some(9), Some(9)));
    ok(&mut other, "undo; redo");
    // A second crash loses nothing either; and a save takes it out of the list.
    ok(&mut other, "track.add After");
    let end = other.project().clone();
    crash(other);
    let mut e = Engine::new();
    ok(&mut e, &format!("project.recover \"{folder}\""));
    assert!(*e.project() == end);
    ok(&mut e, &format!("project.save {}", at.q("Song")));
    crash(e);
    let mut e = Engine::new();
    assert!(mine(&mut e, 2).is_empty() && !Path::new(&folder).exists());
    // Windows shuts down: nobody was asked. And told to go, it goes.
    ok(&mut e, &format!("project.rename \"{}\"; track.add One", named(3)));
    e.keep_unsaved();
    e.close();
    drop(e);
    let mut e = Engine::new();
    let left = mine(&mut e, 3);
    assert_eq!(left.len(), 1);
    ok(&mut e, &format!("project.forget \"{}\"", left[0]["folder"].as_str().unwrap()));
    assert!(mine(&mut e, 3).is_empty());
    for nowhere in [at.q("Song"), "\"\"".into(), "\"../unsaved\"".into()] {
        assert!(run(&mut e, &format!("project.forget {nowhere}")).is_err(), "{nowhere}");
    }
    assert_eq!(at.files("Song").len(), 1);
    // Changes that were dropped are gone, and so are those that came to nothing.
    ok(&mut e, &format!("project.rename \"{}\"; project.new --discard; track.add One; undo", named(4)));
    e.keep_unsaved();
    e.close();
    assert!(mine(&mut Engine::new(), 4).is_empty());
}

/// A plugin takes the program along in the middle of a take. What was played was in memory only.
#[test]
fn a_take_that_was_running_comes_back() {
    let at = Place::new("take");
    let synth = crate::rack::test_synth();
    for saved in [true, false] {
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new \"Take {saved}\"; track.add Keys; instrument.set Keys \"{synth}\""));
        if saved {
            ok(&mut e, &format!("project.save {}", at.q("Song")));
        }
        ok(&mut e, "transport.record");
        rolls(&mut e);
        let presses = |e: &mut Engine, n: usize| {
            let t0 = std::time::Instant::now();
            while e.take.as_ref().unwrap().presses() < n {
                ok(e, "transport.status");
                assert!(t0.elapsed().as_secs() < 10, "the key is not heard");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        ok(&mut e, "instrument.note Keys 60 --velocity 90");
        presses(&mut e, 1);
        ok(&mut e, "instrument.note Keys 60 --off; track.add More");
        ok(&mut e, if saved { "project.save" } else { "track.add Another" }); // the journal begins again in the middle
        ok(&mut e, "instrument.note Keys 64 --velocity 80");
        presses(&mut e, 2);
        let side = e.side().unwrap();
        // Within a second it is written down, also when nobody asks for anything: a minimised window.
        let t0 = std::time::Instant::now();
        while !std::fs::read_to_string(side.join(store::JOURNAL_FILE)).unwrap().contains(":64:80,") {
            if saved {
                ok(&mut e, "transport.status");
            } else {
                e.tend();
            }
            assert!(t0.elapsed().as_secs_f64() < 3.0, "not written down");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        crash(e);
        let mut e = Engine::new();
        let open = if saved { format!("project.open {}", at.q("Song")) } else { format!("project.recover \"{}\"", side.display()) };
        for time in 1..=2 {
            let r = ok(&mut e, &open);
            let notes: Vec<u8> = e.project().clips.iter().flat_map(|c| match &c.content { store::Content::Midi { notes } => notes.iter().map(|n| n.pitch).collect(), _ => Vec::new() }).collect();
            assert_eq!((notes, e.project().clips.len()), (vec![60, 64], 1), "saved {saved}, time {time}: {}", r.text);
            assert!(time == 2 || r.text.contains("2 notes on Keys came back") && r.data["take"].as_str().is_some_and(|t| r.text.contains(t)), "{}", r.text);
            assert!(e.is_dirty());
            // It is a change like any other now: a second crash brings back the clip, not the take again.
            crash(std::mem::take(&mut e));
        }
        ok(&mut e, &open);
        ok(&mut e, "undo");
        assert!(e.project().clips.is_empty(), "one undo step");
        ok(&mut e, "project.new --discard");
        e.close();
    }
}

/// The first thing done in a song out of a ZIP file is a take, on two instruments: it begins the journal, and
/// what the second one had heard by then was not in it.
#[test]
fn a_take_that_begins_the_journal_is_whole() {
    let temp = in_temp("first-take");
    let mut e = Engine::new();
    let synth = crate::rack::test_synth();
    ok(&mut e, &format!("project.new; track.add A; instrument.set A \"{synth}\"; track.add B; instrument.set B \"{synth}\""));
    store::write(&e.project, &temp.join("Song.crucible"), &store::States::new()).unwrap();
    ok(&mut e, &format!("project.open \"{}\" --discard; track.live A; track.live B; transport.record", temp.join("Song.crucible").display()));
    rolls(&mut e);
    ok(&mut e, "instrument.note A 60; instrument.note B 72");
    heard(&mut e, 2);
    crate::record::write_down(&mut e, false);
    ok(&mut e, "instrument.note A 61; instrument.note B 73");
    heard(&mut e, 4);
    crate::record::write_down(&mut e, false);
    let side = e.side().unwrap();
    crash(e);
    let mut e = Engine::new();
    let r = ok(&mut e, &format!("project.recover \"{}\"", side.display()));
    assert_eq!(pitches(&e), [60, 61, 72, 73], "{}", r.text);
    ok(&mut e, "project.new --discard");
    e.close();
    std::fs::remove_dir_all(&temp).unwrap();
}

/// The disk Windows is on fills up in the middle of a session: the crash journal stopped there for good,
/// and only the log knew.
#[test]
fn a_journal_that_stopped_goes_on_and_holds_everything() {
    use diag::files::faults;
    let at = Place::new("stopped");
    for saved in [true, false] {
        let mut e = Engine::new();
        ok(&mut e, "project.new Full; track.add One");
        if saved {
            ok(&mut e, &format!("project.save {}", at.q("Song")));
        }
        ok(&mut e, "track.add Two");
        let side = e.side().unwrap();
        faults::start(1, 112);
        let r = ok(&mut e, "track.add Three");
        assert!(r.text.contains("W5024") && r.text.contains("os error 112"), "{}", r.text);
        assert!(e.sync(None)["journal_off"].is_string());
        assert!(!ok(&mut e, "track.add Four").text.contains("W5024"), "said once");
        faults::stop();
        let before = store::pending_journal(&side);
        assert!(before.iter().any(|l| l.contains("Two")), "what was in it stays until the new one is whole: {before:?}");
        ok(&mut e, "undo; track.add Five; undo; redo");
        let state = e.sync(None);
        assert!(state["journal"] == true && state["journal_off"].is_null());
        let end = e.project().clone();
        assert_eq!(names(&e), ["One", "Two", "Three", "Five"]);
        crash(e);
        let mut e = Engine::new();
        let r = ok(&mut e, &if saved { format!("project.open {}", at.q("Song")) } else { format!("project.recover \"{}\"", side.display()) });
        assert!(*e.project() == end, "{}", r.text);
        ok(&mut e, "project.new --discard");
        e.close();
    }
}

/// Every save keeps what the file held before, also when it was somebody else's.
#[test]
fn an_older_version_opens_as_a_new_project() {
    let at = Place::new("older");
    let mut e = Engine::new();
    let take = at.wav("take.wav");
    std::fs::create_dir(at.0.join("Song")).unwrap();
    std::fs::rename(at.0.join("take.wav"), at.0.join("Song/take.wav")).unwrap();
    let take = take.replace("take.wav", "Song/take.wav");
    ok(&mut e, &format!("project.new; track.add One; instrument.set One \"{}\"; clip.place One 0 {take}", crate::rack::test_synth()));
    turn_level(&e, 1, 0.5);
    ok(&mut e, &format!("project.save {}; project.save", at.q("Song")));
    turn_level(&e, 1, 0.25);
    ok(&mut e, "track.remove One; project.save; project.rename Better; project.save");
    assert_eq!(at.files("Song"), ["Better.crucible", "take.wav"]);
    let all = ok(&mut e, "project.versions").data["versions"].as_array().unwrap().clone();
    assert_eq!(all.len(), 2, "with its name its older versions moved: {all:?}");
    assert!(all[0]["saved_unix"].as_u64() > all[1]["saved_unix"].as_u64() && all[1]["size"].as_u64().unwrap() > 100);
    let r = ok(&mut e, &format!("project.open \"{}\"", all[1]["file"].as_str().unwrap()));
    assert_eq!((e.project().name.as_str(), names(&e).len(), level(&e, 1)), ("Better", 1, 0.5), "{}", r.text);
    assert!(e.is_dirty() && e.file().is_none(), "a new project, not saved yet");
    assert!(loud(&mut e, &at) > 0.05, "its recording is found where the project is");
    // It cannot get in the way of the project it came from, and a crash does not lose it.
    ok(&mut e, "track.add Two");
    let side = e.side().unwrap();
    crash(e);
    let mut e = Engine::new();
    ok(&mut e, &format!("project.recover \"{}\"", side.display()));
    assert_eq!((names(&e), level(&e, 1)), (vec!["One".to_string(), "Two".into()], 0.5));
    assert_eq!(run(&mut e, &format!("project.save {}", at.q("Song/Better.crucible"))).unwrap_err().code, Code::FileExists);
    // Any project opens as a copy.
    ok(&mut e, &format!("project.open {} --as-copy --discard", at.q("Song/Better.crucible")));
    assert!(e.is_dirty() && e.file().is_none() && names(&e).is_empty());
    e.close();
    // A version that cannot be kept does not hold up the save.
    let mut e = Engine::new();
    ok(&mut e, &format!("project.open {}; track.add New", at.q("Song/Better.crucible")));
    let dir = e.side().unwrap().join("versions");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::write(&dir, "in the way").unwrap();
    let r = ok(&mut e, "project.save");
    assert!(r.text.contains("W5036") && !e.is_dirty(), "{}", r.text);
    // Everything was saved: the window asks before it closes on a save that left something out.
    assert_eq!((r.data["problems"].as_array().map(Vec::len), r.data["notes"].as_array().map(Vec::len)), (Some(0), Some(1)), "{}", r.data);
    std::fs::remove_file(&dir).unwrap();
}

/// A double-click on a project inside a ZIP file: Windows unpacks it into a temporary folder, and Save put
/// hours of work there. It comes up as a song not saved yet: Save asks for a folder, and what a crash leaves
/// of it is offered at the next start. (It was in a journal for a file nobody would open again.)
#[test]
fn a_project_opened_out_of_an_archive_asks_for_a_folder() {
    let at = Place::new("unpacked");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {wav}; project.save {} --copy-audio; project.new", at.q("Song")));
    let temp = diag::temp_dir().join(format!("unpacked-{}", std::process::id()));
    std::fs::create_dir_all(temp.parent().unwrap()).unwrap();
    std::fs::rename(at.0.join("Song"), &temp).unwrap();
    std::fs::remove_file(at.0.join("take.wav")).unwrap();
    let r = ok(&mut e, &format!("project.open \"{}\"", temp.join("Song.crucible").display()));
    assert!(r.data["temporary"] == true && r.text.contains("ZIP"), "{}", r.text);
    assert!(e.folder().is_none() && e.sync(None)["folder"].is_null(), "nobody is led back to that folder");
    assert!(!e.is_dirty() && e.work().is_none(), "listened to and closed, there is nothing to ask and nothing to keep");
    ok(&mut e, "track.add Two");
    assert!(run(&mut e, "project.save").is_err() && e.is_dirty(), "Save asks for a folder");
    let (side, now) = (e.side().unwrap(), e.project().clone());
    crash(e);
    let mut e = Engine::new();
    assert!(ok(&mut e, "project.unsaved").text.contains(&side.display().to_string()), "offered at the next start");
    ok(&mut e, &format!("project.recover \"{}\"", side.display()));
    assert!(*e.project() == now);
    ok(&mut e, &format!("project.save {}; track.add Three; project.save", at.q("Mine")));
    std::fs::remove_dir_all(&temp).unwrap();
    assert_eq!(at.files("Mine"), ["Song.crucible", "take.wav"], "its recordings came along");
    assert!(loud(&mut e, &at) > 0.05);
    e.close();
}

/// Somebody names the temporary folder himself: it is his to say, and he is told what it is, at every save.
/// From then on the song is one like any other, there too: what a crash leaves of it comes back, and its
/// older versions are in reach, also by another path to it. (Windows gives that folder in a short form too.)
#[test]
fn a_save_into_a_temporary_folder_is_said() {
    let temp: std::path::PathBuf = in_temp("chosen").components().collect(); // one kind of slash, for the link
    let mut e = Engine::new();
    let song = temp.join("Song");
    let line = format!("project.new; track.add One; project.save \"{}\"", song.display());
    for line in [line.as_str(), "track.add Two; project.save"] {
        let r = ok(&mut e, line);
        assert!(r.data["temporary"] == true && r.data["notes"][0].as_str().is_some_and(|n| n.contains("temporary folder")), "{}", r.text);
        assert_eq!(r.data["problems"].as_array().map(Vec::len), Some(0), "all of it was saved");
    }
    ok(&mut e, "track.add Three");
    crash(e);
    let link = temp.join("link");
    diag::link_for_test(&song, &link).unwrap();
    let mut sides = Vec::new();
    for (path, came_back, older) in [(&song, 1, 2), (&link, 0, 3), (&song, 0, 3)] {
        let mut e = Engine::new();
        let r = ok(&mut e, &format!("project.open \"{}\"", path.display()));
        assert_eq!((names(&e).len(), r.data["recovered"].as_u64(), e.folder()), (3, Some(came_back), Some(&**path)), "{}", r.text);
        assert!(r.data["temporary"] == true && r.text.contains("temporary folder") && !r.text.contains("ZIP"), "{}", r.text);
        ok(&mut e, "project.save");
        assert_eq!(ok(&mut e, "project.versions").data["versions"].as_array().map(Vec::len), Some(older), "{}", path.display());
        sides.push(e.side().unwrap());
        e.close();
    }
    std::fs::remove_dir(&link).unwrap();
    std::fs::remove_dir_all(&temp).unwrap();
    for side in &sides[..2] {
        std::fs::remove_dir_all(side).unwrap();
    }
}

/// A loop dragged out of an archive into a song not saved yet, then cut, removed or undone, then the first
/// save: the song's own folder went, and with it the only copy of the loop. Pasted or brought back it was
/// red and silent.
#[test]
fn the_first_save_keeps_what_undo_and_the_clipboard_use() {
    for (gone, back) in [("edit.cut 1", "edit.paste One 0"), ("clip.remove 1", "undo"), ("undo", "redo")] {
        let at = Place::new("cut-then-saved");
        let temp = in_temp("cut-then-saved");
        at.wav("loop.wav");
        std::fs::rename(at.0.join("loop.wav"), temp.join("loop.wav")).unwrap();
        let mut e = Engine::new();
        let r = ok(&mut e, &format!("project.new; track.add One; audio.import \"{}\"", temp.join("loop.wav").display()));
        std::fs::remove_dir_all(&temp).unwrap(); // the archive program is closed
        ok(&mut e, &format!("clip.place One 0 \"{}\"; {gone}; project.save {}", r.data["source"].as_str().unwrap(), at.q("Song")));
        assert!(e.scratch.is_none(), "its own folder is gone");
        ok(&mut e, back);
        assert!(crate::audio::missing(e.project(), &e.sources).is_empty() && loud(&mut e, &at) > 0.05, "after {gone}, {back}");
        assert_eq!(at.files("Song"), ["Song.crucible", "loop.wav"]);
        ok(&mut e, "project.save");
        e.close();
    }
}

/// Closed with nothing unsaved, and the next opening told of a crash and of changes that came back, with
/// nothing to undo and nothing to save: a clip that was copied, or an edit and its undo, was in the journal.
#[test]
fn a_song_closed_with_nothing_unsaved_opens_without_a_word() {
    let at = Place::new("nothing-unsaved");
    let open = format!("project.open {}", at.q("Song"));
    let theirs = || {
        let l = store::load(&at.0.join("Song")).unwrap();
        store::write(&store::Project { tempo_bpm: l.project.tempo_bpm + 1.0, ..l.project }, &l.file, &l.states).unwrap();
    };
    for (n, done) in ["edit.copy 1", "track.add Two; undo", "track.gain One -3; track.gain One 0"].into_iter().enumerate() {
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; track.add One; clip.add One 0 4; project.save {} --replace; {done}", at.q("Song")));
        let side = e.side().unwrap();
        assert!(!e.is_dirty() && !store::pending_journal(&side).is_empty(), "{done}");
        e.close();
        assert!(store::pending_journal(&side).is_empty(), "{done}");
        // Saved on another computer meanwhile, nothing was left out of it.
        theirs();
        let mut e = Engine::new();
        let r = ok(&mut e, &open);
        assert!(!r.text.contains("W5010") && r.data["pending"] == 0, "{done}: {}", r.text);
        // Crashed instead: there is nothing to tell either.
        ok(&mut e, done);
        crash(e);
        let mut e = Engine::new();
        let r = ok(&mut e, &open);
        assert!(!r.text.contains("unsaved change") && r.data["pending"] == 0 && !e.is_dirty(), "{done}: {}", r.text);
        if n == 0 {
            crash(e);
            theirs();
            e = Engine::new();
            let r = ok(&mut e, &open);
            assert!(!r.text.contains("W5010"), "{}", r.text);
        }
        e.close();
    }
    // What is unsaved stays there, when nobody was asked: Windows shuts down. A copied clip is no change.
    let mut e = Engine::new();
    ok(&mut e, &format!("{open}; edit.copy 1; track.add Kept"));
    e.keep_unsaved();
    e.close();
    let mut e = Engine::new();
    let r = ok(&mut e, &open);
    assert_eq!((names(&e).len(), r.data["pending"].as_u64(), r.data["recovered"].as_u64()), (2, Some(1), Some(1)), "{}", r.text);
    e.close();
}

/// A bug of Crucible's own, met while the work of a crash is brought back. The crash journal stayed off for
/// the rest of the session, and nothing said so: the next crash took everything.
#[test]
fn a_bug_during_a_recovery_does_not_stop_the_journal() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let at = Place::new("bug-in-recovery");
    let synth = crate::rack::test_synth();
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}", at.q("Song")));
    ok(&mut e, &format!("track.add Two; instrument.set Two \"{synth}\"; track.add Three; track.add Four"));
    let (side, all) = (e.side().unwrap(), names(&e));
    crash(e);
    let journal = std::fs::read(side.join(store::JOURNAL_FILE)).unwrap();
    let mut hit = 0;
    // The bug is in the call to the main thread: the first of them, then the second, until none is left.
    for nth in 1.. {
        std::fs::write(side.join(store::JOURNAL_FILE), &journal).unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = calls.clone();
        let mut e = std::thread::spawn(move || {
            let mut e = Engine::new();
            e.set_main_thread(std::sync::Arc::new(move |job| {
                assert!(count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1 != nth, "a bug made up for the test");
                job();
            }));
            e
        }).join().unwrap();
        // As the front ends run it: a bug is an answer.
        let tokens = crate::command::split_statements(&format!("project.open {}", at.q("Song"))).unwrap().remove(0);
        let spec = crate::command::find(Engine::specs(), "project.open").unwrap();
        let args = crate::command::parse(spec, &tokens[1..]).unwrap();
        let opened = catch_unwind(AssertUnwindSafe(|| e.run(spec, args)));
        if e.file().is_some() {
            hit += usize::from(names(&e).len() < all.len());
            ok(&mut e, "track.add Later");
            assert!(e.journal.is_some() && e.journal_off.is_none(), "bug {nth}: the journal is off");
            let now = names(&e);
            crash(e);
            // What had not come back is said to be missing, and kept.
            let aside = side.join("journal-set-aside-1.log");
            if now.len() <= all.len() {
                assert!(matches!(&opened, Ok(Ok(r)) if r.text.contains("W5010")), "bug {nth}: nothing was said of what is missing");
                assert!(std::fs::read(&aside).unwrap() == journal, "bug {nth}: the full journal is kept");
            }
            let _ = std::fs::remove_file(&aside);
            let mut e = Engine::new();
            ok(&mut e, &format!("project.open {}", at.q("Song")));
            assert_eq!(names(&e), now, "bug {nth}");
            crash(e);
        } else {
            crash(e);
        }
        if calls.load(std::sync::atomic::Ordering::Relaxed) < nth {
            break;
        }
    }
    assert!(hit > 0, "no bug fell into the recovery, so this tests nothing");
}

/// The same in the middle of a save: the sounds changed in the plugins' own windows counted as saved, and
/// closing no longer asked about them. One in a plugin costs that plugin's settings, not the save.
#[test]
fn a_bug_during_a_save_leaves_everything_unsaved() {
    let at = Place::new("bug-in-save");
    let synth = crate::rack::test_synth();
    let wav = at.wav("take.wav");
    let armed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(usize::MAX));
    let count = armed.clone();
    let mut e = std::thread::spawn(move || {
        let mut e = Engine::new();
        e.set_main_thread(std::sync::Arc::new(move |job| {
            assert!(count.fetch_sub(1, std::sync::atomic::Ordering::Relaxed) != 1, "a bug made up for the test");
            job();
        }));
        e
    }).join().unwrap();
    ok(&mut e, &format!("project.new; track.add One; track.add Two; instrument.set One \"{synth}\"; instrument.set Two \"{synth}\"; clip.place One 0 {wav}; project.save {}", at.q("Song")));
    turn_level(&e, 1, 0.5);
    assert!(e.is_dirty());
    let was = e.project().clone();
    let save = |e: &mut Engine, line: String| {
        let tokens = crate::command::split_statements(&line).unwrap().remove(0);
        let spec = crate::command::find(Engine::specs(), "project.save").unwrap();
        e.run(spec, crate::command::parse(spec, &tokens[1..]).unwrap())
    };
    let level_in = |song: &str, track: u32, level: f64| store::load(&at.0.join(song)).unwrap().states[&format!("track-{track}.vststate")].windows(8).any(|w| w == level.to_le_bytes());
    // At each thing it does with a file, until the project's own is in its place: then it is saved.
    let mut tried = 0;
    loop {
        use diag::files::faults;
        faults::start(tried + 1, faults::BUG);
        let r = save(&mut e, format!("project.save {} --copy-audio", at.q("Copy/Other.crucible")));
        let calls = faults::stop();
        if at.0.join("Copy/Other.crucible").exists() {
            break;
        }
        let err = r.unwrap_err();
        tried += 1;
        assert_eq!(err.code, Code::Panic, "{calls:?}");
        assert!(e.is_dirty(), "the sound of One is not saved: {calls:?}");
        // (A bug between a file and its name can leave the unnamed file behind; nothing takes it for a song.)
        let left = if at.0.join("Copy").exists() { at.files("Copy") } else { Vec::new() };
        assert!(*e.project() == was && left.iter().all(|f| f.ends_with(".part") || f.ends_with(".tmp")), "left of the try: {left:?} {calls:?}");
        let _ = std::fs::remove_dir_all(at.0.join("Copy"));
    }
    assert!(tried > 2 && !e.is_dirty() && level_in("Copy", 1, 0.5), "{tried}");
    // While a plugin is asked for its settings: the rest is saved, and they still count as unsaved.
    turn_level(&e, 1, 0.75);
    turn_level(&e, 2, 0.125);
    armed.store(2, std::sync::atomic::Ordering::Relaxed); // at the second plugin
    let r = save(&mut e, "project.save".into()).unwrap();
    armed.store(usize::MAX, std::sync::atomic::Ordering::Relaxed);
    assert!(r.text.contains("E9002: Crucible Test Tone's settings were not saved") && e.is_dirty(), "{}", r.text);
    assert!(level_in("Copy", 1, 0.75) && !level_in("Copy", 2, 0.125));
    ok(&mut e, "project.save");
    assert!(!e.is_dirty() && level_in("Copy", 2, 0.125));
    e.close();
}

/// Waveforms still asked for by the song before: each was read whole at the next song's rate, and its sound
/// stayed in memory until yet another song was opened.
#[test]
fn what_is_read_for_the_song_before_does_not_stay() {
    let at = Place::new("song-before");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, "project.new; project.rate 96000");
    let tokens = crate::command::split_statements(&format!("audio.peaks {wav}")).unwrap().remove(0);
    let ahead = e.ahead(&tokens).unwrap();
    e.wants(&ahead).unwrap();
    ok(&mut e, "project.new --discard");
    ahead.read().unwrap(); // it was half way through the file
    assert_eq!(e.sources.megabytes(), 0.0);
    assert!(e.wants(&ahead).is_err(), "so the command is not run either: it would read the file again");
}

/// Twenty-four stems dropped on the wrong place are one undo.
#[test]
fn files_dropped_together_are_one_undo_step() {
    let at = Place::new("dropped");
    for n in ["take 10.wav", "Take 2.wav", "take 1.wav", "._take 1.wav", "b.wav", "take 02b.wav"] {
        at.wav(n);
    }
    std::fs::write(at.0.join("notes.txt"), "x").unwrap();
    std::fs::write(at.0.join("phone.amr"), "no sound").unwrap();
    std::fs::write(at.0.join("Song.crucible"), "{}").unwrap();
    std::fs::create_dir(at.0.join("folder.wav")).unwrap();
    let mut e = Engine::new();
    // In words for a person, not the library's.
    let phone = run(&mut e, &format!("project.new; audio.import {}", at.q("phone.amr"))).unwrap_err().message;
    assert!(phone.ends_with("not an audio format Crucible reads (WAV, AIFF, MP3, FLAC, M4A, OGG)"), "{phone}");
    let r = ok(&mut e, &format!("project.new; audio.folder {}", at.q("")));
    let files: Vec<String> = r.data["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().to_string()).collect();
    let short: Vec<&str> = files.iter().map(|f| Path::new(f).file_name().unwrap().to_str().unwrap()).collect();
    assert_eq!(short, ["b.wav", "take 1.wav", "Take 2.wav", "take 02b.wav", "take 10.wav"]);
    assert!(r.data["songs"].as_array().is_some_and(|s| s.len() == 1 && s[0].as_str().unwrap().ends_with("Song.crucible")), "{}", r.data);
    assert!(run(&mut e, &format!("audio.folder {}", at.q("notes.txt"))).is_err());
    // Music in any form Crucible reads, but not the videos of a phone.
    for n in ["z.mid", "z.MIDI", "z.ogg", "z.m4a", "z.aif", "z.mp4", "z.mov"] {
        std::fs::write(at.0.join(n), "x").unwrap();
    }
    assert_eq!(ok(&mut e, &format!("audio.folder {}", at.q(""))).data["files"].as_array().unwrap().len(), files.len() + 5);
    ok(&mut e, &format!("project.save {}; track.add Before", at.q("Song")));
    let before = e.project().clone();
    for (n, f) in files.iter().enumerate() {
        ok(&mut e, &format!("audio.import \"{f}\"; track.add T{n} --join {}; clip.place T{n} 0 \"{f}\" --join on", if n == 0 { "off" } else { "on" }));
    }
    let end = e.project().clone();
    assert_eq!(end.clips.len(), files.len());
    ok(&mut e, "undo");
    assert!(*e.project() == before, "one undo takes all of it back");
    ok(&mut e, "redo");
    assert!(*e.project() == end);
    // The same after a crash.
    crash(e);
    let mut e = Engine::new();
    let r = ok(&mut e, &format!("project.open {}", at.q("Song")));
    assert!(*e.project() == end, "{}", r.text);
    ok(&mut e, "undo");
    assert!(*e.project() == before);
}

/// An outline, or a file being imported, is read without the engine: a file that is only online comes down
/// while Play and Stop answer. What it read is there when the command runs.
#[test]
fn a_slow_file_does_not_hold_the_engine() {
    let at = Place::new("ahead");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, "project.new; track.add One");
    for line in [format!("audio.import {wav}"), format!("audio.peaks {wav}"), format!("audio.import {wav} --convert")] {
        ok(&mut e, &format!("project.rate {}", if line.contains("convert") { "96000 --convert" } else { "48000" }));
        let tokens = crate::command::split_statements(&line).unwrap().remove(0);
        let ahead = e.ahead(&tokens).expect("there is something to read");
        // It is read by somebody who has no engine; the engine does other things meanwhile.
        let reader = std::thread::spawn(move || ahead.read());
        ok(&mut e, "track.add More");
        reader.join().unwrap().unwrap();
        // Read once: with the file out of reach the command still has all it needs of its sound.
        let calls = e.sources.megabytes();
        ok(&mut e, &line);
        assert_eq!(e.sources.megabytes(), calls);
    }
    // What the command would refuse is refused before the file is converted for nothing.
    let mp3 = at.0.join("nonsense.mp3");
    std::fs::write(&mp3, "no sound").unwrap();
    let tokens = crate::command::split_statements(&format!("audio.import \"{}\"", mp3.display())).unwrap().remove(0);
    assert_eq!(e.ahead(&tokens).unwrap().read().unwrap_err().code, Code::AudioFileUnreadable);
    assert!(e.ahead(&["track.add".into()]).is_none());
}

/// One project by two paths, a share with a letter and without, is still one project: the second program
/// is told, whatever the path. (Here the other path is a link to its folder.)
#[test]
fn one_project_by_two_paths_is_open_once() {
    let at = Place::new("two-paths");
    let mut one = Engine::new();
    ok(&mut one, &format!("project.new; track.add One; project.save {}; track.add Two", at.q("real/Song")));
    let link = at.0.join("link");
    diag::link_for_test(&at.0.join("real"), &link).unwrap();
    let mut two = Engine::new();
    let path = at.q("link/Song/Song.crucible");
    assert_eq!(run(&mut two, &format!("project.open {path}")).unwrap_err().code, Code::ProjectInUse);
    assert_eq!(run(&mut two, &format!("track.add X; project.save {path} --replace")).unwrap_err().code, Code::ProjectInUse);
    crash(one);
    let r = ok(&mut two, &format!("project.open {path} --discard"));
    assert_eq!((r.data["recovered"].as_u64(), names(&two)), (Some(1), vec!["One".to_string(), "Two".into()]), "the crash is recovered by the other path");
    assert!(r.data["recovered_from"].is_null(), "it is surely the same one: {}", r.text);
    // They are not in both places now: dropped here, they do not come back there.
    ok(&mut two, &format!("project.new --discard; project.open {}", at.q("real/Song")));
    assert_eq!(names(&two), ["One"]);
    // The drive is gone: nothing is made where it was, and the work can go somewhere else.
    ok(&mut two, &format!("project.open {path}; track.add Three"));
    std::fs::remove_dir(&link).unwrap();
    assert_eq!(run(&mut two, "project.save").unwrap_err().code, Code::ProjectFolderGone);
    assert!(!link.exists() && at.0.join("real/Song/Song.crucible").is_file());
    ok(&mut two, &format!("project.save {}", at.q("Saved/Song")));
    two.close();
}

/// The disk Windows is on is full in the middle of a take that two tracks hear. The first line that failed
/// began the journal anew, which wrote the take, which failed and began the journal anew: the program died
/// of the recording it was protecting. And the journal was called on when only its beginning was written; the
/// next change then emptied it, and one track of six came back.
#[test]
fn a_full_disk_in_a_take_ends_nothing_and_is_said() {
    use diag::files::faults;
    let synth = crate::rack::test_synth();
    // Which call fails, counted from the first after the disk is full: the line itself, then each step of a new journal.
    for at_n in 1..=6 {
        for free_again in [true, false] {
            let mut e = Engine::new();
            ok(&mut e, &format!("project.new \"Full {at_n}\"; track.add One; track.add Two; track.add Three; instrument.set One \"{synth}\"; instrument.set Two \"{synth}\"; track.live One; track.live Two; transport.record"));
            rolls(&mut e);
            ok(&mut e, "instrument.note One 60; instrument.note Two 64");
            heard(&mut e, 2);
            faults::start(at_n, 112);
            let r = ok(&mut e, "track.add Four");
            assert_eq!(r.text.contains("W5024"), e.journal_off.is_some(), "{}", r.text);
            crate::record::write_down(&mut e, true);
            ok(&mut e, "track.add Five; instrument.note One 62; instrument.note Two 65");
            heard(&mut e, 4);
            crate::record::write_down(&mut e, false);
            if free_again {
                faults::stop();
                ok(&mut e, "track.add Six");
                assert!(e.journal_off.is_none());
            }
            let (side, off, now) = (e.side().unwrap(), e.journal_off.is_some(), names(&e));
            assert_eq!(e.journal.is_none(), off, "on is on and off is said");
            crash(e);
            faults::stop();
            let mut e = Engine::new();
            let r = ok(&mut e, &format!("project.recover \"{}\"", side.display()));
            if !off {
                assert_eq!((names(&e), pitches(&e)), (now, vec![60, 62, 64, 65]), "call {at_n}: {}", r.text);
            }
            ok(&mut e, "project.new --discard");
            e.close();
        }
    }
}

/// One character of a take is damaged: that line is lost and said to be, and every other is there. It was
/// taken for the end of the take, and what was played before it was gone without a word.
#[test]
fn a_damaged_line_of_a_take_costs_that_line() {
    let at = Place::new("damaged-take");
    let good = "!take 0 1 100:144:60:90,9000:128:60:0,\n!take 0 1 10000:144:62:90,19000:128:62:0,\n!take 0 1 20000:144:64:90,29000:128:64:0,\n";
    for (n, (damaged, back)) in [
        (good.to_string(), vec![60, 62, 64]),
        (good.replacen("!take 0 1 10000", "!take x 1 10000", 1), vec![60, 64]),
        (good.replacen("!take 0 1 10000", "!take 0 1x 10000", 1), vec![60, 64]),
        (good.replacen("10000:144", "10000;144", 1), vec![60, 64]),
        (good.replacen("0,\n!take 0 1 2", "0\n!take 0 1 2", 1), vec![60, 62, 64]), // the end of a line is gone, and with it a key's release
        (good.replacen("!take 0 1 2", "!take 0 1 2z", 1), vec![60, 62]),
        // The power went: half a message, half a line, half a line's beginning.
        (good.trim_end().to_string(), vec![60, 62, 64]),
        (good[..good.len() - 6].to_string(), vec![60, 62, 64]),
        (format!("{good}!take 0 1 30000:144"), vec![60, 62, 64]),
        (format!("{good}!take 0"), vec![60, 62, 64]),
    ].into_iter().enumerate() {
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; track.add One; project.save {} --replace", at.q("Song")));
        let journal = e.side().unwrap().join(store::JOURNAL_FILE);
        crash(e);
        let begun = std::fs::read_to_string(&journal).unwrap();
        std::fs::write(&journal, format!("{begun}{damaged}")).unwrap();
        let mut e = Engine::new();
        let r = ok(&mut e, &format!("project.open {}", at.q("Song")));
        assert_eq!(pitches(&e), back, "{n}: {}", r.text);
        let (whole, aside) = (n == 0 || n > 5, journal.with_file_name("journal-set-aside-1.log"));
        assert_eq!((r.text.contains("W5010"), aside.exists()), (!whole, !whole), "{n}: {}", r.text);
        if !whole {
            assert_eq!(std::fs::read_to_string(&aside).unwrap(), format!("{begun}{damaged}"));
            std::fs::remove_file(&aside).unwrap();
        }
        // What came back is safe from the next crash, once.
        crash(e);
        let mut e = Engine::new();
        ok(&mut e, &format!("project.open {}", at.q("Song")));
        assert_eq!(pitches(&e), back, "{n}, again");
        e.close();
    }
}

/// A rescued project is kept until the person has decided: the command line program ended after
/// `project.recover`, and the only copy of the song went with it; so it did when the save was refused.
#[test]
fn a_rescued_project_is_kept_until_it_is_saved_or_dropped() {
    let at = Place::new("rescued");
    let mut e = Engine::new();
    ok(&mut e, "project.new Evening; track.add One; track.add Two");
    let side = e.side().unwrap();
    crash(e);
    let open = format!("project.recover \"{}\"", side.display());
    std::fs::write(at.0.join("file"), "x").unwrap();
    for refused in ["track.list".to_string(), format!("project.save {}", at.q("file"))] {
        let mut e = Engine::new();
        ok(&mut e, &open);
        let _ = run(&mut e, &refused);
        e.close();
        let all = ok(&mut Engine::new(), "project.unsaved").text;
        assert!(all.contains(&side.display().to_string()), "after {refused}: {all}");
    }
    // Saved, or dropped on the person's word, it is gone.
    for (decided, gone) in [("track.add Three", false), ("project.new --discard", true)] {
        let mut e = Engine::new();
        ok(&mut e, &format!("{open}; {decided}"));
        e.close();
        assert_eq!(!side.exists(), gone, "{decided}");
    }
}

/// The stick with the song is not plugged in, and a copy of the song is opened: it may have the changes a
/// crash left, as nobody can tell that it is a copy, but the song on the stick keeps them, and its older
/// versions. They were moved, and with the stick back they were gone.
#[test]
fn a_guess_takes_nothing_from_the_original() {
    let at = Place::new("guess");
    let Some(letter) = ('D'..='Z').rev().map(|c| format!("{c}:\\")).find(|l| !Path::new(l).exists()) else { return };
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.tempo 71.25; project.save {}; project.tempo 71.5; project.save; track.add Two", at.q("stick/Song")));
    let side = e.side().unwrap();
    crash(e);
    // It was on a drive that is not there now.
    std::fs::rename(at.0.join("stick"), at.0.join("drawer")).unwrap();
    std::fs::write(side.join("which project.txt"), format!("Crucible's working files for {letter}Song\\Song.crucible\n")).unwrap();
    assert!(store::project_of(&side).is_some_and(|p| p.starts_with(&letter)));
    // Under another name it is most likely another song, begun from the same file: only the first is asked.
    for (copy, offered) in [("new/Other", true), ("backup/Song", true), ("new 2/Another", false), ("backup 2/Song", true)] {
        let file = at.0.join(format!("{copy}.crucible"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::copy(at.0.join("drawer/Song/Song.crucible"), &file).unwrap();
        let open = format!("project.open \"{}\"", file.display());
        let mut e = Engine::new();
        let r = ok(&mut e, &open);
        assert_eq!((names(&e).len(), r.data["recovered"].as_u64()), if offered { (2, Some(1)) } else { (1, Some(0)) }, "{copy}: {}", r.text);
        assert_eq!(r.text.contains(&letter), offered, "it says whose changes they are: {}", r.text);
        assert_eq!(ok(&mut e, "project.versions").data["versions"].as_array().map(Vec::len), Some(1), "{copy}");
        // "Don't save": they do not come back here.
        ok(&mut e, "project.new --discard");
        let r = ok(&mut e, &open);
        assert_eq!(names(&e), ["One"], "{copy}: {}", r.text);
        e.close();
    }
    std::fs::rename(at.0.join("drawer"), at.0.join("stick")).unwrap();
    let mut e = Engine::new();
    let r = ok(&mut e, &format!("project.open {}", at.q("stick/Song")));
    assert_eq!((names(&e).len(), r.data["recovered"].as_u64()), (2, Some(1)), "{}", r.text);
    assert_eq!(ok(&mut e, "project.versions").data["versions"].as_array().map(Vec::len), Some(1));
    e.close();
    std::fs::remove_dir_all(side).unwrap();
}

/// The older versions were kept for the path only: with the folder or the file renamed in Explorer they
/// were nowhere, and stayed on the disk for good.
#[test]
fn older_versions_follow_a_project_that_was_moved() {
    let at = Place::new("moved-versions");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.tempo 67.75; project.save {0}; track.add Two; project.save; track.add Three; project.save; project.new", at.q("Song")));
    let count = |e: &mut Engine, file: &str| {
        ok(e, &format!("project.open {}", at.q(file)));
        let all = ok(e, "project.versions").data["versions"].as_array().unwrap().clone();
        let tracks: Vec<usize> = all.iter().map(|v| store::load(Path::new(v["file"].as_str().unwrap())).unwrap().project.tracks.len()).collect();
        ok(e, "project.new");
        tracks
    };
    assert_eq!(count(&mut e, "Song"), [2, 1]);
    std::fs::rename(at.0.join("Song"), at.0.join("Song final")).unwrap();
    assert_eq!(count(&mut e, "Song final/Song.crucible"), [2, 1], "the folder has another name");
    std::fs::rename(at.0.join("Song final/Song.crucible"), at.0.join("Song final/Better.crucible")).unwrap();
    assert_eq!(count(&mut e, "Song final/Better.crucible"), [2, 1], "the file has another name");
    let old = side_of(&std::path::absolute(at.0.join("Song/Song.crucible")).unwrap());
    assert!(store::versions(&old).is_empty(), "nothing is left where nobody finds it");
    // A copy, while the project is there: its own from now on, with no past.
    std::fs::create_dir(at.0.join("Copy")).unwrap();
    std::fs::copy(at.0.join("Song final/Better.crucible"), at.0.join("Copy/Better.crucible")).unwrap();
    assert_eq!(count(&mut e, "Copy"), [0usize; 0]);
    assert_eq!(count(&mut e, "Song final/Better.crucible"), [2, 1]);
    e.close();
}

/// A project from before 2026-12-28 has a clip whose file was in the temporary folder and is gone. Every
/// save said "not all of it".
#[test]
fn a_temporary_file_that_is_gone_is_said_once() {
    let at = Place::new("temp-gone");
    at.wav("take.wav");
    let temp = in_temp("temp-gone");
    let mut e = Engine::new();
    std::fs::rename(at.0.join("take.wav"), temp.join("take.wav")).unwrap();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 \"{}\"", temp.join("take.wav").display()));
    std::fs::remove_dir_all(&temp).unwrap();
    ok(&mut e, &format!("project.save {}", at.q("Song")));
    let r = ok(&mut e, &format!("project.open {}; track.add Two; project.save", at.q("Song")));
    assert_eq!(r.data["problems"].as_array().map(Vec::len), Some(0), "{}", r.text);
    // Asked to bring all audio along, it says what it could not bring.
    let r = ok(&mut e, "project.save --copy-audio");
    assert_eq!(r.data["problems"].as_array().map(Vec::len), Some(1), "{}", r.text);
    let r = ok(&mut e, &format!("project.open {}", at.q("Song")));
    assert_eq!(r.data["missing"].as_array().map(Vec::len), Some(1));
}

/// What is not wanted is not copied: a film dropped from a mail lay in the project's folder although it was
/// refused. And one that waits for the person's yes is still to be had when the archive program has
/// tidied up meanwhile.
#[test]
fn only_what_is_wanted_is_copied_out_of_the_temporary_folder() {
    let at = Place::new("not-wanted");
    let temp = in_temp("not-wanted");
    let wav = |name: &str, channels: u16, rate: u32| {
        let spec = hound::WavSpec { channels, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(temp.join(name), spec).unwrap();
        (0..rate / 10 * u32::from(channels)).for_each(|n| w.write_sample((n % 1000) as i16 * 20).unwrap());
        w.finalize().unwrap();
    };
    wav("rate44.wav", 2, 44_100);
    wav("hall.wav", 4, 48_000);
    wav("good.wav", 1, 48_000);
    std::fs::write(temp.join("film.txt"), "x".repeat(5000)).unwrap();
    std::fs::write(temp.join("bad.wav"), "RIFF no sound").unwrap();
    std::fs::write(temp.join("bad.mp3"), "no sound").unwrap();
    let import = |name: &str| format!("audio.import \"{}\"", temp.join(name).display());
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}", at.q("Song")));
    for name in ["film.txt", "bad.wav", "bad.mp3"] {
        assert_eq!(run(&mut e, &import(name)).unwrap_err().code, Code::AudioFileUnreadable, "{name}");
    }
    let r = ok(&mut e, &import("hall.wav"));
    assert_eq!((r.data["channels"].as_u64(), r.data["copied"].as_bool()), (Some(4), Some(false)), "no clip can use it");
    assert_eq!(at.files("Song"), ["Song.crucible"]);
    // One the project has already is not taken away when it is refused.
    std::fs::copy(temp.join("bad.mp3"), at.0.join("Song/bad.mp3")).unwrap();
    run(&mut e, &import("bad.mp3")).unwrap_err();
    assert_eq!(at.files("Song"), ["Song.crucible", "bad.mp3"]);
    std::fs::remove_file(at.0.join("Song/bad.mp3")).unwrap();
    assert_eq!(run(&mut e, &import("rate44.wav")).unwrap_err().code, Code::SampleRateMismatch);
    ok(&mut e, &import("good.wav"));
    std::fs::remove_dir_all(&temp).unwrap(); // while the person reads the question
    let r = ok(&mut e, &format!("{} --convert", import("rate44.wav")));
    ok(&mut e, &format!("clip.place One 0 \"{}\" --convert", r.data["source"].as_str().unwrap()));
    assert!(loud(&mut e, &at) > 0.05);
    assert_eq!(at.files("Song"), ["Song.crucible", "good.wav", "rate44.wav"]);
    assert!(run(&mut e, &import("film.txt")).unwrap_err().message.contains("no such file"));
}

/// "Save in" typed in small letters, or the song reached through a link (a share with a letter and without):
/// what lies in its folder was named by its full path there, also when copies were asked for and none was
/// made, and was missing as soon as the folder had gone somewhere else (until 2026-12-29).
#[test]
fn recordings_in_the_songs_folder_are_its_own_by_any_path_to_it() {
    for (typed, how) in ["band/Hit", "link/Hit", "other/../Band/Hit"].into_iter().flat_map(|t| [(t, ""), (t, " --copy-audio")]) {
        let at = Place::new("spelled");
        std::fs::create_dir_all(at.0.join("Band/Hit/takes")).unwrap();
        diag::link_for_test(&at.0.join("Band"), &at.0.join("link")).unwrap();
        if !at.0.join(typed).is_dir() {
            continue; // where capitals make another folder
        }
        let mut e = Engine::new();
        let (one, two, far) = (at.wav("Band/Hit/one.wav"), at.wav("Band/Hit/takes/two.wav"), at.wav("far.wav"));
        ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {one}; clip.place One 4 {two}; clip.place One 12 {far}; clip.remove 1"));
        let r = ok(&mut e, &format!("project.save {}{how}", at.q(&format!("{typed}/Hit.crucible"))));
        assert_eq!(r.data["problems"].as_array().map(Vec::len), Some(0), "{typed}{how}: {}", r.text);
        // Undo knows it too; and one placed later goes with the next save, whichever way it came.
        let three = at.wav("Band/Hit/three.wav");
        ok(&mut e, &format!("undo; clip.place One 8 {three}; project.save; project.new"));
        let copied: &[&str] = if how.is_empty() { &[] } else { &["far.wav"] };
        assert_eq!(at.files("Band/Hit"), [&["Hit.crucible"], copied, &["one.wav", "takes", "three.wav"]].concat(), "nothing is there twice");
        std::fs::remove_dir(at.0.join("link")).unwrap();
        std::fs::rename(at.0.join("Band"), at.0.join("USB stick")).unwrap();
        let r = ok(&mut e, &format!("project.open {}", at.q("USB stick/Hit")));
        assert_eq!(r.data["missing"].as_array().map(Vec::len), Some(0), "{typed}{how}: {}", r.text);
        let here = store::audio_files(e.project()).iter().filter(|f| f.contains("USB stick")).count();
        assert_eq!(here, 3 + copied.len(), "{typed}{how}");
    }
}

/// The song's folder is renamed in Explorer while it is open, and it is saved into the folder as it is
/// called now. "Saved", and every recording was still looked for in the old one (until 2026-12-29).
#[test]
fn recordings_go_along_with_a_folder_that_was_renamed() {
    for into in ["Evening final/Evening final.crucible", "Evening final/Evening/Evening.crucible"] {
        let at = Place::new("renamed");
        std::fs::create_dir_all(at.0.join("Evening/takes")).unwrap();
        let (one, two, late) = (at.wav("Evening/one.wav"), at.wav("Evening/takes/two.wav"), at.wav("Evening/late.wav"));
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {one}; clip.place One 4 {two}; project.save {}", at.q("Evening")));
        ok(&mut e, &format!("clip.place One 8 {late}; fx.add One irreverb; fx.file One 1 {late}; clip.remove 1"));
        std::fs::rename(at.0.join("Evening"), at.0.join("Evening final")).unwrap();
        // Another recording has the name of one of them by now: that one is missing, and it is red at once.
        std::fs::remove_file(at.0.join("Evening final/takes/two.wav")).unwrap();
        crate::disk::numbered(&at.0.join("Evening final/takes/two.wav"), 7);
        assert_eq!(run(&mut e, "project.save").unwrap_err().code, Code::ProjectFolderGone);
        ok(&mut e, &format!("project.save {}", at.q(into)));
        let missing = |e: &Engine| crate::audio::missing(e.project(), &e.sources).into_iter().map(|f| f.replace('\\', "/").rsplit('/').next().unwrap_or_default().to_string()).collect::<Vec<_>>();
        assert_eq!(missing(&e), ["two.wav"], "{into}");
        ok(&mut e, "undo"); // the clip that was removed before the save has its recording too
        assert_eq!((missing(&e), store::audio_files(e.project()).len()), (vec!["two.wav".to_string()], 3), "{into}");
        ok(&mut e, "project.save; project.new");
        let r = ok(&mut e, &format!("project.open {}", at.q(into)));
        assert_eq!(r.data["missing"].as_array().map(Vec::len), Some(1), "{into}: {}", r.text);
        // Its folder goes for good, and it is saved where a recording of another song has the same name and
        // length: that one is not taken for its own.
        let folder = at.0.join(into).parent().unwrap().to_path_buf();
        std::fs::remove_file(at.0.join(into)).unwrap();
        std::fs::rename(folder, at.0.join("Gone")).unwrap();
        std::fs::create_dir_all(at.0.join("Other")).unwrap();
        at.wav("Other/one.wav");
        ok(&mut e, &format!("project.save {}", at.q("Other/Other.crucible")));
        assert!(!store::audio_files(e.project()).iter().any(|f| f.contains("Other")), "{into}: {:?}", store::audio_files(e.project()));
    }
}

/// The same after a crash: what was placed since the last save is in the crash journal by its old path.
#[test]
fn recordings_go_along_with_a_folder_that_was_renamed_after_a_crash() {
    let at = Place::new("renamed-crash");
    std::fs::create_dir(at.0.join("Evening")).unwrap();
    let late = at.wav("Evening/late.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}; clip.place One 0 {late}; clip.place One 8 {late}; clip.remove 1", at.q("Evening")));
    crash(e);
    std::fs::rename(at.0.join("Evening"), at.0.join("Evening final")).unwrap();
    // And a second crash: the journal knows by then where they are.
    for _ in 0..2 {
        let mut e = Engine::new();
        let r = ok(&mut e, &format!("project.open {}", at.q("Evening final")));
        assert_eq!((r.data["missing"].as_array().map(Vec::len), e.project().clips.len(), e.is_dirty()), (Some(0), 1, true), "{}", r.text);
        assert!(loud(&mut e, &at) < 1.0, "it can be exported");
        crash(e);
    }
}

/// A power cut or a sync program left the song's file empty. Crucible had what it held at every save, and
/// said "not valid JSON" (until 2026-12-29).
#[test]
fn a_damaged_song_leads_to_its_earlier_versions() {
    let at = Place::new("damaged");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}; track.add Two; project.save; track.add Three; project.save; project.new", at.q("real/Song")));
    let file = at.0.join("real/Song/Song.crucible");
    diag::link_for_test(&at.0.join("real"), &at.0.join("link")).unwrap();
    // By the file, by its folder, and by another path to it.
    for (path, holds, why) in [("real/Song/Song.crucible", &[0u8; 64][..], "is empty"), ("real/Song", b"{\"format\": 7, \xff\xfe", "damaged"), ("link/Song/Song.crucible", b"", "is empty")] {
        std::fs::write(&file, holds).unwrap();
        let err = run(&mut e, &format!("project.open {}", at.q(path))).unwrap_err();
        assert!(err.code == Code::ProjectReadFailed && err.message.contains(why) && err.message.contains("2 earlier versions"), "{path}: {err}");
        let all = ok(&mut e, &format!("project.versions {}", at.q(path))).data["versions"].as_array().unwrap().clone();
        assert_eq!(all.len(), 2, "{path}");
        ok(&mut e, &format!("project.open \"{}\" --as-copy", all[0]["file"].as_str().unwrap()));
        assert_eq!((names(&e), e.project().name.as_str(), e.is_dirty()), (vec!["One".to_string(), "Two".into()], "Song", true), "{path}");
        ok(&mut e, "project.new --discard");
    }
    // Deleted, it is no different.
    std::fs::remove_file(&file).unwrap();
    let err = run(&mut e, &format!("project.open {}", at.q("real/Song/Song.crucible"))).unwrap_err();
    assert!(err.message.contains("2 earlier versions"), "{err}");
    std::fs::write(&file, "").unwrap();
    // It takes the place of the damaged one, when the person says so.
    let first = ok(&mut e, &format!("project.versions {}", at.q("real/Song"))).data["versions"][0]["file"].as_str().unwrap().to_string();
    ok(&mut e, &format!("project.open \"{first}\"; project.save {} --replace; project.new; project.open {}", at.q("real/Song/Song.crucible"), at.q("real/Song")));
    assert_eq!(names(&e), ["One", "Two"]);
    // Any other file that is no song: nothing is promised, and no folder is made for it.
    std::fs::write(at.0.join("notes.crucible"), "shopping").unwrap();
    let err = run(&mut e, &format!("project.open {}", at.q("notes.crucible"))).unwrap_err();
    assert!(err.message.contains("damaged") && !err.message.contains("earlier version"), "{err}");
    let known = |e: &mut Engine| ok(e, &format!("project.versions {}", at.q("notes.crucible"))).data["versions"].as_array().map(Vec::len);
    assert_eq!(known(&mut e), Some(0));
    assert!(store::others(&e.side().unwrap()).all(|d| store::project_of(&d).is_none_or(|p| !p.ends_with("notes.crucible"))));
    e.close();
}

/// A song copied from a CD, or marked read-only: the save said "Access is denied", and not of what.
#[test]
fn a_song_marked_read_only_is_said_to_be_so() {
    let at = Place::new("read-only");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}; track.add Two", at.q("Song")));
    let file = at.0.join("Song/Song.crucible");
    let protect = |on: bool| {
        let mut p = std::fs::metadata(&file).unwrap().permissions();
        p.set_readonly(on);
        std::fs::set_permissions(&file, p).unwrap();
    };
    protect(true);
    let err = run(&mut e, "project.save").expect_err("it is read-only");
    assert!(err.code == Code::ProjectSaveFailed && err.message.contains("marked read-only"), "{err}");
    assert_eq!((at.files("Song"), e.is_dirty()), (vec!["Song.crucible".to_string()], true));
    protect(false);
    ok(&mut e, "project.save");
}
