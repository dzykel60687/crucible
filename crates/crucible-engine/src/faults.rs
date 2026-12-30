//! Every way a plugin can go wrong, through everything Crucible does with one (2026-12-28).
//!
//! The test instrument goes wrong on request (`crucible-test-synth`, `faults.rs`). For each fault a
//! project is made while the instrument is still healthy, then the fault is switched on, as an
//! update of the plugin would, and the plugin is scanned and the project used by a child of this
//! test program: opened, played, shown, changed, saved, opened again, exported, the track removed and
//! brought back. Then the same once more. What must hold for all of them is what the person sees:
//!
//! - Crucible lives, or it dies once: the next time it says which plugin it was (E4020) and the
//!   project opens, can be changed and saved, without it.
//! - The project's file is whole, and the instrument's settings in it are, byte for byte, those it
//!   was saved with.
//! - The rest of the song is in the export.

use crate::{Engine, Reply, command, rack};
use crucible_plugin_host::{self as host, ProbeCommand, ProbeOutcome, catalog};
use crucible_project as store;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Where a child works.
const PLACE: &str = "CRUCIBLE_FAULTS_PLACE";
/// How long a child may take. One that hangs is ended then, as a person would.
const LIMIT: Duration = Duration::from_secs(10);

struct Row {
    faults: &'static str,
    /// What a scan says: `ok`, or the code it gives.
    scan: &'static str,
    /// The step at which the first use ends, or "" if it comes through.
    dies: &'static str,
    /// The code the person is told somewhere on the way, or "".
    code: &'static str,
}

const fn row(faults: &'static str, scan: &'static str, dies: &'static str, code: &'static str) -> Row {
    Row { faults, scan, dies, code }
}

const TABLE: &[Row] = &[
    row("clean", "ok", "", ""),
    // It says no.
    row("initdll:false", "E4003", "", "E4003"),
    row("factory:false", "E4003", "", "E4003"),
    row("create:false", "E4003", "", "E4003"),
    row("initialize:false", "E4003", "", "E4003"),
    row("processing:false", "ok", "", "E4003"),
    row("createView:false", "ok", "", "E4008"),
    row("attached:false", "ok", "", "E4008"),
    row("getState:false", "ok", "", "E4007"),
    row("setState:false", "ok", "", "default sound"),
    row("setComponentState:false", "ok", "", "default sound"),
    row("process:false", "ok", "", ""),
    // It crashes.
    row("initdll:crash", "E4004", "open", "E4020"),
    row("initialize:crash", "E4004", "open", "E4020"),
    row("active:crash@2", "ok", "open", "E4020"),
    row("setState:crash", "ok", "open", "E4020"),
    row("process:crash", "ok", "play", "E4020"),
    row("getState:crash@2", "ok", "save", "E4020"),
    row("attached:crash", "ok", "show", "E4020"),
    row("terminate:crash", "ok", "reopen", ""),
    row("exitdll:crash", "ok", "reopen", ""),
    // It hangs.
    row("initialize:hang", "E4005", "open", "E4020"),
    row("setState:hang", "ok", "open", "E4020"),
    row("process:hang", "ok", "play", "E4020"),
    row("getState:hang@2", "ok", "save", "E4020"),
    row("removed:hang", "ok", "show", ""),
    row("terminate:hang", "ok", "reopen", ""),
    // It behaves oddly.
    row("processing:notimpl", "ok", "", ""),
    row("process:nan", "ok", "", ""),
    row("process:inf", "ok", "", ""),
    row("process:silence", "ok", "", ""),
    row("process:slow=20", "ok", "", ""),
    row("getState:slow=300", "ok", "", ""),
    row("out=0", "ok", "", ""),
    row("out=32", "ok", "", ""),
    row("dormant", "ok", "", ""),
    row("latency", "ok", "", ""),
    row("storm", "ok", "", ""),
    row("resize", "ok", "", ""),
    row("leakthread", "ok", "", ""),
    row("twice", "ok", "", ""),
    row("second", "ok", "", ""),
    // More in its settings than the host library can carry (it says so, or it does not).
    row("state=500000", "ok", "", ""),
    row("state=70000000 deaf", "ok", "", "E4022"),
    row("state=70000000", "E4003", "", "E4003"),
];

fn run(e: &mut Engine, line: &str) -> Result<Reply, crucible_diagnostics::DawError> {
    let mut last = Reply::text("");
    for t in command::split_statements(line).unwrap() {
        last = e.execute(&t)?;
    }
    Ok(last)
}

fn place() -> Option<PathBuf> {
    std::env::var_os(PLACE).map(PathBuf::from)
}

fn q(p: &Path) -> String {
    format!("\"{}\"", p.display().to_string().replace('\\', "/"))
}

/// This program again, for one of the children below.
fn child_args(child: &str) -> Vec<String> {
    [format!("faults::{child}").as_str(), "--exact", "--ignored", "--nocapture", "--test-threads=1"].map(String::from).to_vec()
}

/// Run a child in `at`: what it printed, and whether it came to its end.
fn child(child: &str, at: &Path) -> (String, bool) {
    child_within(LIMIT, child, at)
}

fn child_within(limit: Duration, child: &str, at: &Path) -> (String, bool) {
    let log = at.join(format!("{child}.txt"));
    let out = std::fs::File::create(&log).unwrap();
    let mut c = Command::new(std::env::current_exe().unwrap())
        .args(child_args(child))
        .envs([(PLACE, at.to_path_buf()), ("CRUCIBLE_DATA_DIR", at.join("data")), (catalog::FILE_ENV, at.join("plugins.json"))])
        .stdin(Stdio::null())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .unwrap();
    let t0 = Instant::now();
    let status = loop {
        match c.try_wait().unwrap() {
            Some(s) => break Some(s),
            None if t0.elapsed() > limit => {
                c.kill().unwrap();
                c.wait().unwrap();
                break None;
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let said = String::from_utf8_lossy(&std::fs::read(&log).unwrap()).into_owned();
    let ended = status.is_some_and(|s| s.success()) && said.contains("@step end");
    (said, ended)
}

#[test]
#[ignore = "a scan's child"]
fn child_probe() {
    let bundle = PathBuf::from(std::env::args().next_back().unwrap());
    if bundle.exists() {
        crucible_diagnostics::start_child();
        println!(); // the test runner has begun a line
        std::process::exit(host::run_probe_child(&bundle));
    }
}

/// The song, made while the instrument is well.
#[test]
#[ignore = "a child"]
fn child_make() {
    let Some(at) = place() else { return };
    let bundle = at.join("plugins").join(crucible_test_synth::BUNDLE);
    catalog::add_probed(&bundle, host::probe_in_process(&bundle)).expect("the plugin list");
    let mut w = hound::WavWriter::create(at.join("gtr.wav"), hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
    (0..48_000).for_each(|i| w.write_sample(((f64::from(i) * 0.05).sin() * 8000.0) as i16).unwrap());
    w.finalize().unwrap();
    let mut e = Engine::new();
    let go = |e: &mut Engine, line: &str| drop(run(e, line).unwrap_or_else(|err| panic!("{line}: {err}")));
    go(&mut e, &format!("project.new; track.add Keys; instrument.set Keys \"{}\"", crucible_test_synth::NAME));
    rack::test_instance(&e, 1).turn_for_test(crucible_test_synth::PARAM_LEVEL, 0.5);
    go(&mut e, &format!("clip.add Keys 0 1; note.add 1 69 0 1; track.add Gtr; clip.place Gtr 0 {}; project.save {}", q(&at.join("gtr.wav")), q(&at.join("Song"))));
    e.close();
    println!("@step end");
}

/// Everything a person does with it. Each step is named before it is taken, and what they would be
/// told is printed.
#[test]
#[ignore = "a child"]
fn child_use() {
    let Some(at) = place() else { return };
    crucible_diagnostics::start_child();
    let _off = crucible_test_synth::off_screen();
    let mut e = Engine::new();
    let step = |name: &str| println!("@step {name}");
    let tell = |r: Result<Reply, crucible_diagnostics::DawError>| match r {
        Ok(r) => println!("@said {}", r.text.replace('\n', " | ")),
        Err(err) => println!("@said {err}"),
    };
    let song = q(&at.join("Song/Song.crucible"));
    step("open");
    let opened = run(&mut e, &format!("project.open {song}"));
    assert!(opened.is_ok(), "{opened:?}");
    tell(opened);
    tell(run(&mut e, "instrument.status"));
    step("play");
    if let Some(i) = e.rack.loaded(1).cloned() {
        let mut p = i.processor();
        let heard = std::thread::spawn(move || {
            let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
            for k in 0..20 {
                let keys = [host::Midi::note_on(0, 0, 69, 100)];
                p.process(if k == 0 { &keys } else { &[] }, &mut l, &mut r, true);
                assert!(l.iter().chain(&r).all(|x| x.is_finite()), "what was not a number came through");
            }
        });
        heard.join().unwrap();
    }
    let look = e.plugin_service();
    look.tick();
    step("show");
    tell(run(&mut e, "instrument.show Keys"));
    let l = look.clone();
    crucible_test_synth::on_each_tick(move || drop(l.tick()));
    crucible_test_synth::pump(Duration::from_millis(80));
    tell(run(&mut e, "instrument.hide --all"));
    step("change");
    tell(run(&mut e, "track.gain Gtr -3"));
    step("save");
    tell(run(&mut e, "project.save"));
    assert!(!e.is_dirty(), "not saved");
    step("reopen");
    tell(run(&mut e, &format!("project.open {song}")));
    step("export");
    tell(run(&mut e, &format!("project.export {} --replace --bits 32f", q(&at.join("mix.wav")))));
    step("remove");
    tell(run(&mut e, "track.remove Keys"));
    look.tick();
    step("undo");
    tell(run(&mut e, "undo"));
    assert_eq!(e.project().tracks.len(), 2);
    step("close");
    e.close();
    host::instance::goodbye();
    println!("@step end");
}

fn settings(at: &Path) -> Vec<u8> {
    let song = store::load(&at.join("Song/Song.crucible")).expect("the project's file is whole");
    song.states.into_iter().next().expect("the instrument's settings").1
}

/// What matters in what a child printed: its steps, and what a panic said, which is the line after it.
fn short(said: &str) -> String {
    let matters = |l: &str| ["@", "panicked", "CRASH", "crashed in", "assert"].iter().any(|w| l.contains(w));
    let before = std::iter::once("").chain(said.lines());
    before.zip(said.lines()).filter(|(before, l)| matters(l) || before.contains("panicked")).map(|(_, l)| l).collect::<Vec<_>>().join("\n")
}

/// One row: what is wrong, in words.
fn try_row(r: &Row) -> Vec<String> {
    let name: String = r.faults.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let at = crucible_diagnostics::test_folder(&format!("fault-{name}"));
    let plugins = at.join("plugins");
    // Settings of another size are its own from the start; every other fault comes later.
    let bundle = crucible_test_synth::bundle_with(&plugins, if r.faults.starts_with("state=5") { r.faults } else { "clean" }).unwrap();
    let mut wrong = Vec::new();
    let (made, ok) = child("child_make", &at);
    if !ok {
        return vec![format!("the song could not be made: {made}")];
    }
    let before = settings(&at);
    std::fs::write(crucible_test_synth::binary_in(&bundle).with_file_name("faults.txt"), r.faults).unwrap();

    let probe = ProbeCommand { exe: std::env::current_exe().unwrap(), args_before_path: child_args("child_probe") };
    // Among all the other tests Windows takes three to five seconds over a program that crashed.
    let said = match host::probe_isolated(&bundle, &probe, Duration::from_secs(10)) {
        ProbeOutcome::Ok(s) if s.is_instrument => "ok",
        ProbeOutcome::Ok(_) => "listed, but not as an instrument",
        ProbeOutcome::Failed { .. } => "E4003",
        ProbeOutcome::Crashed { .. } => "E4004",
        ProbeOutcome::TimedOut { .. } => "E4005",
    };
    if said != r.scan {
        wrong.push(format!("the scan says {said}, not {}", r.scan));
    }

    let last_step = |s: &str| s.lines().filter_map(|l| l.split("@step ").nth(1)).next_back().unwrap_or("none").trim().to_string();
    let (first, lived) = child("child_use", &at);
    match (lived, last_step(&first)) {
        (true, _) if r.dies.is_empty() => {}
        (true, _) => wrong.push(format!("it came through, and was to die at '{}'", r.dies)),
        (false, at) if at == r.dies => {}
        (false, at) => wrong.push(format!("it died at '{at}', not '{}':\n{}", r.dies, short(&first))),
    }
    // Nor did Crucible do to it what no host may do to a plugin.
    let seen = crucible_test_synth::violations(&bundle);
    if !seen.is_empty() {
        wrong.push(format!("against the rules of VST3: {}", seen.join("; ")));
    }
    // What it did to the program the first time is no reason to lose the project.
    let (again, _) = child("child_use", &at);
    let reached = |s: &str, step: &str| s.contains(&format!("@step {step}"));
    if r.code == "E4020" && !reached(&again, "end") || !reached(&again, "reopen") && r.dies != "show" {
        wrong.push(format!("the second time it came as far as '{}':\n{}", last_step(&again), short(&again)));
    }
    let told: Vec<&str> = first.lines().chain(again.lines()).filter(|l| l.contains("@said")).collect();
    if !told.iter().any(|l| l.contains(r.code)) {
        wrong.push(format!("nobody was told '{}': {told:#?}", r.code));
    }
    if settings(&at) != before {
        wrong.push(format!("the instrument's saved settings are not what they were ({} bytes, now {})", before.len(), settings(&at).len()));
    }
    if reached(&again, "remove") {
        let loud = hound::WavReader::open(at.join("mix.wav")).map(|mut w| w.samples::<f32>().map(|s| s.unwrap().abs()).fold(0.0f32, f32::max)).unwrap_or(0.0);
        if !(0.05..=1.0).contains(&loud) {
            wrong.push(format!("the rest of the song is not in the export (peak {loud})"));
        }
    }
    let _ = std::fs::remove_dir_all(&at);
    wrong
}

/// The table. `CRUCIBLE_FAULT=setState` runs the rows with that in their name.
#[test]
fn whatever_a_plugin_does_the_project_is_safe() {
    let only = std::env::var("CRUCIBLE_FAULT").unwrap_or_default();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let wrong = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                while let Some(r) = TABLE.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    if r.faults.contains(&only) {
                        let found = try_row(r);
                        wrong.lock().unwrap().extend(found.into_iter().map(|w| format!("{}: {w}", r.faults)));
                    }
                }
            });
        }
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "{} things went wrong:\n\n{}", wrong.len(), wrong.join("\n\n"));
}

/// A plugin that was left out stays out, however often the project is opened and saved, until the
/// person says it may be tried again. Then it has the settings it had.
#[test]
fn a_plugin_left_out_comes_back_when_the_person_says_so() {
    let at = crucible_diagnostics::test_folder("fault-retry");
    let bundle = crucible_test_synth::bundle_with(&at.join("plugins"), "clean").unwrap();
    let (made, ok) = child("child_make", &at);
    assert!(ok, "{made}");
    let faults = crucible_test_synth::binary_in(&bundle).with_file_name("faults.txt");
    std::fs::write(&faults, "setState:crash").unwrap();
    assert!(!child("child_use", &at).1, "it was to take the program down");
    // It would work now, but its files are the same to the byte count and the second: only trying
    // can tell.
    let when = faults.metadata().unwrap().modified().unwrap();
    std::fs::write(&faults, "clean         ").unwrap();
    std::fs::File::options().write(true).open(&faults).unwrap().set_modified(when).unwrap();
    let (said, ok) = child("child_retry", &at);
    assert!(ok, "{}", short(&said));
    let _ = std::fs::remove_dir_all(&at);
}

#[test]
#[ignore = "a child"]
fn child_retry() {
    let Some(at) = place() else { return };
    let mut e = Engine::new();
    let song = q(&at.join("Song/Song.crucible"));
    let state = |e: &mut Engine| {
        let r = run(e, "instrument.status").unwrap().data;
        assert_eq!(r["instruments"][0]["left_out"], r["instruments"][0]["state"] == "failed", "{r}");
        (r["instruments"][0]["state"].as_str().unwrap().to_string(), r["instruments"][0]["why"].as_str().unwrap_or_default().to_string())
    };
    for _ in 0..2 {
        run(&mut e, &format!("project.open {song} --discard")).unwrap();
        let (now, why) = state(&mut e);
        assert!(now == "failed" && why.contains("E4020") && why.contains("saved settings"), "{now}: {why}");
        run(&mut e, "track.gain Gtr -2; project.save").unwrap();
    }
    run(&mut e, "instrument.retry Keys").unwrap();
    assert_eq!(state(&mut e), ("loaded".to_string(), String::new()));
    assert!(!e.is_dirty(), "trying again changes nothing in the project");
    let settings = rack::test_instance(&e, 1).state().unwrap();
    assert!(settings.windows(8).any(|w| w == 0.5f64.to_le_bytes()), "it came back without its settings");
    e.close();
    println!("@step end");
}

/// A program ended by hand (Ctrl+C in a long export, Task Manager) is not a plugin's doing. Once the
/// first seconds are over nothing is left out for it. Before that nobody can tell what it was: all that
/// were making their first sounds are left out, none is called the culprit, and one try brings all back.
/// (Until 2026-12-28 the command line, which has no regular look-in, blamed them however long they had
/// played.)
#[test]
fn a_program_ended_by_hand_is_no_plugins_fault() {
    let at = crucible_diagnostics::test_folder("fault-by-hand");
    crucible_test_synth::bundle_with(&at.join("plugins"), "second").unwrap(); // two plugins in one file
    let (made, ok) = child("child_make_two", &at);
    assert!(ok, "{made}");
    for (stay, left_out) in [("6500", false), ("0", true)] {
        std::fs::write(at.join("stay.txt"), stay).unwrap();
        let (said, _) = child("child_ended_by_hand", &at);
        assert!(said.contains("@step ended by hand"), "{}", short(&said));
        let (said, ok) = child("child_look_again", &at);
        assert!(ok, "after {stay} ms: {}", short(&said));
        let (first, then) = said.split_once("@step retry").unwrap();
        assert_eq!(first.matches("DID NOT LOAD (E4020").count(), if left_out { 2 } else { 0 }, "after {stay} ms: {first}");
        if left_out {
            assert!(first.contains("2 instruments") && !first.contains("took Crucible down"), "{first}");
        }
        assert!(!then.contains("DID NOT LOAD"), "{then}");
    }
    let _ = std::fs::remove_dir_all(&at);
}

#[test]
#[ignore = "a child"]
fn child_make_two() {
    let Some(at) = place() else { return };
    let bundle = at.join("plugins").join(crucible_test_synth::BUNDLE);
    catalog::add_probed(&bundle, host::probe_in_process(&bundle)).expect("the plugin list");
    let mut e = Engine::new();
    run(&mut e, &format!("project.new; track.add Keys; instrument.set Keys \"{}\"; track.add Pad; instrument.set Pad \"{}\"; project.save {}", crucible_test_synth::NAME, crucible_test_synth::EFFECT_NAME, q(&at.join("Song")))).unwrap();
    e.close();
    println!("@step end");
}

#[test]
#[ignore = "a child"]
fn child_ended_by_hand() {
    let Some(at) = place() else { return };
    let mut e = Engine::new();
    run(&mut e, &format!("project.open {}", q(&at.join("Song/Song.crucible")))).unwrap();
    assert!(e.rack.loaded(1).is_some() && e.rack.loaded(2).is_some());
    std::thread::sleep(Duration::from_millis(std::fs::read_to_string(at.join("stay.txt")).unwrap().parse().unwrap()));
    println!("@step ended by hand");
    crucible_diagnostics::end_now(1);
}

#[test]
#[ignore = "a child"]
fn child_look_again() {
    let Some(at) = place() else { return };
    let mut e = Engine::new();
    run(&mut e, &format!("project.open {}", q(&at.join("Song/Song.crucible")))).unwrap();
    println!("{}", run(&mut e, "instrument.status").unwrap().text);
    println!("@step retry");
    run(&mut e, "instrument.retry Keys").unwrap();
    println!("{}", run(&mut e, "instrument.status").unwrap().text);
    e.close();
    println!("@step end");
}

/// Another copy of the plugin on a track is chosen, a newer one that passes the scan and then will not
/// start: the one that was there plays on, was never taken down, and stays the one that is meant.
/// (Until 2026-12-28 the track lost its instrument.) One that takes Crucible down at that is no reason to
/// be without the instrument the next time either. And one that works takes over the settings.
#[test]
fn another_copy_is_taken_only_if_it_works() {
    let at = crucible_diagnostics::test_folder("fault-copies");
    for (dir, faults) in [("plugins", "clean"), ("will-not-start", "processing:false"), ("works", "clean"), ("crashes", "active:crash@2")] {
        crucible_test_synth::bundle_with(&at.join(dir), faults).unwrap();
    }
    let (made, ok) = child("child_make", &at);
    assert!(ok, "{made}");
    let (said, _) = child("child_other_copies", &at);
    assert!(said.contains("@step crashes") && !said.contains("@step end"), "{}", short(&said));
    let (said, ok) = child("child_look_again", &at);
    assert!(ok && !said.contains("DID NOT LOAD"), "{said}");
    let _ = std::fs::remove_dir_all(&at);
}

#[test]
#[ignore = "a child"]
fn child_other_copies() {
    let Some(at) = place() else { return };
    crucible_diagnostics::start_child();
    let mut e = Engine::new();
    e.plugged = true; // the stand-in
    e.set_probe(ProbeCommand { exe: std::env::current_exe().unwrap(), args_before_path: child_args("child_probe") });
    let copy = |dir: &str| at.join(dir).join(crucible_test_synth::BUNDLE);
    let there = |e: &Engine| rack::test_instance(e, 1).info().path.clone();
    let level = |e: &Engine, x: f64| rack::test_instance(e, 1).state().unwrap().windows(8).any(|w| w == x.to_le_bytes());
    // The keyboards play another track, so this one is mixed ahead.
    run(&mut e, &format!("project.open {}; instrument.set Gtr \"{}\"; clip.add Keys 1 60; transport.play", q(&at.join("Song/Song.crucible")), crucible_test_synth::NAME)).unwrap();
    let first = rack::test_instance(&e, 1);
    first.turn_for_test(crucible_test_synth::PARAM_LEVEL, 0.25);
    first.counters().touched.store(true, std::sync::atomic::Ordering::Relaxed); // as its window does
    let err = run(&mut e, &format!("instrument.set Keys {}", q(&copy("will-not-start")))).unwrap_err();
    assert_eq!(err.code.id(), "E4003", "{err}");
    let now = run(&mut e, "instrument.status").unwrap();
    assert!(e.rack.loaded(1).is_some(), "the track lost its instrument: {}", now.text);
    assert!(std::sync::Arc::ptr_eq(first.counters(), rack::test_instance(&e, 1).counters()), "it was taken down for that");
    assert!(there(&e) == copy("plugins") && level(&e, 0.25) && e.rack.touched());
    let class = rack::test_instance(&e, 1).info().class_id.clone();
    assert_eq!(catalog::load().best(&class).unwrap().path, copy("plugins"));
    // And the song has it, not the one that is gone.
    let played = |e: &Engine| {
        let (i, t0) = (rack::test_instance(e, 1), Instant::now());
        let blocks = || i.counters().blocks.load(std::sync::atomic::Ordering::Relaxed);
        let before = blocks();
        while blocks() < before + 10 {
            assert!(t0.elapsed() < Duration::from_secs(3), "{} is not played", there(e).display());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    played(&e);
    run(&mut e, &format!("instrument.set Keys {}", q(&copy("works")))).unwrap();
    assert!(there(&e) == copy("works") && level(&e, 0.25) && e.rack.touched(), "{}", there(&e).display());
    played(&e);
    run(&mut e, &format!("transport.stop; project.save; project.open {}", q(&at.join("Song/Song.crucible")))).unwrap();
    assert!(there(&e) == copy("works") && level(&e, 0.25), "{}", there(&e).display());
    println!("@step crashes");
    let _ = run(&mut e, &format!("instrument.set Keys {}", q(&copy("crashes"))));
    println!("@step end");
}

/// The instrument that the keyboards play hangs in the audio device's own callback. The song stays in hand:
/// it can be saved, with the settings the instrument was saved with, exported without it, and the instrument
/// taken off and put back. The person is told each time. (Until 2026-12-28 the first of these waited for it
/// for ever, on the thread that runs the window.)
#[test]
fn an_instrument_that_hangs_costs_only_its_own_sound() {
    let at = crucible_diagnostics::test_folder("fault-hangs");
    let bundle = crucible_test_synth::bundle_with(&at.join("plugins"), "clean").unwrap();
    let (made, ok) = child("child_make", &at);
    assert!(ok, "{made}");
    let before = settings(&at);
    std::fs::write(crucible_test_synth::binary_in(&bundle).with_file_name("faults.txt"), "process:hang#40").unwrap();
    let (said, ok) = child_within(LIMIT * 4, "child_hangs", &at);
    assert!(ok, "{}", short(&said));
    assert_eq!(settings(&at), before);
    let _ = std::fs::remove_dir_all(&at);
}

#[test]
#[ignore = "a child"]
fn child_hangs() {
    let Some(at) = place() else { return };
    let mut e = Engine::new();
    e.plugged = true; // the stand-in
    run(&mut e, &format!("project.open {}", q(&at.join("Song/Song.crucible")))).unwrap();
    let t0 = Instant::now();
    while !rack::test_instance(&e, 1).counters().hangs() {
        assert!(t0.elapsed() < Duration::from_secs(20), "it does not hang");
        std::thread::sleep(Duration::from_millis(20));
        e.tend();
    }
    let mut quick = |line: &str| {
        println!("@step {line}");
        let t0 = Instant::now();
        let r = run(&mut e, line).unwrap_or_else(|err| panic!("{line}: {err}"));
        // Taking it off closes the device it hangs in, and that is waited for: three seconds.
        assert!(t0.elapsed() < Duration::from_secs(5), "{line} took {:?}", t0.elapsed());
        r
    };
    assert!(quick("instrument.status").data["instruments"][0]["note"].as_str().unwrap().contains("stopped answering"));
    let saved = quick("track.gain Gtr -2; project.save").text;
    assert!(saved.contains("E4007") && saved.contains("stopped answering"), "{saved}");
    let out = quick(&format!("project.export {} --bits 32f", q(&at.join("mix.wav")))).text;
    assert!(out.contains("W5040") && out.contains("stopped answering"), "{out}");
    let loud = hound::WavReader::open(at.join("mix.wav")).unwrap().samples::<f32>().map(|s| s.unwrap().abs()).fold(0.0f32, f32::max);
    assert!(loud > 0.05, "the rest of the song is not in the export");
    let off = quick("instrument.clear Keys").text;
    assert!(off.contains("E4007") && off.contains("stopped answering"), "{off}");
    quick("undo");
    let new = rack::test_instance(&e, 1);
    assert!(new.processor().process(&[], &mut [0.0; 64], &mut [0.0; 64], true), "it hangs again");
    assert!(new.state().unwrap().windows(8).any(|w| w == 0.5f64.to_le_bytes()), "it came back without its settings");
    assert!(!run(&mut e, "project.save").unwrap().text.contains("E4007"));
    e.close();
    host::instance::goodbye();
    println!("@step end");
    crucible_diagnostics::end_now(0);
}

/// The instrument goes along with an export and then will not be switched on again. It is silent from there
/// on, so the person is told, with a way out that works. Until 2026-12-29 only the log knew.
#[test]
fn an_instrument_that_stays_away_after_an_export_is_told() {
    let at = crucible_diagnostics::test_folder("fault-stays-away");
    let bundle = crucible_test_synth::bundle_with(&at.join("plugins"), "clean").unwrap();
    let (made, ok) = child("child_make", &at);
    assert!(ok, "{made}");
    // Switched on three times while it loads, once for the export, and not again after it.
    std::fs::write(crucible_test_synth::binary_in(&bundle).with_file_name("faults.txt"), "active:false#5").unwrap();
    for how in ["finished", "stopped", "failed"] {
        std::fs::write(at.join("how.txt"), how).unwrap();
        let _ = std::fs::remove_file(at.join("mix.wav"));
        let (said, ok) = child_within(LIMIT * 4, "child_stays_away", &at);
        assert!(ok, "{how}: {}", short(&said));
    }
    let _ = std::fs::remove_dir_all(&at);
}

#[test]
#[ignore = "a child"]
fn child_stays_away() {
    static ALL: std::sync::OnceLock<(std::sync::Arc<crate::Progress>, PathBuf)> = std::sync::OnceLock::new();
    let Some(at) = place() else { return };
    let mut e = Engine::new();
    e.plugged = true; // the stand-in: it plays the instrument again as soon as the export is over
    run(&mut e, &format!("project.open {}", q(&at.join("Song/Song.crucible")))).unwrap();
    let how = std::fs::read_to_string(at.join("how.txt")).unwrap();
    let _ = ALL.set((e.progress(), at.join("mix.wav")));
    crate::audio::MIDWAY.set(Some(match how.as_str() {
        "stopped" => || ALL.get().unwrap().0.cancel.store(true, std::sync::atomic::Ordering::Relaxed),
        "failed" => || std::fs::create_dir(&ALL.get().unwrap().1).unwrap(),
        // Another program has the name for a moment: the device plays a while before the export gets it.
        _ => || {
            let file = &ALL.get().unwrap().1;
            std::fs::write(file, "x").unwrap();
            let held = crucible_diagnostics::hold_for_test(file).unwrap();
            std::thread::spawn(move || drop((std::thread::sleep(Duration::from_millis(400)), held)));
        },
    }));
    let (said, failed) = match run(&mut e, &format!("project.export {} --bits 32f", q(&ALL.get().unwrap().1))) {
        Ok(out) => (out.text, out.data["failed"].as_array().map_or(0, Vec::len)),
        Err(err) => (err.message, 1),
    };
    let first = match how.as_str() { "stopped" => "Export stopped", "failed" => "mix.wav: ", _ => "Exported" };
    assert!(said.contains(first) && said.contains("The instrument on 'Keys' did not come back") && !said.contains("W5040"), "{said}");
    assert_eq!(failed, 1, "{said}");
    let back = run(&mut e, "instrument.clear Keys; undo").unwrap().text;
    assert!(!back.contains("E40"), "{back}");
    assert!(rack::test_instance(&e, 1).processor().process(&[], &mut [0.0; 64], &mut [0.0; 64], true), "it is still silent");
    e.close();
    println!("@step end");
}

/// The instrument takes four seconds over one block, as a sampler does that loads a big sound, and is taken
/// off its track just then. That is the last chance to read its settings, so it is waited for, and Undo
/// brings back what was never saved. The thread that runs the windows goes on meanwhile.
#[test]
fn an_instrument_taken_off_while_it_is_busy_keeps_its_unsaved_sound() {
    let at = crucible_diagnostics::test_folder("fault-busy");
    let bundle = crucible_test_synth::bundle_with(&at.join("plugins"), "clean").unwrap();
    let (made, ok) = child("child_make", &at);
    assert!(ok, "{made}");
    std::fs::write(crucible_test_synth::binary_in(&bundle).with_file_name("faults.txt"), "process:slow=4000#60").unwrap();
    let (said, ok) = child_within(LIMIT * 4, "child_busy", &at);
    assert!(ok, "{}", short(&said));
    let _ = std::fs::remove_dir_all(&at);
}

#[test]
#[ignore = "a child"]
fn child_busy() {
    use std::sync::{Arc, Mutex, mpsc};
    let Some(at) = place() else { return };
    let (post, jobs) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
    let mut e = Engine::new();
    e.plugged = true; // the stand-in
    let post = Mutex::new(post);
    e.set_main_thread(Arc::new(move |job| drop(post.lock().unwrap().send(job))));
    let commands = std::thread::spawn(move || {
        run(&mut e, &format!("project.open {}", q(&at.join("Song/Song.crucible")))).unwrap();
        let i = rack::test_instance(&e, 1);
        i.turn_for_test(crucible_test_synth::PARAM_LEVEL, 0.9);
        let blocks = || i.counters().blocks.load(std::sync::atomic::Ordering::Relaxed);
        let (t0, mut last) = (Instant::now(), (0, Instant::now()));
        while last.0 < 40 || last.1.elapsed() < Duration::from_millis(400) {
            assert!(t0.elapsed() < Duration::from_secs(10), "it is never busy");
            if blocks() != last.0 {
                last = (blocks(), Instant::now());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let off = run(&mut e, "instrument.clear Keys").unwrap().text;
        assert!(!off.contains("E4007"), "{off}");
        run(&mut e, "undo").unwrap();
        assert!(rack::test_instance(&e, 1).state().unwrap().windows(8).any(|w| w == 0.9f64.to_le_bytes()), "its unsaved sound is gone");
        e.close();
    });
    let mut longest = Duration::ZERO;
    while let Ok(job) = jobs.recv() {
        let t0 = Instant::now();
        job();
        longest = longest.max(t0.elapsed());
    }
    commands.join().unwrap();
    assert!(longest < Duration::from_secs(2), "the windows stood still for {longest:?}");
    println!("@step end");
    crucible_diagnostics::end_now(0);
}
