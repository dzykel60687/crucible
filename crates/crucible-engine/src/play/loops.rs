//! The loop, the click and the counted bar as the driver gets them (Q31): sample by sample against the
//! export, by the test's own reckoning of where in the song each frame lies.

use super::tests::{Desk, band, begun, by_hand, export, pull, restage_split, rms, run, song, until};
use super::*;
use crate::chaos::{Dice, Place, ok, runs};
use crate::oracle::{self, Seed};
use crucible_plugin_host::Midi;
use crucible_project::{Content, PPQ};

/// `song` without its effects, and its export. Sound from frame 0 to 32,000.
fn dry(name: &str) -> (Engine, PathBuf, Vec<f32>) {
    let (mut e, dir) = song(name);
    run(&mut e, "fx.remove One 1; fx.remove Two 1");
    let want = export(&mut e, &dir, "want.wav");
    (e, dir, want)
}

/// The song frame of each of `n` frames from `from` on, with the loop `(a, b)`.
fn places(from: u64, (a, b): (u64, u64), n: usize) -> Vec<u64> {
    let mut at = from;
    (0..n).map(|_| {
        let now = at;
        at = if at + 1 == b { a } else { at + 1 };
        now
    }).collect()
}

fn fade((a, b): (u64, u64)) -> u64 {
    240.min((b - a) / 4)
}

/// `got` is `want` at those places: outside the seam to the bit, in it as the crossing says. What `skip`
/// first frames hold is left out: the fade of something else is still in them.
fn is_the_song(got: &[f32], want: &[f32], at: &[u64], lap: Option<(u64, u64)>, skip: usize, what: &str) {
    assert_eq!(got.len(), 2 * at.len(), "{what}");
    let there = |f: i64, s: usize| if f < 0 { 0.0 } else { want.get(2 * f as usize + s).copied().unwrap_or(0.0) };
    for (k, &f) in at.iter().enumerate().skip(skip) {
        for s in 0..2 {
            let (g, w) = (got[2 * k + s], there(f as i64, s));
            match lap.filter(|l| f < l.1 && f >= l.1 - fade(*l)) {
                None => assert!(g == w, "{what}: frame {k} is frame {f} of the song, {w}, not {g}"),
                Some((a, b)) => {
                    let x = (f + 1 - (b - fade((a, b)))) as f64 / (fade((a, b)) + 1) as f64;
                    let w = f64::from(w) + (0.5 - 0.5 * (std::f64::consts::PI * x).cos()) * (f64::from(there(f as i64 - (b - a) as i64, s)) - f64::from(w));
                    assert!((f64::from(g) - w).abs() < 2e-6, "{what}: frame {k}, {} before the turn, is {g}, not {w}", b - f);
                }
            }
        }
    }
}

/// In ticks, at 48 kHz and 120 BPM.
fn ticks(frames: u64) -> i64 {
    frames as i64 * 400
}

fn lap_from(from: u64, (a, b): (u64, u64)) -> Start {
    Start { from, lap: Some((ticks(a), ticks(b))), hold: 0 }
}

/// Every lap is the export's frames, bit for bit but for the last 5 ms before the turn; the place that is
/// said is the one that is heard, and never the loop's end; no dropout.
#[test]
fn a_loop_is_the_export_piece_after_piece() {
    let (e, dir, want) = dry("loop");
    for (from, lap) in [(0, (6_000, 21_600)), (6_000, (6_000, 8_400)), (20_999, (11_999, 21_000)), (100, (0, 32_123)), (30_000, (29_000, 40_000))] {
        let s = Session::start(e.project(), lap_from(from, lap), &e.sources).unwrap();
        let mut cb = s.callback();
        let at = places(from, lap, 70_000);
        let mut got = Vec::new();
        for n in [1, 999, 21_000, 8_000, 40_000] {
            got.extend(pull(&s, &mut cb, n));
            assert_eq!(s.position(), at.get(got.len() / 2).copied().unwrap_or(s.position()), "{lap:?}: after {} frames", got.len() / 2);
        }
        is_the_song(&got, &want, &at, Some(lap), 0, &format!("{lap:?} from {from}"));
        assert_eq!(s.sh.underruns.load(Relaxed), 0);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The place, asked for after every call of a driver that asks for a few frames: always inside the loop.
#[test]
fn the_place_never_says_the_end_of_the_loop() {
    let (e, dir, _) = dry("loop-place");
    let lap = (6_000, 8_400);
    let s = Session::start(e.project(), lap_from(8_300, lap), &e.sources).unwrap();
    let mut cb = s.callback();
    let at = places(8_300, lap, 6_100);
    for (k, want) in at.iter().enumerate().step_by(20) {
        assert_eq!(s.position(), *want, "after {k} frames");
        pull(&s, &mut cb, 20);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Jumps as fast as they can be made, in a loop, while the driver takes sound: whatever is heard is of the place
/// that is said. A jump, a turn and new sound can all come between two steps of the callback.
#[test]
fn a_jump_in_the_middle_of_a_callback_keeps_the_place() {
    const N: usize = 64;
    let (e, dir) = song("loop-race");
    let mut s = Session::start(e.project(), 0, &e.sources).unwrap();
    by_hand(&mut s);
    let sh = &s.sh;
    let over = AtomicBool::new(false);
    std::thread::scope(|threads| {
        threads.spawn(|| {
            // The feeder: each sample says which frame of the song it is. A lap is a few blocks.
            let (mut d, mut lap) = (Dice(77), (0u64, 0u64));
            let mut at = 0;
            while !over.load(Relaxed) {
                if d.percent(50) || at == 0 {
                    lap.0 = 1 + d.roll(1 << 20) as u64;
                    lap.1 = lap.0 + (N * (1 + d.roll(4))) as u64;
                    at = lap.0;
                    sh.jump(at, 0);
                }
                for _ in 0..1 + d.roll(3) {
                    while (sh.ring.fill() > 8 * N || sh.marks.full()) && !over.load(Relaxed) {
                        std::hint::spin_loop();
                    }
                    if at == lap.1 {
                        at = lap.0;
                        sh.marks.push(sh.ring.head.load(Relaxed), at);
                    }
                    let x: [f32; 2 * N] = std::array::from_fn(|i| (at + i as u64 / 2) as f32);
                    sh.ring.push(&x);
                    at += N as u64;
                }
            }
        });
        let (mut buf, mut burst, mut tail, mut turned, mut runs) = ([0.0f32; 2 * N], Burst::default(), Tail::new(48_000.0), 0, Runs::new());
        let (t0, mut heard, mut wrong) = (Instant::now(), 0u64, None);
        for k in 0u64.. {
            if t0.elapsed() > Duration::from_secs(2) || wrong.is_some() {
                break;
            }
            // (As if a hundred times a second, or all of it counts as one request that is waited for.)
            tape(sh, &mut buf, t0 + Duration::from_millis(10 * k), &mut burst, &mut tail, &mut turned, &mut runs);
            for r in runs.all().iter().filter(|r| r.what == What::Song) {
                heard += r.frames as u64;
                wrong = (0..r.frames).find(|k| buf[2 * (r.offset + k)] != (r.at + *k as i64) as f32).map(|k| (r.at + k as i64, buf[2 * (r.offset + k)]));
                if wrong.is_some() {
                    break;
                }
            }
        }
        over.store(true, Relaxed);
        assert_eq!(wrong, None, "said to be this frame, and heard is that one, after {heard} frames");
        assert!(heard > 100_000, "{heard} frames: this tests little");
    });
    let _ = std::fs::remove_dir_all(dir);
}

/// Steady sound, looped over whole waves, is that sound: not a bit differs, in the seam neither.
#[test]
fn a_loop_of_steady_sound_is_untouched() {
    let at = Place::new("loop-steady");
    let wave = |k: u64| (((k % 48) as f64 / 48.0 * std::f64::consts::TAU).sin() * 2_000_000.0) as i32;
    let mut e = Engine::new();
    ok(&mut e, &format!("track.add One; clip.place One 0 {}", sound(&at, "sine.wav", 48_000, wave)));
    let s = Session::start(e.project(), lap_from(5_000, (4_800, 9_600)), &e.sources).unwrap();
    let got = pull(&s, &mut s.callback(), 30_000);
    for (k, g) in got.as_chunks::<2>().0.iter().enumerate() {
        assert_eq!(*g, [wave(5_000 + k as u64) as f32 / 8_388_608.0; 2], "frame {k}");
    }
}

/// A file of the test's own: stereo, both sides alike, 24-bit steps.
fn sound(at: &Place, name: &str, frames: u64, x: impl Fn(u64) -> i32) -> String {
    let spec = hound::WavSpec { channels: 2, sample_rate: 48_000, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(at.0.join(name), spec).unwrap();
    for k in 0..frames {
        w.write_sample(x(k)).unwrap();
        w.write_sample(x(k)).unwrap();
    }
    w.finalize().unwrap();
    at.q(name)
}

/// The largest step from one frame to the next, on the left.
fn step(x: &[f32]) -> f32 {
    x.as_chunks::<2>().0.windows(2).fold(0.0, |m, w| m.max((w[1][0] - w[0][0]).abs()))
}

/// A loop cut out of a low sine wherever it falls: no step in it that the sine has not itself. And a drum on
/// the loop's first frame has its first samples to the bit, on every lap.
#[test]
fn a_loop_cut_anywhere_does_not_click() {
    let at = Place::new("loop-cut");
    let sine = sound(&at, "sine.wav", 96_000, |k| ((k as f64 * 0.012).sin() * 4_000_000.0) as i32);
    let drum = sound(&at, "drum.wav", 4_000, |k| if k % 90 < 45 { 4_000_000 } else { -4_000_000 });
    let mut e = Engine::new();
    ok(&mut e, &format!("track.add One; clip.place One 0 {sine}; track.add Two"));
    let own = 0.4769 * 0.012f32;
    let mut d = Dice(11);
    for _ in 0..25 {
        let a = d.roll(40_000) as u64;
        let lap = (a, a + 2_400 + d.roll(9_000) as u64);
        let s = Session::start(e.project(), lap_from(a, lap), &e.sources).unwrap();
        let got = pull(&s, &mut s.callback(), 30_000);
        // Crossing over 5 ms adds a little of its own: both sides at most, a fifty-third of them a frame.
        let most = own + 2.0 * 0.4769 * std::f32::consts::FRAC_PI_2 / fade(lap) as f32;
        assert!(step(&got) <= most, "{lap:?}: a step of {}, the sine's own is {own}", step(&got));
    }
    ok(&mut e, &format!("clip.place Two 0.5 {drum}; track.mute One on"));
    let lap = (12_000, 20_000);
    let s = Session::start(e.project(), lap_from(3_000, lap), &e.sources).unwrap();
    let got = pull(&s, &mut s.callback(), 40_000);
    let first = |k: usize| &got[2 * k..2 * (k + 3_000)];
    assert!(first(9_000)[0] > 0.47 && first(9_000) == first(17_000) && first(9_000) == first(25_000), "the drum's edge, lap for lap");
}

/// The tail of a reverb, and the repeats of a tape echo, go on through the turn: what was struck in one lap is
/// heard in the next, and nothing jumps.
#[test]
fn tails_ring_on_over_the_turn() {
    let at = Place::new("loop-tails");
    let hit = sound(&at, "hit.wav", 6_000, |k| ((k as f64 * 0.02).sin() * (1.0 - k as f64 / 6_000.0) * 4_000_000.0) as i32);
    for fx in ["reverb; fx.set One 1 mix 50", "echo; fx.set One 1 mix 50; fx.set One 1 sync 0; fx.set One 1 time 90; fx.set One 1 feedback 70"] {
        let mut e = Engine::new();
        ok(&mut e, &format!("track.add One; clip.place One 0.5 {hit}; fx.add One {fx}"));
        let lap = (12_000, 36_000);
        let s = Session::start(e.project(), lap_from(12_000, lap), &e.sources).unwrap();
        let got = pull(&s, &mut s.callback(), 80_000);
        let lap_no = |k: usize| &got[2 * 24_000 * k..2 * 24_000 * (k + 1)];
        let more: Vec<f32> = lap_no(1).iter().zip(lap_no(0)).map(|(b, a)| b - a).collect();
        assert!(rms(&more[..2 * 4_000]) > 1e-3, "{fx}: the second lap has nothing of the first one's tail: {}", rms(&more[..2 * 4_000]));
        // Just before the turn only the tail sounds, and the hit's first sample is nothing: nothing there is
        // steeper than the tail itself.
        for turn in [24_000usize, 48_000, 72_000] {
            let (there, own) = (step(&got[2 * (turn - 8)..2 * (turn + 1)]), step(&got[2 * (turn - 3_000)..2 * (turn - 8)]));
            assert!(there <= 1.5 * own + 1e-3, "{fx}: a step of {there} at the turn, the tail's own is {own}");
        }
    }
}

/// Where the song goes back the clips' notes are let go, and those that lie at the start are struck, on
/// every lap: one that begins there, one held across it, one that ends at the loop's end, one that would
/// begin there. Whoever plays the instrument, it sounds as if the song had just been started from the loop's
/// start; and after Stop no key is down.
#[test]
fn notes_are_let_go_and_struck_at_the_turn() {
    for live in [&[][..], &[1]] {
        let mut e = band();
        // The loop is beats 1 to 2.
        run(&mut e, "clip.add Keys 0 8; note.add 1 60 1 0.25; note.add 1 64 0.5 0.75; note.add 1 67 1.5 0.5; note.add 1 72 2 1; note.add 1 76 1.75 3");
        // (First: there is one plugin, and the song would play it at the same time.)
        let flat = |x: Vec<[f32; 2]>| x.into_iter().flatten().collect::<Vec<f32>>();
        let first = flat(oracle::mix(&e, 10_000, 38_000, &mut Dice(5)));
        let lap = flat(oracle::mix(&e, 24_000, 24_000, &mut Dice(5)));
        let want = [first, lap.clone(), lap].concat();
        let (s, mut d) = begun(&e, lap_from(10_000, (24_000, 48_000)), live);
        let got = pull(&s, &mut d.cb, 14_000 + 24_000 + 24_000 + 5_000);
        if let Some(i) = (0..got.len()).find(|&i| got[i] != want[i]) {
            panic!("live {live:?}: first at frame {} ({} for {}); the turns are at 38,000 and 62,000", i / 2, got[i], want[i]);
        }
        let down = |e: &Engine| crate::rack::test_instance(e, 1).processor().keys_down();
        assert_ne!(down(&e), 0);
        drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
        drop(s);
        d.hear(1_000);
        assert_eq!(down(&e), 0, "after Stop (live: {live:?})");
        e.close();
    }
}

fn key(e: &Engine, status: u8, a: u8, b: u8) {
    assert!(e.rack.keys.push(rack::Key { track: 0, source: 0, midi: Midi { offset: 0, status, a, b } }));
}

/// What hands and feet hold is theirs: over the turn it sounds as it does without one.
#[test]
fn held_keys_sound_on_over_the_turn() {
    let hear = |lap: bool| {
        let mut e = band();
        run(&mut e, "clip.add Keys 0 8");
        let start = if lap { lap_from(5_000, (4_800, 9_600)) } else { 5_000.into() };
        let (s, mut d) = begun(&e, start, &[1]);
        key(&e, 0x90, 60, 100);
        let mut got = pull(&s, &mut d.cb, 2_000);
        key(&e, 0xB0, rack::PEDAL, 127);
        key(&e, 0x90, 64, 90);
        got.extend(pull(&s, &mut d.cb, 1_000));
        key(&e, 0x80, 64, 0); // only the pedal holds it from here on
        got.extend(pull(&s, &mut d.cb, 9_000));
        e.close();
        got
    };
    let (with, without) = (hear(true), hear(false));
    assert!(rms(&with[2 * 8_000..]) > 0.1 && with == without);
}

/// The shortest loop there is, to a driver that asks for 8,192 frames at a time: three turns in one call and
/// more, each on its sample; and not one allocation.
#[test]
fn a_loop_of_50_ms_in_a_buffer_of_8192() {
    let (e, dir, want) = dry("loop-short");
    let lap = (7_000, 9_400);
    let s = Session::start(e.project(), lap_from(7_000, lap), &e.sources).unwrap();
    s.sh.ahead.store(2 * 3 * 8_192, Relaxed);
    let (mut cb, mut got) = (s.callback(), Vec::new());
    for _ in 0..12 {
        until("the queue has a request to spare", || s.sh.ring.fill() >= 2 * 2 * 8_192);
        let mut buf = vec![9.0f32; 2 * 8_192];
        assert_eq!(crate::alloc_count::during(|| cb(&mut buf)), 0, "the turn allocated");
        got.extend(buf);
    }
    is_the_song(&got, &want, &places(7_000, lap, 12 * 8_192), Some(lap), 0, "50 ms");
    assert_eq!(s.sh.underruns.load(Relaxed), 0);
    let _ = std::fs::remove_dir_all(dir);
}

/// With an instrument in the callback and the metronome on the turn costs no memory either.
#[test]
fn the_turn_allocates_nothing() {
    let mut e = band();
    run(&mut e, "clip.add Keys 0 8; note.add 1 60 0 8; note.add 1 64 0.1 0.05; transport.metronome on");
    let (s, mut d) = begun(&e, lap_from(0, (0, 2_400)), &[1]);
    s.sh.ahead.store(2 * 8_192, Relaxed);
    let mut turns = 0;
    for _ in 0..60 {
        until("the queue has a request to spare", || s.sh.ring.fill() >= 2 * 2 * 960);
        let (was, mut buf) = (s.position(), vec![0.0f32; 960]);
        assert_eq!(crate::alloc_count::during(|| (d.cb)(&mut buf)), 0);
        turns += usize::from(s.position() < was);
    }
    assert!(turns >= 10);
    e.close();
}

/// Beyond its end the song plays on, and does not turn back; the end itself counts as beyond. A jump into
/// the loop is looped again. Set behind the playing song, or switched on there, it is gone to at once.
#[test]
fn beyond_the_end_the_song_plays_on() {
    let (e, dir, want) = dry("loop-beyond");
    let lap = (6_000, 12_000);
    let straight = |from: u64, n: usize| places(from, (0, u64::MAX), n);
    for from in [12_000, 20_000] {
        let mut s = Session::start(e.project(), lap_from(from, lap), &e.sources).unwrap();
        let mut cb = s.callback();
        assert_eq!(s.turns_back(), None);
        is_the_song(&pull(&s, &mut cb, 5_000), &want, &straight(from, 5_000), None, 0, "beyond");
        s.seek(11_000);
        assert_eq!(s.turns_back(), Some(lap));
        is_the_song(&pull(&s, &mut cb, 9_000), &want, &places(11_000, lap, 9_000), Some(lap), 240, "after a jump into it");
        // Moved behind the song: at once.
        s.seek(25_000);
        pull(&s, &mut cb, 1_000);
        s.set_lap(e.project(), Some((ticks(9_000), ticks(15_000))), true);
        assert_eq!(s.position(), 9_000);
        is_the_song(&pull(&s, &mut cb, 9_000), &want, &places(9_000, (9_000, 15_000), 9_000), Some((9_000, 15_000)), 240, "moved behind it");
        // The same one once more is no news.
        let jumps = s.jump.get().0;
        s.set_lap(e.project(), Some((ticks(9_000), ticks(15_000))), true);
        assert_eq!(s.jump.get().0, jumps);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Another loop, or none, a moment before the old end or the new one, with a queue mixed for the old
/// one: what was asked for holds the first time. No lap of a loop that was switched off, no song that runs out
/// of one that was switched on.
#[test]
fn a_loop_changed_just_before_its_end_is_obeyed() {
    let (e, dir, want) = dry("loop-late");
    let (a, b) = (6_000u64, 18_000u64);
    let set = |lap: (u64, u64)| Some((ticks(lap.0), ticks(lap.1)));
    for before in [1u64, 48, 200, 260, 900, 1_900, 2_100, 2_500, 3_000, 4_800] {
        for (was, new) in [(None, Some((a, b))), (Some((a, b)), None), (Some((a, 24_000)), Some((a, b))), (Some((a, b)), Some((a, 24_000))), (Some((a, b)), Some((8_000, b)))] {
            let what = format!("{before} frames before the end, {was:?} to {new:?}");
            let from = b - before - 1_500;
            let start = Start { from, lap: was.and_then(set), hold: 0 };
            let mut s = Session::start(e.project(), start, &e.sources).unwrap();
            let mut cb = s.callback();
            pull(&s, &mut cb, 1_500);
            until("the queue is full", || s.sh.ring.fill() + BLOCK * 2 > s.sh.want());
            let now = s.position();
            assert_eq!(now, b - before, "{what}");
            s.set_lap(e.project(), new.and_then(set), true);
            assert_eq!(s.position(), now, "{what}: the song itself goes nowhere");
            let got = pull(&s, &mut cb, 9_000);
            is_the_song(&got, &want, &places(now, new.unwrap_or((0, u64::MAX)), 9_000), new, 240, &what);
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The keyboards get an instrument in a loop: it changes hands where the mixing thread let go of it, which is a
/// place in the queue and not in the song. Tried with the turn before that place, behind it, and on it:
/// not a sample is missing, doubled or struck twice.
#[test]
fn an_instrument_changes_hands_over_a_turn() {
    let mut e = band();
    run(&mut e, "clip.add Keys 0 8; note.add 1 60 0 8; note.add 1 64 0.25 0.05; note.add 1 67 0.45 0.2; note.add 1 72 0.3 0.1");
    let lap = (4_000u64, 11_000u64);
    let flat = |x: Vec<[f32; 2]>| x.into_iter().flatten().collect::<Vec<f32>>();
    let mut want = flat(oracle::mix(&e, 1_000, 10_000, &mut Dice(5)));
    let one = flat(oracle::mix(&e, 4_000, 7_000, &mut Dice(5)));
    (0..5).for_each(|_| want.extend(&one));
    let (mut turned_since, mut on_it) = (0, 0);
    for first in (0..300).map(|k| 6_000 + 187 * (k % 40)) {
        if turned_since > 3 && on_it > 1 {
            break;
        }
        let (mut s, mut d) = begun(&e, lap_from(1_000, lap), &[]);
        let mut got = pull(&s, &mut d.cb, first);
        let at = Arc::new(HandOver::new());
        let split = s.split.as_mut().unwrap();
        split.live.push(1);
        split.handovers.push((1, at.clone()));
        s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
        restage_split(&mut d, &e, s.split.as_ref(), None);
        got.extend(pull(&s, &mut d.cb, 26_000 - first));
        let (queue, frame) = at.done().expect("it let go");
        turned_since += usize::from(1_000 + queue > 11_000 && 1_000 + first < 11_000);
        on_it += usize::from(frame == 11_000);
        if let Some(i) = (0..got.len()).find(|&i| got[i] != want[i]) {
            panic!("handed over after {first} frames, at {queue} in the queue, frame {frame}: first at frame {} ({} for {})", i / 2, got[i], want[i]);
        }
        drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
        drop(s);
        d.hear(100);
        d.held.clear();
    }
    assert!(turned_since > 3 && on_it > 1, "the turn lay between the mixing thread and the ear {turned_since} times, and it let go right at a turn {on_it} times");
    e.close();
}

/// Another tempo while it loops: on from the same beat, on the same side of the loop's end, however it rounds.
#[test]
fn a_new_tempo_never_leaves_the_loop() {
    let (mut e, dir) = song("loop-tempo");
    let lap = (ticks(6_000), ticks(12_000));
    let mut d = Dice(31);
    let mut s = Session::start(e.project(), Start { from: 6_000, lap: Some(lap), hold: 0 }, &e.sources).unwrap();
    let mut cb = s.callback();
    for _ in 0..40 {
        run(&mut e, &format!("project.tempo {}", d.of(&[20.0, 61.7, 119.9, 120.0, 133.7, 240.0, 999.0])));
        s.update(e.project(), &e.sources, None).unwrap();
        let (a, b) = laps::frames(e.project(), lap);
        assert!(s.position() < b, "{} of {a} to {b}", s.position());
        // The last frame before the turn is the one that could round past it.
        s.seek(if d.percent(50) { b - 1 } else { a + d.roll((b - a) as usize) as u64 });
        pull(&s, &mut cb, 1 + d.roll(400));
        assert!((a..b).contains(&s.position()) && s.turns_back() == Some((a, b)), "{} of {a} to {b}", s.position());
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Random songs in random loops, which are moved, switched and jumped about while they play: whatever the
/// place says is what is heard, by the engine's own mix from where the song last came in.
#[test]
fn random_loops_sound_as_the_song_does() {
    let at = Place::new("random-loops");
    let mut turns = 0;
    for seed in runs(10) {
        let _seed = Seed("random_loops_sound_as_the_song_does", seed);
        let mut d = Dice(seed.wrapping_mul(0xA24B_AED4_963E_E407) | 1);
        // Twice, each with plugins of its own: one is played, the other says how it should sound.
        let lines = oracle::song(&at, &mut d, seed % 2 == 0, 14);
        let (mut e, mut twin) = (oracle::sung(&lines), oracle::sung(&lines));
        let p = e.project();
        let (first, n) = oracle::stretch(p);
        let fpt = p.frames_per_tick();
        let some = |d: &mut Dice| {
            let a = first + d.roll(n.max(1)) as i64;
            let long = f64::from(p.sample_rate) * (0.05 + d.roll(300) as f64 / 1_000.0);
            let t = (a as f64 / fpt) as i64;
            (t, t + (long / fpt).ceil() as i64)
        };
        let mut lap = Some(some(&mut d));
        let mut now = first as u64 + d.roll(n.max(1)) as u64;
        let mut s = Session::start_with(p, Start { from: now, lap, hold: 0 }, &e.sources, Some((&e.rack, Split::default()))).unwrap();
        let mut cb = s.callback();
        // How much of the next stretch may hold the fade of what was before a jump.
        let mut fading = 0;
        // Where the song last came in, and what it plays from there.
        let mut came_in = now;
        for _ in 0..12 {
            let mut left = 1 + d.roll(12_000);
            let heard = pull(&s, &mut cb, left);
            let mut heard = heard.as_chunks::<2>().0;
            while left > 0 {
                let ends = lap.map(|l| laps::frames(p, l)).filter(|l| now < l.1);
                let k = ends.map_or(left, |l| left.min((l.1 - now) as usize));
                let whole = oracle::mix(&twin, came_in as i64, (now - came_in) as usize + k, &mut Dice(seed | 1));
                let want = &whole[(now - came_in) as usize..];
                for (j, (g, w)) in heard[..k].iter().zip(want).enumerate().skip(fading) {
                    let place = now + j as u64;
                    let in_seam = ends.is_some_and(|l| place >= l.1 - ((FADE_SECONDS * f64::from(p.sample_rate)) as u64).min((l.1 - l.0) / 4));
                    assert!(in_seam || g == w, "frame {place} of the song is {w:?}, not {g:?} (it came in at {came_in}, loop {ends:?})");
                }
                fading = fading.saturating_sub(k);
                (heard, left, now) = (&heard[k..], left - k, now + k as u64);
                if let Some((a, _)) = ends.filter(|l| l.1 == now) {
                    (now, came_in, turns) = (a, a, turns + 1);
                }
            }
            assert_eq!(s.position(), now);
            let jumps = s.jump.get().0;
            match d.roll(4) {
                0 => s.seek(first as u64 + d.roll(n.max(1)) as u64),
                1 | 2 => {
                    let new = if d.percent(30) { None } else { Some(some(&mut d)) };
                    let pull = new.is_some();
                    s.set_lap(p, new, pull);
                    lap = new;
                }
                _ => {}
            }
            if s.jump.get().0 != jumps {
                (now, came_in, fading) = (s.position(), s.position(), (FADE_SECONDS * f64::from(p.sample_rate)) as usize + 1);
            }
        }
        assert_eq!(s.sh.underruns.load(Relaxed), 0);
        drop(s);
        e.close();
        twin.close();
    }
    assert!(turns > runs(10).count(), "only {turns} turns");
}

/// With the stand-in device and the commands themselves: a loop that reaches past the end of the song goes on
/// for ever, in the status too; switched off, the song ends as it does.
#[test]
fn a_loop_past_the_end_does_not_stop_the_song() {
    let at = Place::new("loop-end");
    let mut e = Engine::new();
    e.plugged = true;
    ok(&mut e, &format!("track.add One; clip.place One 0 {}; clip.trim 1 --end 0.2; transport.loop 0.1 0.4; transport.play", at.wav("a.wav")));
    let status = |e: &mut Engine| ok(e, "transport.status").data;
    let (t0, mut turns, mut was) = (Instant::now(), 0, 0.0);
    while turns < 4 {
        let s = status(&mut e);
        assert_eq!(s["playing"], true, "{s}");
        let beat = s["beat"].as_f64().unwrap();
        assert_eq!(s["loop"], json!({ "start": 0.1, "end": 0.4 }), "{s}");
        assert!(beat < 0.4);
        (turns, was) = (turns + usize::from(beat < was), beat);
        assert!(t0.elapsed() < Duration::from_secs(20), "it does not loop");
        std::thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(e.sync(None)["loop"], json!({ "start": 0.1, "end": 0.4, "on": true }));
    // The answer to a change of the loop says the same: the window goes on from there.
    let r = ok(&mut e, "transport.loop --state on").data;
    assert!(r["loop"] == json!({ "start": 0.1, "end": 0.4 }) && r["beat"].as_f64().is_some_and(|b| b < 0.4), "{r}");
    let r = ok(&mut e, "transport.loop --state off").data;
    assert!(r["loop"].is_null() && r["beat"].as_f64().is_some(), "{r}");
    until("off again it ends", || status(&mut e)["ended"] == true);
    // Beyond the loop the status names none: the song will not turn back.
    ok(&mut e, "clip.trim 1 --end 2; transport.loop 0 0.2; transport.play --from 0.5");
    assert!(status(&mut e)["loop"].is_null());
    // For whoever waits for the end there is none either.
    ok(&mut e, "transport.stop; clip.trim 1 --end 0.3; transport.play --wait");
    assert!(e.player.is_none());
    e.close();
}

/// What can happen to a song while it loops: a loop wholly past its end, the song longer or shorter, an edit, a
/// fader, undo, a track that gets an input (the device opens afresh), its clips and all of its tracks gone. It goes on
/// in the same place, and nothing of it is an error.
#[test]
fn a_loop_stays_where_it_is_whatever_happens_to_the_song() {
    let at = Place::new("loop-odd");
    let mut e = Engine::new();
    e.plugged = true;
    let wav = at.wav("a.wav");
    ok(&mut e, &format!("track.add One; clip.place One 0 {wav}; clip.trim 1 --end 0.5; transport.loop 6 6.3; transport.play --from 6.1"));
    for line in ["history", "clip.place One 6.1 {wav}", "clip.move 2 --to 5.9", "track.gain One -6", "undo", "clip.place One 9 {wav}", "undo", "track.add Two; track.source Two 1", "clip.split 2 6.2", "track.source Two none", "clip.remove 2", "track.remove One; track.remove Two", "undo"] {
        ok(&mut e, &line.replace("{wav}", &wav));
        let (mut turns, mut was) = (0, 0.0);
        until(line, || {
            let s = ok(&mut e, "transport.status").data;
            assert_eq!((&s["playing"], &s["loop"], s["problems"].as_array().map(Vec::len)), (&json!(true), &json!({ "start": 6.0, "end": 6.3 }), Some(0)), "after {line}: {s}");
            let beat = s["beat"].as_f64().unwrap();
            assert!((6.0..6.3).contains(&beat), "after {line}: at beat {beat}");
            (turns, was) = (turns + usize::from(beat < was), beat);
            turns > 2
        });
    }
    // Pulled out, it stops; the loop is still set, and the next Play is in it.
    stand_in(&e).unwrap().pull_out();
    assert_eq!(ok(&mut e, "transport.status").data["playing"], false);
    ok(&mut e, "transport.play --from 6.1");
    assert_eq!(ok(&mut e, "transport.status").data["loop"], json!({ "start": 6.0, "end": 6.3 }));
    e.close();
}

/// A file that goes away while its part loops: silence there, said once and not on every lap; the rest is the song.
#[test]
fn a_file_gone_in_the_loop_is_told_once() {
    let (mut e, dir, _) = dry("loop-bad-file");
    let lap = (10_000, 16_000);
    let s = Session::start(e.project(), lap_from(0, lap), &e.sources).unwrap();
    std::fs::remove_file(dir.join("b.wav")).unwrap(); // its clip begins at frame 12,000
    let got = pull(&s, &mut s.callback(), 50_000);
    let said = s.sh.problems.lock().unwrap().clone();
    assert!(said.len() == 1 && said[0].code == Code::AudioMissing, "{said:?}");
    assert_eq!(s.sh.underruns.load(Relaxed), 0);
    run(&mut e, "track.remove Two");
    let want = export(&mut e, &dir, "rest.wav");
    is_the_song(&got, &want, &places(0, lap, 50_000), Some(lap), 0, "without that file");
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------- the click

/// The click that belongs to a song's frames `at`, added to `x` as the callback does it.
fn with_click(e: &Engine, x: &[f32], at: i64) -> Vec<f32> {
    let (mut c, mut x) = (Click::new(48_000.0), x.to_vec());
    c.beats(0, at, x.len() / 2, e.project().frames_per_tick(), e.metro.meter());
    // Longer than eight beats: one buffer after another, as many as it takes.
    assert!(x.len() / 2 <= 8 * 24_000);
    c.play(&mut x, e.metro.gain());
    x
}

/// What the ears get less the click is the export, bit for bit; Peak, the clip light and the meters see none of
/// it, and an export with the metronome on is the one with it off.
#[test]
fn the_click_is_only_for_the_ears() {
    let (mut e, dir, want) = dry("click-ears");
    run(&mut e, "transport.metronome on --level -6");
    assert!(export(&mut e, &dir, "with.wav") == want, "the export has a click in it");
    let (s, mut d) = begun(&e, 0.into(), &[]);
    let got = pull(&s, &mut d.cb, want.len() / 2);
    assert!(got == with_click(&e, &want, 0) && got != want);
    drop((s, d));

    let mut e = Engine::new();
    run(&mut e, "track.add One; transport.metronome on --level 0");
    let (s, mut d) = begun(&e, 0.into(), &[]);
    let got = pull(&s, &mut d.cb, 48_000);
    assert!(got.iter().fold(0.0f32, |m, v| m.max(v.abs())) > 0.99, "the click itself");
    assert_eq!(d.stage.peak.each_ref().map(|p| p.load(Relaxed)), [0, 0], "Peak shows it");
    assert_eq!(d.stage.rings.load(Relaxed), 0, "the click counts as an instrument that rings");
    let _ = std::fs::remove_dir_all(dir);
}

/// It lies on the beats of the song as it is now: after another tempo, another signature, a jump, and in a loop
/// after every turn.
#[test]
fn the_click_follows_a_new_tempo_a_signature_and_a_jump() {
    let mut e = Engine::new();
    run(&mut e, "track.add One; project.signature 3 4; transport.metronome on --level 0");
    let (mut s, mut d) = begun(&e, 0.into(), &[]);
    let clicks = |e: &Engine, got: &[f32], from: i64, what: &str| {
        let want = with_click(e, &vec![0.0; got.len()], from);
        // One that rang before the jump rings out: the first 40 ms may have both.
        assert!(got[2 * 1_921..] == want[2 * 1_921..], "{what}");
        assert!(rms(want.as_slice()) > 0.01, "{what}: this tests nothing");
    };
    clicks(&e, &pull(&s, &mut d.cb, 60_000), 0, "at first");
    run(&mut e, "project.signature 5 8");
    let at = s.position() as i64;
    clicks(&e, &pull(&s, &mut d.cb, 60_000), at, "another signature");
    run(&mut e, "project.tempo 171.3");
    s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
    let at = s.position() as i64;
    clicks(&e, &pull(&s, &mut d.cb, 60_000), at, "another tempo");
    s.seek(1_234_567);
    clicks(&e, &pull(&s, &mut d.cb, 60_000), 1_234_567, "a jump");
    drop(s);

    // A loop that ends on a beat: the beat at its start, and never the one at its end as well.
    run(&mut e, "project.tempo 120; project.signature 4 4");
    let (s, mut d) = begun(&e, lap_from(24_000, (24_000, 72_000)), &[]);
    let got = pull(&s, &mut d.cb, 48_000 * 3);
    let mut want = Vec::new();
    for _ in 0..3 {
        want.extend(with_click(&e, &vec![0.0; 2 * 48_000], 24_000));
    }
    assert!(got == want);
}

/// The mixing thread falls behind: the click stops with the song, and is on the beat again with it.
#[test]
fn the_click_waits_with_the_song_in_a_dropout() {
    let mut e = Engine::new();
    run(&mut e, "track.add One; transport.metronome on --level 0");
    let (mut s, mut d) = begun(&e, 0.into(), &[]);
    by_hand(&mut s);
    s.sh.ring.push(&vec![0.0; 2 * 23_000]);
    d.hear(23_000);
    assert!(rms(&d.hear(6_000)) == 0.0, "a beat that the song has not come to");
    s.sh.ring.push(&vec![0.0; 2 * 9_000]);
    let got = d.hear(9_000);
    assert_eq!(got, with_click(&e, &vec![0.0; got.len()], 23_000));
    assert!(rms(&got) > 0.01);
}

/// Stop on a beat: the click rings out, over the pieces the driver asks for; and with no instrument that would
/// keep the device open, it is held open that long.
#[test]
fn a_click_rings_out_at_stop() {
    let mut e = Engine::new();
    run(&mut e, "track.add One; transport.metronome on --level 0");
    let (s, mut d) = begun(&e, 0.into(), &[]);
    let mut got = pull(&s, &mut d.cb, 200);
    drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
    got.extend(d.hear(4_000));
    assert_eq!(got, with_click(&e, &vec![0.0; got.len()], 0));
    drop(s);

    let at = Place::new("click-stop");
    e.plugged = true;
    ok(&mut e, &format!("clip.place One 0 {}", at.wav("a.wav")));
    for (state, ms) in [("on", click::RINGS_MS), ("off", FADE_SECONDS * 1000.0)] {
        ok(&mut e, &format!("transport.metronome {state}; transport.play"));
        let (stage, buffer) = e.player.as_ref().map(|p| (p.rig.stage.clone(), p.rig.out.info().buffer_ms)).unwrap();
        until("it plays", || ok(&mut e, "transport.status").data["frame"].as_u64() > Some(0));
        let calls = stage.calls.load(Relaxed);
        ok(&mut e, "transport.stop");
        let more = (stage.calls.load(Relaxed) - calls) as f64 * buffer;
        assert!(e.standby.is_none() && more >= ms, "metronome {state}: closed after {more} ms of silence");
    }
    e.close();
}

// ---------------------------------------------------------------- one bar before a take

/// Exactly one bar, at any rate and signature: silence but for the clicks, also with the metronome off; the
/// place stands still, nothing counts as a dropout; then the song's first sample. The count costs no memory.
#[test]
fn one_bar_is_counted_then_song_and_take_begin_together() {
    let (mut e, dir, want) = dry("count");
    for (sign, tempo, from) in [("4 4", 120.0, 0u64), ("3 4", 133.33, 4_800), ("6 8", 60.0, 0), ("7 8", 999.0, 1_000), ("5 32", 120.0, 0)] {
        // (The clips lie at other frames at another tempo; what is heard is compared with the engine's mix.)
        run(&mut e, &format!("project.signature {sign}; project.tempo {tempo}"));
        let hold = laps::count_in(e.project(), from);
        let bar = sign.split(' ').map(|x| x.parse::<f64>().unwrap()).collect::<Vec<_>>();
        assert!((hold as f64 - bar[0] * 4.0 / bar[1] * 60.0 / tempo * 48_000.0).abs() <= 1.0);
        let (s, mut d) = begun(&e, Start { from, lap: None, hold }, &[]);
        let mut got = Vec::new();
        while got.len() < 2 * hold as usize {
            assert_eq!(s.position(), from, "the place stands still");
            let mut buf = vec![9.0f32; 2 * 480.min(hold as usize - got.len() / 2)];
            assert_eq!(crate::alloc_count::during(|| (d.cb)(&mut buf)), 0);
            got.extend(buf);
        }
        let mut c = Click::new(48_000.0);
        let mut clicks = vec![0.0f32; got.len()];
        for (k, x) in clicks.chunks_mut(2 * 480).enumerate() {
            c.beats(0, from as i64 - hold as i64 + 480 * k as i64, x.len() / 2, e.project().frames_per_tick(), e.metro.meter());
            c.play(x, e.metro.gain());
        }
        assert!(got == clicks && rms(&got) > 0.0, "{sign} at {tempo}: something else than clicks in the count");
        let mut song: Vec<f32> = oracle::mix(&e, from as i64, 6_000, &mut Dice(3)).into_iter().flatten().collect();
        let got = pull(&s, &mut d.cb, 6_000);
        c.play(&mut song, e.metro.gain()); // the last click rings out
        assert!(got == song, "{sign} at {tempo}: the song does not begin on its first sample");
        assert_eq!(s.sh.underruns.load(Relaxed), 0);
    }
    assert!(!want.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// The instrument the keyboards play is in the callback itself: it is silent in the count, and strikes the clip's first
/// note on the song's first sample, however the driver cuts it. Another time signature in the middle of the count leaves
/// its length and moves the accents.
#[test]
fn an_instrument_waits_for_the_end_of_the_count() {
    let mut e = band();
    run(&mut e, "clip.add Keys 0 8; note.add 1 60 0 1; note.add 1 64 1 2; project.signature 4 4");
    let hold = laps::count_in(e.project(), 24_000);
    assert_eq!(hold, 96_000);
    let (s, mut d) = begun(&e, Start { from: 24_000, lap: None, hold }, &[1]);
    let mut got = pull(&s, &mut d.cb, 40_000);
    run(&mut e, "project.signature 3 4");
    got.extend(pull(&s, &mut d.cb, 56_000 + 20_000));
    // Beats 1 to 4 before the song's beat 1, by the bars of four at first and by those of three from the third on.
    let (mut c, mut want) = (Click::new(48_000.0), vec![0.0f32; 2 * hold as usize]);
    c.beats(0, 24_000 - 96_000, 40_000, e.project().frames_per_tick(), 4 << 8 | 4);
    c.beats(40_000, 24_000 - 56_000, 56_000, e.project().frames_per_tick(), e.metro.meter());
    c.play(&mut want, e.metro.gain());
    let mut song: Vec<f32> = oracle::mix(&e, 24_000, 20_000, &mut Dice(3)).into_iter().flatten().collect();
    c.play(&mut song, e.metro.gain());
    want.extend(song);
    if let Some(i) = (0..got.len()).find(|&i| got[i] != want[i]) {
        panic!("first at frame {} ({} for {}); the song begins at {hold}", i / 2, got[i], want[i]);
    }
    assert!(rms(&got[2 * hold as usize..]) > 0.05);
    drop(s);
    e.close();
}

/// Counted in from the very place where the song stood, with no buffer between the two: no note of before sounds on
/// into the count, and what is held there is struck as the song begins.
#[test]
fn a_count_from_where_the_song_was_is_silent() {
    for between in [0, 500] {
        let mut e = band();
        run(&mut e, "clip.add Keys 0 8; note.add 1 60 0 4");
        let (s, mut d) = begun(&e, 10_000.into(), &[1]);
        assert!(rms(&pull(&s, &mut d.cb, 5_000)) > 0.05);
        assert_eq!(s.position(), 15_000);
        if between > 0 {
            drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
            d.hear(between);
        }
        let split = Split { live: vec![1], handovers: Vec::new() };
        let next = Session::start_with(e.project(), Start { from: 15_000, lap: None, hold: 9_000 }, &e.sources, Some((&e.rack, split))).unwrap();
        drop(d.stage.tape.put(Box::new(Tape { sh: Some(next.sh.clone()), next: None })));
        drop(s);
        d.hear(100);
        let down = |e: &Engine| crate::rack::test_instance(e, 1).processor().keys_down();
        assert_eq!(down(&e), 0, "{between} frames between: a note sounds on into the count");
        d.hear(8_900);
        pull(&next, &mut d.cb, 100);
        assert_ne!(down(&e), 0, "{between} frames between: what is held there is not struck");
        drop(next);
        e.close();
    }
}

/// A count and the take after it, with the metronome on, an instrument in the callback and keys in both: not one
/// allocation in the callback.
#[test]
fn a_count_and_a_take_allocate_nothing() {
    let mut e = band();
    run(&mut e, "clip.add Keys 0 8; note.add 1 60 0 8; transport.metronome on");
    let (s, mut d) = begun(&e, Start { from: 0, lap: None, hold: 24_000 }, &[1]);
    crate::record::begin(&mut e, &d.stage.tap, 0, true).unwrap();
    for k in 0..120 {
        if k % 10 == 0 {
            key(&e, if k % 20 == 0 { 0x90 } else { 0x80 }, 64, 100);
        }
        // As `pull` waits: these calls come faster than a driver's, and count as larger requests.
        until("the queue has a request to spare", || s.sh.too_early() || s.sh.ring.fill() >= 2 * 480 + s.sh.asked.load(Relaxed));
        let mut buf = vec![0.0f32; 2 * 480];
        assert_eq!(crate::alloc_count::during(|| (d.cb)(&mut buf)), 0, "call {k}");
    }
    assert_eq!(s.position(), 120 * 480 - 24_000);
    crate::record::close(&mut e, &d.stage.tap, 33_600);
    crate::record::finish(&mut e, 33_600, 0).unwrap();
    // The count is the first 50 calls. Down in the 40th, a hair early, and up in the 50th; and so on.
    assert_eq!(notes(&e).split_off(1), [(64, 0, 4_800), (64, 4_800, 4_800), (64, 14_400, 4_800), (64, 24_000, 4_800)]);
    e.close();
}

/// A file that takes its time, and a queue that is still empty: the clicks fall where they would, and
/// nothing counts as a dropout. The song begins as soon as it can.
#[test]
fn the_count_waits_for_nothing() {
    let (e, dir, want) = dry("count-slow");
    let hold = laps::count_in(e.project(), 0);
    let (mut s, mut d) = begun(&e, Start { from: 0, lap: None, hold }, &[]);
    by_hand(&mut s);
    let mut got = d.hear(hold as usize - 100);
    got.extend(d.hear(500)); // the song would begin in here
    let mut c = Click::new(48_000.0);
    let mut clicks = vec![0.0f32; got.len()];
    for (k, x) in clicks.chunks_mut(2 * 480).enumerate() {
        let (at, n) = (480 * k as i64 - hold as i64, x.len() / 2);
        c.beats(0, at, n.min((-at).max(0) as usize), e.project().frames_per_tick(), e.metro.meter());
        c.play(x, e.metro.gain());
    }
    assert_eq!(got, clicks);
    assert_eq!((s.sh.underruns.load(Relaxed), s.position()), (0, 0));
    s.sh.ring.push(&want[..2 * 20_000]);
    assert!(d.hear(2_000) == want[..2 * 2_000]);
    let _ = std::fs::remove_dir_all(dir);
}

/// A count that is stopped, or whose device goes, leaves nothing: not in the project, not to undo, not in the
/// crash journal, no message about a take, and nothing of the song that had not begun is heard.
#[test]
fn stop_in_the_count_leaves_nothing() {
    let at = Place::new("count-stop");
    let mut e = Engine::new();
    e.plugged = true;
    ok(&mut e, &format!("track.add One; clip.place One 0 {}; track.add Keys; instrument.set Keys \"{}\"; project.save {}", at.wav("a.wav"), rack::test_synth(), at.q("Song")));
    let (first, steps) = (e.project().clone(), e.undo.len());
    for how in ["transport.stop", "the device goes"] {
        let r = ok(&mut e, "transport.record --count-in on");
        assert_eq!((r.data["recording"].as_bool(), r.data["count_in"]["beats"].as_u64(), r.data["count_in"]["beats_left"].as_u64()), (Some(true), Some(4), Some(4)), "{}", r.data);
        assert!(r.text.contains("after one bar is counted in"), "{}", r.text);
        ok(&mut e, "instrument.note Keys 60; instrument.note Keys 60 --off");
        until("it counts", || ok(&mut e, "transport.status").data["count_in"]["seconds_left"].as_f64().unwrap() < 1.95);
        let s = ok(&mut e, "transport.status").data;
        assert_eq!((s["playing"].as_bool(), s["frame"].as_u64(), s["recording"]["notes"].as_u64()), (Some(true), Some(0), Some(0)), "{s}");
        assert_eq!(run_code(&mut e, "project.tempo 90"), Some(Code::WhileRecording));
        assert_eq!(run_code(&mut e, "transport.seek 4"), Some(Code::WhileRecording));
        if how == "transport.stop" {
            let r = ok(&mut e, how);
            assert!(r.data["recorded"].is_null() && !r.text.contains("Recorded"), "{}", r.text);
        } else {
            stand_in(&e).unwrap().pull_out();
            let r = ok(&mut e, "transport.status");
            assert!(r.data["playing"] == false && !r.text.contains("Recorded"), "{}", r.text);
        }
        assert!(e.take.is_none() && e.player.is_none() && *e.project() == first && e.undo.len() == steps && !e.is_dirty());
        let journal = std::fs::read_to_string(e.side().unwrap().join(crucible_project::JOURNAL_FILE)).unwrap_or_default();
        assert!(!journal.contains("take"), "{journal}");
    }
    e.close();

    // The first 5 ms of the queue fade out at Stop and at a jump: not when nothing of it was heard.
    let (e, dir, _) = dry("count-tail");
    let (s, mut d) = begun(&e, Start { from: 12_000, lap: None, hold: 12_000 }, &[]);
    until("the queue is full", || s.sh.ring.fill() + BLOCK * 2 > s.sh.want());
    let on = d.hear(3_000);
    s.seek(5_000);
    until("the jump is made", || s.sh.jumps.load(Acquire) > 0);
    let after = d.hear(3_000);
    drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
    assert!(rms(&on) > 0.0 && rms(&after) == 0.0 && rms(&d.hear(3_000)) == 0.0);
    let _ = std::fs::remove_dir_all(dir);

    // Nor of a song that the mixing thread plays on an instrument: this key would ring on after its release.
    let mut e = band();
    run(&mut e, "clip.add Keys 0 4; note.add 1 5 0 1");
    let (s, mut d) = begun(&e, Start { from: 0, lap: None, hold: 96_000 }, &[]);
    d.hear(3_000);
    idle();
    drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
    drop(s);
    d.restage(&e);
    let after = d.hear(5_000);
    assert_eq!(rms(&after), 0.0, "a note rings that nobody has played");
    e.close();
}

/// Time enough for a mixing thread that does not wait to do what it must not do yet.
fn idle() {
    std::thread::sleep(Duration::from_millis(100));
}

/// What is muted, deleted, turned down or taken back while the bar is counted is so from the song's first sample on:
/// none of it waits in the queue or in an instrument, and no fader glides there from where it was. Until 2026-12-29
/// the first 40 ms were mixed as soon as Record was pressed.
#[test]
fn what_changes_in_the_count_is_so_when_the_song_begins() {
    let (mut e, dir) = song("count-edits");
    run(&mut e, &format!("track.add Keys --kind instrument; instrument.set Keys \"{}\"; clip.add Keys 0 4", rack::test_synth()));
    let on = |e: &Engine, midi: bool| e.project().clips.iter().find(|c| c.start == 0 && matches!(c.content, Content::Midi { .. }) == midi).unwrap().id;
    let (sound, notes) = (on(&e, false), on(&e, true));
    run(&mut e, &format!("note.add {notes} 60 0 2"));
    let hold = laps::count_in(e.project(), 0);
    for line in [format!("clip.mute {sound}"), format!("clip.mute {notes}"), format!("clip.remove {sound}"), "undo".into(), "track.mute One".into(), "track.solo Two".into(), "track.gain One -60".into(), "track.gain Keys -60".into(), "track.pan Keys 100".into()] {
        let (mut s, mut d) = begun(&e, Start { from: 0, lap: None, hold }, &[]);
        let mut got = pull(&s, &mut d.cb, 3_000);
        idle();
        run(&mut e, &line);
        // As `after_command` has it: a fader tells the mixer that is there, anything else makes a new one.
        if line.contains("gain") || line.contains("pan") {
            for t in &e.project().tracks {
                s.levels.iter().filter(|l| l.track == t.id).for_each(|l| l.set(audio::strip_out(e.project(), t, false)));
            }
        } else {
            s.update(e.project(), &e.sources, Some(&e.rack)).unwrap();
        }
        got.extend(pull(&s, &mut d.cb, hold as usize - 3_000 + 6_000));
        drop(d.stage.tape.put(Box::new(Tape { sh: None, next: None })));
        drop(s);
        let (got, want): (_, Vec<f32>) = (&got[2 * hold as usize..], oracle::mix(&e, 0, 6_000, &mut Dice(3)).into_iter().flatten().collect());
        if let Some(i) = (0..want.len()).find(|&i| got[i] != want[i]) {
            let last = (0..want.len()).rev().find(|&i| got[i] != want[i]).unwrap();
            panic!("{line}: another sound from frame {} to {} of the song ({} for {} at first)", i / 2, last / 2, got[i], want[i]);
        }
        run(&mut e, if line == "undo" { "redo" } else { "undo" });
    }
    e.close();
    let _ = std::fs::remove_dir_all(dir);
}

/// A file that takes its time has the whole bar for it: what the first blocks need is read while it is counted, and
/// nothing is mixed of it yet.
#[test]
fn files_are_read_while_the_bar_is_counted() {
    let (e, dir, want) = dry("count-files");
    let (mut s, mut d) = begun(&e, Start { from: 0, lap: None, hold: 96_000 }, &[]);
    s.sh.drag.store(300, Relaxed);
    s.update(e.project(), &e.sources, None).unwrap(); // reads them once more
    until("the file is read", || s.sh.drag.load(Relaxed) == 0);
    idle();
    assert_eq!(s.sh.rendered.load(Relaxed), 0, "mixed, with nearly the whole bar still to come");
    let got = pull(&s, &mut d.cb, 96_000 + 6_000);
    assert!(got[2 * 96_000..] == want[..2 * 6_000], "the song, from its first sample");
    drop(s);
    let _ = std::fs::remove_dir_all(dir);
}

/// A meter shows what is heard: nothing of the song before the bar is over.
#[test]
fn the_meters_rest_while_the_bar_is_counted() {
    let at = Place::new("count-meters");
    let mut e = Engine::new();
    e.plugged = true;
    ok(&mut e, &format!("track.add One; clip.place One 0 {}; track.add Keys; instrument.set Keys \"{}\"; transport.record --count-in on", at.wav("a.wav"), rack::test_synth()));
    let mut looks = 0;
    until("the song begins, and is shown", || {
        let s = ok(&mut e, "transport.status").data;
        let up = s["tracks"].as_array().unwrap().iter().any(|t| !t["peak"][0].is_null());
        assert!(!up || s["count_in"].is_null(), "{} s before the song: {}", s["count_in"]["seconds_left"], s["tracks"]);
        looks += 1;
        up
    });
    assert!(looks > 20, "{looks} looks in two seconds");
    e.close();
}

fn run_code(e: &mut Engine, line: &str) -> Option<Code> {
    crate::chaos::run(e, line).err().map(|err| err.code)
}

/// The notes of the project's one clip: key, start and length in frames at 120 BPM and 48 kHz.
fn notes(e: &Engine) -> Vec<(u8, i64, i64)> {
    e.project().clips.iter().flat_map(|c| match &c.content {
        Content::Midi { notes } => notes.iter().map(|n| (n.pitch, (c.start + n.start) / 400, n.length / 400)).collect(),
        _ => Vec::new(),
    }).collect()
}

/// A take with a count: what is played is told by its frames, below 0 before the song. Each line of `play` is
/// a frame and a message; the take is stopped at frame `end`.
fn taken(play: &[(i64, u8, u8, u8)], end: usize) -> Vec<(u8, i64, i64)> {
    let mut e = band();
    let hold = laps::count_in(e.project(), 0);
    let (s, mut d) = begun(&e, Start { from: 0, lap: None, hold }, &[1]);
    crate::record::begin(&mut e, &d.stage.tap, 0, true).unwrap();
    let mut at = -(hold as i64);
    for &(when, status, a, b) in play {
        pull(&s, &mut d.cb, (when - at) as usize);
        crate::record::poll(&mut e, &d.stage.tap, s.position());
        key(&e, status, a, b);
        at = when;
    }
    pull(&s, &mut d.cb, (end as i64 - at) as usize);
    let place = s.position();
    assert_eq!(place, end as u64);
    let lost = crate::record::close(&mut e, &d.stage.tap, place);
    crate::record::finish(&mut e, place, lost).unwrap();
    let all = notes(&e);
    drop(s);
    e.close();
    all
}

/// A key struck a hair early, one held into the song, noodling, the pedal.
#[test]
fn an_early_key_is_kept_and_noodling_is_not() {
    let (on, off, pedal) = (0x90, 0x80, 0xB0);
    assert_eq!(taken(&[(-1_440, on, 60, 100), (-240, off, 60, 0), (4_800, on, 64, 90), (7_200, off, 64, 0)], 24_000), [(60, 0, 1_200), (64, 4_800, 2_400)], "30 ms early and already let go");
    assert_eq!(taken(&[(-1_440, on, 60, 100), (960, off, 60, 0)], 24_000), [(60, 0, 2_400)], "30 ms early and let go right after the start: as long as it was held");
    assert_eq!(taken(&[(-4_800, on, 60, 100), (4_800, off, 60, 0)], 24_000), [(60, 0, 7_200)], "...up to 150 ms");
    assert_eq!(taken(&[(-4_800, on, 60, 100), (12_000, off, 60, 0)], 24_000), [(60, 0, 12_000)], "a longer one ends where it was let go");
    assert_eq!(taken(&[(-4_800, on, 60, 100), (240, off, 60, 0), (2_400, on, 60, 90), (3_600, off, 60, 0)], 24_000), [(60, 0, 2_400), (60, 2_400, 1_200)], "or where it is struck again");
    assert_eq!(taken(&[(-60_000, on, 60, 100), (-50_000, off, 60, 0), (-40_000, on, 62, 90), (-20_000, off, 62, 0)], 24_000), [], "played along with the clicks");
    assert_eq!(taken(&[(-48_000, on, 60, 100), (-47_000, on, 64, 100), (12_000, off, 60, 0), (24_000, off, 64, 0)], 48_000), [(60, 0, 12_000), (64, 0, 24_000)], "a chord held from beat 3 of the count");
    assert_eq!(taken(&[(-48_000, pedal, 64, 127), (4_800, on, 60, 100), (7_200, off, 60, 0), (14_400, pedal, 64, 0)], 24_000), [(60, 4_800, 9_600)], "the pedal went down in the count");
    assert_eq!(taken(&[(-48_000, pedal, 64, 127), (-24_000, pedal, 64, 0), (4_800, on, 60, 100), (7_200, off, 60, 0)], 24_000), [(60, 4_800, 2_400)], "and came up in it");
    assert_eq!(taken(&[(-1_440, on, 60, 100), (-240, off, 60, 0), (600, on, 60, 90), (2_400, off, 60, 0)], 24_000), [(60, 0, 600), (60, 600, 1_800)], "struck again before the early one would be over");
    assert_eq!(taken(&[(-1_440, on, 60, 100), (-240, off, 60, 0), (0, on, 60, 90), (2_400, off, 60, 0)], 24_000), [(60, 0, 2_400)], "struck again on the start itself");
}

/// Struck a hair early and let go right after the start: as long as it was held, 150 ms at most. At the edges.
#[test]
fn an_early_key_is_as_long_as_it_was_held() {
    let (on, off) = (0x90, 0x80);
    let one = |down: i64, up: i64| noted("project.tempo 120", &[(down, on, 60, 100), (up, off, 60, 0)], 24_000);
    assert_eq!(one(-7_200, 100), [(60, 0, 7_200)], "150 ms early");
    assert_eq!(one(-7_201, 100), [(60, 0, 100)], "a frame earlier: a key that was still down");
    assert_eq!(one(-4_800, 0), [(60, 0, 4_800)], "let go on the start itself");
    assert_eq!(one(-4_800, 2_400), [(60, 0, 7_200)]);
    assert_eq!(one(-4_800, 7_201), [(60, 0, 7_201)], "held for longer than that: to where it was let go");
    assert_eq!(one(0, 100), [(60, 0, 100)], "on the start: as it was played");
    // Struck again before its end, and another key and another track's are not meant.
    assert_eq!(noted("project.tempo 120", &[(-4_800, on, 60, 100), (240, off, 60, 0), (1_000, on, 60, 90), (9_600, off, 60, 0)], 24_000), [(60, 0, 1_000), (60, 1_000, 8_600)]);
    assert_eq!(noted("project.tempo 120", &[(-4_800, on, 60, 100), (100, on, 62, 90), (200, off, 62, 0), (12_000, off, 60, 0)], 24_000), [(60, 0, 12_000), (62, 100, 100)]);
    assert_eq!(noted("project.tempo 120", &[(-4_800, on, 60, 100), (12_000, off, 60, 0), (14_000, on, 60, 90), (14_100, off, 60, 0)], 24_000), [(60, 0, 12_000), (60, 14_000, 100)], "once only");
    // Let go in the last frame of the count, and told of only after it.
    let mut e = band();
    let d = Desk::new(&e);
    crate::record::begin(&mut e, &d.stage.tap, 0, true).unwrap();
    for (at, status) in [(-4_800, on), (-1, off)] {
        d.stage.tap.push(at, &rack::Key { track: 0, source: 0, midi: Midi { offset: 0, status, a: 60, b: 100 } });
        crate::record::poll(&mut e, &d.stage.tap, 10);
    }
    crate::record::close(&mut e, &d.stage.tap, 24_000);
    crate::record::finish(&mut e, 24_000, 0).unwrap();
    assert_eq!(notes(&e), [(60, 0, 4_800)], "told late");
    e.close();
}

/// What the audio thread noted, told directly: a frame and a message each. The take begins at frame 0 after a
/// count and ends at `end`; `project`: commands before it.
fn noted(project: &str, play: &[(i64, u8, u8, u8)], end: u64) -> Vec<(u8, i64, i64)> {
    let mut e = band();
    run(&mut e, project);
    let d = Desk::new(&e);
    crate::record::begin(&mut e, &d.stage.tap, 0, true).unwrap();
    for &(at, status, a, b) in play {
        d.stage.tap.push(at, &rack::Key { track: 0, source: 0, midi: Midi { offset: 0, status, a, b } });
    }
    crate::record::close(&mut e, &d.stage.tap, end);
    crate::record::finish(&mut e, end, 0).unwrap();
    let all = notes(&e);
    e.close();
    all
}

/// How early is early: 150 ms, and half a beat if that is less, to the frame.
#[test]
fn a_hair_early_is_150_ms_or_half_a_beat() {
    for (project, hair) in [
        ("project.tempo 120", 7_200i64),
        ("project.rate 44100", 6_615),
        ("project.rate 96000", 14_400),
        ("project.tempo 200", 7_200), // half a beat, too
        ("project.tempo 240", 6_000),
        ("project.tempo 800", 1_800),
        ("project.signature 6 8", 6_000),
        ("project.signature 4 2; project.tempo 240", 7_200),
    ] {
        for (at, kept) in [(-hair, 1), (-hair - 1, 0)] {
            assert_eq!(noted(project, &[(at, 0x90, 60, 100), (at + 50, 0x80, 60, 0)], 24_000).len(), kept, "{project}: struck {} frames before the start", -at);
        }
        // Held into the song there is no limit.
        assert_eq!(noted(project, &[(-2 * hair, 0x90, 60, 100), (50, 0x80, 60, 0)], 24_000).len(), 1, "{project}");
    }
}

/// Keys and the pedal that were down before Record was pressed are heard and not recorded: all the take sees of
/// them is how they come up.
#[test]
fn what_was_down_before_record_is_not_in_the_take() {
    let (on, off, pedal) = (0x90, 0x80, 0xB0);
    assert_eq!(noted("history", &[(-40_000, off, 60, 0), (3_000, on, 62, 90), (4_000, off, 62, 0), (5_000, off, 64, 0), (9_000, pedal, 64, 0)], 24_000), [(62, 3_000, 1_000)]);
}

/// The keyboard goes to another track right after the count, before anything else was played: a chord held into
/// the song is in the take, up to there.
#[test]
fn a_keyboard_moved_right_after_the_count() {
    let mut e = band();
    run(&mut e, &format!("track.add Pad --kind instrument; instrument.set Pad \"{}\"; track.live Keys --only", rack::test_synth()));
    let d = Desk::new(&e);
    crate::record::begin(&mut e, &d.stage.tap, 0, true).unwrap();
    d.stage.tap.push(-48_000, &rack::Key { track: 0, source: 0, midi: Midi::note_on(0, 0, 60, 100) });
    crate::record::poll(&mut e, &d.stage.tap, 0);
    run(&mut e, "track.live Pad --only");
    crate::record::poll(&mut e, &d.stage.tap, 10_000);
    d.stage.tap.push(12_000, &rack::Key { track: 0, source: 0, midi: Midi::note_off(0, 0, 60) });
    crate::record::close(&mut e, &d.stage.tap, 24_000);
    crate::record::finish(&mut e, 24_000, 0).unwrap();
    assert_eq!((notes(&e), e.project().clips.iter().map(|c| c.track).collect::<Vec<_>>()), (vec![(60, 0, 10_000)], vec![1]));
    e.close();
}

/// The take by itself, with any keys: whatever is held at the start is in the take from there on, every key
/// struck later has its note from where it was struck to where it was let go, struck again, or the end; and no key has
/// two notes at once.
#[test]
fn random_keys_in_the_count_settle() {
    for seed in 1..=300u64 {
        let mut d = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut play = Vec::new();
        let mut at = -90_000i64;
        loop {
            let most = *d.of(&[900, 9_000]);
            at += 1 + d.roll(most) as i64;
            if at >= 24_000 {
                break;
            }
            play.push((at, if d.percent(60) { 0x90 } else { 0x80 }, 60 + d.roll(4) as u8, 100u8));
        }
        let got = noted("history", &play, 24_000);
        for k in 60..64u8 {
            let mine: Vec<(i64, bool)> = play.iter().filter(|p| p.2 == k).map(|p| (p.0, p.1 == 0x90)).collect();
            let notes: Vec<(i64, i64)> = got.iter().filter(|n| n.0 == k).map(|n| (n.1, n.1 + n.2)).collect();
            assert!(notes.iter().all(|n| n.0 >= 0 && n.0 < n.1) && notes.windows(2).all(|w| w[0].1 <= w[1].0), "seed {seed}, key {k}: {notes:?} of {mine:?}");
            // Each stroke, and where its note ends.
            let strokes = mine.iter().enumerate().filter(|(_, m)| m.1).map(|(i, m)| (m.0, mine.get(i + 1).map_or((24_000, true), |next| *next)));
            let (early, later): (Vec<_>, Vec<_>) = strokes.partition(|s| s.0 < 0);
            let from_the_start = |s: &(i64, (i64, bool))| {
                // As long as it was held, if that was short: 150 ms are the most it can have been early.
                let (hasty, (end, struck_again)) = (s.0 >= -7_200, s.1);
                let least = if hasty && !struck_again { (end - s.0).min(7_200) } else { 0 };
                (hasty || end >= 0).then(|| (0, end.max(least).min(later.first().map_or(i64::MAX, |l| l.0))))
            };
            let mut want: Vec<(i64, i64)> = early.last().and_then(from_the_start).into_iter().collect();
            want.extend(later.iter().map(|s| (s.0, s.1.0)));
            want.retain(|n| n.0 < n.1); // struck again on the start itself
            assert_eq!(notes, want, "seed {seed}, key {k}: {mine:?}");
        }
    }
}

/// The program dies in the count: nothing was recorded, and nothing comes back. A moment after it, the key that
/// came early does.
#[test]
fn a_crash_in_the_count_brings_nothing_back() {
    for after in [false, true] {
        let at = Place::new("count-crash");
        let mut e = Engine::new();
        e.plugged = true;
        // A bar of 0.3 s, so the last 150 ms of it are more than half a beat: 37 ms.
        ok(&mut e, &format!("project.tempo 800; track.add Keys; instrument.set Keys \"{}\"; project.save {}", rack::test_synth(), at.q("Song")));
        ok(&mut e, "transport.record --count-in on");
        ok(&mut e, "instrument.note Keys 60 --velocity 90");
        if after {
            crate::keeping::rolls(&mut e);
            crate::keeping::heard(&mut e, 1);
        }
        crate::record::write_down(&mut e, false);
        let counting = e.take.as_ref().unwrap().counting;
        assert!(!(after && counting));
        crate::keeping::crash(e);
        let mut e = Engine::new();
        ok(&mut e, &format!("project.open {}", at.q("Song")));
        // (On a busy computer the count can be over by itself; then the key is there, and rightly.)
        assert_eq!(notes(&e).iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(), if counting { vec![] } else { vec![(60, 0)] });
        e.close();
    }
}

/// While a take runs the loop rests: from a stop with the count and without, and with Record pressed while the
/// song loops, its turn mixed already. One take, straight on past the loop's end, and no note before its start.
#[test]
fn recording_rests_the_loop() {
    let mut e = band();
    e.plugged = true;
    ok(&mut e, "clip.add Keys 0 16; transport.loop 0 0.5");
    for (how, count) in [("transport.record", false), ("transport.record --count-in on", true), ("transport.play", false), ("transport.play", false), ("transport.play", false)] {
        let mut r = ok(&mut e, how);
        if how == "transport.play" {
            until("the turn is near", || ok(&mut e, "transport.status").data["beat"].as_f64().unwrap() > 0.4);
            r = ok(&mut e, "transport.record --count-in on"); // it plays already: nothing is counted
        }
        assert_eq!(r.data["count_in"].is_null(), !count, "{}", r.data);
        let from = r.data["from_beat"].as_f64().unwrap();
        until("it goes on past the loop's end", || {
            let s = ok(&mut e, "transport.status").data;
            assert!(s["loop"].is_null(), "{s}");
            s["beat"].as_f64().unwrap() > 0.6
        });
        assert!(ok(&mut e, "transport.loop").text.ends_with("; it rests until the take is over"));
        ok(&mut e, "instrument.note Keys 62");
        crate::keeping::heard(&mut e, 1);
        let r = ok(&mut e, "transport.stop");
        assert_eq!(r.data["recorded"]["clips"].as_array().unwrap().len(), 1, "{}", r.text);
        let c = e.project().clips.last().unwrap();
        assert!((c.start as f64 / PPQ as f64 - from).abs() < 1e-3, "from {from}, and the clip lies at {}", c.start as f64 / PPQ as f64);
        ok(&mut e, "instrument.note Keys 62 --off; undo");
        assert!(e.lap.runs().is_some(), "after it the loop is on as before");
    }
    e.close();
}

/// A key noted at a place before the take began (the queue had turned back already when Record was pressed) is
/// one at its start: nothing else can be read back after a crash.
#[test]
fn no_key_lies_before_the_take() {
    let mut e = band();
    let d = Desk::new(&e);
    crate::record::begin(&mut e, &d.stage.tap, 9_000, false).unwrap();
    d.stage.tap.push(200, &rack::Key { track: 0, source: 0, midi: Midi::note_on(0, 0, 60, 100) });
    d.stage.tap.push(10_000, &rack::Key { track: 0, source: 0, midi: Midi::note_off(0, 0, 60) });
    crate::record::close(&mut e, &d.stage.tap, 12_000);
    crate::record::finish(&mut e, 12_000, 0).unwrap();
    assert_eq!(notes(&e), [(60, 9_000, 1_000)]);
    e.close();
}

/// The keyboard goes to another track while the bar is counted: heard there at once, not 40 ms into the song;
/// and on the one it left no note hangs, in the ears or in the clip.
#[test]
fn a_keyboard_moved_in_the_count() {
    let mut e = band();
    e.plugged = true;
    ok(&mut e, &format!("track.add Pad --kind instrument; instrument.set Pad \"{}\"; track.live Keys --only; clip.add Pad 4 4; transport.record --count-in on", rack::test_synth()));
    let left = |e: &mut Engine| ok(e, "transport.status").data["count_in"]["seconds_left"].as_f64();
    let down = |e: &Engine, track: u32| rack::test_instance(e, track).processor().keys_down();
    ok(&mut e, "instrument.note Keys 60 --velocity 90");
    until("it sounds on Keys", || down(&e, 1) != 0);
    ok(&mut e, "track.live Pad --only");
    key(&e, 0x90, 64, 90);
    until("it sounds on Pad", || down(&e, 2) != 0);
    assert!(left(&mut e).is_some_and(|s| s > 0.5), "it took until the song began");
    until("Keys lets go", || down(&e, 1) == 0);
    until("the song begins", || left(&mut e).is_none());
    crate::keeping::heard(&mut e, 1);
    key(&e, 0x80, 64, 0);
    until("the key is up", || down(&e, 2) == 0);
    let r = ok(&mut e, "transport.stop");
    let c: Vec<(u32, u8)> = e.project().clips.iter().flat_map(|c| match &c.content { Content::Midi { notes } => notes.iter().map(|n| (c.track, n.pitch)).collect(), _ => Vec::new() }).collect();
    assert_eq!(c, [(2, 64)], "{}", r.text);
    e.close();
}
