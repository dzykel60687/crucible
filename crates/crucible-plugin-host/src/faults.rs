//! Tests: plugins that behave badly. The test instrument goes wrong on request
//! (`crucible-test-synth`, `faults.rs`); what ends or hangs a program happens in a child of the test
//! program, which is this same program run again for one `child_*` test.

use crate::catalog::{self, items_for_test as items};
use crate::{Instance, Midi, ProbeCommand, ProbeOutcome, instance, probe_isolated, run_probe_child};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The bundle a child works on.
pub(crate) const BUNDLE: &str = "CRUCIBLE_TEST_BUNDLE";

/// The test instrument with these faults, in a folder of this test's own.
pub(crate) fn bad(name: &str, faults: &str) -> PathBuf {
    crucible_test_synth::bundle_with(&crucible_diagnostics::test_folder(&format!("bad-{name}")), faults).expect("the test plugin")
}

/// This program again, for one of the children below.
fn child_args(child: &str) -> Vec<String> {
    [child, "--exact", "--ignored", "--nocapture", "--test-threads=1"].map(String::from).to_vec()
}

fn probe() -> ProbeCommand {
    ProbeCommand { exe: std::env::current_exe().unwrap(), args_before_path: child_args("faults::child_probe") }
}

/// Run a child on `bundle`, for 30 seconds at most. True: it came to its end.
pub(crate) fn lives(child: &str, bundle: &Path) -> bool {
    let mut c = start(child, bundle);
    let t0 = Instant::now();
    while c.try_wait().unwrap().is_none() {
        if t0.elapsed() > Duration::from_secs(30) {
            c.kill().unwrap();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = c.wait().unwrap();
    if !status.success() {
        println!("{}: {}", bundle.display(), crucible_diagnostics::describe_exit(&status));
    }
    status.success()
}

/// A child on `bundle`, with a plugin list and a data folder of its own beside it.
fn start(child: &str, bundle: &Path) -> std::process::Child {
    let own = bundle.with_file_name("own");
    std::fs::create_dir_all(&own).unwrap();
    let own = [(catalog::FILE_ENV, own.join("plugins.json")), ("CRUCIBLE_DATA_DIR", own), (catalog::FOLDERS_ENV, bundle.to_path_buf()), (BUNDLE, bundle.to_path_buf())];
    Command::new(std::env::current_exe().unwrap()).args(child_args(child)).envs(own).spawn().unwrap()
}

#[test]
#[ignore = "a scan's child"]
fn child_probe() {
    // `probe_isolated` puts the bundle last.
    let bundle = PathBuf::from(std::env::args().next_back().unwrap());
    if bundle.exists() {
        crucible_diagnostics::start_child();
        println!(); // the test runner has begun a line
        std::process::exit(run_probe_child(&bundle));
    }
}

fn asked(name: &str, faults: &str, limit: u64) -> (ProbeOutcome, Duration) {
    let (bundle, t0) = (bad(name, faults), Instant::now());
    (probe_isolated(&bundle, &probe(), Duration::from_secs(limit)), t0.elapsed())
}

/// A plugin that starts a program of its own while it is asked: that program holds the way back to
/// the scan open, and until 2026-12-28 the scan waited for it to end.
#[test]
fn a_program_the_plugin_leaves_behind_does_not_hold_up_the_scan() {
    let (out, took) = asked("helper", "helper=12", 30);
    assert!(matches!(out, ProbeOutcome::Ok(_)), "{out:?}");
    assert!(took < Duration::from_secs(9), "the scan waited {took:?}");
}

/// A plugin that goes wrong only when it is taken down is one that works.
#[test]
fn a_plugin_that_cannot_end_is_listed_all_the_same() {
    for fault in ["terminate:crash", "terminate:hang", "exitdll:crash", "inactive:crash"] {
        let (out, took) = asked(&fault.replace(':', "-"), fault, 30);
        let ProbeOutcome::Ok(s) = out else { panic!("{fault}: {out:?}") };
        assert!(s.is_instrument && s.has_midi_input && s.has_editor, "{fault}: {s:?}");
        assert!(took < Duration::from_secs(15), "{fault}: {took:?}");
    }
}

/// Each plugin in a file says for itself what it is, wherever in the file it comes; one that is
/// there twice counts once.
#[test]
fn every_plugin_in_a_file_is_described() {
    let (out, _) = asked("second", "second", 30);
    let ProbeOutcome::Ok(s) = out else { panic!("{out:?}") };
    let all: Vec<(String, bool)> = items(&s).into_iter().map(|i| (i.name, i.is_instrument)).collect();
    assert_eq!(all[0], (crucible_test_synth::NAME.to_string(), true), "the instrument comes first, wherever it is in the file");
    assert!(all.contains(&(crucible_test_synth::EFFECT_NAME.to_string(), false)), "{all:?}");
    let (out, _) = asked("twice", "twice", 30);
    let ProbeOutcome::Ok(s) = out else { panic!("{out:?}") };
    assert_eq!(items(&s).iter().filter(|i| i.name == crucible_test_synth::NAME).count(), 1, "{s:?}");
}

/// A thread of the plugin's own that runs on after it was taken down finds its code still there.
#[test]
fn a_plugins_thread_may_outlive_it() {
    assert!(lives("faults::child_load_and_leave", &bad("leakthread", "leakthread")));
}

#[test]
#[ignore = "a child"]
fn child_load_and_leave() {
    let Some(bundle) = std::env::var_os(BUNDLE).map(PathBuf::from) else { return };
    crucible_diagnostics::start_child();
    let i = Instance::load(&bundle, None, 48_000, 512).expect("load");
    i.unload();
    instance::bury();
    std::thread::sleep(Duration::from_millis(400));
}

/// "My latency changed", said each time it is switched on: once is answered, not for ever.
/// (Until 2026-12-28 it was switched off and on at every look-in, 30 times a second.)
#[test]
fn a_plugin_that_always_reports_new_latency_is_left_alone() {
    let i = Instance::load(&bad("latency", "latency"), None, 48_000, 512).expect("load");
    let mut p = i.processor();
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let mut restarts = 0;
    for _ in 0..40 {
        restarts += u32::from(i.service().restarted);
        assert!(p.process(&[], &mut l, &mut r, true));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(restarts <= 1, "switched off and on {restarts} times in 40 look-ins");
    i.unload();
}

/// A control turned in the plugin's window while nothing plays it, no audio device being open, is
/// in what is saved.
#[test]
fn a_change_made_in_silence_is_saved() {
    let i = Instance::load(&bad("silent-edit", "clean"), None, 48_000, 512).expect("load");
    i.turn_for_test(crucible_test_synth::PARAM_LEVEL, 0.25);
    let state = i.state().unwrap();
    assert!(state.windows(8).any(|w| w == 0.25f64.to_le_bytes()), "the old setting was saved");
    // And it does not disturb one that is playing: its sound goes on where it was.
    let mut p = i.processor();
    let (mut l, mut r) = (vec![0.0f32; 480], vec![0.0f32; 480]);
    assert!(p.process(&[Midi::note_on(0, 0, 69, 127)], &mut l, &mut r, true));
    let last = l[479];
    i.state().unwrap();
    assert!(p.process(&[], &mut l, &mut r, true));
    assert!((l[0] - last).abs() < 0.01, "a jump from {last} to {}", l[0]);
    i.unload();
}

/// A folder as it can be found on a real computer: files that are no plugins at all. Each is refused
/// quickly, by itself, with a reason that says more than "failed", and the good one is found.
#[test]
fn a_folder_of_broken_files_is_scanned_with_a_reason_for_each() {
    let good = bad("folder", "clean");
    let dir = good.parent().unwrap();
    let header = |machine: u16| {
        let mut b = vec![0u8; 0x200];
        b[..2].copy_from_slice(b"MZ");
        b[0x3C] = 0x80;
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        b
    };
    std::fs::write(dir.join("empty.vst3"), "").unwrap();
    std::fs::write(dir.join("text.vst3"), "this is no plugin").unwrap();
    std::fs::write(dir.join("old.vst3"), header(0x014C)).unwrap();
    std::fs::write(dir.join("arm.vst3"), header(0xAA64)).unwrap();
    std::fs::create_dir_all(dir.join("folder.vst3")).unwrap();
    std::fs::create_dir_all(dir.join("ピアノ.vst3/Contents/arm64-win")).unwrap();
    let t0 = Instant::now();
    let report = crate::scan(&[dir.to_path_buf()], &probe(), Duration::from_secs(10));
    assert!(t0.elapsed() < Duration::from_secs(20), "{:?}", t0.elapsed());
    let said = |name: &str| match report.results.iter().find(|r| r.path().file_name().unwrap().to_string_lossy() == name) {
        Some(ProbeOutcome::Failed { detail, .. }) => detail.clone(),
        other => panic!("{name}: {other:?}"),
    };
    assert!(said("empty.vst3").contains("193") && said("text.vst3").contains("damaged"), "{} / {}", said("empty.vst3"), said("text.vst3"));
    assert!(said("old.vst3").contains("32-bit") && said("arm.vst3").contains("ARM"), "{} / {}", said("old.vst3"), said("arm.vst3"));
    assert!(said("folder.vst3").contains("no binary") && said("ピアノ.vst3").contains("no binary"), "{}", said("folder.vst3"));
    assert!(report.results.iter().any(|r| matches!(r, ProbeOutcome::Ok(s) if s.is_instrument)));
}

/// The first scan of a computer is cut short: what was asked by then is known, and the next one
/// asks only the others.
#[test]
fn a_scan_that_was_cut_short_goes_on_where_it_stopped() {
    let dir = crucible_diagnostics::test_folder("bad-cut-short");
    let all = dir.join("plugins");
    crucible_test_synth::bundle_with(&all.join("1"), "clean").unwrap();
    for slow in ["2", "3"] {
        crucible_test_synth::bundle_with(&all.join(slow), "factory:slow=2500").unwrap();
    }
    let list = || std::fs::read_to_string(dir.join("own/plugins.json")).ok().and_then(|t| serde_json::from_str::<catalog::Catalog>(&t).ok()).unwrap_or_default();
    let mut c = start("faults::child_scan", &all);
    let t0 = Instant::now();
    while list().plugins.is_empty() && t0.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(20));
    }
    c.kill().unwrap();
    c.wait().unwrap();
    let cut = list();
    assert!(!cut.plugins.is_empty() && cut.scanned.is_none(), "nothing was kept, or it counts as done: {cut:?}");
    assert!(start("faults::child_scan", &all).wait().unwrap().success());
    let asked = std::fs::read_to_string(dir.join("own/asked.txt")).unwrap();
    assert_eq!(asked, "2 of 3");
    assert!(list().scanned.is_some());
}

#[test]
#[ignore = "a child"]
fn child_scan() {
    let Some(own) = std::env::var_os("CRUCIBLE_DATA_DIR").map(PathBuf::from).filter(|_| std::env::var_os(BUNDLE).is_some()) else { return };
    let (_, done) = catalog::scan(&probe(), Duration::from_secs(20), catalog::Ask::New, &mut |_, _, _| {}).unwrap();
    std::fs::write(own.join("asked.txt"), format!("{} of {}", done.asked, done.bundles)).unwrap();
}

/// A plugin that does not mark its main output as on from the start is heard all the same.
#[test]
fn a_dormant_main_output_is_switched_on() {
    let i = Instance::load(&bad("dormant", "dormant"), None, 48_000, 512).expect("load");
    let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    assert!(i.processor().process(&[Midi::note_on(0, 0, 69, 127)], &mut l, &mut r, true));
    assert!(l.iter().any(|x| x.abs() > 0.1), "silence");
    i.unload();
}

/// A plugin that hangs while it makes sound keeps the audio thread, and the lock that both halves share, for
/// good. Whatever is asked of it on the control thread, which runs the program's windows as well, has an
/// answer within moments. (Until 2026-12-28 the next save waited for ever, and only Task Manager helped.)
/// It hung in its first seconds, so it is left out the next time, although the program came to its end.
#[test]
fn a_plugin_that_hangs_in_its_sound_holds_nobody_up() {
    let bundle = bad("hangs", "process:hang@3");
    assert!(lives("faults::child_hangs", &bundle));
    let notes: Vec<String> = std::fs::read_dir(bundle.with_file_name("own/plugin-loading")).unwrap().map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap()).collect();
    assert!(notes.len() == 1 && notes[0].contains("making its first sounds"), "{notes:?}");
}

#[test]
#[ignore = "a child"]
fn child_hangs() {
    use crucible_test_synth::{off_screen, windows_of};
    let Some(bundle) = std::env::var_os(BUNDLE).map(PathBuf::from) else { return };
    crucible_diagnostics::start_child();
    let _off = off_screen();
    let class = crate::module_loader::classes(&bundle).unwrap().1[0].class_id.clone();
    let i = Instance::load(&bundle, Some(&class), 48_000, 512).expect("load");
    i.show(None, "Keys").expect("its window");
    let mut p = i.processor();
    std::thread::spawn(move || {
        let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
        loop {
            p.process(&[], &mut l, &mut r, false);
        }
    });
    std::thread::sleep(Duration::from_millis(300));
    let t0 = Instant::now();
    assert!(i.state().unwrap_err().message.contains("busy") && t0.elapsed() < Duration::from_secs(4), "{:?}", t0.elapsed());
    drop(i.wait_out());
    assert!(i.counters().hangs() && t0.elapsed() < Duration::from_secs(12), "{:?}", t0.elapsed());
    let t0 = Instant::now();
    for err in [i.state().unwrap_err(), i.set_state(&[1]).unwrap_err(), i.set_offline(true, 512, 48_000).unwrap_err()] {
        assert!(err.message.contains("stopped answering"), "{err}");
    }
    i.service();
    let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
    assert!(!i.processor().process(&[], &mut l, &mut r, true), "an export has sound from it");
    assert!(i.hide() && !i.shown() && windows_of("VST3PluginWindow").is_empty(), "its window stays");
    assert!(i.show(None, "Keys").unwrap_err().message.contains("stopped answering"));
    i.unload();
    instance::bury();
    instance::goodbye();
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    crucible_diagnostics::end_now(0);
}

/// Plays `i` as a device's callback does, one block after the other, until the answer is dropped.
pub(crate) struct Played(std::sync::Arc<std::sync::atomic::AtomicBool>, Option<std::thread::JoinHandle<()>>);

pub(crate) fn play(i: &Instance) -> Played {
    let over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (mut p, stop) = (i.processor(), over.clone());
    let sound = std::thread::spawn(move || {
        let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            p.process(&[], &mut l, &mut r, false);
        }
    });
    Played(over, Some(sound))
}

impl Drop for Played {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        self.1.take().unwrap().join().unwrap();
    }
}

/// One that takes longer over a block than the block lasts holds its lock nearly all the time. It is asked
/// for its settings all the same, and what is changed in its window is noticed: the audio half makes way.
#[test]
fn a_plugin_too_slow_for_its_sound_can_still_be_saved() {
    let i = Instance::load(&bad("too-slow", "process:slow=40 storm"), None, 48_000, 512).expect("load");
    let played = play(&i);
    std::thread::sleep(Duration::from_millis(100));
    for _ in 0..20 {
        let t0 = Instant::now();
        i.state().expect("its settings");
        assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
    }
    // It turns a knob of its own at every block.
    let t0 = Instant::now();
    while !i.service().touched {
        assert!(t0.elapsed() < Duration::from_secs(10), "a change in its window is not noticed");
        std::thread::sleep(Duration::from_millis(33));
    }
    drop(played);
    i.unload();
}

/// One that takes seconds over a block, as a sampler does that reads a big sound from a slow disk, does not
/// hang: a moment later it has its settings again, and nobody was told to close Crucible.
#[test]
fn a_plugin_that_takes_seconds_over_a_block_is_only_busy() {
    let i = Instance::load(&bad("seconds", "process:slow=3500#5"), None, 48_000, 512).expect("load");
    let played = play(&i);
    std::thread::sleep(Duration::from_millis(500));
    let err = i.state().unwrap_err();
    assert!(err.message.contains("busy") && err.message.contains("try again") && !err.message.contains("close Crucible"), "{err}");
    assert!(!i.counters().hangs());
    std::thread::sleep(Duration::from_millis(1500));
    i.state().expect("its settings");
    drop(played);
    i.unload();
}
