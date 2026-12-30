//! Attempts to break the engine (Dzyan, 2026-12-22: "try to break stuff ... create chaos and see
//! how it handles it"). First the ways found by reading and by trying, each kept as a check; then
//! long runs of random commands, after each of which the project must still make sense.

use crate::{Engine, Reply, command, side_of};
use crucible_diagnostics::{Code, DawError};
use std::path::PathBuf;

pub(crate) fn run(e: &mut Engine, line: &str) -> Result<Reply, DawError> {
    let mut last = Reply::text("");
    for t in command::split_statements(line).unwrap() {
        last = e.execute(&t)?;
    }
    Ok(last)
}

pub(crate) fn ok(e: &mut Engine, line: &str) -> Reply {
    run(e, line).unwrap_or_else(|err| panic!("{line}: {err}"))
}

/// A folder of the test's own, empty, gone when the test ends, with the working folders of the
/// projects saved in it.
pub(crate) struct Place(pub PathBuf);

impl Place {
    pub(crate) fn new(name: &str) -> Place {
        let d = crucible_diagnostics::test_folder(&format!("chaos-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Place(d)
    }
    /// A path in it, quoted for a command.
    pub(crate) fn q(&self, name: &str) -> String {
        format!("\"{}\"", self.0.join(name).display().to_string().replace('\\', "/"))
    }
    /// A second of a quiet sine.
    pub(crate) fn wav(&self, name: &str) -> String {
        let spec = hound::WavSpec { channels: 2, sample_rate: 48_000, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(self.0.join(name), spec).unwrap();
        for i in 0..48_000 {
            let v = ((f64::from(i) * 0.05).sin() * 1_000_000.0) as i32;
            w.write_sample(v).unwrap();
            w.write_sample(v).unwrap();
        }
        w.finalize().unwrap();
        self.q(name)
    }
    pub(crate) fn files(&self, dir: &str) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.0.join(dir)).into_iter().flatten().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        // The working folder of every project that was ever in it, wherever its file went since.
        let here = std::path::absolute(&self.0).unwrap();
        let all = side_of(&here.join("x.crucible"));
        for d in crucible_project::others(&all).filter(|d| crucible_project::project_of(d).is_some_and(|p| p.starts_with(&here))) {
            let _ = std::fs::remove_dir_all(d);
        }
        let _ = std::fs::remove_dir_all(all);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Two new projects saved under the same name in the same place: the second must not take the
/// first one's file. The window offers "My Song" for every new project, so this was easy to do.
#[test]
fn saving_never_replaces_another_project() {
    let at = Place::new("same-name");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add First; project.save {}", at.q("My Song/My Song.crucible")));
    ok(&mut e, "project.new; track.add Second");
    let refused = run(&mut e, &format!("project.save {}", at.q("My Song/My Song.crucible")));
    assert_eq!(refused.expect_err("another project is there").code, Code::FileExists);
    assert!(e.is_dirty() && e.folder().is_none(), "still unsaved, and it says so");
    let mut other = Engine::new();
    ok(&mut other, &format!("project.open {}", at.q("My Song")));
    assert_eq!(other.project().tracks[0].name, "First", "the first project is as it was");
    drop(other);
    ok(&mut e, &format!("project.save {} --replace", at.q("My Song/My Song.crucible")));
    ok(&mut e, "track.add Third; project.save"); // its own file, from here on
    // Renamed to a name that is taken in the same folder: the same question.
    std::fs::copy(at.0.join("My Song/My Song.crucible"), at.0.join("My Song/Other.crucible")).unwrap();
    ok(&mut e, "project.rename Other");
    assert_eq!(run(&mut e, "project.save").expect_err("taken").code, Code::FileExists);
    assert_eq!(at.files("My Song"), ["My Song.crucible", "Other.crucible"]);
}

/// Only the case of a letter changed: on Windows the new file is the old file, and tidying up the
/// "old" one deleted the project that had just been saved.
#[test]
fn renaming_in_case_only_keeps_the_file() {
    let at = Place::new("case");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}", at.q("song")));
    ok(&mut e, "project.rename Song; project.save");
    assert_eq!(at.files("song").len(), 1, "the project's file is there: {:?}", at.files("song"));
    drop(e);
    let mut back = Engine::new();
    ok(&mut back, &format!("project.open {}", at.q("song")));
    assert_eq!(back.project().tracks.len(), 1);
}

/// A project's name is its file's name, so one that cannot be a file's name is refused when it is
/// given, with the reason; so is an export's.
#[test]
fn names_that_cannot_be_files_are_refused() {
    let at = Place::new("names");
    let mut e = Engine::new();
    ok(&mut e, "project.new; track.add One; clip.add One 0 4");
    for bad in ["AC/DC", "a\\\\b", "Why?", "Take: 2", "5*", "a|b", "<b>", "Song.", "CON", "lpt1", "nul.v2"] {
        assert!(run(&mut e, &format!("project.rename \"{bad}\"")).is_err(), "rename to {bad}");
        if !bad.contains(['/', '\\']) {
            assert!(run(&mut e, &format!("project.save \"{}/{bad}.crucible\"", at.0.display().to_string().replace('\\', "/"))).is_err(), "save as {bad}");
        }
    }
    assert_eq!(e.project().name, "Untitled");
    assert!(run(&mut e, &format!("project.save {}", at.q("What: now"))).is_err(), "a folder it would have to make");
    ok(&mut e, "project.rename \"What's up, (Take 2) - 50% & more\"");
    ok(&mut e, &format!("project.save {}", at.q("fine")));
    assert_eq!(at.files(""), ["fine"], "nothing else was made on the way");
}

/// Leaving with "Don't save": the changes must not come back the next time the project opens.
/// The crash journal still held them.
#[test]
fn discarded_changes_stay_discarded() {
    let at = Place::new("discard");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add Kept; project.save {}", at.q("p")));
    ok(&mut e, "track.add Unwanted");
    assert!(run(&mut e, "project.new").is_err(), "unsaved: refused");
    ok(&mut e, "project.new --discard");
    let r = ok(&mut e, &format!("project.open {}", at.q("p")));
    assert_eq!((r.data["recovered"].as_u64(), e.project().tracks.len()), (Some(0), 1), "{}", r.text);
    // The same by opening it again over itself ("back to the last save").
    ok(&mut e, "track.add Unwanted");
    ok(&mut e, &format!("project.open {} --discard", at.q("p")));
    assert_eq!(e.project().tracks.len(), 1);
    // A crash is not a discard: those changes do come back.
    ok(&mut e, "track.add Wanted");
    drop(e);
    let mut e = Engine::new();
    ok(&mut e, &format!("project.open {}", at.q("p")));
    assert_eq!(e.project().tracks.len(), 2);
}

/// Save as gives the project a new name; undoing an earlier edit must not bring the old one back,
/// or the next save moves the project's file to the old name.
#[test]
fn undo_after_save_as_keeps_the_new_name() {
    let at = Place::new("undo-name");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}", at.q("Song")));
    ok(&mut e, "track.add Two");
    ok(&mut e, &format!("project.save {}", at.q("Song v2/Song v2.crucible")));
    ok(&mut e, "undo");
    assert_eq!(e.project().name, "Song v2");
    ok(&mut e, "project.save");
    assert_eq!(at.files("Song v2"), ["Song v2.crucible"]);
    // Undoing a rename itself still does.
    ok(&mut e, "project.rename Final; undo");
    assert_eq!(e.project().name, "Song v2");
}

/// Save as with "copy its audio files": undoing an edit from before it must keep the copies, or
/// the project goes back to files it was meant to leave behind.
#[test]
fn undo_after_copying_the_audio_keeps_the_copies() {
    let at = Place::new("undo-copies");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {wav}; clip.place One 4 {wav}; clip.rename 1 Late"));
    ok(&mut e, &format!("project.save {} --copy-audio", at.q("Song")));
    let used = |e: &Engine| crucible_project::audio_files(e.project());
    let copies = used(&e);
    assert!(copies.len() == 1 && copies[0].contains("Song"), "{copies:?}");
    ok(&mut e, "undo");
    assert_eq!(used(&e), copies, "one step back");
    ok(&mut e, "undo");
    assert_eq!((used(&e), e.project().clips.len()), (copies.clone(), 1), "two steps back");
    ok(&mut e, "redo; redo");
    assert_eq!((used(&e), e.project().clips.len()), (copies, 2), "and forward again");
}

/// A file at another rate than the project's is drawn from its converted sound, so its outline
/// must be made again when the project's rate changes: it was kept, and drawn at the wrong width.
#[test]
fn a_converted_files_outline_follows_the_projects_rate() {
    let at = Place::new("outline");
    let wav = at.wav("take.wav"); // one second at 48 kHz
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {wav}"));
    let bytes = |e: &mut Engine| ok(e, &format!("audio.peaks {wav}")).text;
    let of = |rate: u64| format!(": {} peaks", rate.div_ceil(256));
    assert!(bytes(&mut e).contains(&of(48_000)));
    ok(&mut e, "project.rate 96000 --convert");
    assert!(bytes(&mut e).contains(&of(96_000)), "{}", bytes(&mut e));
    ok(&mut e, "undo");
    assert!(bytes(&mut e).contains(&of(48_000)), "{}", bytes(&mut e));
}

/// Audio is used where it is, so an export must never land on a file the project plays; it asks
/// before it replaces anything else, says what is wrong with a name, and leaves nothing half done.
#[test]
fn an_export_never_harms_a_file() {
    let at = Place::new("export");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {wav}"));
    let before = std::fs::read(at.0.join("take.wav")).unwrap();
    for (name, extra) in [("take.wav", ""), ("take.wav", " --replace"), ("TAKE.WAV", " --replace"), ("./take.wav", " --replace")] {
        assert_eq!(run(&mut e, &format!("project.export {}{extra}", at.q(name))).expect_err(name).code, Code::ExportFailed);
        assert_eq!(std::fs::read(at.0.join("take.wav")).unwrap(), before, "the recording is untouched by {name}{extra}");
    }
    ok(&mut e, &format!("project.export {}", at.q("mix.wav")));
    assert_eq!(run(&mut e, &format!("project.export {}", at.q("mix.wav"))).expect_err("it is there").code, Code::FileExists);
    ok(&mut e, &format!("project.export {} --replace", at.q("mix.wav")));
    for bad in ["mix", "mix.flac", "a:b.wav", "what?.wav", "nowhere/mix.wav", "mix.wav."] {
        assert_eq!(run(&mut e, &format!("project.export {}", at.q(bad))).expect_err(bad).code, Code::ExportFailed, "{bad}");
    }
    // A folder that has the wanted name: the last step fails, and the half file goes.
    std::fs::create_dir(at.0.join("dir.wav")).unwrap();
    assert!(run(&mut e, &format!("project.export {} --replace", at.q("dir.wav"))).is_err());
    assert_eq!(at.files(""), ["dir.wav", "mix.wav", "take.wav"]);
    // Longer than a WAV file can count: refused before anything is written.
    let far = run(&mut e, &format!("project.export {} --end 100000", at.q("long.wav"))).expect_err("14 GB");
    assert!(far.message.contains("4 GB"), "{far}");
}

/// The window's Cancel (`Engine::progress`): the export ends early and no file is left.
#[test]
fn an_export_can_be_stopped() {
    let at = Place::new("stop-export");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {wav}"));
    let how_far = e.progress();
    let stopper = std::thread::spawn({
        let p = how_far.clone();
        move || {
            use std::sync::atomic::Ordering::Relaxed;
            let t0 = std::time::Instant::now();
            while p.done.load(Relaxed) == 0 && t0.elapsed().as_secs() < 20 {
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            let seen = (p.done.load(Relaxed), p.total.load(Relaxed));
            p.cancel.store(true, Relaxed);
            seen
        }
    });
    let r = ok(&mut e, &format!("project.export {} --end 4000", at.q("mix.wav")));
    let (done, total) = stopper.join().unwrap();
    assert_eq!(r.data["cancelled"], true, "{}", r.text);
    assert!(done > 0 && done < total, "{done} of {total}");
    assert_eq!(at.files(""), ["take.wav"]);
    // The next one runs to its end.
    let r = ok(&mut e, &format!("project.export {}", at.q("mix.wav")));
    assert_eq!((r.data["cancelled"].is_null(), how_far.total.load(std::sync::atomic::Ordering::Relaxed)), (true, 0));
}

/// The same for a Save as that copies the recordings, which takes minutes onto a stick. Cancel closed the
/// dialog, and the song was "Saved" all the same (until 2026-12-29).
#[test]
fn a_save_that_copies_can_be_stopped() {
    use std::sync::atomic::Ordering::Relaxed;
    let at = Place::new("stop-save");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}", at.q("Song")));
    for n in 0..100 {
        let take = format!("take {n}.wav");
        crate::disk::numbered(&at.0.join(&take), n);
        ok(&mut e, &format!("clip.place One {n} {}", at.q(&take)));
    }
    let (before, how_far) = (e.project().clone(), e.progress());
    // As the window does it: asked again and again until the save has answered.
    let over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopper = std::thread::spawn({
        let (p, over) = (how_far.clone(), over.clone());
        move || {
            while !over.load(Relaxed) {
                p.cancel.store(p.done.load(Relaxed) > 1, Relaxed);
                std::hint::spin_loop();
            }
        }
    });
    let r = ok(&mut e, &format!("project.save {} --copy-audio", at.q("Stick/Copy")));
    over.store(true, Relaxed);
    stopper.join().unwrap();
    assert_eq!((r.data["cancelled"].as_bool(), how_far.total.load(Relaxed)), (Some(true), 0), "{}", r.text);
    assert!(!at.0.join("Stick").exists(), "it left {:?}", at.files("Stick/Copy"));
    assert!(*e.project() == before && e.is_dirty() && e.file() == Some(std::path::Path::new(&at.0.join("Song/Song.crucible"))), "the song is the one it was");
    // The next one runs to its end.
    ok(&mut e, &format!("project.save {} --copy-audio", at.q("Stick/Copy")));
    assert_eq!(at.files("Stick/Copy").len(), 101);
}

/// D-060: a track has whatever is on it, so its instrument, its clips of audio and its input all
/// sound together. Until 2026-12-22 the instrument's sound replaced the others'.
#[test]
fn an_instrument_and_audio_on_one_track_both_sound() {
    let at = Place::new("both");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {wav}"));
    let mix = |e: &mut Engine, name: &str| -> Vec<f32> {
        ok(e, &format!("project.export {} --bits 32f --end 1 --replace", at.q(name)));
        hound::WavReader::open(at.0.join(name)).unwrap().samples::<f32>().map(Result::unwrap).collect()
    };
    let audio = mix(&mut e, "audio.wav");
    ok(&mut e, &format!("instrument.set One \"{}\"; clip.add One 0 1; note.add 2 69 0 1 100", crate::rack::test_synth()));
    let both = mix(&mut e, "both.wav");
    ok(&mut e, "clip.remove 1");
    let synth = mix(&mut e, "synth.wav");
    let loud = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(loud(&audio) > 0.05 && loud(&synth) > 0.05);
    let off = both.iter().zip(audio.iter().zip(&synth)).map(|(b, (a, s))| (b - (a + s)).abs()).fold(0.0f32, f32::max);
    assert!(off < 1e-6, "the two together are the sum of each alone: off by {off}");
}

/// The test instrument's one setting, its level, as 8 bytes inside its saved settings.
pub(crate) fn level(e: &Engine, track: u32) -> f64 {
    let s = crate::rack::test_instance(e, track).state().unwrap();
    [1.0f64, 0.5, 0.25].into_iter().find(|v| s.windows(8).any(|w| w == v.to_le_bytes())).expect("a level the tests use")
}

/// The same setting changed as a person would, in the plugin's own window.
pub(crate) fn turn_level(e: &Engine, track: u32, to: f64) {
    let i = crate::rack::test_instance(e, track);
    let mut s = i.state().unwrap();
    let was = level(e, track).to_le_bytes();
    let at = s.windows(8).position(|w| w == was).unwrap();
    s[at..at + 8].copy_from_slice(&to.to_le_bytes());
    i.set_state(&s).unwrap();
    i.counters().touched.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Every project numbers its tracks from 1. Until 2026-12-22 a plugin on track 1 of the next
/// project came up with the settings the last project's had, and the next save kept them.
#[test]
fn another_project_never_gets_this_ones_plugin_settings() {
    let at = Place::new("settings");
    let synth = crate::rack::test_synth();
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; instrument.set One \"{synth}\""));
    turn_level(&e, 1, 0.25);
    ok(&mut e, &format!("project.save {}", at.q("Quiet")));
    turn_level(&e, 1, 0.5); // and not saved
    assert!(e.is_dirty());
    ok(&mut e, &format!("project.new --discard; track.add One; instrument.set One \"{synth}\""));
    assert_eq!(level(&e, 1), 1.0, "a new project's instrument starts as the plugin does");
    ok(&mut e, &format!("project.save {}", at.q("Loud")));
    ok(&mut e, &format!("project.open {}", at.q("Quiet")));
    assert_eq!((level(&e, 1), e.is_dirty()), (0.25, false), "as it was saved, without the change that was not");
    ok(&mut e, &format!("project.open {}", at.q("Loud")));
    assert_eq!(level(&e, 1), 1.0);
    e.close();
}

/// A save that fails (the disk is full, the file is held) must leave everything as it was: a
/// change made in a plugin's window still counts as unsaved. It was marked saved, so the program
/// closed without a word and the change was gone.
#[test]
fn a_failed_save_loses_nothing() {
    let at = Place::new("failed-save");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; instrument.set One \"{}\"; project.save {}", crate::rack::test_synth(), at.q("Song")));
    assert!(!e.is_dirty());
    turn_level(&e, 1, 0.5);
    let in_the_way = at.0.join("Song/Song.crucible.tmp");
    std::fs::create_dir(&in_the_way).unwrap();
    assert_eq!(run(&mut e, "project.save").expect_err("the file cannot be written").code, Code::ProjectSaveFailed);
    assert!(e.is_dirty(), "the change in the plugin is not saved, and it says so");
    std::fs::remove_dir(&in_the_way).unwrap();
    ok(&mut e, "project.save");
    assert!(!e.is_dirty());
    ok(&mut e, &format!("project.new; project.open {}", at.q("Song")));
    assert_eq!(level(&e, 1), 0.5);
    e.close();
}

/// What was changed in an instrument's own window is not in the project's undo steps, so taking the
/// instrument off and undoing that must bring back both the sound and that it is not saved.
#[test]
fn a_change_inside_an_instrument_stays_unsaved_through_undo() {
    let at = Place::new("undo-inside");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; instrument.set One \"{}\"; project.save {}", crate::rack::test_synth(), at.q("Song")));
    ok(&mut e, "instrument.clear One; undo");
    assert!(!e.is_dirty(), "nothing was changed");
    turn_level(&e, 1, 0.5);
    ok(&mut e, "instrument.clear One; undo; track.remove One; undo; redo; undo");
    assert_eq!((level(&e, 1), e.is_dirty()), (0.5, true));
    ok(&mut e, "project.save; instrument.clear One; undo");
    assert_eq!((level(&e, 1), e.is_dirty()), (0.5, false));
    e.close();
}

/// A first save that fails half way (one of the files to copy is held by another program): what
/// it had copied stayed there, and the next try was refused, as the folder "already holds other
/// files".
#[test]
fn a_failed_first_save_can_be_tried_again() {
    let at = Place::new("first-save");
    let (one, two) = (at.wav("one.wav"), at.wav("two.wav"));
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {one}; clip.place One 4 {two}"));
    let before = e.project().clone();
    let held = std::fs::File::open(at.0.join("two.wav")).unwrap();
    held.lock().unwrap();
    let save = format!("project.save {} --copy-audio", at.q("New/Song"));
    if let Err(err) = run(&mut e, &save) {
        assert_eq!(err.code, Code::ProjectSaveFailed, "{err}");
        assert!(!at.0.join("New").exists(), "it left {:?}", at.files("New/Song"));
        assert!(*e.project() == before && e.folder().is_none() && e.is_dirty());
        drop(held);
        ok(&mut e, &save);
    } // elsewhere than on Windows a lock is only advice, and the first try worked
    assert_eq!(at.files("New/Song"), ["Song.crucible", "one.wav", "two.wav"]);
}

/// The crash journal is replayed on the last save, so what a line needs from before that save is
/// not there: an undo of something older did nothing, and what followed went wrong or was dropped.
/// Nor can a file or a plugin be counted on to be there still.
#[test]
fn a_crash_brings_back_everything_whatever_came_before_the_save() {
    let at = Place::new("journal");
    let wav = at.wav("take.wav");
    let synth = crate::rack::test_synth();
    let song = at.q("Song");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.add One 0 4; edit.copy 1; project.save {song}"));
    ok(&mut e, "track.add Two; clip.add Two 8 4; project.save; undo; undo"); // older than the journal
    ok(&mut e, "edit.paste One 16; clip.rename 2 Pasted"); // copied two journals ago
    ok(&mut e, "undo; redo; undo; redo"); // of steps that journal knows
    ok(&mut e, &format!("clip.place One 32 {wav}; track.add Keys; instrument.set Keys \"{synth}\""));
    ok(&mut e, "project.rate 96000 --convert; track.add Last");
    ok(&mut e, "undo; undo; redo; redo");
    let end = e.project().clone();
    drop(e); // the crash
    std::fs::remove_file(at.0.join("take.wav")).unwrap();
    let mut e = Engine::new();
    let r = ok(&mut e, &format!("project.open {song}"));
    assert_eq!((r.data["recovered"].as_u64(), r.data["missing"].as_array().map(Vec::len)), (r.data["pending"].as_u64(), Some(1)), "{}", r.text);
    assert!(*e.project() == end, "{}\n{:#?}", r.text, e.project());
    // Crashed again at once: the journal still holds all of it.
    e.close();
    let mut e = Engine::new();
    ok(&mut e, &format!("project.open {song}"));
    assert!(*e.project() == end);
    // What the journal brought back can be undone, step by step, as if nothing had happened.
    ok(&mut e, "undo");
    assert_eq!(e.project().tracks.len(), end.tracks.len() - 1);
    e.close();
}

/// A journal with a line that cannot be done: what came before it is kept, and is still there
/// after a second crash.
#[test]
fn a_damaged_journal_gives_what_it_can() {
    let at = Place::new("damaged");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; project.save {}; track.add One; track.add Two", at.q("Song")));
    let journal = side_of(e.file().unwrap()).join(crucible_project::JOURNAL_FILE);
    drop(e);
    let good = std::fs::read_to_string(&journal).unwrap();
    std::fs::write(&journal, format!("{good}track.remove #77\n!change {{nonsense\ntrack.add Three\n")).unwrap();
    for _ in 0..2 {
        let mut e = Engine::new();
        ok(&mut e, &format!("project.open {}", at.q("Song")));
        assert_eq!(e.project().tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
    }
}

/// A double-click on a project that is already open starts a second Crucible. It took the first
/// one's journal for a crash, replayed it, and the two then saved over each other.
#[test]
fn a_project_is_open_in_one_program_at_a_time() {
    let at = Place::new("twice");
    let mut one = Engine::new();
    ok(&mut one, &format!("project.new; track.add One; project.save {}; track.add Unsaved", at.q("Song")));
    let mut two = Engine::new();
    ok(&mut two, "project.new Mine; track.add Other");
    assert_eq!(run(&mut two, &format!("project.open {} --discard", at.q("Song"))).expect_err("it is open").code, Code::ProjectInUse);
    assert_eq!((two.project().name.as_str(), two.project().tracks.len()), ("Mine", 1), "the refusal changed nothing");
    assert_eq!(run(&mut two, &format!("project.save {} --replace", at.q("Song/Song.crucible"))).expect_err("it is open").code, Code::ProjectInUse);
    // The first one goes on undisturbed, and may open its own project again.
    ok(&mut one, "project.save; track.add More");
    ok(&mut one, &format!("project.open {} --discard", at.q("Song")));
    assert_eq!(one.project().tracks.len(), 2);
    // It moves on, by Save as or to another project, and the file is free.
    ok(&mut one, &format!("project.save {}", at.q("Song v2")));
    ok(&mut two, &format!("project.open {} --discard", at.q("Song")));
    ok(&mut one, "project.new");
    ok(&mut two, &format!("project.open {}", at.q("Song v2")));
    two.close();
    ok(&mut one, &format!("project.open {}", at.q("Song v2")));
}

/// Clips are placed in beats and audio lasts for seconds, so a clip copied at one tempo and
/// pasted at another must be measured again: it played on past its own end, or stopped short.
#[test]
fn audio_pasted_at_another_tempo_or_rate_keeps_its_length() {
    let at = Place::new("paste");
    let wav = at.wav("take.wav"); // one second: two beats at 120
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {wav}; clip.trim 1 --start 0.5 --end 1.5; clip.fade 1 --in 0.25; edit.copy 1"));
    let beats = |t: i64| t as f64 / crucible_project::PPQ as f64;
    ok(&mut e, "project.tempo 60; edit.paste One 8");
    let c = &e.project().clips[1];
    assert_eq!((beats(c.start), beats(c.length), beats(c.offset), beats(c.fade_in)), (8.0, 0.5, 0.25, 0.125));
    ok(&mut e, "project.tempo 240; edit.paste One 16");
    let c = &e.project().clips[2];
    assert_eq!((beats(c.length), beats(c.offset)), (2.0, 1.0));
    // Copied out of a 48 kHz project into one at 96 kHz: converting is asked about, as everywhere.
    ok(&mut e, "project.new --discard; track.add One; project.rate 96000");
    assert_eq!(run(&mut e, "edit.paste One 0").expect_err("another rate").code, Code::SampleRateMismatch);
    ok(&mut e, "edit.paste One 0 --convert");
    assert_eq!(beats(e.project().clips[0].length), 1.0, "half a second at 120");
}

/// Quantize moved the last notes of a take onto the clip's end, where they are neither seen nor
/// heard, and moved notes that a trimmed clip hides.
#[test]
fn quantize_keeps_every_note_in_its_clip() {
    let mut e = Engine::new();
    ok(&mut e, "project.new; track.add One; clip.add One 0 8; note.add 1 60 0.1 1; note.add 1 61 3.95 0.05; note.add 1 62 6.1 1; clip.trim 1 --end 4; clip.quantize 1 --grid 1");
    let starts = |e: &mut Engine| -> Vec<f64> { ok(e, "clip.notes 1").data.as_array().unwrap().iter().map(|n| n["start"].as_f64().unwrap()).collect() };
    assert_eq!(starts(&mut e), [0.0, 3.0, 6.1]);
    // A clip that starts off the grid: its first grid line inside it.
    ok(&mut e, "undo; undo; clip.trim 1 --start 0.05; clip.quantize 1 --grid 1; clip.trim 1 --start 0");
    assert_eq!(starts(&mut e), [1.0, 4.0, 6.0]);
}

/// A file whose rate is the project's own plays from the disk, so what was converted for the old
/// rate is let go (it stayed in memory until the program closed).
#[test]
fn a_new_project_rate_lets_go_of_sound_made_for_the_old_one() {
    let at = Place::new("held");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; project.rate 96000; track.add One; clip.place One 0 {wav} --convert"));
    ok(&mut e, &format!("project.export {}", at.q("mix.wav")));
    assert!(e.sources.megabytes() > 0.5, "{} MB", e.sources.megabytes());
    ok(&mut e, "project.rate 48000");
    assert_eq!(e.sources.megabytes(), 0.0);
}

// ---------------------------------------------------------------- random commands

/// Random numbers that can be had again: a run that fails names its seed.
pub(crate) struct Dice(pub u64);

impl Dice {
    pub(crate) fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % n.max(1) as u64) as usize
    }
    pub(crate) fn of<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.roll(v.len())]
    }
    pub(crate) fn percent(&mut self, p: usize) -> bool {
        self.roll(100) < p
    }
}

/// A value for one argument: mostly one that makes sense in this project, now and then nonsense.
fn value(e: &Engine, d: &mut Dice, command: &str, a: &command::Arg, files: &[String]) -> String {
    use command::Kind;
    let p = e.project();
    let track = |d: &mut Dice| match p.tracks.len() {
        0 => "#1".to_string(),
        n => format!("#{}", p.tracks[d.roll(n)].id),
    };
    let clips = |d: &mut Dice, n: usize| -> String {
        if p.clips.is_empty() {
            return "#1".into();
        }
        (0..n).map(|_| format!("#{}", p.clips[d.roll(p.clips.len())].id)).collect::<Vec<_>>().join(",")
    };
    let nonsense = d.percent(6);
    match (a.kind, a.name) {
        (Kind::Track, _) if nonsense => d.of(&["#999", "0", "-1", "2", "Nobody", "\"\"", "#"]).to_string(),
        (Kind::Track, _) => track(d),
        (Kind::Bool, _) => d.of(&["on", "off"]).to_string(),
        (Kind::Choice(options), _) => d.of(options).to_string(),
        (Kind::Number, _) if nonsense => d.of(&["1e300", "-1e300", "-1000000", "1000000", "999999.9999999", "1e-12", "nan", "-0", "x"]).to_string(),
        (Kind::Number, "db") => format!("{:.1}", d.roll(400) as f64 / 10.0 - 30.0),
        (Kind::Number, "pan") => format!("{}", d.roll(220) as i64 - 110),
        (Kind::Number, "bpm") => format!("{}", d.roll(400)),
        // Beats: on the grid, off it, before the start, and one tick beside another edge.
        (Kind::Number, _) => match d.roll(5) {
            0 => format!("{}", d.roll(24)),
            1 => format!("{}", d.roll(96) as f64 / 4.0),
            2 => format!("{:.8}", d.roll(2_400_000) as f64 / 100_000.0),
            3 => format!("-{}", d.roll(8) as f64 / 2.0),
            _ if p.clips.is_empty() => "0".into(),
            _ => {
                let c = &p.clips[d.roll(p.clips.len())];
                let at = [c.start, c.start + c.length, c.start + c.length / 2, c.start + 1, c.start + c.length - 1][d.roll(5)];
                format!("{:.8}", at as f64 / crucible_project::PPQ as f64)
            }
        },
        (Kind::Int, _) if nonsense => d.of(&["-9223372036854775808", "9223372036854775807", "-1", "0", "100000"]).to_string(),
        (Kind::Int, "hz") => d.of(&["44100", "48000", "96000", "192000", "12345"]).to_string(),
        (Kind::Int, "tracks") => format!("{}", d.roll(5) as i64 - 2),
        (Kind::Int, "unit") => d.of(&["1", "2", "4", "8", "16", "32", "3"]).to_string(),
        (Kind::Int, "pitch") if command == "notes.move" => format!("{}", d.roll(49) as i64 - 24),
        (Kind::Int, "by") => format!("{}", d.roll(257) as i64 - 128),
        (Kind::Int, "pitch" | "to-pitch" | "velocity") => format!("{}", d.roll(130)),
        (Kind::Int, _) => format!("{}", d.roll(6)),
        (_, "clips") => { let n = 1 + d.roll(4); clips(d, n) }
        (_, "clip") => clips(d, 1),
        (_, "tracks") => { let n = 1 + d.roll(3); (0..n).map(|_| track(d)).collect::<Vec<_>>().join(",") }
        (_, "source" | "file" | "missing") => d.of(files).clone(),
        (_, "kind") => d.of(&["reverb", "irreverb", "delay", "echo", "fuzz"]).to_string(),
        (_, "setting") => { let k = d.of(crucible_dsp::KINDS); d.of(k.params).name.to_string() }
        (_, "value") => d.of(&["0", "1", "50", "0.5", "hall", "plate", "on", "off", "-3", "1e9"]).to_string(),
        (_, "input") => d.of(&["1", "2", "1-2", "3-4", "none", "0", "2-1", "99", "x"]).to_string(),
        (_, "keyboard") => d.of(&["all", "Axiom", "\"a b\""]).to_string(),
        (_, "notes") if command != "clip.take" && nonsense => d.of(&["0", "3-1", "x", "\"\"", "1-", "1-99999999999"]).to_string(),
        (_, "notes") if command != "clip.take" => d.of(&["all", "all", "1", "1-3", "2,4-5", "1-9999"]).to_string(),
        (_, "notes") => { let n = d.roll(6); (0..n).map(|_| format!("{}:{}:{}:{}", d.roll(130), d.roll(4000), d.roll(2000), d.roll(130))).collect::<Vec<_>>().join(",") }
        _ if command == "project.rename" && nonsense => d.of(&["CON", "\"a/b\"", "\"\""]).to_string(),
        _ => d.of(&["Keys", "\"Two words\"", "\"It''s; a 'test' #1\"", "\"--name\"", "Ünïcødé", "\"say \"\"hi\"\"\"", "Keys"]).to_string(),
    }
}

/// A MIDI file, an AIFF and an OGG: sound and notes that are not a WAV.
fn other_files(at: &Place) -> [String; 3] {
    use crate::smf::tests::{file, track};
    use crate::wav::tests::{comm, form, ssnd};
    let part = |key: u8| track(&[(240, &[0x90, key, 100]), (480, &[0x80, key, 0]), (0, &[0xE0, 0, 70])]);
    std::fs::write(at.0.join("tune.mid"), file(1, 480, &[part(60), part(40)])).unwrap();
    std::fs::write(at.0.join("old.aif"), form(&[comm(2, 24_000, 16, 48_000, None), ssnd(0, &vec![7; 96_000])], false)).unwrap();
    std::fs::write(at.0.join("tone.ogg"), crate::audio::tests::TONE_OGG).unwrap();
    ["tune.mid", "old.aif", "tone.ogg"].map(|n| at.q(n))
}

/// One random command out of the whole table: every one that edits, so new ones join by themselves.
/// (Not `instrument.set`: loading a plugin thousands of times tests the plugin.)
pub(crate) fn anything(e: &Engine, d: &mut Dice, files: &[String]) -> String {
    use command::Effect::{Clipboard, Edit, History};
    let table: Vec<_> = Engine::specs().iter().filter(|s| matches!(s.effect, Edit | History | Clipboard) && !matches!(s.name, "instrument.set" | "project.demo")).collect();
    // An empty project refuses nearly everything: start it off.
    let wanted = if e.project().tracks.is_empty() || d.percent(4) {
        "track.add"
    } else if e.project().clips.len() < 6 && d.percent(50) {
        d.of(&["clip.add", "clip.place", "clip.take", "clip.copy"])
    } else {
        d.of(&table).name
    };
    let s = command::find(Engine::specs(), wanted).unwrap();
    let mut line = s.name.to_string();
    for a in s.args {
        if a.required || d.percent(40) {
            line.push_str(&format!(" --{} {}", a.name, value(e, d, s.name, a, files)));
        }
    }
    line
}

/// What the window does with `Engine::sync`: keep a copy, and change only what it is told changed.
#[derive(Default)]
struct WindowCopy {
    revision: Option<u64>,
    project: serde_json::Value,
}

impl WindowCopy {
    fn follow(&mut self, e: &mut Engine) {
        let mut s = e.sync(self.revision);
        self.revision = s["revision"].as_u64();
        let mut project = s["project"].take();
        if s["full"] == false {
            let id = |c: &serde_json::Value| c["id"].as_u64();
            let mut all = std::mem::take(self.project["clips"].as_array_mut().unwrap());
            for c in project["clips"].as_array().unwrap() {
                all.retain(|x| id(x) != id(c));
                all.push(c.clone());
            }
            project["clips"] = s["order"].as_array().unwrap().iter().map(|o| all.iter().find(|c| id(c) == o.as_u64()).expect("a clip the window has").clone()).collect();
        }
        self.project = project;
    }
}

/// The first place where two projects differ, in words.
fn difference(a: &crucible_project::Project, b: &crucible_project::Project) -> String {
    use serde_json::Value::{self, Array, Null, Object};
    fn look(a: &Value, b: &Value, at: &str) -> Option<String> {
        match (a, b) {
            _ if a == b => None,
            (Array(x), Array(y)) if x.len() == y.len() => x.iter().zip(y).enumerate().find_map(|(i, (x, y))| look(x, y, &format!("{at}[{i}]"))),
            (Object(x), Object(y)) => x.keys().chain(y.keys()).find_map(|k| look(x.get(k).unwrap_or(&Null), y.get(k).unwrap_or(&Null), &format!("{at}.{k}"))),
            _ => Some(format!("{at} is {a}, not {b}")),
        }
    }
    look(&serde_json::to_value(a).unwrap(), &serde_json::to_value(b).unwrap(), "project").unwrap_or_else(|| "nothing".into())
}

/// The seeds to run: a few, or CRUCIBLE_CHAOS=<how many> for a night, or <from>-<to> for some of them.
pub(crate) fn runs(few: u64) -> std::ops::RangeInclusive<u64> {
    let asked = std::env::var("CRUCIBLE_CHAOS").unwrap_or_default();
    let n = |s: &str, or: u64| s.trim().parse().unwrap_or(or);
    match asked.split_once('-') {
        Some((from, to)) => n(from, 1)..=n(to, few),
        None => 1..=n(&asked, few),
    }
}

/// Thousands of random commands. After each the project is sound, one that was refused changed
/// nothing, and the window's copy is right. At the end everything can be undone and redone; a crash
/// brings back all of it from the journal; saved and opened again it is the same; and it can still
/// be heard.
#[test]
fn random_commands_never_break_the_project() {
    let at = Place::new("random");
    let mut files = vec![at.wav("one.wav"), at.wav("two.wav"), at.q("gone.wav"), "\"\"".into()];
    std::fs::write(at.0.join("not audio.wav"), b"hello").unwrap();
    files.push(at.q("not audio.wav"));
    files.extend(other_files(&at));
    let mut mixed = 0;
    for seed in runs(6) {
        let mut d = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut e = Engine::new();
        let name = format!("run {seed}");
        ok(&mut e, &format!("project.new; project.save {}", at.q(&name)));
        let start = e.project().clone();
        let mut window = WindowCopy::default();
        let mut log: Vec<String> = Vec::new();
        let mut done = 0;
        for _ in 0..900 {
            // Saved now and then, so that the journal starts afresh with undo steps and copied
            // clips from before it.
            let line = if d.percent(1) { "project.save".to_string() } else { anything(&e, &mut d, &files) };
            let before = e.project().clone();
            log.push(line.clone());
            let tail = |log: &[String]| format!("seed {seed}, after:\n{}", log[log.len().saturating_sub(12)..].join("\n"));
            match run(&mut e, &line) {
                Ok(_) => {
                    done += 1;
                    assert!(!line.starts_with("midi.place") || line.contains("tune.mid"), "no MIDI file, and yet: {line}");
                }
                Err(err) => {
                    assert!(!line.contains("midi.place") || matches!(err.code, Code::MidiFileUnreadable | Code::BadArgument | Code::ValueOutOfRange | Code::TrackNotFound | Code::TrackAmbiguous), "{line}: {err}");
                    assert!(*e.project() == before, "refused ({err}), yet it changed something. {}", tail(&log));
                    assert_ne!(err.code, Code::Uncategorised, "{err}. {}", tail(&log));
                }
            }
            if let Err(why) = e.project().validate() {
                panic!("{why}. {}", tail(&log));
            }
            window.follow(&mut e);
            let whole = serde_json::to_value(e.project()).unwrap();
            assert!(window.project == whole, "the window's copy went out of step. {}", tail(&log));
        }
        assert!(done > 300, "seed {seed}: only {done} of 900 were accepted, so this tests little");

        // The crash: a new engine with nothing but the last save and the journal. A fader still in
        // hand is let go first: a drag is one step, written down when it ends.
        e.end_drag(None);
        let end = e.project().clone();
        let mut crashed = std::mem::take(&mut e);
        crashed.lock = None; // the system lets go of a dead program's files
        let r = ok(&mut e, &format!("project.open {}", at.q(&name)));
        assert!(*e.project() == end, "seed {seed}: the journal brought back something else: {}. {}. Last:\n{}", difference(e.project(), &end), r.text, log[log.len().saturating_sub(60)..].join("\n"));

        // All the way forward, all the way back, and forward again, in the one that knows every step.
        // (Undo keeps 1000 steps; these are fewer. The last command may have been an undo.)
        while !ok(&mut crashed, "redo").data["redone"].is_null() {}
        let last = crashed.project().clone();
        while !ok(&mut crashed, "undo").data["undone"].is_null() {}
        assert!(*crashed.project() == start, "seed {seed}: undoing everything does not lead back to the start");
        while !ok(&mut crashed, "redo").data["redone"].is_null() {}
        assert!(*crashed.project() == last, "seed {seed}: undone and redone, it is another project: {}", difference(crashed.project(), &last));
        drop(crashed);

        // Saved and opened again: the same project, and it mixes without a fault.
        ok(&mut e, "project.save");
        let saved = e.project().clone();
        drop(e);
        let mut back = Engine::new();
        let folder = at.0.join(&name);
        let file = std::fs::read_dir(&folder).unwrap().flatten().map(|f| f.path()).find(|f| f.extension().is_some_and(|x| x == "crucible")).unwrap();
        ok(&mut back, &format!("project.open \"{}\"", file.display()));
        assert!(*back.project() == saved, "seed {seed}: saved and opened, it is another project: {}", difference(back.project(), &saved));
        match run(&mut back, &format!("project.export {} --bits 32f --start 0 --end 24", at.q(&format!("{seed}.wav")))) {
            Ok(r) => {
                mixed += 1;
                let all: Vec<f32> = hound::WavReader::open(at.0.join(format!("{seed}.wav"))).unwrap().samples::<f32>().map(Result::unwrap).collect();
                assert!(all.iter().all(|v| v.is_finite()), "seed {seed}: the mix holds something that is not a number. {}", r.text);
            }
            // An IR Reverb that has no file yet: the one refusal there is.
            Err(err) => assert_eq!(err.code, Code::EffectRefused, "seed {seed}: {err}"),
        }
    }
    assert!(mixed > 0, "no project could be mixed, so that part tested nothing");
}

/// What the driver went through, in words.
fn e_text(t: &crucible_audio_io::stand_in::Tally) -> String {
    use std::sync::atomic::Ordering::Relaxed;
    format!("opened {} times, open now: {:?}", t.opens.load(Relaxed), t.open.lock().unwrap())
}

/// The same table of commands while the song plays, records, jumps and stops, keys are played, mixes
/// are exported and the interface is pulled out and plugged in again, in any order. Since 2026-12-28 the
/// driver has bad manners as well (`stand_in::Manners`: any buffer size, late, silent, dead, busy, or
/// it hangs), keyboards come and go, the person goes to other programs, and time passes. Whatever
/// happens, the project stays sound, a crash loses nothing, no command takes longer than its limit, no
/// driver has two streams at once or is played through after it was let go, sound comes back by itself
/// once the driver behaves, and one Stop and one Play get out of anything.
#[test]
fn random_commands_while_it_plays() {
    use crucible_audio_io::stand_in;
    use crucible_midi_io::stand_in as keyboards;
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, Instant};
    let at = Place::new("random-live");
    let mut files = vec![at.wav("one.wav"), at.wav("two.wav"), at.q("gone.wav")];
    std::fs::write(at.0.join("not audio.wav"), b"hello").unwrap();
    files.push(at.q("not audio.wav"));
    files.extend(other_files(&at));
    let synth = crate::rack::test_synth();
    let (mut played, mut takes) = (0u64, 0u64);
    for seed in runs(4) {
        let mut d = Dice(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1);
        let mut e = Engine::new();
        e.plugged = true;
        stand_in::plug(Some(stand_in::NAME));
        // Every fourth run with a polite one, as before.
        let manners = |d: &mut Dice| if seed % 4 == 0 || d.percent(30) { stand_in::Manners::default() } else { stand_in::Manners::of(d.roll(1 << 30) as u64) };
        stand_in::behave(manners(&mut d));
        keyboards::plug("usb-1", "Axiom 61");
        let tally = stand_in::tally();
        let name = format!("run {seed}");
        ok(&mut e, &format!("project.new; track.add Keys; instrument.set Keys \"{synth}\"; track.add Guitar --input 1; clip.place Guitar 0 {}; project.save {}", files[0], at.q(&name)));
        let mut log: Vec<String> = Vec::new();
        for _ in 0..260 {
            let roll = d.roll(24);
            let line = match roll {
                // The track with the instrument goes sooner or later, and nothing records without one.
                _ if !e.rack.any_loaded() && d.percent(25) => format!("track.add Synth; instrument.set {} \"{synth}\"", value(&e, &mut d, "", &crate::TRACK, &files)),
                0 | 1 => "transport.play".to_string(),
                2 if d.percent(40) => format!("transport.loop --state {}", d.of(&["on", "off"])),
                2 => format!("transport.loop {} {}", d.roll(24) as f64 / 4.0, d.roll(28) as f64 / 4.0),
                3 => format!("transport.play --from {}", d.roll(24)),
                4 => "transport.stop".to_string(),
                5 => format!("transport.metronome {} --level -{} --count-in {}", d.of(&["on", "off"]), d.roll(31), d.of(&["on", "off"])),
                6 => "transport.record".to_string(),
                7 => "transport.record --count-in on".to_string(),
                8 | 9 => format!("transport.seek {}", d.roll(24)),
                10 => "transport.status".to_string(),
                11 => "instrument.status".to_string(),
                12 => "input.status".to_string(),
                13 | 14 => format!("instrument.note {} {} --seconds 0.02", value(&e, &mut d, "", &crate::TRACK, &files), 40 + d.roll(40)),
                15 => format!("project.export {} --replace --start 0 --end 2 --bits 16", at.q("mix.wav")),
                16 => format!("track.live {} --state {}", value(&e, &mut d, "", &crate::TRACK, &files), d.of(&["on", "off"])),
                17 if d.percent(35) => {
                    match d.roll(7) {
                        0 | 1 => {
                            stand_in::behave(manners(&mut d));
                            log.push("(the driver has other manners)".to_string());
                        }
                        2 => keyboards::plug(d.of(&["usb-1", "usb-2"]), d.of(&["Axiom 61", "Pads"])),
                        3 => d.of(&[keyboards::unplug, keyboards::drop_out])(d.of(&["usb-1", "usb-2"])),
                        4 => (0..d.roll(1_500)).for_each(|k| keyboards::send("usb-1", &[0x90, (k % 128) as u8, (k % 90) as u8])),
                        5 => e.in_front(d.percent(50)),
                        _ => {
                            e.again.ahead += Duration::from_secs(1 + d.roll(20) as u64);
                            e.tend();
                        }
                    }
                    e.project().validate().unwrap();
                    continue;
                }
                17 if d.percent(50) => {
                    // The cable: pulled while the device is open, or put back. Pulled out, the laptop's own
                    // sound may be there instead. Or another program takes the inputs, or the driver is
                    // reset, or Windows reports a change that means nothing.
                    let there = *d.of(&[Some(stand_in::NAME), Some(stand_in::NAME), Some(stand_in::NO_INPUTS), Some("Laptop Speakers"), None]);
                    if d.percent(20) {
                        stand_in::stir();
                    } else {
                        stand_in::plug(there);
                    }
                    if there != Some(stand_in::NAME) && let Some(out) = crate::play::stand_in(&e) {
                        out.pull_out();
                    }
                    log.push(format!("(plugged in: {})", there.unwrap_or("nothing")));
                    continue;
                }
                _ => anything(&e, &mut d, &files),
            };
            let before = e.project().clone();
            log.push(line.clone());
            let tail = |log: &[String]| format!("seed {seed}, after:\n{}", log[log.len().saturating_sub(16)..].join("\n"));
            let recording = e.take.is_some();
            let t0 = Instant::now();
            let result = run(&mut e, &line);
            // The driver gets 150 ms, and twice that when it was late before; what is left is the
            // command's own work, on a computer that does other things too.
            assert!(t0.elapsed() < Duration::from_secs(5) || line.starts_with("project.export"), "{line} took {:?}. {}", t0.elapsed(), tail(&log));
            assert!(tally.most.load(Relaxed) <= 1 && tally.after_the_end.load(Relaxed) == 0, "{} streams of one device at once, {} calls after the end. {}", tally.most.load(Relaxed), tally.after_the_end.load(Relaxed), tail(&log));
            match result {
                Ok(_) => {
                    played += u64::from(e.player.is_some());
                    takes += u64::from(recording && e.take.is_none());
                }
                Err(err) => {
                    assert_ne!(err.code, Code::Uncategorised, "{err}. {}", tail(&log));
                    // A device found dead ends the take, and the take is kept.
                    assert!(roll < 18 || line.contains(synth) || *e.project() == before, "refused ({err}), yet it changed something. {}", tail(&log));
                }
            }
            if let Err(why) = e.project().validate() {
                panic!("{why}. {}", tail(&log));
            }
            if d.percent(30) {
                std::thread::sleep(std::time::Duration::from_millis(5)); // let it play a little
            }
        }
        let tail = || format!("seed {seed}. {}. Last:\n{}", e_text(&tally), log[log.len().saturating_sub(40)..].join("\n"));
        // "Playing" is not said of a song that stands still. (While a bar is counted in, that goes on.)
        let place = |e: &mut Engine| Some(ok(e, "transport.status").data).filter(|s| s["playing"] == true).map(|s| (s["frame"].as_u64(), s["count_in"]["seconds_left"].to_string()));
        let (t0, was) = (Instant::now(), place(&mut e));
        while was.is_some() && place(&mut e) == was {
            assert!(t0.elapsed() < Duration::from_secs(10), "playing, and nothing moves. {}", tail());
            std::thread::sleep(Duration::from_millis(5));
        }
        // The driver behaves again, and nobody does anything: whoever needs a device has one.
        stand_in::behave(stand_in::Manners::default());
        stand_in::plug(Some(stand_in::NAME));
        e.in_front(true);
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(10)); // for a driver that is still coming back
            e.again.ahead += Duration::from_millis(500);
            e.tend();
        }
        assert!(e.player.is_some() || e.standby.is_some() || !(e.rack.any_loaded() || crate::play::listening(&e)), "40 seconds later there is still no device: {:?}. {}", e.rack.silent, tail());
        // One Stop, whatever was going on. Then Play, and the song moves.
        ok(&mut e, "transport.stop");
        assert!(e.take.is_none() && e.player.is_none(), "seed {seed}");
        ok(&mut e, "track.add Last; clip.add Last 0 64; transport.loop --state off; transport.play");
        let t0 = std::time::Instant::now();
        loop {
            let s = ok(&mut e, "transport.status");
            assert_eq!(s.data["playing"], true, "seed {seed}: {}", s.text);
            if s.data["beat"].as_f64().unwrap() > 0.05 {
                break;
            }
            assert!(t0.elapsed().as_secs() < 10, "seed {seed}: the song does not move: {}", s.text);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        ok(&mut e, "transport.stop");

        // The crash.
        e.end_drag(None);
        let end = e.project().clone();
        let mut crashed = std::mem::take(&mut e);
        crashed.lock = None;
        let r = ok(&mut e, &format!("project.open {}", at.q(&name)));
        assert!(*e.project() == end, "seed {seed}: the journal brought back something else: {}. {}. Last:\n{}", difference(e.project(), &end), r.text, log[log.len().saturating_sub(60)..].join("\n"));
        crashed.journal = None; // it belongs to the other one now
        crashed.close();
        e.close();
        ["usb-1", "usb-2"].iter().for_each(|k| keyboards::unplug(k));
    }
    let n = runs(4).count() as u64;
    assert!(played > 40 * n && takes > 2 * n, "in {n} runs it played during {played} commands and ended {takes} takes, so this tests little");
}
