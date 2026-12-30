//! The disk as it can be: every write fails once, and somebody works in Explorer at the same time
//! (2026-12-28). What was saved must be there, what was not must be said.

use crate::chaos::{Dice, Place, level, ok, run, runs, turn_level};
use crate::keeping::{crash, heard, rolls};
use crate::{Engine, Reply, side_of};
use crucible_diagnostics::{Code, DawError, files, files::faults};
use crucible_project::{self as store, Content, Project};
use std::path::{Path, PathBuf};

/// Every file below a folder.
fn all_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().flat_map(|f| if f.path().is_dir() { all_files(&f.path()) } else { vec![f.path()] }).collect()
}

/// The project with its paths spelled one way: a folder given with other slashes is the same one.
fn plain(p: &Project) -> Project {
    let mut p = p.clone();
    store::rename_files(&mut p, |f| Some(f.replace('\\', "/")));
    p
}

type Act = fn(&Place, &mut Engine) -> Result<Reply, DawError>;

/// Each thing the program does with files, done with every one of its writes failing in turn: the disk is
/// full, the folder is gone, or somebody else has the file. After each: the project's file is the old one or
/// the new one, whole, with its instrument's sound; nothing half-made is left; what does not work is said;
/// the same again works; and a crash right then loses nothing that was not said to be unprotected.
#[test]
fn every_write_fails_once() {
    let acts: &[(&str, Act)] = &[
        ("save", |_, e| run(e, "track.add More; project.save")),
        ("save as, with the audio", |at, e| run(e, &format!("project.save {} --copy-audio", at.q("Copy")))),
        ("a new name", |_, e| run(e, "project.rename Better; project.save")),
        ("first save", |at, e| run(e, &format!("project.open {} --as-copy --discard; track.add New; project.save {} --replace", at.q("Song"), at.q("First")))),
        ("a copy", |at, e| run(e, &format!("project.open {} --as-copy --discard; track.add New; track.add Newer", at.q("Song")))),
        ("edits", |_, e| run(e, "track.add A; track.gain 1 -3; undo; redo; track.add B; edit.copy 1; edit.paste 1 8")),
        ("open", |at, e| run(e, &format!("project.save; project.open {}", at.q("Song")))),
        ("export", |at, e| run(e, &format!("project.export {} --replace --end 1", at.q("mix.wav")))),
        ("export mp3", |at, e| run(e, &format!("project.export {} --replace --end 1", at.q("mix.mp3")))),
        // Two tracks hear it, so it is two lines in the journal; and it goes on after the first are written.
        ("a take", |_, e| {
            run(e, &format!("instrument.set Two \"{}\"; track.live One; track.live Two; transport.record", crate::rack::test_synth()))?;
            rolls(e);
            for (n, line) in ["instrument.note One 60; instrument.note Two 64", "instrument.note One 62; instrument.note Two 65"].into_iter().enumerate() {
                run(e, line)?;
                heard(e, n * 2 + 2);
                crate::record::write_down(e, false);
            }
            run(e, "transport.stop")
        }),
    ];
    let synth = crate::rack::test_synth();
    let all = std::env::var_os("CRUCIBLE_CHAOS").is_some();
    // Each on a thread of its own: so are the faults, and it takes a third of the time.
    let tried: usize = std::thread::scope(|s| {
        let each: Vec<_> = acts.iter().map(|(name, act)| s.spawn(move || fail_each(name, *act, synth, all))).collect();
        each.into_iter().map(|t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).sum()
    });
    assert!(tried > 80, "only {tried} writes failed, so this tests little");
}

/// How many writes of `act` were made to fail. `all`: each with every error, not with one or two.
fn fail_each(name: &str, act: Act, synth: &str, all: bool) -> usize {
    let mut tried = 0;
    {
        // Two errors for every write: a full disk, and a folder that went away; and a file in use where
        // that is what happens. Until the act runs through with none of its writes left to fail.
        for (at_n, error) in (1..).flat_map(|n| [(n, 112), (n, 3), (n, 32)]) {
            if !all && error != 32 && (error == 3) != (at_n % 2 == 0) {
                continue;
            }
            let at = Place::new(&format!("fault {name}"));
            let wav = at.wav("take.wav");
            let mut e = Engine::new();
            ok(&mut e, &format!("project.new; track.add One; instrument.set One \"{synth}\"; clip.place One 0 {wav}"));
            turn_level(&e, 1, 0.5);
            ok(&mut e, &format!("project.save {}", at.q("Song")));
            let mixes = name.starts_with("export");
            if mixes {
                ok(&mut e, &format!("project.export {} --end 1; project.export {} --end 1", at.q("mix.wav"), at.q("mix.mp3")));
            }
            ok(&mut e, "track.add Two");
            let song = at.0.join("Song/Song.crucible");
            let old = store::load(&song).unwrap().project;

            faults::start(at_n, error);
            let done = act(&at, &mut e);
            let calls = faults::stop();
            let what = format!("{name}, error {error} at {}", calls.get(at_n - 1).map_or("none", String::as_str));
            if error == 32 && !calls.get(at_n - 1).is_some_and(|c| c.starts_with("rename") || c.starts_with("append")) {
                if calls.len() < at_n { break } else { continue }
            }
            tried += 1;
            if let Err(err) = &done {
                assert!(err.code != Code::Uncategorised && err.message.contains(&format!("os error {error}")), "{what}: {err}");
            }
            // What is on the disk is whole.
            for f in all_files(&at.0) {
                let ext = f.extension().and_then(|x| x.to_str()).unwrap_or_default();
                assert!(!matches!(ext, "tmp" | "part"), "{what}: it left {}", f.display());
                if ext == "crucible" {
                    let l = store::load(&f).unwrap_or_else(|err| panic!("{what}: {err}"));
                    assert!(l.project.tracks == old.tracks || l.project.tracks == e.project().tracks || done.is_err(), "{what}: {} is neither the old project nor the new one", f.display());
                    assert!(l.states.values().any(|s| s.windows(8).any(|w| w == 0.5f64.to_le_bytes())), "{what}: the instrument's sound is not in {}", f.display());
                }
            }
            if name != "a new name" {
                assert!(song.is_file(), "{what}: the project's file is gone");
            }
            assert!(!mixes || hound::WavReader::open(at.0.join("mix.wav")).is_ok_and(|w| w.duration() == 24_000), "{what}: the mix is damaged");
            // Nobody is left to think that a crash would do no harm.
            let off = e.journal_off.clone();
            if let (Ok(r), Some(why)) = (&done, &off) {
                assert!(why.contains(&format!("os error {error}")) && (r.text.contains("W5024") || calls.len() > at_n), "{what}: {}", r.text);
            }
            if off.is_some() {
                ok(&mut e, "track.add Healed");
                assert!(e.journal_off.is_none(), "{what}: the journal does not go on");
            }
            let (now, dirty) = (e.project().clone(), e.is_dirty());
            let reopen = match e.file() { Some(f) => format!("project.open \"{}\"", f.display()), None => format!("project.recover \"{}\"", e.side().unwrap_or_default().display()) };
            crash(e);
            let mut e = Engine::new();
            let r = ok(&mut e, &reopen);
            assert!(plain(e.project()) == plain(&now), "{what}: a crash then lost something. {}", r.text);
            assert_eq!(e.is_dirty(), dirty, "{what}");
            assert_eq!(level(&e, 1), 0.5, "{what}");
            // The same again, with nothing in its way.
            act(&at, &mut e).unwrap_or_else(|err| panic!("{what}: and again: {err}"));
            if let Some(f) = e.file().filter(|_| !e.is_dirty()) {
                assert!(plain(&store::load(f).unwrap().project) == plain(e.project()), "{what}");
            }
            if name == "a take" {
                assert!(e.project().clips.iter().filter(|c| !c.has_audio_file()).count() >= 2, "{what}: a track's part of the take is missing");
            }
            ok(&mut e, "project.new --discard");
            e.close();
            if calls.len() < at_n {
                break;
            }
        }
    }
    tried
}

/// A WAV of a hundredth of a second whose every sample says which one it is.
pub(crate) fn numbered(file: &Path, number: i32) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let spec = hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(file, spec).unwrap();
    (0..480).for_each(|_| w.write_sample(number).unwrap());
    w.finalize().unwrap();
}

/// What must be where, whoever moves it.
#[derive(Default)]
struct Ledger {
    /// Project files, and what was saved in each.
    projects: Vec<(PathBuf, Project)>,
    /// Files of other programs.
    foreign: Vec<(PathBuf, String)>,
}

impl Ledger {
    /// A folder or a file was given another name in Explorer.
    fn renamed(&mut self, from: &Path, to: &Path) {
        files::patiently(|| std::fs::rename(from, to)).unwrap_or_else(|e| panic!("{} is held: {e}", from.display()));
        for p in self.projects.iter_mut().map(|x| &mut x.0).chain(self.foreign.iter_mut().map(|x| &mut x.0)) {
            if let Ok(rel) = p.strip_prefix(from) {
                *p = if rel.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rel) };
            }
        }
    }
    fn check(&self, tail: &str) {
        for (f, p) in &self.projects {
            let l = store::load(f).unwrap_or_else(|e| panic!("what was saved is gone: {e}. {tail}"));
            assert!(l.project.tracks == p.tracks && l.project.clips.len() == p.clips.len(), "{} holds something else than what was saved in it. {tail}", f.display());
        }
        for (f, text) in &self.foreign {
            assert_eq!(std::fs::read_to_string(f).unwrap_or_default(), *text, "{}: another program's file. {tail}", f.display());
        }
    }
}

/// Commands, and between them a second hand in Explorer: it renames the project's folder and its file, moves
/// recordings, puts other files beside them; and now and then the program dies. Whatever was saved is
/// found where the person's folder is now; no clip ever gets another recording; other programs' files stay;
/// and while the song is stopped nothing keeps a folder from being renamed.
#[test]
fn somebody_works_in_explorer_meanwhile() {
    for seed in runs(4) {
        let at = Place::new("explorer");
        let mut d = Dice(seed.wrapping_mul(0xA076_1D64_78BD_642F) | 1);
        let mut e = Engine::new();
        let mut book = Ledger::default();
        let mut log: Vec<String> = Vec::new();
        // Recordings that only their place tells apart: two sessions with the same names and lengths.
        let mut stems = at.0.join("stems 0");
        let mut take = 0;
        for (s, n) in [("Mix1", "Vocals"), ("Mix1", "Bass"), ("Mix2", "Vocals"), ("Mix2", "Bass")] {
            take += 1;
            numbered(&stems.join(s).join(format!("{n}.wav")), take);
        }
        ok(&mut e, "project.new Song; track.add One");
        for n in 1..=4 {
            let f = stems.join(if n < 3 { "Mix1" } else { "Mix2" }).join(if n % 2 == 1 { "Vocals.wav" } else { "Bass.wav" });
            ok(&mut e, &format!("clip.place One {n} \"{}\" --name \"{n}\"", f.display()));
        }
        ok(&mut e, &format!("project.save {}", at.q("Song")));
        book.projects.push((e.file().unwrap().into(), e.project().clone()));
        for step in 0..70 {
            let fresh = |what: &str| at.0.join(format!("{what} {step}"));
            let own = e.file().map(Path::to_path_buf);
            let folder = own.as_deref().and_then(Path::parent).map(Path::to_path_buf);
            let there = folder.as_ref().is_some_and(|f| f.is_dir());
            let act = d.roll(16);
            match act {
                0 | 1 if there => {
                    let to = fresh("Folder");
                    log.push(format!("(the project's folder is now {})", to.display()));
                    book.renamed(folder.as_ref().unwrap(), &to);
                }
                2 if own.as_ref().is_some_and(|f| f.is_file()) => {
                    let to = own.as_ref().unwrap().with_file_name(format!("Snapshot {step}.crucible"));
                    log.push(format!("(its file is now {})", to.display()));
                    book.renamed(own.as_ref().unwrap(), &to);
                }
                3 if there => {
                    let (f, text) = (folder.as_ref().unwrap().join(d.of(&["project.json", "journal.log", "cache", "notes.txt"])), format!("foreign {step}"));
                    if !f.exists() {
                        std::fs::write(&f, &text).unwrap();
                        book.foreign.push((f, text));
                    }
                }
                4 => {
                    let to = fresh("stems");
                    log.push(format!("(the recordings are now in {})", to.display()));
                    files::patiently(|| std::fs::rename(&stems, &to)).unwrap_or_else(|e| panic!("held: {e}"));
                    stems = to;
                    // What the person does about it: one is shown, the rest is looked for.
                    ok(&mut e, "transport.play; transport.stop");
                    if let Some(gone) = crate::audio::missing(e.project(), &e.sources).into_iter().next() {
                        let tail: PathBuf = Path::new(&gone).components().rev().take(2).collect::<Vec<_>>().into_iter().rev().collect();
                        let line = format!("audio.locate \"{gone}\" \"{}\"", stems.join(tail).display());
                        log.push(line.clone());
                        let _ = run(&mut e, &line);
                    }
                }
                5 | 6 => {
                    // The program dies, and the project is opened from where it is now.
                    let (now, file, side) = (e.project().clone(), own.clone(), e.side());
                    let known = file.as_ref().and_then(|f| book.projects.iter().find(|(p, _)| p == f).or_else(|| book.projects.iter().rfind(|(p, _)| p.parent().map(Path::file_name) != f.parent().map(Path::file_name)))).map(|(p, _)| p.clone());
                    let open = match (&file, known) {
                        (None, _) => format!("project.recover \"{}\"", side.unwrap().display()),
                        (Some(f), _) if f.is_file() => format!("project.open \"{}\"", f.display()),
                        // Moved while it was open: the last place the ledger knows of its content.
                        (Some(_), _) => format!("project.open \"{}\"", book.projects.last().unwrap().0.display()),
                    };
                    log.push(format!("(crash) {open}"));
                    crash(std::mem::take(&mut e));
                    let r = ok(&mut e, &open);
                    if !r.text.contains("W5010") {
                        assert!(e.project().tracks == now.tracks && e.project().clips.len() == now.clips.len(), "seed {seed}: a crash lost changes. {}\n{}", r.text, log.join("\n"));
                    }
                }
                7..=9 => {
                    let line = if d.percent(25) { format!("project.save \"{}\"", fresh("Saved").display()) } else if d.percent(20) { format!("project.rename \"Name {step}\"; project.save") } else { "project.save".to_string() };
                    log.push(line.clone());
                    let was_there = own.as_ref().is_some_and(|f| f.is_file());
                    match run(&mut e, &line) {
                        Ok(_) => {
                            let f = e.file().unwrap().to_path_buf();
                            // A new name (or the old one again, after an undo) moves the file; what it held is
                            // among the older versions.
                            if line.ends_with("project.save") && own.as_ref() != Some(&f) {
                                book.projects.retain(|(p, _)| own.as_ref() != Some(p));
                                assert!(!was_there || !store::versions(&side_of(&f)).is_empty(), "seed {seed}: no older version. {}", log.join("\n"));
                            }
                            book.projects.retain(|(p, _)| *p != f);
                            book.projects.push((f, e.project().clone()));
                            assert!(!e.is_dirty());
                        }
                        Err(err) => {
                            log.push(format!("    {err}"));
                            assert!(matches!(err.code, Code::ProjectFolderGone | Code::FileExists | Code::ProjectChanged), "seed {seed}: {err}\n{}", log.join("\n"));
                            // As the window does it: another place is asked for.
                            let line = format!("project.save \"{}\"", fresh("Elsewhere").display());
                            log.push(line.clone());
                            ok(&mut e, &line);
                            book.projects.push((e.file().unwrap().into(), e.project().clone()));
                        }
                    }
                }
                _ => {
                    let line = d.of(&["track.add More", "track.remove 2", "clip.move 1 --by 1", "undo", "redo", "track.gain 1 -2", "clip.copy 2", "track.add More; track.rename 2 Less"]).to_string();
                    log.push(line.clone());
                    let _ = run(&mut e, &line);
                }
            }
            let tail = format!("Seed {seed}, after:\n{}", log[log.len().saturating_sub(14)..].join("\n"));
            book.check(&tail);
            for c in &e.project().clips {
                if let Content::Audio { source, .. } = &c.content
                    && let Ok(mut w) = hound::WavReader::open(source)
                {
                    let number = w.samples::<i32>().next().unwrap().unwrap().to_string();
                    assert!(c.name.starts_with(&number), "clip '{}' plays recording {number}: {source}. {tail}", c.name);
                }
            }
            // Nothing in it is held open.
            if let Some(f) = e.file().and_then(Path::parent).filter(|f| f.is_dir()) {
                let aside = f.with_extension("~");
                // (A virus scanner may look at what was just written.)
                files::patiently(|| std::fs::rename(f, &aside)).and_then(|()| files::patiently(|| std::fs::rename(&aside, f))).unwrap_or_else(|err| panic!("the project's folder is held: {err}. {tail}"));
            }
        }
        e.close();
    }
}

/// One value somewhere in a JSON document, by a roll of the dice.
fn some_value<'a>(v: &'a mut serde_json::Value, d: &mut Dice) -> &'a mut serde_json::Value {
    use serde_json::Value::{Array, Object};
    let inside = match &*v {
        Array(a) => a.len(),
        Object(o) => o.len(),
        _ => 0,
    };
    if inside == 0 || d.percent(4) {
        return v;
    }
    let n = d.roll(inside);
    match v {
        Array(a) => some_value(&mut a[n], d),
        Object(o) => some_value(o.values_mut().nth(n).unwrap(), d),
        _ => unreachable!(),
    }
}

/// A project's file with nonsense in it, from a failing stick or a hand that edited it: it is refused in
/// words and left as it is; or it opens, and then everything works on it, up to the mix.
#[test]
fn a_damaged_project_is_refused_or_works() {
    let at = Place::new("damaged-file");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new Song; track.add One; track.add Two --input 1-2; clip.place One 1 {wav}; clip.fade 1 --in 0.25 --out 0.25; clip.add Two 0 4; note.add 2 60 0 1; note.add 2 64 1 1"));
    ok(&mut e, "fx.add One reverb; fx.add One echo; fx.set One 2 time 60; fx.add Two delay; project.end 12; track.pan Two 30");
    ok(&mut e, &format!("project.save {}", at.q("Song")));
    let file = e.file().unwrap().to_path_buf();
    drop(e);
    let whole: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let nonsense = ["0", "-1", "1", "255", "65536", "4294967295", "9223372036854775807", "-9223372036854775808", "1e308", "-1e308", "1e-300", "0.5", "null", "true", "\"\"", "\"x\"", "\"C:/nowhere.wav\"", "[]", "{}", "[1,1,1]", "48000", "\"audio\"", "\"midi\""];
    let (mut opened, mut refused) = (0, 0);
    for seed in 1..=runs(1).count() as u64 * 160 {
        let mut d = Dice(seed.wrapping_mul(0xE703_7ED1_A0B4_28DB) | 1);
        let mut v = whole.clone();
        for _ in 0..1 + d.roll(2) {
            let was = some_value(&mut v, &mut d);
            // Mostly nonsense of the same kind: another kind is refused at once.
            let kind = std::mem::discriminant(&*was);
            let mut new: serde_json::Value = serde_json::from_str(d.of(&nonsense)).unwrap();
            while std::mem::discriminant(&new) != kind && d.percent(98) {
                new = serde_json::from_str(d.of(&nonsense)).unwrap();
            }
            *was = new;
        }
        let bytes = serde_json::to_vec(&v).unwrap();
        std::fs::write(&file, &bytes).unwrap();
        let mut e = Engine::new();
        if let Err(err) = run(&mut e, &format!("project.open \"{}\" --no-recover", file.display())) {
            refused += 1;
            assert!(matches!(err.code, Code::ProjectReadFailed | Code::ProjectTooNew), "seed {seed}: {err}");
            assert!(std::fs::read(&file).unwrap() == bytes, "seed {seed}: a file that was refused was changed");
            continue;
        }
        opened += 1;
        // Refusals are fine; panics are not, nor a project that makes no sense.
        for line in ["project.info", "track.list", "clip.list", "track.add New", "clip.move 1 --by 1", "clip.trim 1 --end 3", "clip.split 2 1", "clip.copy 1,2", "edit.copy 1; edit.paste 1 6", "clip.quantize 2", "project.tempo 87", "project.rate 44100 --convert", "undo; undo; undo; redo", "fx.list 1", "fx.set 1 1 mix 30", "track.remove 2; undo"] {
            let _ = run(&mut e, line);
            e.project().validate().unwrap_or_else(|why| panic!("seed {seed}, {line}: {why}"));
        }
        if let Err(err) = run(&mut e, &format!("project.export {} --replace --bits 32f --start 0 --end 2", at.q("mix.wav"))) {
            assert!(matches!(err.code, Code::EffectRefused | Code::ExportFailed | Code::AudioMissing | Code::AudioChanged | Code::SampleRateMismatch | Code::AudioFileUnreadable), "seed {seed}: {err}");
        } else {
            let bad = hound::WavReader::open(at.0.join("mix.wav")).unwrap().samples::<f32>().filter(|s| !s.as_ref().unwrap().is_finite()).count();
            assert_eq!(bad, 0, "seed {seed}: samples that are not numbers");
        }
        e.sync(None);
        ok(&mut e, &format!("project.save {} --replace", at.q("Again/Again.crucible")));
        let saved = plain(e.project());
        drop(e);
        let back = store::load(&at.0.join("Again")).unwrap_or_else(|err| panic!("seed {seed}: it saved what it cannot open: {err}"));
        assert!(plain(&back.project) == saved, "seed {seed}: saved and opened, it is another project");
        std::fs::remove_dir_all(at.0.join("Again")).unwrap();
    }
    assert!(opened > 20 && refused > 20, "{opened} opened and {refused} refused: this tests little");
}

/// A crash journal with damage in it: what can be done again is, what cannot is said, and then the whole
/// journal is kept as it was.
#[test]
fn a_damaged_journal_never_costs_more_than_it_must() {
    let at = Place::new("damaged-journal");
    let wav = at.wav("take.wav");
    let mut e = Engine::new();
    ok(&mut e, &format!("project.new; track.add One; project.save {}", at.q("Song")));
    ok(&mut e, &format!("track.add Zwei; clip.add One 0 4; note.add 1 60 0 1; clip.place Zwei 2 {wav}; track.rename Zwei \"Gitarre ü\"; undo; redo; edit.copy 1; edit.paste 1 8; track.gain 1 -12; project.tempo 93; fx.add 1 echo; clip.move 1 --by 2"));
    let journal = e.side().unwrap().join(store::JOURNAL_FILE);
    crash(e);
    // It ended in the middle of a take.
    let mut whole = std::fs::read(&journal).unwrap();
    whole.extend_from_slice(b"!take 0 1 100:144:60:90,9000:128:60:0,\n!take 0 2 200:144:64:90,\n!take 0 1 10000:144:62:90,19000:128:62:0,\n!take 0 1 20000:144:64:90,29000:128:64:0,\n");
    let (mut all, mut part) = (0, 0);
    // 3622: a ";" in a line made two commands of it, and the first was done (2026-12-29).
    for seed in (1..=runs(1).count() as u64 * 200).chain([3622]) {
        let mut d = Dice(seed.wrapping_mul(0xB7E1_5162_8AED_2A6B) | 1);
        let mut b = whole.clone();
        for _ in 0..1 + d.roll(3) {
            let n = d.roll(b.len());
            match d.roll(5) {
                0 => b.truncate(n.max(1)),
                1 => b[n] = d.roll(256) as u8,
                2 => drop(b.drain(n..(n + d.roll(40)).min(b.len()))),
                3 => b.insert(n, *d.of(b"\n;\"'#-0 \xFF")),
                _ => { let line = b[n..].iter().position(|c| *c == b'\n').map_or(b.len(), |p| n + p + 1); let again = b[n..line].to_vec(); b.splice(line..line, again); }
            }
        }
        std::fs::write(&journal, &b).unwrap();
        let mut e = Engine::new();
        let r = ok(&mut e, &format!("project.open {}", at.q("Song")));
        e.project().validate().unwrap_or_else(|why| panic!("seed {seed}: {why}"));
        let (recovered, pending) = (r.data["recovered"].as_u64().unwrap(), r.data["pending"].as_u64().unwrap());
        let side = journal.parent().unwrap();
        let aside: Vec<PathBuf> = all_files(side).into_iter().filter(|f| f.file_name().is_some_and(|n| n.to_string_lossy().starts_with("journal-set-aside"))).collect();
        if r.text.contains("W5010") {
            part += 1;
            assert!(aside.len() == 1 && std::fs::read(&aside[0]).unwrap() == b, "seed {seed}: the damaged journal is not kept");
        } else {
            all += 1;
            assert!(aside.is_empty() && recovered == pending, "seed {seed}: {recovered} of {pending} came back, and nobody said so: {}", r.text);
        }
        // What came back is safe from the next crash.
        let end = e.project().clone();
        crash(e);
        let mut e = Engine::new();
        let r = ok(&mut e, &format!("project.open {}", at.q("Song")));
        assert!(plain(e.project()) == plain(&end), "seed {seed}: {}", r.text);
        crash(e);
        aside.iter().for_each(|f| std::fs::remove_file(f).unwrap());
    }
    assert!(all > 10 && part > 10, "{all} whole, {part} in part: this tests little");
}

/// Names that a command line, a path or a list of files could trip over, through every door there is: they
/// work and come back as they were, or are refused with a code.
#[test]
fn awkward_names_go_through_every_door() {
    let at = Place::new("awkward");
    let long = "x".repeat(99); // twice in the path, which is then longer than Windows once allowed
    let names = [
        "two  spaces", " leading", "--start", "100% done; take #2 'x' (1) & more", "Gitarre Ümläut é", "u\u{308} and ü", "日本語 🎸", "a^b @c ~d `e` $f {g} [h]", "%TEMP%", "..dots", "CON2", "Straße", "STRASSE", "comma, semi; colon", "quote' one", "take.wav", "=1+1", long.as_str(),
    ];
    let q = |p: &Path| format!("\"{}\"", p.display().to_string().replace('"', "\"\""));
    let mut e = Engine::new();
    let mut outlines = std::collections::HashSet::new();
    for (n, name) in names.iter().enumerate() {
        let wav = at.0.join("in").join(format!("{name}.wav"));
        numbered(&wav, (n as i32 + 1) * 100_000);
        ok(&mut e, "project.new --discard; track.add One; track.add Two");
        let r = ok(&mut e, &format!("audio.import {}", q(&wav)));
        let source = r.data["source"].as_str().unwrap().to_string();
        assert_eq!(Path::new(&source).file_name(), wav.file_name(), "{name}");
        ok(&mut e, &format!("clip.place One 0 {}; fx.add Two irreverb; fx.file Two 1 {}", q(Path::new(&source)), q(&wav)));
        outlines.insert(ok(&mut e, &format!("audio.peaks {}", q(Path::new(&source)))).data["peaks"].to_string());
        // Saved under that name, with the recording beside it; closed; opened; exported; and moved.
        let file = at.0.join(name.trim()).join(format!("{}.crucible", name.trim()));
        ok(&mut e, &format!("project.save {} --copy-audio; track.add Three", q(&file)));
        crash(std::mem::take(&mut e));
        let r = ok(&mut e, &format!("project.open {}", q(&file)));
        assert_eq!((e.project().name.as_str(), e.project().tracks.len(), r.data["missing"].as_array().unwrap().len()), (name.trim(), 3, 0), "{name}: {}", r.text);
        let mix = at.0.join(format!("mix {name}.wav"));
        ok(&mut e, &format!("fx.bypass Two 1; project.save; project.export {} --bits 32f", q(&mix)));
        assert!(mix.is_file(), "{name}");
        ok(&mut e, "project.new");
        let moved = at.0.join(format!("moved {n}"));
        std::fs::rename(file.parent().unwrap(), &moved).unwrap();
        let r = ok(&mut e, &format!("project.open {}", q(&moved)));
        assert!(r.data["missing"].as_array().unwrap().is_empty(), "{name}: {}", r.text);
        // Out of its folder: missing, and found again where it is.
        let old = store::audio_files(e.project()).remove(0);
        std::fs::rename(moved.join(wav.file_name().unwrap()), at.0.join(format!("found {name}.wav"))).unwrap();
        ok(&mut e, &format!("project.new; project.open {}", q(&moved)));
        let r = ok(&mut e, &format!("audio.locate {} {}", q(Path::new(&old)), q(&at.0.join(format!("found {name}.wav")))));
        assert!(r.data["missing"].as_array().unwrap().is_empty(), "{name}: {}", r.text);
    }
    assert_eq!(outlines.len(), names.len(), "two files share an outline");
    e.close();
}
