//! Drivers and keyboards with bad manners (2026-12-28; Dzyan: "all sorts of drivers"): what a real one
//! does and nobody would think of, played by the stand-ins of the two seam crates. The random ones run
//! in `chaos.rs`; here each fault stands alone. Time is the engine's own clock, put forward by the
//! test, so the waits are the real ones.

use super::tests::{Desk, band, by_hand, export, rms, run, song, until};
use super::*;
use crucible_midi_io::stand_in as keyboards;
use io::stand_in::{self as device, Manners};
use std::sync::atomic::AtomicI64;

/// So much later, with somebody looking after things meanwhile as the window program does. The time that
/// takes in earnest counts too: on a busy computer it is not more than was asked for.
fn later(e: &mut Engine, seconds: f64) {
    let to = e.now() + Duration::from_secs_f64(seconds);
    loop {
        e.again.ahead += to.saturating_duration_since(e.now()).min(Duration::from_millis(250));
        e.tend();
        if e.now() >= to {
            return;
        }
    }
}

fn opens() -> u64 {
    device::tally().opens.load(Relaxed)
}

// ---------------------------------------------------------------- how a driver asks

/// How often and for how much, at every size and rate there is: the request is what the driver really
/// asks for, so the queue never holds more than it needs to. Until 2026-12-28 a driver with 64 frames
/// at 96 kHz (two clicks in Settings) had the queue grow to its limit, and faders were heard late.
#[test]
fn a_small_buffer_does_not_grow_the_queue() {
    let us = Duration::from_micros;
    for rate in [44_100.0f64, 48_000.0, 96_000.0, 192_000.0] {
        for frames in [1usize, 16, 32, 64, 128, 256, 441, 480, 1_024, 2_048, 8_192] {
            let period = us((frames as f64 / rate * 1e6) as u64);
            let (mut b, mut now, mut most, mut dice) = (Burst::default(), Instant::now(), 0, 7u64);
            for _ in 0..20_000 {
                most = most.max(b.add(2 * frames, now, rate));
                // Up to a third too soon or too late.
                dice = dice.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                now += period.mul_f64(0.67 + (dice >> 33) as f64 / (1u64 << 31) as f64 * 0.66);
            }
            assert_eq!(most, 2 * frames, "{frames} frames at {rate} Hz");
        }
    }
    // One request in pieces: all of it counts, however long the instruments take over each.
    for (piece, pieces, between) in [(2_048usize, 4usize, us(15)), (2_048, 4, us(9_000)), (512, 3, us(2_000)), (64, 8, us(50))] {
        let (mut b, mut now, mut most) = (Burst::default(), Instant::now(), 0);
        for _ in 0..500 {
            for _ in 0..pieces {
                most = most.max(b.add(2 * piece, now, 48_000.0));
                now += between;
            }
            now += us((piece * pieces) as u64 * 1_000_000 / 48_000);
        }
        assert_eq!(most, 2 * piece * pieces, "{pieces} pieces of {piece}");
    }
    // One that asks four times too fast (its clock is not the one it was opened at) cannot be satisfied,
    // and does not take the whole queue for it.
    let (mut b, mut now, mut most) = (Burst::default(), Instant::now(), 0);
    for _ in 0..50_000 {
        most = most.max(b.add(960, now, 48_000.0));
        now += us(2_500);
    }
    assert_eq!(most, 2 * BIGGEST_REQUEST);
}

/// The song is the export, sample for sample, in whatever pieces and at whatever moments the driver
/// asks for it; and the callback never allocates.
#[test]
fn the_sound_does_not_depend_on_how_the_driver_asks() {
    let (mut e, dir) = song("shapes");
    let want = export(&mut e, &dir, "want.wav");
    for seed in 1..=12u64 {
        // The driver's clock, in microseconds: the test moves it.
        let clock = Arc::new(AtomicI64::new(0));
        let (t0, c) = (Instant::now(), clock.clone());
        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        let stage = Stage::new(e.rack.keys.clone(), e.metro.clone(), None);
        let mut cb = stage.callback_by(48_000.0, move || t0 + Duration::from_micros(c.load(Relaxed) as u64));
        drop(stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
        let m = Manners::of(seed * 31);
        let sizes = if m.sizes.iter().any(|n| *n > 0) { m.sizes } else { vec![[32usize, 64, 1_025, 8_192][seed as usize % 4]] };
        // The driver says how large its buffer is (`Player::start`), and not that it asks for several.
        s.sh.ahead.fetch_max(3 * 2 * sizes.iter().max().unwrap(), Relaxed);
        let (mut got, mut calls, mut largest) = (Vec::new(), 0usize, 0usize);
        while got.len() < want.len() {
            let mut together = 0;
            for _ in 0..m.burst {
                let n = sizes[calls % sizes.len()].min((want.len() - got.len()) / 2);
                calls += 1;
                together += n;
                for piece in vec![0.0f32; 2 * n].chunks_mut(2 * 2_048) {
                    // As a patient driver: the queue has had its time.
                    let ready = Instant::now();
                    while s.sh.ring.fill() < piece.len() {
                        assert!(ready.elapsed() < Duration::from_secs(10), "seed {seed}: the feeder stopped feeding");
                        std::thread::sleep(Duration::from_micros(200));
                    }
                    assert_eq!(crate::alloc_count::during(|| cb(piece)), 0);
                    got.extend_from_slice(piece);
                    clock.fetch_add(20, Relaxed);
                }
            }
            largest = largest.max(together);
            clock.fetch_add((together as f64 / 0.048) as i64, Relaxed);
        }
        assert!(got == want, "seed {seed}: sizes {sizes:?}, {} at a time", m.burst);
        assert_eq!(s.sh.underruns.load(Relaxed), 0, "seed {seed}");
        let most = s.sh.ahead.load(Relaxed).max(3 * 2 * largest.min(BIGGEST_REQUEST));
        assert!(s.sh.want() <= most, "seed {seed}: {} samples kept ready, {most} are enough", s.sh.want());
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The driver comes when only the first of the song has been mixed: it gets nothing yet, and the song
/// begins whole with a later request. A note held at the place is struck once, at Play and after a jump.
/// Until 2026-12-28 it got what there was; to the instruments the rest of that request was a Stop, and the
/// next one another start: every note there was struck twice, some milliseconds apart.
#[test]
fn a_note_is_struck_once_however_early_the_driver_comes() {
    let mut e = band();
    run(&mut e, "clip.add Keys 0 64; note.add 1 69 0 64");
    // 480 frames a request; 8,192 in the pieces output.rs makes of them.
    for (piece, pieces) in [(480usize, 1usize), (2_048, 4)] {
        let mut s = Session::start(e.project(), 0, &e.sources).unwrap();
        by_hand(&mut s);
        let sh = s.sh.clone();
        sh.asked.fetch_max(2 * piece * pieces, Relaxed); // as Player::start does
        let (clock, t0) = (Arc::new(AtomicU64::new(0)), Instant::now()); // the driver's, in requests
        let (c, period) = (clock.clone(), Duration::from_secs_f64((piece * pieces) as f64 / 48_000.0));
        let mut d = Desk::new(&e);
        d.cb = d.stage.callback_by(48_000.0, move || t0 + period * c.load(Relaxed) as u32);
        drop(d.stage.tape.put(Box::new(Tape { sh: Some(sh.clone()), next: None })));
        for jump in [false, true] {
            if jump {
                sh.jump(48_000, sh.seek_fpt.load(Relaxed));
            }
            let mut heard = Vec::new();
            // So much of a request has been mixed when the driver comes, in percent.
            for percent in [0, 55, 60, 200, 100, 100] {
                sh.ring.push(&vec![0.0; 2 * (piece * pieces * percent / 100)]);
                clock.fetch_add(1, Relaxed);
                for _ in 0..pieces {
                    let mut buf = vec![9.0f32; 2 * piece];
                    assert_eq!(crate::alloc_count::during(|| (d.cb)(&mut buf)), 0);
                    heard.extend(buf.iter().step_by(2).map(|x| f64::from(*x)));
                }
            }
            // One unbroken sine from its first sample on: each sample as the two before it say.
            let what = format!("{pieces} x {piece} frames, jump: {jump}");
            let first = heard.iter().position(|x| *x != 0.0).expect("the note sounds");
            assert_eq!(first, 2 * piece * pieces + 1, "{what}: not before a whole request is there, and then at once");
            let turn = 2.0 * (std::f64::consts::TAU * 440.0 / 48_000.0).cos();
            let broken = heard[first - 1..].windows(3).position(|w| (w[0] + w[2] - turn * w[1]).abs() > 1e-5);
            assert_eq!(broken, None, "{what}: struck again");
            assert_eq!(sh.underruns.load(Relaxed), 0, "{what}: no dropout");
        }
        drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
        d.hear(64);
    }
    e.close();
}

/// The mixing falls behind in the middle of a held note, once and at every request: the note sounds on, and is
/// not struck again. Stop lets it go all the same. Until 2026-12-28 each dropout struck it anew.
#[test]
fn a_dropout_does_not_strike_a_note_again() {
    let mut e = band();
    run(&mut e, "clip.add Keys 0 64; note.add 1 69 0 64");
    let mut s = Session::start(e.project(), 0, &e.sources).unwrap();
    by_hand(&mut s);
    let (clock, t0) = (Arc::new(AtomicU64::new(0)), Instant::now()); // the driver's, in requests
    let c = clock.clone();
    let mut d = Desk::new(&e);
    d.cb = d.stage.callback_by(48_000.0, move || t0 + Duration::from_millis(10) * c.load(Relaxed) as u32);
    drop(d.stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
    let mut heard = Vec::new();
    for come in [960usize, 300, 0, 0, 780, 100, 900, 100, 900] {
        s.sh.ring.push(&vec![0.0; 2 * come]);
        clock.fetch_add(1, Relaxed);
        let mut buf = vec![9.0f32; 960];
        (d.cb)(&mut buf);
        heard.extend(buf.iter().step_by(2).map(|x| f64::from(*x)));
    }
    assert!(s.sh.underruns.load(Relaxed) >= 2);
    let turn = 2.0 * (std::f64::consts::TAU * 440.0 / 48_000.0).cos();
    assert_eq!(heard.windows(3).position(|w| (w[0] + w[2] - turn * w[1]).abs() > 1e-5), None, "struck again");
    drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
    d.hear(64);
    assert_eq!(rms(&d.hear(960)), 0.0, "and Stop lets it go");
    e.close();
}

/// ASIO: every input sample goes out in the driver call it came in with, in order, however large the
/// driver's buffer. Until 2026-12-28 three quarters of an 8,192-frame one were thrown away.
#[test]
fn a_large_buffer_loses_nothing_of_the_input() {
    let mut e = Engine::new();
    run(&mut e, "project.new Band --discard; track.add Guitar --kind audio --input 1");
    for frames in [1usize, 480, 2_048, 2_049, 4_096, 8_192] {
        let cap = io::Capture::new();
        cap.open_as(1, true);
        let mut d = Desk::with_input(&e, cap.clone());
        let sig = |i: usize| ((i % 60_000) + 1) as f32 / 65_536.0;
        for call in 0..5 {
            let come: Vec<f32> = (call * frames..(call + 1) * frames).map(sig).collect();
            // As input.rs and output.rs do it, in steps.
            cap.delivered(frames);
            come.chunks(2_048).for_each(|x| cap.push(x, 1));
            let mut out = vec![9.0f32; 2 * frames];
            out.chunks_mut(2 * 2_048).for_each(|x| (d.cb)(x));
            assert!(out.iter().step_by(2).eq(come.iter()), "{frames} frames, call {call}");
        }
        assert_eq!((d.stage.in_short.load(Relaxed), d.stage.in_trimmed.load(Relaxed)), (0, 0), "{frames} frames");
    }
    e.close();
}

/// Stop and a jump do not click: what was still to come out fades away over 5 ms. The clip is one long
/// loud step, so any cut in it shows. Nothing fades in: a drum on the first beat keeps its edge.
#[test]
fn stop_and_jumps_do_not_click() {
    let dir = crucible_diagnostics::test_folder("play-click");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("level.wav");
    let mut w = hound::WavWriter::create(&file, hound::WavSpec { channels: 2, sample_rate: 48_000, bits_per_sample: 24, sample_format: hound::SampleFormat::Int }).unwrap();
    (0..2 * 48_000).for_each(|_| w.write_sample(1 << 22).unwrap()); // half of full scale
    w.finalize().unwrap();
    let mut e = Engine::new();
    run(&mut e, &format!("project.new Click --discard; track.add One; clip.place One 0 \"{}\"; clip.add One 100 1", file.display().to_string().replace('\\', "/")));
    let step = |x: &[f32]| x.windows(3).map(|w| (w[2] - w[0]).abs()).fold(0.0f32, f32::max);
    let start = |e: &Engine| {
        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut d = Desk::new(e);
        drop(d.stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
        let first = super::tests::pull(&s, &mut d.cb, 4_000);
        assert_eq!((first[0], first[7_999]), (0.5, 0.5), "from its first sample on");
        (s, d, first)
    };
    // Jumps to where nothing plays (beat 50), one right after another as well, then Stop.
    let (s, mut d, mut out) = start(&e);
    s.seek(50 * 24_000);
    until("the jump", || s.sh.jumps.load(Acquire) == 1);
    out.extend(d.hear(100)); // in the middle of the fade
    s.seek(60 * 24_000);
    until("the next jump", || s.sh.jumps.load(Acquire) == 2);
    out.extend(d.hear(1_000));
    assert!(step(&out) < 0.01, "a step of {} at a jump", step(&out));
    assert_eq!(rms(&out[out.len() - 1_000..]), 0.0, "and then it is gone");
    let (s, mut d, mut out) = start(&e);
    drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
    drop(s);
    out.extend(d.hear(1_000));
    assert!(step(&out) < 0.01, "a step of {} at Stop", step(&out));
    assert_eq!(rms(&out[out.len() - 1_000..]), 0.0);
    let mut buf = vec![0.0f32; 960];
    assert_eq!(crate::alloc_count::during(|| (d.cb)(&mut buf)), 0);
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------- a driver that stops, hangs or will not open

/// A driver stops asking for sound without a word (the computer slept, the interface lost its clock).
/// The song does not stand still "playing": it stops with the reason, the take is kept, and Play works
/// again. Until 2026-12-28 there was neither sound nor error, and Stop and Play did not help.
#[test]
fn a_driver_that_falls_silent_is_noticed() {
    let mut e = band();
    device::behave(Manners { silent_after: Some(60), ..Manners::default() });
    run(&mut e, "transport.record; instrument.note Keys 60 --velocity 90");
    until("the key is heard", || {
        run(&mut e, "transport.status");
        e.take.as_ref().unwrap().presses() == 1
    });
    until("the driver falls silent", || e.player.as_ref().unwrap().rig.stage.calls.load(Relaxed) >= 60);
    device::behave(Manners::default());
    let (t0, mut said) = (Instant::now(), run(&mut e, "transport.status").data);
    while said["playing"] == true {
        assert!(t0.elapsed() < Duration::from_secs(5), "nobody notices");
        std::thread::sleep(Duration::from_millis(20));
        said = run(&mut e, "transport.status").data;
    }
    assert!(t0.elapsed() > Duration::from_millis(700), "not at the first late buffer");
    assert!(said["playing"] == false && said["stopped_because"].as_str().unwrap().contains("stopped asking for sound"), "{said}");
    assert!(e.take.is_none() && e.project().clips.len() == 1, "the take is kept");
    run(&mut e, "transport.play");
    until("the song moves", || run(&mut e, "transport.status").data["frame"].as_u64().unwrap() > 0);
    run(&mut e, "transport.stop");
    // The same between songs: Play finds out by itself, at once, and opens another.
    e.plugged = true;
    device::behave(Manners { silent_after: Some(20), ..Manners::default() });
    run(&mut e, "project.rate 44100");
    until("the driver falls silent", || e.standby.as_ref().unwrap().stage.calls.load(Relaxed) >= 20);
    device::behave(Manners::default());
    run(&mut e, "transport.play");
    until("the song moves", || run(&mut e, "transport.status").data["frame"].as_u64().unwrap() > 0);
    e.close();
}

/// One that opens and never asks is no output: Play says so, instead of standing at the start.
#[test]
fn a_driver_that_never_asks_is_an_error() {
    let mut e = Engine::new();
    device::behave(Manners { silent_after: Some(0), ..Manners::default() });
    run(&mut e, "track.add One; clip.add One 0 4");
    assert_eq!(e.execute(&["transport.play".into()]).unwrap_err().code, Code::DriverSilent);
    assert!(e.player.is_none());
}

/// A take is in the project and in the crash journal before the driver is asked to let go: one that
/// hangs, or takes the program with it, costs nothing. Until 2026-12-28 the clip was made afterwards.
#[test]
fn a_take_is_safe_before_the_driver_is_let_go() {
    for how in ["pulled out", "transport.stop", "project.rate 44100"] {
        let mut e = band();
        let dir = crucible_diagnostics::test_folder("play-safe-take");
        let _ = std::fs::remove_dir_all(&dir);
        run(&mut e, &format!("project.save \"{}\"; transport.record", dir.join("Song").display().to_string().replace('\\', "/")));
        run(&mut e, "instrument.note Keys 60 --velocity 90");
        until("the key is heard", || {
            run(&mut e, "transport.status");
            e.take.as_ref().unwrap().presses() == 1
        });
        let journal = e.side().unwrap().join(crucible_project::JOURNAL_FILE);
        let (tx, rx) = mpsc::channel();
        // Another device than the one that is kept between songs: it is let go in every case.
        *device::tally().at_the_end.lock().unwrap() = Some(Box::new(move || drop(tx.send(std::fs::read_to_string(journal).unwrap_or_default()))));
        match how {
            "pulled out" => {
                stand_in(&e).unwrap().pull_out();
                run(&mut e, "transport.status");
            }
            "transport.stop" => {
                run(&mut e, how);
                run(&mut e, "instrument.clear Keys"); // nothing needs the device any more
            }
            // A take holds the project's rate, so this is its Stop and then the change.
            _ => drop(run(&mut e, "transport.stop; project.rate 44100")),
        }
        let then = rx.recv_timeout(Duration::from_secs(10)).expect("the device is let go");
        assert!(then.contains("clip.take"), "{how}: when the driver was let go the journal held: {then}");
        assert_eq!(e.project().clips.len(), 1, "{how}");
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Another project or another sample rate: the song stops before its instruments are taken down and others
/// load, which can take a minute. Until 2026-12-29 the rest of it played on without them that long. One
/// that is not opened after all stops nothing.
#[test]
fn a_song_ends_before_the_next_ones_instruments_load() {
    let (mut e, dir) = song("next-song");
    e.plugged = true;
    let q = |f: &str| format!("\"{}\"", dir.join(f).display().to_string().replace('\\', "/"));
    let more: String = (1..40).map(|n| format!("; clip.place One {} {}", 2 * n, q("a.wav"))).collect();
    run(&mut e, &format!("track.add Keys; instrument.set Keys \"{}\"{more}; project.save", rack::test_synth()));
    let file = e.file().unwrap().display().to_string().replace('\\', "/");
    let (tally, loud) = (device::tally(), Arc::new(Mutex::new(Vec::new())));
    let (hear, put) = (tally.clone(), loud.clone());
    // The thread that plugins are loaded on is another one, so each call to it comes by here. What the
    // device plays meanwhile is listened to for a moment.
    std::thread::scope(|s| {
        s.spawn(|| {
            e.set_main_thread(Arc::new(move |job| {
                std::thread::sleep(Duration::from_millis(100));
                *hear.heard.lock().unwrap() = Some(Vec::new());
                std::thread::sleep(Duration::from_millis(100));
                let heard = hear.heard.lock().unwrap().take().unwrap();
                put.lock().unwrap().push(heard.iter().fold(0.0f32, |a, v| a.max(v.abs())));
                job();
            }));
        });
    });
    for line in [format!("project.open \"{file}\" --discard"), "project.rate 44100 --convert".into(), "undo".into(), "project.new --discard".into()] {
        run(&mut e, "transport.play");
        until("the song is heard", || run(&mut e, "transport.status").data["peak"][0].as_f64().is_some_and(|db| db > -40.0));
        assert!(e.execute(&["project.open".into(), "nowhere".into(), "--discard".into()]).is_err());
        assert!(e.player.is_some());
        loud.lock().unwrap().clear();
        run(&mut e, &line);
        let loud = loud.lock().unwrap().clone();
        assert!(!loud.is_empty() && loud.iter().all(|l| *l == 0.0), "{line}: heard while plugins came and went: {loud:?}");
        assert_eq!(run(&mut e, "transport.status").data["playing"], false, "{line}");
    }
    e.close();
    let _ = std::fs::remove_dir_all(dir);
}

/// A driver that does not come back from being let go, or from opening: whoever waits gets an answer in
/// time and the rest of the program goes on; that driver is not asked again until it has answered.
/// Until 2026-12-28 the engine waited for ever, and with it the window, Stop and Save.
#[test]
fn a_driver_that_hangs_holds_nobody_up() {
    let long = Duration::from_secs(3); // twenty times what the stand-in is given
    let quick = |e: &mut Engine, line: &str| {
        let t0 = Instant::now();
        let r = e.execute(&crate::command::split_statements(line).unwrap()[0]);
        assert!(t0.elapsed() < Duration::from_millis(2_500), "{line} took {:?}", t0.elapsed());
        r
    };
    let mut e = Engine::new();
    run(&mut e, "track.add One; clip.add One 0 64");
    device::behave(Manners { stop_takes: long, ..Manners::default() });
    quick(&mut e, "transport.play").unwrap();
    quick(&mut e, "transport.stop").unwrap();
    assert_eq!(quick(&mut e, "transport.play").unwrap_err().code, Code::DriverHangs, "it has still not let go");
    quick(&mut e, "clip.add One 70 1").unwrap();
    device::behave(Manners::default());
    until("it has come back", || e.execute(&["transport.play".into()]).is_ok());
    assert_eq!(device::tally().after_the_end.load(Relaxed), 0, "a late call played something");
    quick(&mut e, "transport.stop").unwrap();
    device::behave(Manners { open_takes: long, ..Manners::default() });
    assert_eq!(quick(&mut e, "transport.play").unwrap_err().code, Code::DriverHangs);
    assert_eq!(quick(&mut e, "transport.play").unwrap_err().code, Code::DriverHangs);
    until("it has come back", || {
        device::behave(Manners::default());
        e.execute(&["transport.play".into()]).is_ok()
    });
    assert_eq!((device::tally().most.load(Relaxed), device::tally().after_the_end.load(Relaxed)), (1, 0), "never two at once");
    e.close();
}

/// With an instrument on a track and no usable output, edits are edits: none of them opens a device.
/// It is tried by itself after 1, 2, 4, 8 and then every 15 seconds, for as long as it takes, and Play
/// always tries. Until 2026-12-28 every edit was a try, which with a slow driver took seconds each, and
/// by itself there was one try, or none.
#[test]
fn a_device_that_will_not_open_is_tried_ever_more_rarely() {
    let mut e = band();
    e.plugged = true;
    device::plug(None);
    run(&mut e, "clip.add Keys 0 4");
    let n = opens();
    assert_eq!(n, 0, "the stand-in is not even there");
    device::plug(Some(device::NAME));
    device::behave(Manners { opens_one_in: 1_000, ..Manners::default() }); // another program has it
    run(&mut e, "instrument.status");
    assert_eq!(opens(), 1, "plugged in: tried at once");
    for k in 0..20 {
        run(&mut e, &format!("clip.add Keys {} 1; undo", 8 + k));
    }
    assert_eq!(opens(), 1, "no edit is a reason to try");
    assert!(run(&mut e, "instrument.status").data["silent"].as_str().unwrap().contains("busy"));
    let mut tried = Vec::new();
    for second in 1..=60 {
        let before = opens();
        later(&mut e, 1.0);
        if opens() > before {
            tried.push(second);
        }
    }
    assert_eq!(tried, [1, 3, 7, 15, 30, 45, 60]);
    assert!(e.execute(&["transport.play".into()]).is_err());
    assert_eq!(opens(), 9, "Play always tries");
    // The other program lets go, and Windows says nothing.
    device::behave(Manners::default());
    later(&mut e, 15.0);
    assert!(e.standby.is_some() && e.rack.silent.is_none(), "back by itself");
    e.close();
}

/// The ASIO driver took the program down the last time, so exclusive mode is used in its place (E2023). He
/// clicks Exclusive in Settings, which is lit already: the driver is tried, now or when the song stops.
/// Until 2026-12-28 that changed nothing for as long as an instrument was loaded.
#[test]
fn a_driver_left_alone_is_tried_when_he_says_so() {
    for playing in [false, true] {
        device::behave(Manners { driver: io::Driver::Exclusive, ..Manners::default() });
        let mut e = band();
        e.plugged = true;
        e.output = Some(OutputChoice::default());
        run(&mut e, if playing { "clip.add Keys 0 64; transport.play" } else { "clip.add Keys 0 64" });
        device::behave(Manners { driver: io::Driver::Asio, ..Manners::default() });
        let on = |e: &Engine| stand_in(e).unwrap().driver();
        run(&mut e, "audio.output --driver auto");
        assert_eq!((on(&e), opens()), (io::Driver::Exclusive, 1), "nothing was left alone: no reason to open it again");
        device::leave_alone();
        let said = run(&mut e, "audio.output --driver auto").text;
        if playing {
            assert!(on(&e) == io::Driver::Exclusive && said.contains("until it is stopped"), "{said}");
            run(&mut e, "transport.stop");
        }
        assert_eq!((on(&e), opens()), (io::Driver::Asio, 2));
        e.close();
        device::tally().opens.store(0, Relaxed);
    }
}

/// The interface is switched off and he goes to the browser and back all the time: that is no reason to try
/// it, which holds the engine for seconds. It is tried when it is due, and not while he is away. Until
/// 2026-12-28 each time he came back was a try, and the short waits began again.
#[test]
fn coming_back_is_no_reason_to_try_a_device_again() {
    let mut e = band();
    e.plugged = true;
    device::behave(Manners { opens_one_in: 1_000, ..Manners::default() });
    run(&mut e, "clip.add Keys 0 4");
    later(&mut e, 20.0);
    assert_eq!(opens(), 5, "at once, and after 1, 3, 7 and 15 s");
    for _ in 0..8 {
        e.in_front(false);
        later(&mut e, 4.0);
        e.in_front(true);
        later(&mut e, 0.25);
    }
    let n = opens();
    assert!((6..=7).contains(&n), "{n} tries, and two were due in 34 s");
    e.in_front(false);
    later(&mut e, 60.0);
    assert_eq!(opens(), n, "none while he is away");
    // It is on again, which Windows does not say; he comes back, and it is long due.
    device::behave(Manners::default());
    e.in_front(true);
    e.tend();
    assert!(e.standby.is_some());
    e.close();
}

/// One that is there and takes long to say no is tried more rarely still: the engine waits meanwhile, and
/// with it every command. Until 2026-12-28 an interface without its clock had it for 6 s of every 21.
#[test]
fn a_try_that_takes_long_is_made_more_rarely() {
    let mut e = band();
    e.plugged = true;
    device::behave(Manners { opens_one_in: 1_000, open_takes: Duration::from_millis(1_500), patience: Duration::from_secs(5), ..Manners::default() });
    run(&mut e, "clip.add Keys 0 4");
    assert_eq!(opens(), 1);
    e.again.ahead += Duration::from_millis(1_050);
    e.tend();
    assert_eq!(opens(), 1, "one second later it would be tried again if it answered at once");
    e.again.ahead += Duration::from_secs(8);
    e.tend();
    assert_eq!(opens(), 2);
    e.close();
}

/// The driver is reset twice within a second (the buffer size changed twice in its own panel), and one
/// that dies right after every opening does not go round for ever.
#[test]
fn a_driver_that_is_reset_comes_back_every_time() {
    let mut e = band();
    e.plugged = true;
    run(&mut e, "clip.add Keys 0 4");
    for _ in 0..3 {
        stand_in(&e).unwrap().pull_out();
        later(&mut e, 0.25);
        assert!(e.standby.is_none());
        later(&mut e, 5.0);
        assert!(e.standby.is_some(), "it is back within five seconds, however short it lived");
    }
    device::behave(Manners { dies_after: Some(1), ..Manners::default() });
    stand_in(&e).unwrap().pull_out();
    let before = opens();
    for _ in 0..60 {
        if let Some(out) = stand_in(&e) {
            until("it dies", || out.failure().is_some());
        }
        later(&mut e, 1.0);
    }
    let n = opens() - before;
    assert!((4..=8).contains(&n), "tried {n} times in a minute");
    device::behave(Manners::default());
    later(&mut e, 16.0);
    assert!(e.standby.is_some());
    e.close();
}

/// Headphones into the same sound chip: Windows' default is another output of the same device now, and
/// the sound goes there. Until 2026-12-28 their names were taken for one, and it stayed on the speakers.
#[test]
fn the_default_is_followed_within_one_sound_chip() {
    let (speakers, headphones) = ("Speakers (Realtek(R) Audio)", "Headphones (Realtek(R) Audio)");
    let mut e = band();
    e.plugged = true;
    device::plug(Some(speakers));
    run(&mut e, "clip.add Keys 0 4");
    let on = |e: &Engine| stand_in(e).map(|o| o.info().device.clone()).unwrap_or_default();
    assert_eq!(on(&e), speakers);
    device::plug(Some(headphones));
    later(&mut e, 0.25);
    assert_eq!(on(&e), headphones);
    // And by Play, should it come first.
    device::plug(Some(speakers));
    run(&mut e, "transport.play");
    assert_eq!(on(&e), speakers);
    run(&mut e, "transport.stop");
    // A headset that is the default while its microphone is open and is not when it is closed, or the
    // like: the two do not play ball.
    let before = opens();
    for k in 0..240 {
        device::plug(Some(if k % 2 == 0 { headphones } else { speakers }));
        later(&mut e, 0.25);
    }
    let n = opens() - before;
    assert!(n <= 9, "{n} moves in a minute");
    e.close();
}

/// After whatever happened to the device, Play from a place gives the sound of that place.
#[test]
fn what_is_heard_after_a_recovery_is_the_right_place() {
    let (mut e, dir) = song("right-place");
    let want = export(&mut e, &dir, "want.wav");
    run(&mut e, "transport.play");
    until("it plays", || run(&mut e, "transport.status").data["frame"].as_u64().unwrap() > 0);
    stand_in(&e).unwrap().pull_out();
    let said = run(&mut e, "transport.status").data;
    assert_eq!(said["playing"], false);
    run(&mut e, "fx.remove One 1; fx.remove Two 1");
    let dry = export(&mut e, &dir, "dry.wav");
    assert!(dry != want);
    let (mut heard, mut first) = (Vec::new(), 0);
    until("it plays without a dropout", || {
        // (On a computer with much to do that can take more than one Play.)
        *device::tally().heard.lock().unwrap() = Some(Vec::new());
        run(&mut e, "transport.play --from 0.25"); // 6,000 frames in
        until("some of it has come out", || {
            let tally = device::tally();
            let all = tally.heard.lock().unwrap();
            let all = all.as_ref().unwrap();
            first = all.iter().position(|x| *x != 0.0).unwrap_or(all.len()) & !1;
            all.len() > first + 8_000
        });
        let stopped = run(&mut e, "transport.stop").data;
        heard = device::tally().heard.lock().unwrap().take().unwrap();
        stopped["dropouts"] == 0
    });
    assert!(heard[first..first + 8_000] == dry[2 * 6_000..2 * 6_000 + 8_000], "the song from that beat on, from its first sample");
    e.close();
    let _ = std::fs::remove_dir_all(dir);
}

/// An instrument that takes seconds over a block of sound (a slow disk, a change of patch) is no driver
/// that died: the song and the take go on when it is back, it is named, and Stop and Play keep the device.
/// Only one that is gone for ten seconds counts as hung. Then it is what the person is told of, not the
/// interface, also while the driver still waits for it. (Until 2026-12-28 one second ended the take, with
/// "is it switched on and connected?".)
#[test]
fn an_instrument_that_takes_its_time_is_not_a_dead_driver() {
    // In a program of its own, as the plugin list it is in would be that of the other tests.
    let at = crucible_diagnostics::test_folder("play-slow-plugin");
    crucible_test_synth::bundle_with(&at, "process:slow=2500@150").unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["play::manners::child_with_a_slow_instrument", "--exact", "--ignored", "--nocapture"])
        .envs([(SLOW, at.clone()), ("CRUCIBLE_DATA_DIR", at.join("data")), (crucible_plugin_host::catalog::FILE_ENV, at.join("plugins.json"))])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && said.contains("came to its end"), "{said}");
    let _ = std::fs::remove_dir_all(at);
}

const SLOW: &str = "CRUCIBLE_SLOW_PLUGIN";

#[test]
#[ignore = "a child"]
fn child_with_a_slow_instrument() {
    let Some(at) = std::env::var_os(SLOW).map(PathBuf::from) else { return };
    let bundle = at.join(crucible_test_synth::BUNDLE);
    crucible_plugin_host::catalog::add_probed(&bundle, crucible_plugin_host::probe_in_process(&bundle)).expect("the plugin list");
    let usual = Manners { stop_takes: Duration::from_millis(1), ..Manners::default() };
    device::behave(usual.clone());
    let mut e = Engine::new();
    e.plugged = true;
    run(&mut e, &format!("project.new Band --discard; track.add Keys; instrument.set Keys \"{}\"", crucible_test_synth::NAME));
    run(&mut e, "transport.record; instrument.note Keys 60 --velocity 90");
    let status = |e: &mut Engine| {
        e.tend();
        run(e, "transport.status").data
    };
    let who = format!("{} on 'Keys'", crucible_test_synth::NAME);
    until("the instrument is named", || {
        let s = status(&mut e);
        assert!(s["recording"].is_object(), "{s}");
        s["problems"].to_string().contains(&who)
    });
    let (stage, opened) = (e.player.as_ref().unwrap().rig.stage.clone(), opens());
    let calls = stage.calls.load(Relaxed);
    until("the song goes on", || status(&mut e)["recording"].is_object() && stage.calls.load(Relaxed) > calls);
    assert_eq!(e.take.as_ref().unwrap().presses(), 1);
    // It is at the next one.
    run(&mut e, "transport.stop; transport.play");
    assert_eq!((opens(), e.project().clips.len()), (opened, 1), "the take is kept, and so is the device");
    until("another long block", || slowest(&at_work(&e.project, &e.rack)).is_some());
    let (t0, dead) = (Instant::now(), |e: &Engine| stand_in(e).unwrap().failure().is_some());
    for half in 1..=22 {
        if e.player.as_mut().unwrap().rig.look(t0 + Duration::from_millis(500) * half) {
            held_up(&mut e);
        }
        assert!(half > 16 || !dead(&e), "after {} s", f64::from(half) / 2.0);
    }
    assert!(dead(&e), "it hangs");
    let why = status(&mut e)["stopped_because"].as_str().unwrap().to_string();
    assert!(why.contains(&who) && !why.contains("connected"), "{why}");
    let err = e.execute(&["transport.play".into()]).unwrap_err();
    assert!(err.message.contains(&who), "{err}");
    // Where exclusive mode hangs, shared mode is tried next and finds the device in use: by that very call.
    device::plug(Some("In use"));
    device::behave(Manners { opens_one_in: 1_000, ..usual.clone() });
    let err = e.execute(&["transport.play".into()]).unwrap_err();
    assert!(err.message.contains(&who), "{err}");
    device::plug(Some(device::NAME));
    device::behave(usual);
    until("it has come back", || e.execute(&["transport.play".into()]).is_ok());
    e.close();
    println!("came to its end");
}

// ---------------------------------------------------------------- other programs

/// The song is stopped and the person is in another program: a device only one program can use is let go
/// after three seconds, so that the other one is heard, and is there again when he comes back or plays
/// a key. Until 2026-12-28 a browser stayed silent for as long as Crucible was open.
#[test]
fn the_device_is_let_go_while_nobody_is_here() {
    for driver in [io::Driver::Exclusive, io::Driver::Asio, io::Driver::Shared] {
        let shared = driver == io::Driver::Shared;
        device::behave(Manners { driver, ..Manners::default() });
        keyboards::plug("usb-1", "Axiom 61");
        let mut e = band();
        e.plugged = true;
        run(&mut e, "clip.add Keys 0 400");
        assert!(e.standby.is_some());
        e.in_front(false);
        later(&mut e, 2.5);
        assert!(e.standby.is_some(), "only a glance at something else");
        later(&mut e, 1.0);
        assert_eq!(e.standby.is_some(), shared, "{driver:?}");
        assert!(e.rack.silent.is_none(), "that is no fault");
        run(&mut e, "clip.add Keys 500 1");
        assert_eq!(e.standby.is_some(), shared, "nor does an edit bring it back");
        // A key is played while he reads his notes in the browser.
        keyboards::send("usb-1", &[0x90, 60, 100]);
        later(&mut e, 0.25);
        assert!(e.standby.is_some(), "{driver:?}: a key opens it");
        keyboards::send("usb-1", &[0x80, 60, 0]);
        later(&mut e, 30.0);
        assert!(e.standby.is_some(), "and it stays while he plays");
        later(&mut e, 40.0);
        assert_eq!(e.standby.is_some(), shared);
        e.in_front(true);
        later(&mut e, 0.25);
        assert!(e.standby.is_some(), "{driver:?}: back");
        // Never while the song plays or a take runs.
        run(&mut e, "transport.record");
        e.in_front(false);
        later(&mut e, 20.0);
        assert!(e.player.is_some() && e.take.is_some());
        run(&mut e, "transport.stop");
        later(&mut e, 2.5);
        assert!(e.standby.is_some(), "stopped a moment ago");
        later(&mut e, 1.0);
        assert_eq!(e.standby.is_some(), shared, "stopped, and nobody here");
        // An instrument that is only loading when he goes: the device is there when he is.
        e.output = Some(OutputChoice { driver: shared.then_some(io::Driver::Shared), ..OutputChoice::default() });
        run(&mut e, "project.new --discard");
        assert!(e.standby.is_none());
        later(&mut e, 5.0);
        run(&mut e, &format!("track.add Keys; instrument.set Keys \"{}\"", rack::test_synth()));
        assert_eq!(e.standby.is_some(), shared, "{driver:?}: opened while he is away");
        e.in_front(true);
        later(&mut e, 0.25);
        assert!(e.standby.is_some());
        e.close();
        keyboards::unplug("usb-1");
    }
}

/// The song ends while he reads something else: its last note rings out before the device is let go, for
/// half a minute at most if it never ends. Nobody asks for `transport.status` meanwhile (a page that hangs),
/// and the song ends all the same; who asks later is told. Until 2026-12-28 the device went at the next
/// look, in the middle of the chord, and the song played on in silence until somebody asked.
#[test]
fn the_last_chord_rings_out_when_nobody_is_here() {
    // Key 69 is silent as soon as it is let go; key 0 of the test instrument sounds for ever.
    for (key, stays, gone) in [(69, 2.5, 6.0), (0, 28.0, 34.0)] {
        device::behave(Manners { driver: io::Driver::Exclusive, ..Manners::default() });
        let mut e = band();
        e.plugged = true;
        run(&mut e, &format!("clip.add Keys 0 0.5; note.add 1 {key} 0 0.5; transport.play"));
        e.in_front(false);
        until("the song ends", || {
            e.tend();
            e.player.is_none()
        });
        // The seconds go by for whoever looks after the device, and it is asked for sound meanwhile.
        let ended = e.now();
        let pass = |e: &mut Engine, seconds: f64| {
            let to = ended + Duration::from_secs_f64(seconds);
            while e.now() < to {
                if let Some(stage) = e.standby.as_ref().map(|r| r.stage.clone()) {
                    stage.settle(3, Duration::from_secs(10));
                }
                later(e, to.saturating_duration_since(e.now()).as_secs_f64().min(0.5));
            }
        };
        pass(&mut e, stays);
        assert!(e.standby.is_some(), "key {key}: let go within {stays} s");
        pass(&mut e, gone);
        assert!(e.standby.is_none(), "key {key}: still held after {gone} s");
        let said = run(&mut e, "transport.status").data;
        assert!(said["ended"] == true && said["playing"] == false && said["beat"] == 0.5, "{said}");
        assert!(run(&mut e, "transport.status").data["ended"].is_null(), "said once");
        e.close();
    }
}

/// A track with a microphone, through a trip to another program: that the device is let go is no fault to
/// tell of, and when he is back it is heard again, by whatever name Windows gives it. Until 2026-12-28 one
/// with a name such as "USB Audio Device" was heard once and refused from the second opening on.
#[test]
fn a_microphone_is_heard_again_when_he_is_back() {
    // Nothing is said into it, or the device would stay.
    device::behave(Manners { driver: io::Driver::Exclusive, inputs_apart: Some((480, 0.0)), ..Manners::default() });
    let now = |e: &mut Engine| {
        let s = run(e, "input.status").data;
        (s["open"] == true, s["trouble"].as_str().unwrap_or("").to_string())
    };
    let fine = |open| (open, String::new());
    for name in [device::NAME, "Speakers (USB Audio Device)", "Speakers (2- USB Audio Device)", "Speakers (High Definition Audio Device)"] {
        device::plug(Some(name));
        let mut e = Engine::new();
        e.plugged = true;
        run(&mut e, "track.add Mic --input 1");
        assert_eq!(now(&mut e), fine(true), "{name}");
        e.in_front(false);
        later(&mut e, 5.0);
        assert!(e.standby.is_none(), "{name}");
        assert_eq!(now(&mut e), fine(false), "{name}: let go, and that is no fault");
        e.in_front(true);
        later(&mut e, 0.25);
        assert_eq!(now(&mut e), fine(true), "{name}: back");
        run(&mut e, "project.rate 44100");
        assert_eq!(now(&mut e), fine(true), "{name}: at another rate");
        stand_in(&e).unwrap().pull_out();
        later(&mut e, 5.0);
        assert_eq!(now(&mut e), fine(true), "{name}: after a reset");
        e.close();
    }
    // One that would not open says why, here or not.
    device::behave(Manners { opens_one_in: 1_000, ..Manners::default() });
    let mut e = Engine::new();
    e.plugged = true;
    run(&mut e, "track.add Mic --input 1");
    e.in_front(false);
    later(&mut e, 5.0);
    assert!(now(&mut e).1.contains("busy"), "{:?}", now(&mut e));
    e.close();
}

/// A guitar played while the browser is in front, with the notes for it, is heard on; when it is quiet
/// for a minute the device goes.
#[test]
fn a_guitar_that_is_played_keeps_the_device() {
    device::behave(Manners { driver: io::Driver::Asio, ..Manners::default() }); // a tone on its input
    let mut e = Engine::new();
    e.plugged = true;
    run(&mut e, "track.add Guitar --input 1");
    e.in_front(false);
    let stage = e.standby.as_ref().unwrap().stage.clone();
    let capture = stage.capture.clone().unwrap();
    for _ in 0..8 {
        let before = capture.played();
        until("some of it comes in", || capture.played() > before);
        later(&mut e, 10.0);
        assert!(e.standby.is_some(), "he plays");
    }
    // Quiet: its inputs are there, and nothing comes, once the call that is under way is over.
    capture.lose();
    let calls = stage.calls.load(Relaxed);
    until("the next call", || stage.calls.load(Relaxed) > calls + 1);
    later(&mut e, 70.0);
    assert!(e.standby.is_none());
    e.in_front(true);
    later(&mut e, 0.25);
    assert!(e.standby.is_some());
    e.close();
}

/// `project.export` of the open song, with `midway` done in the middle of it; and its folder.
fn export_with(e: &mut Engine, name: &str, midway: fn()) -> (Result<Reply, DawError>, PathBuf) {
    let dir = crucible_diagnostics::test_folder(name);
    std::fs::create_dir_all(&dir).unwrap();
    audio::MIDWAY.set(Some(midway));
    let spec = Engine::specs().iter().find(|s| s.name == "project.export").unwrap();
    let file = dir.join("a.wav").display().to_string();
    // Not by `execute`, which takes a panic for a test that fails.
    (e.run(spec, crate::command::parse(spec, &[file.into()]).unwrap()), dir)
}

/// A fault in the middle of an export is an answer, and nothing stays as the export had it: a key sounds,
/// the song that plays has its instrument, no part of a file is left. Until 2026-12-28 every instrument
/// was silent from then on, without a word.
#[test]
fn a_fault_in_an_export_gives_the_instruments_back() {
    for playing in [false, true] {
        let mut e = band();
        e.plugged = true;
        run(&mut e, "clip.add Keys 0 64; note.add 1 48 0 1; track.live Keys --state off");
        if playing {
            run(&mut e, "transport.play --from 8");
        }
        let (done, dir) = export_with(&mut e, "play-fault-in-export", || panic!("a bug halfway"));
        let err = done.unwrap_err();
        assert!(err.code == Code::Panic && err.message.contains("a bug halfway"), "{err}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "a part of the file is left");
        assert_eq!(e.progress().total.load(Relaxed), 0);
        run(&mut e, "instrument.note Keys 69");
        until("the key is heard", || {
            let s = run(&mut e, if playing { "transport.status" } else { "instrument.status" }).data;
            s["peak"][0].as_f64().is_some_and(|db| db > -40.0)
        });
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// While a long export runs nobody can say whether he is still here, as it has the engine; and the device
/// plays nothing. So one that others cannot share is let go after the same three seconds, and is back when
/// he is. A short export keeps it, and so does the command line, which would never take it back. Until
/// 2026-12-28 a browser was silent for as long as the export took.
#[test]
fn a_long_export_lets_the_device_go() {
    let long = || std::thread::sleep(AWAY + Duration::from_millis(100));
    for (driver, midway, window, stays) in [
        (io::Driver::Exclusive, long as fn(), true, false),
        (io::Driver::Exclusive, || {}, true, true),
        (io::Driver::Exclusive, long, false, true),
        (io::Driver::Shared, long, true, true),
    ] {
        device::behave(Manners { driver, ..Manners::default() });
        let mut e = band();
        e.plugged = true;
        run(&mut e, "clip.add Keys 0 1; note.add 1 48 0 1");
        if window {
            e.in_front(true);
            e.tend();
        }
        let (tx, rx) = mpsc::channel();
        let progress = e.progress();
        *device::tally().at_the_end.lock().unwrap() = Some(Box::new(move || tx.send(progress.total.load(Relaxed) > 0).unwrap_or(())));
        let (done, dir) = export_with(&mut e, "play-long-export", midway);
        done.unwrap();
        let what = format!("{driver:?}, a window: {window}");
        assert_eq!((e.standby.is_some(), rx.try_recv().ok()), (stays, (!stays).then_some(true)), "{what}: in the middle of it");
        if !stays {
            // He watches a video: it is not taken away from him now that the export is done.
            for _ in 0..40 {
                e.in_front(false);
                later(&mut e, 0.25);
                run(&mut e, "instrument.status");
                assert!(e.standby.is_none() && e.rack.silent.is_none());
            }
            e.in_front(true);
            e.tend();
            assert!(e.standby.is_some(), "back");
        }
        e.close();
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ---------------------------------------------------------------- keyboards

/// The names of the open keyboards.
fn open(e: &mut Engine) -> Vec<String> {
    run(e, "instrument.status").data["keyboards"].as_array().unwrap().iter().map(|k| k["name"].as_str().unwrap().to_string()).collect()
}

/// A keyboard that is away for less time than anybody looks (a loose cable, a hub, switched off and on)
/// has the same port again, and its connection is dead: it is opened again, and what it held is let go.
/// Until 2026-12-28 it was listed as connected and stayed silent for the rest of the session.
#[test]
fn a_keyboard_that_drops_out_for_a_moment_plays_on() {
    keyboards::plug("usb-1", "Axiom 61");
    let mut e = band();
    let mut d = Desk::new(&e);
    assert_eq!(open(&mut e), ["Axiom 61"]);
    keyboards::send("usb-1", &[0x90, 60, 127]);
    assert!(rms(&d.hear(4_800)) > 0.1);
    keyboards::drop_out("usb-1");
    keyboards::send("usb-1", &[0x90, 64, 127]);
    later(&mut e, 2.25);
    assert_eq!(rms(&d.hear(4_800)), 0.0, "the key it held is up");
    keyboards::send("usb-1", &[0x90, 62, 127]);
    assert!(rms(&d.hear(4_800)) > 0.1, "and it plays");
    // After a sleep of the computer nothing may have been reported at all: each is opened anew.
    e.again.ahead += Duration::from_secs(3_600);
    e.tend();
    assert_eq!(rms(&d.hear(4_800)), 0.0);
    keyboards::send("usb-1", &[0x90, 62, 127]);
    assert!(rms(&d.hear(4_800)) > 0.1);
    // Another program has it for a while.
    keyboards::unplug("usb-1");
    later(&mut e, 2.25);
    keyboards::plug("usb-1", "Axiom 61");
    keyboards::hold("usb-1", true);
    later(&mut e, 2.25);
    assert!(open(&mut e).is_empty());
    keyboards::hold("usb-1", false);
    later(&mut e, 8.0);
    assert_eq!(open(&mut e), ["Axiom 61"]);
    e.close();
    keyboards::unplug("usb-1");
}

/// Two of the same make: each has a name, so a track can listen to one of them; each keeps it when the
/// other goes, and on another socket. Until 2026-12-28 they were one to Crucible.
#[test]
fn two_equal_keyboards_are_two() {
    keyboards::plug("usb-1", "Axiom 61");
    keyboards::plug("usb-2", "Axiom 61");
    let mut e = band();
    run(&mut e, "track.input Keys \"Axiom 61 (2)\"");
    let mut d = Desk::new(&e);
    assert_eq!(open(&mut e), ["Axiom 61", "Axiom 61 (2)"]);
    let heard = |d: &mut Desk, from: &str| {
        keyboards::send(from, &[0x90, 60, 127]);
        let x = rms(&d.hear(4_800));
        keyboards::send(from, &[0x90, 60, 0]); // a release, as many keyboards send it
        d.hear(480);
        x > 0.1
    };
    assert_eq!((heard(&mut d, "usb-1"), heard(&mut d, "usb-2")), (false, true));
    keyboards::unplug("usb-1");
    later(&mut e, 2.25);
    assert!(open(&mut e) == ["Axiom 61 (2)"] && heard(&mut d, "usb-2"));
    keyboards::plug("usb-7", "Axiom 61"); // the first one, on another socket
    later(&mut e, 2.25);
    let mut both = open(&mut e);
    both.sort();
    assert_eq!(both, ["Axiom 61", "Axiom 61 (2)"]);
    assert_eq!((heard(&mut d, "usb-7"), heard(&mut d, "usb-2")), (false, true));
    e.close();
    ["usb-2", "usb-7"].iter().for_each(|k| keyboards::unplug(k));
}

/// More messages at once than there is room for: some are lost, one of them a key coming up. Every key
/// is let go then, and nothing sounds on.
#[test]
fn a_flood_of_messages_leaves_nothing_sounding() {
    keyboards::plug("usb-1", "Wheel");
    let mut e = band();
    let mut d = Desk::new(&e);
    open(&mut e);
    keyboards::send("usb-1", &[0x90, 60, 127]);
    assert!(rms(&d.hear(4_800)) > 0.1);
    for k in 0..5_000u32 {
        keyboards::send("usb-1", &[0xE0, (k % 128) as u8, 64]);
    }
    keyboards::send("usb-1", &[0x80, 60, 0]);
    d.hear(4_800);
    assert_eq!(rms(&d.hear(4_800)), 0.0, "its release was lost in the flood");
    keyboards::send("usb-1", &[0x90, 62, 127]);
    assert!(rms(&d.hear(4_800)) > 0.1, "and the next key plays");
    e.close();
    keyboards::unplug("usb-1");
}

/// Whatever keyboards do and send, by a seed: ports come, go and drop out, two of a kind, one held by
/// another program, bytes that are no message, notes on every channel without their releases, floods,
/// while a take runs. At the end each instrument is silent once the keys that can be let go are, the
/// notes are sound, and every keyboard that is there is heard.
#[test]
fn keyboards_gone_wild_leave_no_note_behind() {
    const PORTS: [(&str, &str); 4] = [("a", "Axiom 61"), ("b", "Axiom 61"), ("c", "2- Axiom 61"), ("d", "Pads")];
    for seed in 1..=8u64 {
        let mut dice = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut roll = |n: u64| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            (dice >> 11) % n
        };
        let mut e = band();
        let s = Session::start(e.project(), 0, &e.sources).unwrap();
        let mut d = Desk::new(&e);
        drop(d.stage.tape.put(Box::new(Tape { sh: Some(s.sh.clone()), next: None })));
        crate::record::begin(&mut e, &d.stage.tap, 0, false).unwrap();
        let mut presses = 0;
        for _ in 0..400 {
            let (id, name) = PORTS[roll(4) as usize];
            match roll(16) {
                0 => keyboards::plug(id, name),
                1 => keyboards::unplug(id),
                2 => keyboards::drop_out(id),
                3 => keyboards::hold(id, roll(2) == 0),
                4 => (0..roll(3) * 700).for_each(|k| keyboards::send(id, &[0xB0, 1, (k % 128) as u8])),
                5 => {
                    let bytes: Vec<u8> = (0..roll(5)).map(|_| roll(256) as u8).collect();
                    keyboards::send(id, &bytes);
                    presses += 1; // it may have been one
                }
                6 | 7 => later(&mut e, 1.0),
                8 => run(&mut e, "track.live Keys --state off; track.live Keys --state on").text.clear(),
                9 => {
                    let what = ["all", "Axiom", "\"Axiom 61 (2)\"", "Pads", "nobody"][roll(5) as usize];
                    run(&mut e, &format!("track.input Keys {what} --channel {}", roll(4)));
                    d.restage(&e);
                }
                10 => keyboards::send(id, &[0xB0 | roll(16) as u8, [64, 120, 121, 123][roll(4) as usize], roll(256) as u8]),
                _ => {
                    presses += 1;
                    keyboards::send(id, &[0x90 | roll(16) as u8, roll(128) as u8 | 12, roll(128) as u8]);
                }
            }
            if roll(3) == 0 {
                d.hear(1 + roll(600) as usize);
                crate::record::poll(&mut e, &d.stage.tap, s.position());
            }
        }
        // Everybody lets go: what is still there of its keys, and the rest is pulled out.
        run(&mut e, "track.input Keys all --channel 0");
        d.restage(&e);
        for (id, name) in PORTS {
            keyboards::hold(id, false);
            if roll(2) == 0 {
                keyboards::unplug(id);
            } else {
                keyboards::plug(id, name);
            }
        }
        later(&mut e, 8.0);
        d.hear(2_000);
        let left = rms(&d.hear(4_800));
        assert!(left < 1e-4, "seed {seed}: something sounds on: {left}");
        let there: Vec<&str> = keyboards::enumerate_inputs().inputs.iter().map(|p| PORTS.iter().find(|x| x.0 == p.id).unwrap().0).collect();
        assert_eq!(open(&mut e).len(), there.len(), "seed {seed}: each that is there is open: {:?}", run(&mut e, "instrument.status").text);
        for id in there {
            keyboards::send(id, &[0x90, 69, 127]);
            let loud = rms(&d.hear(2_000));
            assert!(loud > 0.05, "seed {seed}: {id} is not heard: {loud}, {}", run(&mut e, "instrument.status").text);
            keyboards::send(id, &[0x80, 69, 0]);
            d.hear(500);
            presses += 1;
        }
        let at = s.position();
        let lost = crate::record::close(&mut e, &d.stage.tap, at);
        crate::record::finish(&mut e, at, lost);
        let mut notes = 0;
        for c in &e.project().clips {
            let crucible_project::Content::Midi { notes: all } = &c.content else { continue };
            assert!(all.iter().all(|n| n.pitch < 128 && (1..=127).contains(&n.velocity) && n.length >= 1 && n.start >= 0), "seed {seed}");
            notes += all.len();
        }
        assert!(notes <= presses, "seed {seed}: {notes} notes of {presses} presses");
        e.project().validate().unwrap();
        drop(s);
        e.close();
        PORTS.iter().for_each(|(id, _)| keyboards::unplug(id));
    }
}

/// `transport.panic`: a note that hangs, on whatever channel and with the pedal down, is gone, and the
/// next key plays. The one a clip is playing goes too, and the song plays on.
#[test]
fn panic_silences_every_instrument() {
    let mut e = band();
    let mut d = Desk::new(&e);
    let send = |e: &Engine, status: u8, a: u8, b: u8| assert!(e.rack.keys.push(rack::Key { track: 0, source: 0, midi: crucible_plugin_host::Midi { offset: 0, status, a, b } }));
    send(&e, 0xB5, 64, 127);
    send(&e, 0x95, 60, 127);
    send(&e, 0x85, 60, 0);
    send(&e, 0x90, 64, 127);
    assert!(rms(&d.hear(4_800)) > 0.2);
    let r = run(&mut e, "transport.panic");
    assert_eq!(r.data["instruments"], 1);
    d.hear(480);
    assert_eq!(rms(&d.hear(4_800)), 0.0);
    send(&e, 0x90, 64, 127);
    assert!(rms(&d.hear(4_800)) > 0.1, "the next key plays");
    e.close();
    // Mixed ahead by the feeder, during the song.
    let mut e = band();
    run(&mut e, "clip.add Keys 0 64; note.add 1 72 0 64; note.add 1 76 40 1; track.live Keys --state off; transport.play");
    let loud = |e: &mut Engine| run(e, "transport.status").data["peak"][0].as_f64().is_some_and(|db| db > -60.0);
    until("the clip's note sounds", || loud(&mut e));
    run(&mut e, "transport.panic");
    let mut since = Instant::now();
    until("and is gone", || {
        if loud(&mut e) {
            since = Instant::now();
        }
        since.elapsed() > Duration::from_millis(100)
    });
    assert_eq!(run(&mut e, "transport.status").data["playing"], true);
    e.close();
}

// ---------------------------------------------------------------- said in words

/// The song breaks up because a file came too late, not because mixing did: the log names the file, the
/// drive and the time it took.
#[test]
fn a_slow_drive_is_named() {
    assert_eq!(place_of("D:/Songs/a.wav"), "drive D:");
    assert_eq!(place_of(r"\\nas\music\a.wav"), r"the network share nas\music");
    assert_eq!(place_of("a.wav"), "its disk");
    let (mut e, dir) = song("slow-drive");
    let file = dir.join("a.wav").display().to_string().replace('\\', "/");
    (1..20).for_each(|k| drop(run(&mut e, &format!("clip.place One {} \"{file}\"", 2 * k))));
    run(&mut e, "transport.play");
    let pl = e.player.as_ref().unwrap();
    until("it plays", || pl.session.position() > 0);
    // Looked at as often as the window does, so also while the read is under way: nothing is said then.
    // (Before it a computer with much to do can have a dropout of its own.)
    pl.session.sh.drag.store(300, Relaxed);
    let mut said = String::new();
    until("the dropout is told", || {
        let begun = pl.session.sh.drag.load(Relaxed) == 0;
        let Some((code, text)) = pl.watch(None, false) else { return false };
        assert!(code == Code::SlowDisk || !begun, "{text}");
        said = text;
        code == Code::SlowDisk
    });
    assert!(said.contains("a.wav") && said.contains(&place_of(&dir.display().to_string())), "{said}");
    // A slow read that cost nothing, as the queue was empty anyway, is not blamed for what comes later.
    pl.session.sh.drag.store(300, Relaxed);
    pl.session.seek(0);
    until("the jump", || pl.session.sh.drag.load(Relaxed) == 0 && pl.session.position() > 0 && pl.session.sh.seen.load(Relaxed) == 1);
    until("it plays on", || pl.session.position() > 4_800);
    pl.watch(None, true);
    pl.session.sh.underruns.fetch_add(1, Relaxed);
    until("that is told", || match pl.watch(None, false) {
        Some((Code::Dropout, text)) => text.contains("mixing fell behind"),
        Some((_, text)) => {
            // On a computer with much to do another read can have been slow in earnest.
            let took = text.split_once("took ").and_then(|t| t.1.split_once(" ms")?.0.parse::<u32>().ok());
            assert!(took.is_none_or(|ms| ms < 300), "{text}");
            pl.session.sh.underruns.fetch_add(1, Relaxed);
            false
        }
        None => false,
    });
    e.close();
    let _ = std::fs::remove_dir_all(dir);
}

/// The mixing thread is stuck in a file on a share that has just gone. Stop waits two seconds for it, says
/// what it was at, and leaves it; the song can be played again, and it does no harm when it comes back.
/// Until 2026-12-28 Stop waited as long as the read took, and with it the window, Save and every edit.
#[test]
fn stop_does_not_wait_for_a_file_that_hangs() {
    let (mut e, dir) = song("stuck");
    run(&mut e, "transport.play");
    let sh = e.player.as_ref().unwrap().session.sh.clone();
    until("it plays", || sh.played.load(Relaxed) > 0);
    sh.drag.store(4_000, Relaxed);
    until("it reads", || sh.drag.load(Relaxed) == 0);
    let stuck = e.player.as_ref().unwrap().session.stuck_at();
    assert!(stuck.0 == Code::SlowDisk && (stuck.1.contains("a.wav") || stuck.1.contains("b.wav")), "{stuck:?}");
    let t0 = Instant::now();
    run(&mut e, "transport.stop");
    let took = t0.elapsed();
    assert!(took < Duration::from_millis(3_000), "Stop took {took:?}");
    run(&mut e, "transport.play");
    until("the song plays", || run(&mut e, "transport.status").data["frame"].as_u64().unwrap() > 0);
    until("the first one ends", || Arc::strong_count(&sh) == 1);
    let t0 = Instant::now();
    run(&mut e, "transport.stop");
    assert!(t0.elapsed() < Duration::from_millis(1_000), "this one is not stuck");
    e.close();
    let _ = std::fs::remove_dir_all(dir);
}

/// That thread comes back in the middle of a block, and next in it is an instrument with a note held there.
/// The instruments are others' by now: it strikes nothing, as nobody would ever let it go again.
#[test]
fn a_mixing_thread_that_comes_back_late_strikes_no_notes() {
    let (mut e, dir) = song("late");
    e.plugged = true;
    run(&mut e, &format!("track.add Keys --kind instrument; instrument.set Keys \"{}\"; track.live Keys --state off; clip.add Keys 0 64", rack::test_synth()));
    let clip = e.project().clips.last().unwrap().id;
    run(&mut e, &format!("note.add {clip} 69 0 64; transport.play"));
    let sh = e.player.as_ref().unwrap().session.sh.clone();
    until("the song is past its files", || sh.played.load(Relaxed) > 40_000);
    sh.drag.store(4_000, Relaxed);
    run(&mut e, "transport.seek 0");
    until("it reads", || sh.drag.load(Relaxed) == 0);
    run(&mut e, "transport.stop");
    assert!(Arc::strong_count(&sh) > 1, "it is still stuck");
    until("it ends", || Arc::strong_count(&sh) == 1);
    let stage = e.standby.as_ref().unwrap().stage.clone();
    assert!(stage.settle(3, Duration::from_secs(10)));
    run(&mut e, "instrument.status"); // what sounded until now
    assert!(stage.settle(3, Duration::from_secs(10)));
    let peak = run(&mut e, "instrument.status").data["peak"].clone();
    assert!(peak[0].is_null() || peak[0].as_f64().unwrap() < -100.0, "it sounds by itself: {peak}");
    e.close();
    let _ = std::fs::remove_dir_all(dir);
}

/// A track set to an input this device does not have says so, instead of being silent.
#[test]
fn an_input_the_device_does_not_have_is_named() {
    let mut e = Engine::new();
    e.plugged = true;
    device::behave(Manners { inputs: 1, ..Manners::default() });
    run(&mut e, "track.add Mic --input 1; track.add Synth --input 1-2; track.add Far --input 5");
    let s = run(&mut e, "input.status");
    let said: Vec<Option<&str>> = s.data["listening"].as_array().unwrap().iter().map(|t| t["trouble"].as_str()).collect();
    assert!(said[0].is_none() && said[1].unwrap().contains("one input") && said[2].unwrap().contains("input 5"), "{said:?}");
    assert!(s.data["open"] == true && s.text.contains("W2121"), "{}", s.text);
    e.close();
}
