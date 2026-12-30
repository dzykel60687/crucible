//! The budgets in `01-vision-and-priorities.md`, measured (review D7).
//!
//! Not part of the normal test run: a time means nothing in a debug build or on a busy machine.
//!
//! ```text
//! cargo test --release -p crucible-engine budgets -- --ignored --nocapture
//! ```
//!
//! It prints every number, and fails where a budget with a number is broken. The window's frame
//! budget cannot be measured from here; `tools/gui-test.ts` owns that one.

use crate::audio;
use crate::command::split_statements;
use crate::{Engine, Reply};
use crucible_project::{Content, Note, PPQ};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

fn run(e: &mut Engine, line: &str) -> Reply {
    let mut last = None;
    for tokens in split_statements(line).unwrap() {
        last = Some(e.execute(&tokens).unwrap_or_else(|err| panic!("{line}: {err}")));
    }
    last.unwrap()
}

fn temp(name: &str) -> PathBuf {
    let d = crucible_diagnostics::test_folder(&format!("budget-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Stereo noise at 48 kHz, 24-bit.
fn noise_wav(path: &Path, seconds: usize) {
    let spec = hound::WavSpec { channels: 2, sample_rate: 48_000, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..seconds * 48_000 * 2 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        w.write_sample(((seed >> 40) as i32 - (1 << 23)) / 8).unwrap();
    }
    w.finalize().unwrap();
}

/// Run `f` `n` times: (median, worst) in milliseconds.
fn time(n: usize, mut f: impl FnMut(usize)) -> (f64, f64) {
    let mut ms: Vec<f64> = (0..n)
        .map(|k| {
            let t0 = Instant::now();
            f(k);
            t0.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    (ms[n / 2], ms[n - 1])
}

/// 200 tracks, 5,000 clips (half audio, half MIDI), 100,000 notes: the largest project the
/// budgets name.
fn large(dir: &Path) -> Engine {
    let wav = dir.join("clip.wav");
    noise_wav(&wav, 2);
    let q = wav.display().to_string().replace('\\', "/");
    let mut e = Engine::new();
    run(&mut e, &format!("project.new Large --discard; audio.import \"{q}\""));
    for t in 0..200 {
        let instrument = t % 2 == 1;
        run(&mut e, &format!("track.add T{t}{}", if instrument { " --kind instrument" } else { "" }));
        for c in 0..25 {
            let at = c * 8;
            run(&mut e, &if instrument { format!("clip.add T{t} {at} 4") } else { format!("clip.place T{t} {at} \"{q}\"") });
        }
    }
    // The notes go in directly: 100,000 `note.add` commands would only time the test itself.
    for c in &mut e.project.clips {
        if let Content::Midi { notes } = &mut Arc::make_mut(c).content {
            notes.extend((0..40).map(|k| Note { pitch: 48 + (k % 24) as u8, start: i64::from(k) * PPQ / 10, length: PPQ / 12, velocity: 100 }));
        }
    }
    e.undo.clear();
    assert_eq!((e.project.tracks.len(), e.project.clips.len()), (200, 5_000));
    assert_eq!(e.project.clips.iter().map(|c| if let Content::Midi { notes } = &c.content { notes.len() } else { 0 }).sum::<usize>(), 100_000);
    e
}

/// `tracks` tracks, each with one clip of noise, a Reverb and an Echo: a mix whose work
/// is the effects.
fn mix(dir: &Path, tracks: usize, seconds: usize) -> Engine {
    let wav = dir.join("mix.wav");
    noise_wav(&wav, seconds);
    let q = wav.display().to_string().replace('\\', "/");
    let mut e = Engine::new();
    run(&mut e, &format!("project.new Mix --discard; audio.import \"{q}\""));
    for t in 0..tracks {
        run(&mut e, &format!("track.add T{t}; clip.place T{t} 0 \"{q}\"; fx.add T{t} reverb; fx.add T{t} echo; track.gain T{t} -30; track.pan T{t} {}", (t as i32 % 9 - 4) * 20));
    }
    e
}

#[test]
#[ignore = "timing: run it in a release build on a quiet machine (see the top of this file)"]
fn budgets() {
    let dir = temp("run");
    let release = !cfg!(debug_assertions);
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    println!("\nBudgets, measured ({} build, {cores} logical processors)\n", if release { "release" } else { "DEBUG: numbers mean nothing" });
    let mut broken: Vec<String> = Vec::new();
    let mut row = |what: &str, (median, worst): (f64, f64), budget: Option<f64>| {
        let verdict = match budget {
            Some(b) if median > b => {
                broken.push(format!("{what}: {median:.2} ms, budget {b} ms"));
                format!("OVER the {b} ms budget")
            }
            Some(b) => format!("within the {b} ms budget"),
            None => "no budget set".to_string(),
        };
        println!("  {what:<58} median {median:>8.3} ms   worst {worst:>8.3} ms   {verdict}");
    };

    // ---- editing a large project
    println!("Editing: 200 tracks, 5,000 clips, 100,000 notes (not saved: no disk)");
    let mut e = large(&dir);
    row("an edit (track.gain)", time(200, |k| drop(run(&mut e, &format!("track.gain T7 {}", -(k as f64) / 10.0)))), Some(1.0));
    row("a fader drag step (track.gain --drag)", time(200, |k| drop(run(&mut e, &format!("track.gain T9 {} --drag", -(k as f64) / 10.0)))), Some(1.0));
    run(&mut e, "track.gain T9 0");
    let id = e.project.clips[2_500].id;
    row("an edit that changes a clip (clip.move)", time(200, |k| drop(run(&mut e, &format!("clip.move #{id} {}", 400 + k)))), Some(1.0));
    row("undo", time(100, |_| drop(run(&mut e, "undo"))), Some(1.0));
    // A long take, all of its notes changed at once.
    run(&mut e, "clip.add T1 2000 1300; clip.rename #5001 \"Long take\"");
    if let Content::Midi { notes } = &mut Arc::make_mut(e.project.clips.last_mut().unwrap()).content {
        notes.extend((0..5_000).map(|k| Note { pitch: 30 + (k % 60) as u8, start: i64::from(k) * PPQ / 4, length: PPQ / 4, velocity: 100 }));
    }
    row("moving 5,000 notes (notes.move all)", time(200, |k| drop(run(&mut e, &format!("notes.move #5001 all --by {}", if k % 2 == 0 { 1 } else { -1 })))), Some(1.0));
    row("one note of 5,000 (notes.velocity)", time(200, |k| drop(run(&mut e, &format!("notes.velocity #5001 2500 {}", if k % 2 == 0 { 1 } else { -1 })))), Some(1.0));
    row("undo of it", time(100, |_| drop(run(&mut e, "undo"))), Some(1.0));
    let mut rev = e.sync(None)["revision"].as_u64();
    let mut ms: Vec<f64> = (0..20)
        .map(|k| {
            run(&mut e, &format!("notes.velocity #5001 2500 {}", if k % 2 == 0 { 1 } else { -1 }));
            let t0 = Instant::now();
            rev = e.sync(rev)["revision"].as_u64();
            t0.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    row("what the window fetches after it (sync)", (ms[10], ms[19]), None);
    let mut ms: Vec<f64> = (0..100)
        .map(|k| {
            run(&mut e, &format!("track.pan T3 {}", k % 90));
            let t0 = Instant::now();
            rev = e.sync(rev)["revision"].as_u64();
            t0.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    row("what the window fetches after an edit (sync)", (ms[50], ms[99]), None);
    row("the window's 20-times-a-second question (transport.status)", time(200, |_| drop(run(&mut e, "transport.status"))), Some(1.0));
    row("building the mixer that takes over after an edit while playing", time(20, |_| drop(audio::mixer(&e.project, 256, Some(&audio::Held::new()), &e.sources).unwrap())), None);
    drop(e);

    // ---- mixing
    let (tracks, seconds) = (32, 20);
    println!("\nMixing: {tracks} tracks of audio, each with Reverb and Echo, {seconds} s, exported to 32-bit float");
    let mut e = mix(&dir, tracks, seconds);
    let out = dir.join("mix-out.wav").display().to_string().replace('\\', "/");
    let mut speeds = Vec::new();
    for hands in [0, usize::MAX] {
        crate::crew::force(hands);
        let t0 = Instant::now();
        let r = run(&mut e, &format!("project.export \"{out}\" --replace --bits 32f"));
        let wall = t0.elapsed().as_secs_f64();
        let audio_s = r.data["seconds"].as_f64().unwrap_or(seconds as f64);
        speeds.push(audio_s / wall);
        let threads = if hands == 0 { "one thread".to_string() } else { format!("up to {} threads", crate::crew::hands() + 1) };
        println!("  {threads:<58} {audio_s:.1} s of music in {wall:.2} s = {:.1} times faster than it plays", audio_s / wall);
    }
    crate::crew::force(usize::MAX);
    println!("  several threads against one: {:.2} times the speed", speeds[1] / speeds[0]);
    let _ = std::fs::remove_dir_all(&dir);

    println!();
    if release {
        assert!(broken.is_empty(), "budgets broken:\n  {}", broken.join("\n  "));
    }
}
