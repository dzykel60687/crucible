//! VST3 plugin discovery and, later, hosting.
//!
//! Milestone M0 step A: find plugin bundles and read their metadata safely.
//!
//! Safety model: reading a plugin's metadata means loading its code, and a broken plugin
//! can crash or hang whatever process loads it. So [`scan`] never loads a plugin itself.
//! It starts one child process per plugin (see [`ProbeCommand`]) and kills it after a
//! timeout. The child calls [`probe_in_process`] and prints one marked JSON line.
//!
//! Portability: only `plugin_paths`, `editor_window` and `module_loader` may contain OS-specific
//! code. See docs/03-platform-notes.md.

pub mod catalog;
pub mod editor_window;
#[cfg(test)]
mod faults;
pub mod instance;
pub mod module_loader;
pub mod plugin_paths;
pub mod suspects;

pub use instance::{Instance, Loaded, Midi, PEDAL, Processor, Song};

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Prefix of the one stdout line the probe child writes. Plugins sometimes print their
/// own noise to stdout, so the parent ignores every line without this prefix.
pub const PROBE_MARKER: &str = "@@RUST_DAW_PROBE@@";

/// Default time allowed for one plugin to load and report. Large sample-based
/// instruments can be slow to instantiate, so this is generous.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a plugin that has been described gets to be taken down.
const GOODBYE: Duration = Duration::from_secs(5);

/// What the DAW needs to know about one plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginSummary {
    pub path: PathBuf,
    pub name: String,
    pub vendor: String,
    pub version: String,
    /// VST3 sub-categories, e.g. "Instrument|Synth" or "Fx|EQ".
    pub category: String,
    /// The VST3 class ID. This, not the path, is how a project refers to a plugin.
    pub class_id: String,
    pub is_instrument: bool,
    pub audio_inputs: u32,
    pub audio_outputs: u32,
    pub has_midi_input: bool,
    pub has_editor: bool,
    /// Every audio-processor class in the bundle. Most bundles have exactly one.
    pub classes: Vec<ClassSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassSummary {
    pub name: String,
    /// VST3 sub-categories, as in `PluginSummary`.
    pub category: String,
    pub class_id: String,
    pub version: String,
}

impl ClassSummary {
    pub fn is_instrument(&self) -> bool {
        self.category.split('|').any(|s| s.trim().eq_ignore_ascii_case("Instrument"))
    }
}

/// Outcome of probing one bundle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ProbeOutcome {
    Ok(PluginSummary),
    /// The plugin loaded far enough to report an error.
    Failed { path: PathBuf, detail: String },
    /// The child process died without a result: the plugin crashed while loading.
    Crashed { path: PathBuf, detail: String },
    /// The plugin took longer than the timeout and the child was killed.
    TimedOut { path: PathBuf, after_secs: u64 },
}

impl ProbeOutcome {
    pub fn path(&self) -> &Path {
        match self {
            ProbeOutcome::Ok(s) => &s.path,
            ProbeOutcome::Failed { path, .. }
            | ProbeOutcome::Crashed { path, .. }
            | ProbeOutcome::TimedOut { path, .. } => path,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanReport {
    pub folders: Vec<FolderReport>,
    pub results: Vec<ProbeOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderReport {
    pub folder: PathBuf,
    pub exists: bool,
    pub bundles_found: usize,
}

/// How to start a probe child: an executable plus the arguments that come before the
/// bundle path. The CLI passes itself, e.g. `crucible.exe probe-plugin <bundle>`.
#[derive(Debug, Clone)]
pub struct ProbeCommand {
    pub exe: PathBuf,
    pub args_before_path: Vec<String>,
}

/// Find `.vst3` bundles under the given folders. Loads nothing.
pub fn find_bundles(folders: &[PathBuf]) -> (Vec<FolderReport>, Vec<PathBuf>) {
    let mut reports = Vec::new();
    let mut all = Vec::new();
    let mut visited = std::collections::HashSet::new();
    for folder in folders {
        let exists = folder.is_dir();
        let mut found = Vec::new();
        if exists {
            walk(folder, &mut found, &mut visited);
        }
        reports.push(FolderReport { folder: folder.clone(), exists, bundles_found: found.len() });
        all.extend(found);
    }
    all.sort();
    all.dedup();
    (reports, all)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, visited: &mut std::collections::HashSet<PathBuf>) {
    // Guard against symlink loops and folders listed twice.
    let Ok(real) = dir.canonicalize() else { return };
    if !visited.insert(real) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_vst3 = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("vst3"));
        if is_vst3 {
            // A bundle is a folder on all three systems (or a single file on old Windows
            // installs). Either way it is one plugin; do not descend into it.
            out.push(path);
        } else if path.is_dir() {
            walk(&path, out, visited);
        }
    }
}

/// Find bundles in `folders` and probe each one in its own child process.
pub fn scan(folders: &[PathBuf], probe: &ProbeCommand, timeout: Duration) -> ScanReport {
    let (folder_reports, bundles) = find_bundles(folders);
    let results = bundles.iter().map(|b| probe_isolated(b, probe, timeout)).collect();
    ScanReport { folders: folder_reports, results }
}

/// Probe one bundle in a child process, with a timeout.
pub fn probe_isolated(bundle: &Path, probe: &ProbeCommand, timeout: Duration) -> ProbeOutcome {
    let path = bundle.to_path_buf();
    let mut child = match Command::new(&probe.exe)
        .args(&probe.args_before_path)
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            return ProbeOutcome::Failed { path, detail: format!("could not start probe: {e}") };
        }
    };

    // Drain both pipes on their own threads, so a chatty plugin cannot fill a pipe buffer and leave
    // the child blocked for ever. They are not waited for: a program the plugin started (a licence
    // service, an updater) holds the pipes too, for as long as it runs. Until 2026-12-28 the whole
    // scan waited for it.
    let stdout = child.stdout.take().expect("stdout was piped");
    let mut stderr = child.stderr.take().expect("stderr was piped");
    let (said, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = BufReader::new(stdout);
        let mut line = Vec::new();
        // By bytes: a plugin's own chatter need not be text.
        while lines.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            if let Some(found) = String::from_utf8_lossy(&line).strip_prefix(PROBE_MARKER) {
                let _ = said.send(found.trim().to_string());
            }
            line.clear();
        }
    });
    let (words, last_words) = mpsc::channel();
    std::thread::spawn(move || {
        let mut some = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut some)
            && n > 0
        {
            let _ = words.send(some[..n].to_vec()); // read on for a program that still writes
        }
    });

    let start = Instant::now();
    let (mut found, mut told) = (None, Instant::now());
    let status = loop {
        // The answer is all that is wanted. A child that has given it may take its plugin down in
        // peace, but one that crashes or hangs at that was asked all the same.
        if found.is_none()
            && let Ok(line) = answer.try_recv()
        {
            (found, told) = (Some(line), Instant::now());
        }
        match child.try_wait() {
            Ok(None) if found.is_some() && told.elapsed() >= GOODBYE => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return ProbeOutcome::Failed { path, detail: format!("waiting on probe: {e}") };
            }
        }
    };

    // What a child wrote just before it ended is still on its way.
    if status.is_some() && found.is_none() {
        found = answer.recv_timeout(Duration::from_secs(2)).ok();
    }
    if let Some(line) = found {
        return serde_json::from_str(&line).unwrap_or_else(|e| ProbeOutcome::Failed { path, detail: format!("unreadable probe output: {e}") });
    }
    let Some(status) = status else {
        return ProbeOutcome::TimedOut { path, after_secs: timeout.as_secs() };
    };
    let mut err = Vec::new();
    while err.len() < 1 << 20
        && let Ok(more) = last_words.recv_timeout(Duration::from_millis(500))
    {
        err.extend(more);
    }
    let err = String::from_utf8_lossy(&err);

    ProbeOutcome::Crashed {
        path,
        detail: format!(
            "the probe ended with {} and no result. {}",
            crucible_diagnostics::describe_exit(&status),
            crash_summary(&err)
        ),
    }
}

/// The useful part of a dead probe's stderr. The probe installs the crash handler, so a native
/// crash prints a "CRASH E9001" block naming the module; keep that block's first lines. Without
/// one, keep the last few lines of whatever the plugin printed.
fn crash_summary(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let picked: Vec<&str> = match lines.iter().position(|l| l.contains("CRASH E9001")) {
        Some(i) => lines[i..].iter().take(3).copied().collect(),
        None => lines.iter().rev().take(5).rev().copied().collect(),
    };
    if picked.is_empty() { "The plugin printed nothing.".into() } else { format!("Its last words: {}", picked.join(" | ")) }
}

/// Load one bundle in *this* process as a track would, and describe it: the first instrument in it
/// in full (or the first plugin, if there is none), the others from the file's own list. The
/// plugin comes back too, still loaded: whoever drops it takes it down.
fn describe(bundle: &Path) -> Result<(PluginSummary, vst3_host::Plugin), String> {
    let (vendor, classes) = module_loader::classes(bundle)?;
    let main = classes.iter().find(|c| c.is_instrument()).or(classes.first()).ok_or("there is no plugin that makes or changes sound in it")?;
    let mut host = vst3_host::Vst3Host::builder().build().map_err(|e| e.to_string())?;
    let plugin = host.load_plugin_class(bundle, &main.class_id).map_err(|e| e.to_string())?;
    let i = plugin.info();
    let summary = PluginSummary {
        path: bundle.to_path_buf(),
        name: main.name.clone(),
        vendor: if i.vendor.is_empty() { vendor } else { i.vendor.clone() },
        version: main.version.clone(),
        category: main.category.clone(),
        class_id: main.class_id.clone(),
        is_instrument: main.is_instrument(),
        audio_inputs: i.audio_inputs,
        audio_outputs: i.audio_outputs,
        has_midi_input: i.has_midi_input,
        has_editor: i.has_gui,
        classes,
    };
    Ok((summary, plugin))
}

fn outcome(bundle: &Path) -> (ProbeOutcome, Option<vst3_host::Plugin>) {
    match describe(bundle) {
        Ok((s, plugin)) => (ProbeOutcome::Ok(s), Some(plugin)),
        Err(detail) => (ProbeOutcome::Failed { path: bundle.to_path_buf(), detail }, None),
    }
}

/// Ask a plugin what it is, in this process. Only the probe child should: a crash in here takes the
/// calling process down, which is the point of the child.
pub fn probe_in_process(bundle: &Path) -> ProbeOutcome {
    outcome(bundle).0
}

/// Probe and print the marked result line. Used by the CLI's hidden probe subcommand.
/// Returns the process exit code.
pub fn run_probe_child(bundle: &Path) -> i32 {
    let (outcome, plugin) = outcome(bundle);
    match serde_json::to_string(&outcome) {
        Ok(json) => {
            println!("{PROBE_MARKER}{json}");
            let _ = std::io::stdout().flush();
            // Only now: one that crashes when it is taken down works all the same (2026-12-28).
            drop(plugin);
            0
        }
        Err(e) => {
            eprintln!("could not serialise probe result: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test instrument, laid out as a bundle in a temp folder of this test's own.
    fn test_bundle(name: &str) -> PathBuf {
        let dir = crucible_diagnostics::test_folder(&format!("host-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        crucible_test_synth::bundle_into(&dir).expect("the test plugin")
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    /// The name of the sound a plugin has chosen, by the parameter it marks as its program. It
    /// follows a change the plugin tells of at the next look-in, one it keeps quiet about when its
    /// window closes, and the settings when they are restored.
    #[test]
    fn a_plugin_says_which_sound_it_has() {
        use crucible_test_synth::{PARAM_PROGRAM, PROGRAMS};
        let bundle = test_bundle("sound");
        let inst = Instance::load(&bundle, None, 48_000, 512).expect("load");
        let sound = || inst.sound().unwrap_or_default();
        assert_eq!(sound(), PROGRAMS[0]);
        inst.turn_for_test(PARAM_PROGRAM, 0.5);
        inst.service();
        assert_eq!(sound(), PROGRAMS[1], "it told the host");
        inst.turn_for_test(PARAM_PROGRAM, 1.0);
        inst.service();
        assert_eq!(sound(), PROGRAMS[1], "the third one comes without a word");
        inst.hide();
        inst.service();
        assert_eq!(sound(), PROGRAMS[2], "so it is asked when the window closes");

        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        inst.processor().process(&[], &mut l, &mut r, true);
        let state = inst.state().unwrap();
        inst.turn_for_test(PARAM_PROGRAM, 0.0);
        inst.service();
        assert_eq!(sound(), PROGRAMS[0]);
        inst.set_state(&state).unwrap();
        assert_eq!(sound(), PROGRAMS[2], "as saved");
        inst.unload();
        instance::bury();
        let _ = std::fs::remove_dir_all(bundle.parent().unwrap());
    }

    /// The whole path a real plugin takes, on the test instrument: found on disk, described by
    /// the probe, loaded, played, its settings read and restored, the sustain pedal reaching it
    /// as a parameter (VST3 has no controller events), and taken down again.
    #[test]
    fn a_plugin_is_found_loaded_played_and_remembers_its_settings() {
        let bundle = test_bundle("play");
        let (_, found) = find_bundles(&[bundle.parent().unwrap().to_path_buf()]);
        assert_eq!(found, vec![bundle.clone()]);
        let ProbeOutcome::Ok(summary) = probe_in_process(&bundle) else { panic!("the probe failed: {:?}", probe_in_process(&bundle)) };
        assert_eq!((summary.name.as_str(), summary.vendor.as_str()), (crucible_test_synth::NAME, crucible_test_synth::VENDOR));
        assert!(summary.is_instrument && summary.has_midi_input && summary.has_editor, "{summary:?}");

        let inst = Instance::load(&bundle, Some(&summary.class_id), 48_000, 512).expect("load");
        assert_eq!(inst.info().class_id, summary.class_id);
        let mut p = inst.processor();
        let (mut l, mut r) = (vec![9.0f32; 480], vec![9.0f32; 480]);
        assert!(p.process(&[], &mut l, &mut r, false));
        assert!(l.iter().chain(&r).all(|x| *x == 0.0), "silence before any note");

        // A at 440 Hz, full velocity, starting 100 samples into the block.
        assert!(p.process(&[Midi::note_on(100, 0, 69, 127)], &mut l, &mut r, false));
        assert!(l[..100].iter().all(|x| *x == 0.0) && l[100] == 0.0 && l[101] > 0.0, "the note starts on its sample");
        let want = 0.25 / 2f64.sqrt();
        assert!((rms(&l[100..]) - want).abs() < 0.01, "level {} vs {want}", rms(&l[100..]));
        assert_eq!(l, r);

        // A block larger than the plugin was told to expect is fed in pieces.
        let (mut bl, mut br) = (vec![0.0f32; 2000], vec![0.0f32; 2000]);
        assert!(p.process(&[], &mut bl, &mut br, false));
        assert!((rms(&bl) - want).abs() < 0.01);

        // The pedal goes down, the key comes up: the note holds. Pedal up: silence.
        assert!(p.process(&[Midi { offset: 0, status: 0xB0, a: 64, b: 127 }, Midi::note_off(10, 0, 69)], &mut l, &mut r, false));
        assert!(p.process(&[], &mut l, &mut r, false));
        assert!(rms(&l) > 0.1, "the sustain pedal did not reach the plugin");
        assert!(p.process(&[Midi { offset: 0, status: 0xB0, a: 64, b: 0 }], &mut l, &mut r, false));
        assert!(p.process(&[], &mut l, &mut r, false));
        assert_eq!(rms(&l), 0.0, "the note outlived the pedal");

        // Settings: 8 bytes holding the level. Half level in, half as loud out.
        let state = inst.state().expect("state");
        assert!(state.windows(8).any(|w| w == 1.0f64.to_le_bytes()), "the level is not in the saved settings");
        let half: Vec<u8> = { let i = state.windows(8).position(|w| w == 1.0f64.to_le_bytes()).unwrap(); let mut s = state.clone(); s[i..i + 8].copy_from_slice(&0.5f64.to_le_bytes()); s };
        inst.set_state(&half).expect("set state");
        assert!(p.process(&[Midi::note_on(0, 0, 69, 127)], &mut l, &mut r, false));
        assert!((rms(&l) - want / 2.0).abs() < 0.01, "level after restoring settings: {}", rms(&l));
        assert_eq!(inst.state().unwrap(), half);

        // The control side holds the plugin (as opening its window does) while a key is pressed:
        // that block is silence, but the key is not lost. It sounds in the next block.
        {
            let held = inst.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let holder = std::thread::spawn(move || held.hold_for_test(Duration::from_millis(60), tx));
            rx.recv().unwrap();
            assert!(!p.process(&[Midi::note_off(0, 0, 69), Midi::note_on(5, 0, 72, 127)], &mut l, &mut r, false), "the block was not given up");
            assert_eq!(rms(&l), 0.0);
            holder.join().unwrap();
            assert!(p.process(&[], &mut l, &mut r, false));
            assert!((rms(&l) - want / 2.0).abs() < 0.01, "the key pressed while the plugin was busy did not sound: {}", rms(&l));
            assert!(p.process(&[Midi::note_off(0, 0, 72)], &mut l, &mut r, false));
            assert!(p.process(&[], &mut l, &mut r, false));
            assert_eq!(rms(&l), 0.0, "a note was left sounding");
            assert!(p.process(&[Midi::note_on(0, 0, 69, 127)], &mut l, &mut r, false));
        }

        // Offline and back: still plays, in the bigger blocks an export uses.
        inst.set_offline(true, 4096, 48_000).expect("offline");
        let mut off = inst.processor();
        let (mut ol, mut or) = (vec![0.0f32; 4096], vec![0.0f32; 4096]);
        assert!(off.process(&[Midi::note_on(0, 0, 60, 100)], &mut ol, &mut or, true));
        assert!(rms(&ol) > 0.05);
        inst.set_offline(false, 512, 48_000).expect("back to live");

        // The audio half never allocates once it is running.
        assert!(p.process(&[], &mut l, &mut r, false));

        inst.unload();
        assert!(!p.process(&[Midi::note_on(0, 0, 60, 100)], &mut l, &mut r, false));
        assert!(l.iter().all(|x| *x == 0.0), "an unloaded plugin made sound");
        drop((p, off));
        instance::bury();
        let _ = std::fs::remove_dir_all(bundle.parent().unwrap());
    }

    /// Notes that begin and end while the plugin is busy, giving its settings to a save for instance, are
    /// over. Until 2026-12-29 they were all struck together when it was back: half a bar of drums as one hit.
    /// What is down then is struck, under the pedal too; and after a short pause a hit is late, not gone.
    #[test]
    fn notes_that_are_over_when_a_busy_plugin_is_back_are_not_struck() {
        let bundle = test_bundle("busy");
        let inst = Instance::load(&bundle, None, 48_000, 512).expect("load");
        let mut p = inst.processor();
        let pedal = |b| Midi { offset: 0, status: 0xB0, a: 64, b };
        // The bottom octave of the test instrument rings on after its keys, as a drum does.
        let mut back = |ms: u64, before: &[Midi], missed: &[&[Midi]]| {
            let (mut l, mut r) = (vec![0.0f32; 480], vec![0.0f32; 480]);
            assert!(p.process(before, &mut l, &mut r, false));
            let (held, (tx, rx)) = (inst.clone(), std::sync::mpsc::channel());
            let holder = std::thread::spawn(move || held.hold_for_test(Duration::from_millis(ms), tx));
            rx.recv().unwrap();
            for keys in missed {
                p.process(keys, &mut l, &mut r, false);
            }
            holder.join().unwrap();
            assert!(p.process(&[], &mut l, &mut r, false));
            let (loud, down) = (l.iter().fold(0.0f32, |a, v| a.max(v.abs())), p.keys_down());
            assert!(p.process(&[pedal(0), Midi::note_off(0, 0, 69), Midi::note_off(0, 0, 72)], &mut l, &mut r, false));
            (loud, down)
        };
        let hit = |k| [Midi::note_on(0, 0, k, 100), Midi::note_off(300, 0, k)];
        assert_eq!(back(250, &[], &[&hit(7), &hit(9), &hit(11), &hit(7)]), (0.0, 0), "hits that were over were struck");
        let (loud, down) = back(250, &[Midi::note_on(0, 0, 69, 100)], &[&hit(9), &[Midi::note_off(0, 0, 69)], &[Midi::note_on(0, 0, 72, 100)]]);
        assert!(loud > 0.15 && loud < 0.21 && down == 1 << 72, "what is down is struck, and nothing else: {loud}, {down:b}");
        assert!(back(250, &[pedal(127)], &[&hit(72)]).0 > 0.15, "the pedal holds it");
        assert!((0..20).any(|_| back(5, &[], &[&hit(9)]).0 > 0.05), "a hit is late after a short pause");
        inst.unload();
        instance::bury();
        let _ = std::fs::remove_dir_all(bundle.parent().unwrap());
    }

    /// A plugin hears where the song is, at which tempo and in which time, whether it runs, and anew at
    /// every block; and one with a single output channel is heard in both ears.
    #[test]
    fn a_plugin_follows_the_song_and_one_channel_fills_both_ears() {
        let bundle = test_bundle("song");
        let ProbeOutcome::Ok(summary) = probe_in_process(&bundle) else { panic!("the probe failed") };
        let mono = summary.classes.iter().find(|c| c.name == crucible_test_synth::NAME_MONO).expect("the one with a single output").class_id.clone();
        for (class, both) in [(&summary.class_id, false), (&mono, true)] {
            let inst = Instance::load(&bundle, Some(class), 48_000, 512).expect("load");
            let mut p = inst.processor();
            let mut hear = |keys: &[Midi], song: Option<Song>| {
                let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
                if let Some(s) = song {
                    p.tell(s);
                }
                assert!(p.process(keys, &mut l, &mut r, true));
                (l[63], r[63])
            };
            let song = Song { runs: true, frame: 96_000, quarters: 3.0, tempo: 90.0, signature: [7, 32] };
            let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6;
            // Key 126: the tempo and the place. Key 125: beats in a bar, and whether the song runs.
            let place = hear(&[Midi::note_on(0, 0, 126, 100)], Some(song));
            let state = hear(&[Midi::note_off(0, 0, 126), Midi::note_on(0, 0, 125, 100)], Some(Song { quarters: 4.0, ..song }));
            if both {
                assert!(near(place, (0.09, 0.09)) && near(state, (7.0 / 32.0, 7.0 / 32.0)), "{place:?} {state:?}");
            } else {
                assert!(near(place, (0.09, 0.003)) && near(state, (7.0 / 32.0, 0.5)), "{place:?} {state:?}");
                assert!(near(hear(&[], Some(Song { runs: false, ..song })), (7.0 / 32.0, 0.0)), "the song stands still");
            }
            inst.unload();
        }
        instance::bury();
        let _ = std::fs::remove_dir_all(bundle.parent().unwrap());
    }

    #[test]
    fn finds_bundles_and_ignores_other_files() {
        let root = crucible_diagnostics::test_folder("scan-test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Vendor/Synth.vst3/Contents")).unwrap();
        std::fs::create_dir_all(root.join("Other.VST3")).unwrap();
        std::fs::write(root.join("readme.txt"), "x").unwrap();
        // A file inside a bundle must not be reported as a second plugin.
        std::fs::create_dir_all(root.join("Vendor/Synth.vst3/Contents/Inner.vst3")).unwrap();

        let (reports, bundles) = find_bundles(&[root.clone(), root.join("missing")]);
        let names: Vec<String> =
            bundles.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();

        assert_eq!(names, vec!["Other.VST3", "Synth.vst3"]);
        assert!(reports[0].exists);
        assert_eq!(reports[0].bundles_found, 2);
        assert!(!reports[1].exists);
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---- Child-process behaviour ----
    //
    // The scanner's crash and timeout handling cannot be tested with real plugins on a
    // machine that has none. Instead the test binary re-runs itself as the probe child,
    // selecting one of the `helper_*` tests below, which pretend to be a plugin that
    // crashes, hangs, or prints noise before its result.

    const HELPER_ENV: &str = "RUST_DAW_PROBE_HELPER";

    fn helper_command(helper: &str) -> ProbeCommand {
        // SAFETY: set before any child is spawned; no other test reads this variable.
        unsafe { std::env::set_var(HELPER_ENV, "1") };
        ProbeCommand {
            exe: std::env::current_exe().unwrap(),
            args_before_path: vec![
                format!("tests::{helper}"),
                "--exact".into(),
                "--ignored".into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
            ],
        }
    }

    fn helper_active() -> bool {
        std::env::var_os(HELPER_ENV).is_some()
    }

    #[test]
    #[ignore = "child-process helper, run by probe tests"]
    fn helper_crash() {
        if helper_active() {
            std::process::abort();
        }
    }

    #[test]
    #[ignore = "child-process helper, run by probe tests"]
    fn helper_hang() {
        if helper_active() {
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    #[ignore = "child-process helper, run by probe tests"]
    fn helper_noisy_result() {
        if helper_active() {
            println!("some plugin printing to stdout");
            let o = ProbeOutcome::Failed { path: PathBuf::from("noisy.vst3"), detail: "fine".into() };
            println!("{PROBE_MARKER}{}", serde_json::to_string(&o).unwrap());
        }
    }

    #[test]
    fn crashing_plugin_is_reported_not_fatal() {
        let out = probe_isolated(Path::new("fake.vst3"), &helper_command("helper_crash"), Duration::from_secs(20));
        assert!(matches!(out, ProbeOutcome::Crashed { .. }), "got {out:?}");
    }

    #[test]
    fn hanging_plugin_is_killed_at_timeout() {
        let start = Instant::now();
        let out = probe_isolated(Path::new("fake.vst3"), &helper_command("helper_hang"), Duration::from_secs(2));
        assert!(matches!(out, ProbeOutcome::TimedOut { after_secs: 2, .. }), "got {out:?}");
        assert!(start.elapsed() < Duration::from_secs(15), "kill took too long");
    }

    #[test]
    fn result_line_is_found_among_plugin_noise() {
        let out = probe_isolated(Path::new("fake.vst3"), &helper_command("helper_noisy_result"), Duration::from_secs(20));
        match out {
            ProbeOutcome::Failed { path, detail } => {
                assert_eq!(path, PathBuf::from("noisy.vst3"));
                assert_eq!(detail, "fine");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn crash_summary_prefers_the_crash_block() {
        let s = "noise\n12:00:00.000 CRASH E9001 The program crashed | native exception 0xC0000005\n  \
                 crashed in : C:\\x\\Synth.vst3 + 0x10\n  thread     : main (id 1)\n  stack ...\n";
        let out = crash_summary(s);
        assert!(out.contains("CRASH E9001") && out.contains("Synth.vst3") && !out.contains("stack"), "{out}");
        assert_eq!(crash_summary(""), "The plugin printed nothing.");
    }

    #[test]
    fn probe_outcome_round_trips_through_json() {
        let o = ProbeOutcome::TimedOut { path: PathBuf::from("a/b.vst3"), after_secs: 60 };
        let json = serde_json::to_string(&o).unwrap();
        let back: ProbeOutcome = serde_json::from_str(&json).unwrap();
        assert_eq!(back.path(), Path::new("a/b.vst3"));
    }
}
