//! Damaged and odd files, and text nobody would type: whatever is read, the answer is sound or a
//! reason with a code. Never a panic, never minutes, never memory for a lie; and what is good in a
//! damaged file stays where it was in time.
//!
//! Everything is made here: nothing in the repository is read. `CRUCIBLE_CHAOS=<how many>` or
//! `<from>-<to>` runs other seeds, as in `chaos.rs`.

use crate::audio::{self, tests::{TONE_M4A, TONE_OGG, each_page, flac, flac_frame, flac_head}};
use crate::chaos::{Dice, Place, anything, run, runs};
use crate::command::{self, Args, Effect, Kind, Value};
use crate::mp4::tests as mp4;
use crate::oracle::Seed;
use crate::wav::{Wav, tests::{comm, form, part, ssnd}};
use crate::Engine;
use crucible_diagnostics::Code;
use mp3lame_encoder as lame;
use std::path::Path;
use std::time::Instant;

/// One small thing wrong with `b`: a bit, some bytes, a piece gone, doubled, moved or from `other`.
/// `front`: how much of it counts as its header, which is hit most.
fn damage(b: &mut Vec<u8>, d: &mut Dice, front: usize, other: &[u8]) {
    if b.is_empty() {
        return;
    }
    let at = if d.percent(70) { d.roll(front.min(b.len())) } else { d.roll(b.len()) };
    let long = 1 << d.roll(12);
    let to = (at + 1 + d.roll(long)).min(b.len());
    match d.roll(9) {
        0 | 1 => b[at] ^= 1 << d.roll(8),
        2 => b[at] = d.roll(256) as u8,
        3 | 4 => {
            let edge = *d.of(&[0u64, u64::MAX, 0x7FFF_FFFF, 0x8000_0000, 0x7FFF_FFFF_FFFF_FFFF, 1, 0xFFFF_FFFE]);
            let n = (1 + d.roll(8)).min(b.len() - at);
            b[at..at + n].copy_from_slice(&edge.to_le_bytes()[..n]);
        }
        5 => drop(b.drain(at..to)),
        6 => {
            let twice = b[at..to].to_vec();
            b.splice(at..at, twice);
        }
        7 => b.truncate(at),
        _ => {
            let from = d.roll(other.len());
            let n = (to - at).min(other.len() - from);
            b[at..at + n].copy_from_slice(&other[from..from + n]);
        }
    }
}

// ---------------------------------------------------------------- files

/// A WAV of 700 frames of noise, with chunks other programs put in front and behind.
fn wav(tag: u16, channels: u16, bytes: u16, bits: u16, d: &mut Dice) -> Vec<u8> {
    let chunk = |name: &[u8; 4], body: &[u8]| [&name[..], &(body.len() as u32).to_le_bytes(), body, &vec![0; body.len() % 2]].concat();
    let frame = channels * bytes;
    let mut about = [tag.to_le_bytes(), channels.to_le_bytes()].concat();
    about.extend(44_100u32.to_le_bytes());
    about.extend((44_100 * u32::from(frame)).to_le_bytes());
    about.extend([frame.to_le_bytes(), bits.to_le_bytes()].concat());
    if tag == 0xFFFE {
        about.extend([22u16.to_le_bytes(), bits.to_le_bytes(), [3, 0], [0, 0], [1, 0]].concat());
        about.extend([0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    }
    let sound: Vec<u8> = (0..700 * u32::from(frame)).map(|_| d.roll(256) as u8).collect();
    let body = [chunk(b"LIST", b"seven b"), chunk(b"fmt ", &about), chunk(b"data", &sound), chunk(b"LIST", &[9; 40])].concat();
    [&b"RIFF"[..], &(body.len() as u32 + 4).to_le_bytes(), b"WAVE", &body].concat()
}

/// An AIFF of the same.
fn aiff(channels: u16, bytes: u16, packing: Option<&[u8; 4]>, d: &mut Dice) -> Vec<u8> {
    let sound: Vec<u8> = (0..700 * u32::from(channels * bytes)).map(|_| d.roll(256) as u8).collect();
    let about = comm(channels, 700, bytes * 8, 44_100, packing);
    form(&if d.percent(80) { [part(b"NAME", b"seven b"), about, ssnd(0, &sound)] } else { [ssnd(4, &sound), part(b"MARK", &[9; 40]), about] }, packing.is_some())
}

/// What a musician reads is not what the decoder's makers wrote for each other.
fn plain(seed: u64, words: &str) {
    for w in ["stream", "atom", "buffer", "codebook", "malformed", "end of file", "NaN"] {
        assert!(!words.contains(w), "seed {seed}: {words}");
    }
}

/// Every reading of a damaged WAV or AIFF fits the file, and any part of it is that part of the whole.
#[test]
fn damaged_wavs_are_read_or_refused() {
    let at = Place::new("fuzz-wav");
    let f = at.0.join("x.wav");
    let mut read = 0;
    for seed in runs(600) {
        let _seed = Seed("damaged WAVs", seed);
        let mut d = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let (tag, channels, bytes, bits) = *d.of(&[(1u16, 2u16, 2u16, 16u16), (1, 1, 1, 8), (1, 2, 3, 24), (1, 2, 4, 24), (1, 1, 4, 32), (3, 2, 4, 32), (3, 1, 8, 64), (0xFFFE, 2, 3, 24), (1, 4, 2, 16)]);
        let (mut b, other) = if d.percent(60) {
            (wav(tag, channels, bytes, bits, &mut d), wav(1, 2, 2, 16, &mut d))
        } else {
            let packing = *d.of(&[None, Some(b"NONE"), Some(b"sowt"), Some(b"fl32")]);
            (aiff(channels, if packing == Some(b"fl32") { 4 } else { bytes.min(4) }, packing, &mut d), aiff(2, 2, None, &mut d))
        };
        for _ in 0..1 + d.roll(4) {
            damage(&mut b, &mut d, 90, &other);
        }
        std::fs::write(&f, &b).unwrap();
        let t0 = Instant::now();
        match Wav::open(&f) {
            Err(e) => {
                assert_eq!(e.code, Code::AudioFileUnreadable, "seed {seed}: {e}");
                plain(seed, &e.message);
            }
            Ok(mut w) => {
                assert!(w.frames * w.channels as u64 <= b.len() as u64, "seed {seed}: {} frames in {} bytes", w.frames, b.len());
                let all = w.read(0, usize::MAX / 64).unwrap_or_else(|e| panic!("seed {seed}: {e}")).to_vec();
                assert_eq!(all.len() as u64, w.frames * w.channels as u64, "seed {seed}");
                let from = d.roll(w.frames as usize + 3);
                let n = d.roll(300);
                let part = w.read(from as u64, n).unwrap().to_vec();
                let ch = w.channels;
                assert!(part.iter().map(|v| v.to_bits()).eq(all.iter().skip(from * ch).take(n * ch).map(|v| v.to_bits())), "seed {seed}: from frame {from}");
                read += 1;
            }
        }
        assert!(t0.elapsed().as_secs() < 5, "seed {seed} took {:?}", t0.elapsed());
    }
    enough(read, 5, 600);
}

pub(crate) fn decode(name: &str, b: Vec<u8>) -> Result<audio::Whole, crucible_diagnostics::DawError> {
    audio::decode(Path::new(name), Box::new(std::io::Cursor::new(b)))
}

/// Of the damaged files one in `part` could still be read, or the test looks at refusals only. A handful of
/// seeds asked for by hand says nothing about that.
fn enough(read: usize, part: usize, few: u64) {
    let all = runs(few).count();
    assert!(all < 100 || read * part > all, "only {read} of {all} could be read, so this tests little");
}

/// 16-bit noise.
pub(crate) fn hiss(n: usize, d: &mut Dice) -> Vec<i16> {
    (0..n).map(|_| (d.roll(60_000) as i32 - 30_000) as i16).collect()
}

/// Every damaged FLAC and MP3 ends in time, with channels of one length, and no more sound than so
/// many bytes can hold.
#[test]
fn damaged_flacs_and_mp3s_are_read_or_refused() {
    let mut d = Dice(77);
    let sound = hiss(10 * 4096, &mut d);
    let whole = [("x.flac", flac(&sound)), ("x.mp3", mp3(&sound, true, true)), ("x.mp3", mp3(&sound, false, false))];
    let mut read = 0;
    for seed in runs(300) {
        let _seed = Seed("damaged FLACs and MP3s", seed);
        let mut d = Dice(seed.wrapping_mul(0xD6E8_FEB8_6659_FD93) | 1);
        let ((name, good), (_, other)) = (d.of(&whole), d.of(&whole));
        let mut b = good.clone();
        for _ in 0..1 + d.roll(5) {
            damage(&mut b, &mut d, 60, other);
        }
        let (bytes, t0) = (b.len(), Instant::now());
        match decode(name, b) {
            Err(e) => {
                assert_eq!(e.code, Code::AudioFileUnreadable, "seed {seed}: {e}");
                plain(seed, &e.message);
            }
            Ok((ch, rate, _, wrong)) => {
                plain(seed, wrong.as_deref().unwrap_or_default());
                assert!(rate > 0 && ch.iter().all(|c| c.len() == ch[0].len() && !c.is_empty()), "seed {seed}: {wrong:?}");
                assert!(ch[0].len() <= bytes * 48 + 60 * rate as usize, "seed {seed}: {} frames out of {bytes} bytes ({wrong:?})", ch[0].len());
                read += 1;
            }
        }
        assert!(t0.elapsed().as_secs() < 5, "seed {seed} took {:?}", t0.elapsed());
    }
    enough(read, 3, 300);
}

/// The same for M4A and OGG. No limit of frames for a byte here: silence takes a byte or two for 4,096.
#[test]
fn damaged_m4a_and_ogg_are_read_or_refused() {
    let mut d = Dice(78);
    let mut own = mp4::alac(2, 44_100, &hiss(20_000, &mut d));
    own.edits = vec![(200, -1), (150, 500)];
    let own = mp4::m4a(&[own], 1_000, Some(" 00000000 00000840 000001C0 0000000000000F00"), true);
    let whole = [("x.m4a", TONE_M4A.to_vec()), ("x.m4a", own), ("x.ogg", TONE_OGG.to_vec()), ("x.ogg", [TONE_OGG, TONE_OGG].concat())];
    let mut read = 0;
    for seed in runs(300) {
        let _seed = Seed("damaged M4As and OGGs", seed);
        let mut d = Dice(seed.wrapping_mul(0xCA5A_8263_95BF_E2D5) | 1);
        let ((name, good), (_, other)) = (d.of(&whole), d.of(&whole));
        let mut b = good.clone();
        // The index of one M4A is at its end.
        let back = d.percent(40);
        if back {
            b.reverse();
        }
        for _ in 0..1 + d.roll(5) {
            damage(&mut b, &mut d, 1_000, other);
        }
        if back {
            b.reverse();
        }
        each_page(&mut b, |_| ());
        let t0 = Instant::now();
        match decode(name, b) {
            Err(e) => {
                assert_eq!(e.code, Code::AudioFileUnreadable, "seed {seed}: {e}");
                plain(seed, &e.message);
            }
            Ok((ch, rate, _, wrong)) => {
                plain(seed, wrong.as_deref().unwrap_or_default());
                assert!(rate > 0 && ch.iter().all(|c| c.len() == ch[0].len() && !c.is_empty()), "seed {seed}: {wrong:?}");
                read += 1;
            }
        }
        assert!(t0.elapsed().as_secs() < 5, "seed {seed} took {:?}", t0.elapsed());
    }
    enough(read, 4, 300);
}

/// Any bytes at all, and damaged files: a song with notes in order, none over another of its key, or a
/// reason. (What the project itself asks of a clip is checked by placing it.)
#[test]
fn any_bytes_are_a_midi_file_or_not() {
    use crate::smf::tests::{file, track};
    let at = Place::new("fuzz-midi");
    let f = at.0.join("x.mid");
    let mut e = Engine::new();
    let mut read = 0;
    for seed in runs(600) {
        let _seed = Seed("damaged MIDI files", seed);
        let mut d = Dice(seed.wrapping_mul(0xE703_7ED1_A0B4_28DB) | 1);
        // Notes on a few keys and channels, so that they meet; the pedal, tempos and texts between them.
        let event = |d: &mut Dice, pedal: bool| -> Vec<u8> {
            let (ch, key) = (d.roll(3) as u8, 60 + d.roll(4) as u8);
            match d.roll(12) {
                _ if pedal => vec![0xB0 | ch, 64, *d.of(&[0, 127])],
                0..=4 => vec![0x90 | ch, key, d.roll(128) as u8],
                5..=7 => vec![0x80 | ch, key, 0],
                8 => vec![0xB0 | ch, *d.of(&[64, 123, 7]), *d.of(&[0, 127])],
                9 => vec![0xFF, 0x51, 3, d.roll(30) as u8, 9, 9],
                10 => vec![0xFF, 0x58, 4, d.roll(9) as u8, d.roll(9) as u8, 24, 8],
                _ => vec![*d.of(&[0xE0, 0xA0]), 1, 1],
            }
        };
        let some = |d: &mut Dice| {
            // Now and then a track that holds only the pedal of others.
            let pedal = d.percent(15);
            let all: Vec<(u32, Vec<u8>)> = (0..40).map(|_| (*d.of(&[0, 0, 0, 1, 120, 480, 100_000]), event(d, pedal))).collect();
            track(&all.iter().map(|(t, b)| (*t, &b[..])).collect::<Vec<_>>())
        };
        let mut b = file(d.roll(3) as u16, *d.of(&[96, 480, 32_767, 1, 0xE728, 0xE250]), &(0..1 + d.roll(3)).map(|_| some(&mut d)).collect::<Vec<_>>());
        let other = some(&mut d);
        for _ in 0..d.roll(4) {
            damage(&mut b, &mut d, 60, &other);
        }
        if d.percent(3) {
            b = [&b"MThd\0\0\0\x06\0\x01\0\x01\0\x60MTrk\0\0\x0F\0"[..], &(0..4_000).map(|_| d.roll(256) as u8).collect::<Vec<_>>()].concat();
        }
        std::fs::write(&f, b).unwrap();
        run(&mut e, "project.new --discard").unwrap();
        let t0 = Instant::now();
        match run(&mut e, &format!("midi.place \"{}\" --at {}", f.display(), d.roll(7))) {
            Err(err) => assert_eq!(err.code, Code::MidiFileUnreadable, "seed {seed}: {err}"),
            Ok(r) => {
                read += 1;
                e.project().validate().unwrap();
                assert!(!e.project().clips.is_empty(), "{}", r.text);
                for c in &e.project().clips {
                    let crucible_project::Content::Midi { notes } = &c.content else { panic!("no notes") };
                    let mut end = [0; 128];
                    for n in notes {
                        assert!(n.length > 0 && n.start >= end[usize::from(n.pitch)] && n.start + n.length <= c.length, "seed {seed}: {n:?} in {} notes", notes.len());
                        end[usize::from(n.pitch)] = n.start + n.length;
                    }
                }
            }
        }
        assert!(t0.elapsed().as_secs() < 5, "seed {seed} took {:?}", t0.elapsed());
    }
    enough(read, 3, 600);
}

/// One damaged frame of a FLAC is silent, and what follows it stays where it was. Until 2026-12-28
/// it was left out, so the rest of the take came 85 ms early.
#[test]
fn a_damaged_flac_keeps_its_time() {
    const BLOCK: usize = 4096;
    let mut d = Dice(5);
    let sound = hiss(12 * BLOCK, &mut d);
    let good = flac(&sound);
    let frame = (good.len() - 42) / 12;
    for hit in [0, 5, 6, 11] {
        let mut b = good.clone();
        b[42 + hit * frame + frame / 2] ^= 0x10;
        let (ch, _, _, wrong) = decode("x.flac", b).unwrap();
        let wrong = wrong.expect("it is told");
        for (k, block) in sound.chunks(BLOCK).enumerate() {
            let got = ch[0].get(k * BLOCK..(k + 1) * BLOCK);
            if k != hit {
                assert!(got.is_some_and(|g| g.iter().zip(block).all(|(g, s)| *g == f32::from(*s) / 32_768.0)), "frame {hit} damaged: block {k} is not in its place ({} frames, {wrong})", ch[0].len());
            } else if let Some(got) = got {
                assert!(got.iter().all(|v| *v == 0.0), "the damaged block is silent");
            }
        }
        // The last one leaves no later sound out of place: the file ends sooner, and that is said too.
        assert!(wrong.contains(if hit == 11 { "it says it is 1.02 s long, but only 0.94 s could be read" } else { "85 ms of it cannot be read and are silent" }), "{wrong}");
    }
}

/// Pages lost anywhere in an OGG, in any number: what comes in is the sound that was there at that time, or silence, and
/// it is told.
#[test]
fn what_is_left_of_an_ogg_is_in_its_place() {
    let whole = decode("x.ogg", TONE_OGG.to_vec()).unwrap().0.remove(0);
    let mut good = Vec::new();
    each_page(&mut TONE_OGG.to_vec(), |p| good.push(p.to_vec()));
    let ends = |p: &[u8]| u64::from_le_bytes(p[6..14].try_into().unwrap()) as usize;
    let (starts, mut read) = ([0].into_iter().chain(good.iter().map(|p| ends(p))).collect::<Vec<_>>(), 0);
    for seed in runs(60) {
        let _seed = Seed("an OGG with holes", seed);
        let mut d = Dice(seed.wrapping_mul(0x9FB2_1C65_1E98_DF25) | 1);
        // Damaged somewhere behind its head, so that it still says which page it was; and in front of some rubbish that
        // holds the mark of a page by chance.
        let mut hit = [false; 8];
        let b: Vec<u8> = good.iter().enumerate().flat_map(|(k, p)| {
            let mut p = p.clone();
            hit[k] = k > 1 && d.percent(30);
            if hit[k] {
                let at = 27 + d.roll(p.len() - 27);
                p[at] ^= 1 << d.roll(8);
            }
            let rubbish = if d.percent(20) { (0..d.roll(500)).map(|_| *d.of(b"OgS\xFF")).collect() } else { Vec::new() };
            [if k > 0 { rubbish } else { Vec::new() }, p].concat()
        }).collect();
        let left = (2..8).filter(|k| !hit[*k]).max();
        let (ch, _, _, wrong) = match (decode("x.ogg", b), left) {
            (Err(e), None) => {
                assert_eq!(e.code, Code::AudioFileUnreadable, "seed {seed}: {e}");
                continue;
            }
            (r, _) => r.unwrap_or_else(|e| panic!("seed {seed}: {hit:?}: {e}")),
        };
        assert_eq!((ch[0].len(), wrong.is_some()), (ends(&good[left.unwrap()]), hit.contains(&true)), "seed {seed}: {hit:?}: {wrong:?}");
        for k in 2..=left.unwrap() {
            // The first packet behind a hole goes with it.
            let from = if hit[k] || !hit[k - 1] { starts[k] } else { (starts[k] + 1_024).min(ends(&good[k])) };
            let place = from..ends(&good[k]);
            assert!(if hit[k] { ch[0][place].iter().all(|v| *v == 0.0) } else { ch[0][place.clone()] == whole[place] }, "seed {seed}: {hit:?}: page {k} ({wrong:?})");
        }
        read += 1;
    }
    enough(read, 2, 60);
}

/// A long hole in a FLAC (a bad disk, a download never finished) is silent like a short one, up to the
/// length the file states. Where it states none, or more than so few bytes can be, what follows comes
/// early, and the answer says by how much. (Found by review, 2026-12-28: with over a minute lost the
/// end of the take came early without a word.)
#[test]
fn a_long_hole_in_a_flac_is_silent_or_told() {
    const BLOCK: usize = 4096;
    let at = Place::new("fuzz-hole");
    let f = at.0.join("take.flac");
    let sound = hiss(2 * BLOCK, &mut Dice(6));
    let mut e = Engine::new();
    // Its first frame, `hole` bytes of nothing, and the frame with the number `last`.
    let mut import = |says: u64, hole: usize, last: u32| {
        std::fs::write(&f, [flac_head(says), flac_frame(0, &sound[..BLOCK]), vec![0; hole], flac_frame(last, &sound[BLOCK..])].concat()).unwrap();
        let r = run(&mut e, &format!("audio.import {}", at.q("take.flac"))).unwrap();
        assert!(r.text.contains("W5041"), "{}", r.text);
        (r.data["frames"].as_u64().unwrap() as usize, r.data["damaged"].as_str().unwrap_or_default().to_string())
    };
    let whole = 800 * BLOCK;
    for hole in [798 * 8_203, 0] {
        let (frames, told) = import(whole as u64, hole, 799);
        assert!(frames == whole && told.contains("68.10 s of it cannot be read and are silent"), "{frames} frames, {told}");
    }
    for says in [0, (1 << 36) - 1] {
        let (frames, told) = import(says, 0, 2_000);
        assert!(frames == 2 * BLOCK && told.contains("170.58 s of it are missing, and what follows comes that much too early"), "{says}: {frames} frames, {told}");
    }
    let (frames, told) = import(0, 0, 500);
    assert!(frames == 501 * BLOCK && told.contains("42.58 s of it"), "under a minute it is silent whatever the file says: {frames} frames, {told}");
}

/// An MP3 of `sound` (mono, 48 kHz), as other programs write them: at a steady 128 kbit/s or a
/// varying rate, with or without the frame in front that says how long it is.
pub(crate) fn mp3(sound: &[i16], steady: bool, tagged: bool) -> Vec<u8> {
    let mut b = lame::Builder::new().unwrap();
    b.set_num_channels(1).unwrap();
    b.set_sample_rate(48_000).unwrap();
    b.set_to_write_vbr_tag(tagged).unwrap();
    if steady {
        b.set_brate(lame::Bitrate::Kbps128).unwrap();
    } else {
        b.set_vbr_mode(lame::VbrMode::Mtrh).unwrap();
        b.set_vbr_quality(lame::Quality::Good).unwrap();
    }
    let mut enc = b.build().unwrap();
    let mut out = Vec::with_capacity(lame::max_required_buffer_size(sound.len()));
    enc.encode_to_vec(lame::MonoPcm(sound), &mut out).unwrap();
    out.reserve(7_200);
    enc.flush_to_vec::<lame::FlushGap>(&mut out).unwrap();
    let mut tag = Vec::with_capacity(enc.lame_tag_size());
    if tagged && enc.lame_tag_encode_to_vec(&mut tag).is_some() {
        out[..tag.len()].copy_from_slice(&tag);
    }
    out
}

/// MP3s as they come: every second of them is there, in its place. Until 2026-12-28 one with a
/// varying rate and no length in front lost its end, up to half the song, and of two files
/// joined into one only the first was heard.
#[test]
fn mp3s_keep_their_end_and_their_time() {
    const SECOND: usize = 48_000;
    let mut d = Dice(9);
    // Two loud seconds, then quiet ones; a click at each second's start.
    let mut sound: Vec<i16> = (0..10 * SECOND).map(|i| if i < 2 * SECOND { (d.roll(16_000) as i32 - 8_000) as i16 } else { ((i as f64 * 0.05).sin() * 60.0) as i16 }).collect();
    for s in 0..10 {
        sound[s * SECOND..s * SECOND + 600].fill(0);
        sound[s * SECOND + 200..s * SECOND + 204].fill(30_000);
    }
    let clicks = |ch: &[f32], shift: usize| -> Vec<Option<i64>> {
        (0..ch.len() / SECOND).map(|s| {
            let at = s * SECOND + 200 + shift;
            let near = ch.get(at - 150..(at + 150).min(ch.len()))?;
            let (k, top) = near.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))?;
            (top.abs() > 0.2).then(|| k as i64 - 150)
        }).collect()
    };
    let all_there = |what: &str, b: Vec<u8>, seconds: usize, shift: usize| {
        let (ch, rate, _, wrong) = decode("x.mp3", b).unwrap_or_else(|e| panic!("{what}: {e}"));
        let c = clicks(&ch[0], shift);
        assert_eq!(rate, 48_000);
        assert!(c.len() == seconds && c.iter().all(|c| c.is_some_and(|c| (0..5).contains(&c))), "{what}: {} frames ({wrong:?}), clicks {c:?}", ch[0].len());
        (ch[0].len(), wrong)
    };
    // Where nothing says so, the coder's own 1,105 frames of silence come first: said, not hidden.
    const LEAD: usize = 1_105;
    for steady in [false, true] {
        let (tagged, bare) = (mp3(&sound, steady, true), mp3(&sound, steady, false));
        assert_eq!(all_there("tagged", tagged.clone(), 10, 0), (sound.len(), None), "steady {steady}: its length to the frame, and nothing wrong with it");
        let (n, wrong) = all_there("bare", bare.clone(), 10, LEAD);
        assert!(n % 1_152 == 0 && n >= sound.len() + LEAD && wrong.is_none(), "steady {steady}: {n} frames, {wrong:?}");
        // A picture in front and a name behind, as a music shop adds them.
        let mut dressed = b"ID3\x03\0\0\x00\x06\x0D\x20APIC\x00\x01\x86\x96\0\0".to_vec();
        dressed.resize(10 + ((6 << 14) | (0x0D << 7) | 0x20), 0x55);
        dressed.extend(&bare);
        dressed.extend(b"TAG");
        dressed.extend([b' '; 125]);
        all_there("with a picture", dressed, 10, LEAD);
        // Two files joined: the second one plays too.
        let (ch, ..) = decode("x.mp3", [&tagged[..], &tagged].concat()).unwrap();
        assert!(ch[0].len() >= 2 * sound.len(), "steady {steady}: of two joined files {} frames", ch[0].len());
        // Cut in the middle of a frame. One that says how long it was is told of.
        let wrong = decode("x.mp3", tagged[..tagged.len() * 3 / 4].to_vec()).unwrap().3.expect("it is told");
        assert!(wrong.contains("it says it is 10.00 s long"), "steady {steady}: {wrong}");
        let (ch, ..) = decode("x.mp3", bare[..bare.len() * 3 / 4 + 7].to_vec()).unwrap();
        assert!(clicks(&ch[0], LEAD).iter().all(Option::is_some) && ch[0].len() > 6 * SECOND, "steady {steady}: {} frames of three quarters", ch[0].len());
    }
    // A frame whose inside is nonsense: silent for its 24 ms, and the rest stays in its place.
    let mut hurt = mp3(&sound, true, false);
    let len = hurt.len();
    let at = (len * 11 / 20..len).find(|&i| hurt[i] == 0xFF && hurt[i + 1] == 0xFB && hurt[i + 384] == 0xFF && hurt[i + 385] == 0xFB).unwrap();
    hurt[at + 4..at + 300].fill(0xFF);
    let wrong = all_there("one frame damaged", hurt, 10, LEAD).1;
    assert!(wrong.as_ref().is_some_and(|w| w.contains("24 ms of it cannot be read")), "{wrong:?}");
}

// ---------------------------------------------------------------- text

fn nasty(d: &mut Dice) -> String {
    const PIECES: [&str; 26] = ["a", "Z", "0", " ", "  ", "\"", "'", "\"\"", ";", "#", "--", "-", "--on", "\\", "\r", "\n", "\t", "\u{2028}", "\0", "é", "ピアノ", "🎹", "\u{FEFF}", "\u{202E}", "on", "="];
    (0..d.roll(7)).map(|_| *d.of(&PIECES)).collect()
}

/// Any text in any argument of any command comes back as it was from the one line that the journal
/// keeps, or the command is refused.
#[test]
fn any_text_survives_the_journal() {
    for seed in runs(25) {
        let _seed = Seed("any text", seed);
        let mut d = Dice(seed.wrapping_mul(0xA076_1D64_78BD_642F) | 1);
        for spec in Engine::specs() {
            let mut tokens: Vec<command::Token> = Vec::new();
            for a in spec.args.iter().filter(|a| a.kind != Kind::Words) {
                if !a.required && d.percent(50) {
                    continue;
                }
                let text = match a.kind {
                    Kind::Bool => d.of(&["on", "off"]).to_string(),
                    Kind::Choice(o) => d.of(o).to_string(),
                    Kind::Int => d.of(&["0", "-1", "9223372036854775807", "-9223372036854775808"]).to_string(),
                    Kind::Number => d.of(&["0", "-0", "1e300", "5e-324", "0.1", "-1234567.0000001"]).to_string(),
                    _ => nasty(&mut d),
                };
                tokens.push(command::Token { text: format!("--{}", a.name), quoted: false });
                tokens.push(command::Token { text, quoted: true });
            }
            let args: Args = match command::parse(spec, &tokens) {
                Ok(a) => a,
                Err(e) => {
                    assert_eq!(e.code, Code::BadArgument, "{e}");
                    continue;
                }
            };
            let line = command::canonical(spec, &args);
            assert!(!line.contains('\n'), "seed {seed}: more than one line: {line:?}");
            let back = command::split_statements(&line).unwrap_or_else(|e| panic!("seed {seed}: {line:?}: {e}"));
            assert_eq!(back.len(), 1, "seed {seed}: {line:?}");
            assert_eq!(command::parse(spec, &back[0][1..]).unwrap_or_else(|e| panic!("seed {seed}: {line:?}: {e}")), args, "seed {seed}: {line:?}");
            for a in spec.args {
                if let Some(Value::Number(n)) = args.get(a.name) {
                    assert!(n.is_finite());
                }
            }
        }
    }
}

/// Whatever stands for the numbers of notes is them or an answer, at once.
#[test]
fn any_text_for_notes_is_an_answer() {
    let mut e = Engine::new();
    run(&mut e, "track.add Keys; clip.add Keys 0 4; note.add #1 60 0 1; note.add #1 61 1 1; note.add #1 62 2 1; note.add #1 63 9 1").unwrap();
    let c = e.project().clips[0].clone();
    let (mut d, mut named, t0) = (Dice(0x5EED_A110_0F17), 0, Instant::now());
    for _ in 0..5_000 {
        let text: String = (0..1 + d.roll(5)).map(|_| if d.percent(15) { nasty(&mut d) } else { d.of(&["1", "4", "-", ",", ",", "all", "0", "99999999999", "18446744073709551616", " "]).to_string() }).collect();
        match crate::notes::named(&c, &text) {
            Ok(on) => {
                assert!(on.len() == 4 && on.contains(&true), "{text:?}");
                named += 1;
            }
            Err(e) => assert!(matches!(e.code, Code::BadArgument | Code::NoteNotFound), "{text:?}: {e}"),
        }
    }
    assert!(t0.elapsed().as_secs() < 5, "a millisecond each at most: {:?}", t0.elapsed());
    assert!(named > 100, "only {named} were good, so this tests little");
}

/// Lines of commands with something wrong in them: each does what it says or is refused with a
/// code, the project stays sound, and it can be mixed whatever its numbers have become.
#[test]
fn garbled_commands_are_done_or_refused() {
    let at = Place::new("fuzz-text");
    let files = [at.wav("one.wav"), at.q("gone.wav")];
    let synth = crate::rack::test_synth();
    let mut done = 0;
    for seed in runs(6) {
        let _seed = Seed("garbled commands", seed);
        let mut d = Dice(seed.wrapping_mul(0xE703_7ED1_A0B4_28DB) | 1);
        let mut e = Engine::new();
        run(&mut e, &format!("track.add Keys; instrument.set Keys \"{synth}\"; clip.add Keys 0 4; clip.place Keys 0 {}", files[0])).unwrap();
        for k in 0..250 {
            let mut line = anything(&e, &mut d, &files);
            for _ in 0..d.roll(3) {
                // A number becomes an extreme one; or a few characters go wrong.
                let digits: Vec<(usize, &str)> = line.split_inclusive(|c: char| !c.is_ascii_digit()).scan(0, |at, w| { *at += w.len(); Some((*at - w.len(), w)) }).filter(|(_, w)| w.starts_with(|c: char| c.is_ascii_digit())).collect();
                if d.percent(70) && !digits.is_empty() {
                    let (from, w) = *d.of(&digits);
                    let n = w.trim_end_matches(|c: char| !c.is_ascii_digit()).len();
                    line.replace_range(from..from + n, d.of(&["9223372036854775807", "-9223372036854775808", "1e18", "0", "4294967296", "1000000", "999999.99999999", "-1", "18446744073709551616"]));
                } else {
                    let mut c: Vec<char> = line.chars().collect();
                    let i = d.roll(c.len());
                    c[i] = nasty(&mut d).chars().next().unwrap_or('"');
                    line = c.into_iter().collect();
                }
            }
            // A garbled name may be another command: only those of the project are run here.
            let Ok(all) = command::split_statements(&line) else { continue };
            for t in all {
                if t.is_empty() || !command::find(Engine::specs(), &t[0].text).is_some_and(|s| matches!(s.effect, Effect::Edit | Effect::History | Effect::Clipboard) && s.name != "instrument.set") {
                    continue;
                }
                let t0 = Instant::now();
                let before = e.project().clone();
                match e.execute(&t) {
                    Ok(_) => done += 1,
                    Err(err) => assert!(err.code != Code::Uncategorised && *e.project() == before, "{line}: {err}"),
                }
                e.project().validate().unwrap_or_else(|why| panic!("{line}: {why}"));
                assert!(t0.elapsed().as_secs() < 5, "{line}: {:?}", t0.elapsed());
            }
            if k % 25 == 24 {
                let held = Default::default();
                let mut m = audio::mixer_for(e.project(), 512, Some(&held), &e.sources, audio::Part::All, Some(&e.rack), None).unwrap();
                let _ = (audio::song_end(e.project(), &m), m.clips_end());
                let (mut l, mut r, mut a, mut b) = ([0.0f32; 512], [0.0f32; 512], [0.0f32; 512], [0.0f32; 512]);
                for start in [0, 48_000, u64::from(u32::MAX)] {
                    audio::render(&mut m, start, &mut l, &mut r, (&mut a, &mut b), |_, _, x, y| {
                        x.fill(0.1);
                        y.fill(0.1);
                        Ok(())
                    })
                    .unwrap();
                    assert!(l.iter().chain(&r).all(|v| v.is_finite()), "after {line}");
                }
                m.let_go(0);
            }
        }
        e.close();
    }
    assert!(done as u64 > 40 * runs(6).count() as u64, "only {done} were accepted, so this tests little");
}

/// A clip or a note so far out that adding up its places runs over is refused, not placed: one such
/// note stopped the program when the song was next mixed.
#[test]
fn places_too_far_out_are_refused() {
    let mut e = Engine::new();
    run(&mut e, &format!("track.add Keys; instrument.set Keys \"{}\"", crate::rack::test_synth())).unwrap();
    for note in ["60:1:9223372036854775807:100", "60:9223372036854775807:1:100"] {
        let r = run(&mut e, &format!("clip.take Keys 0 4 {note} --ppq 9600000"));
        let _ = audio::mixer_for(e.project(), 512, None, &e.sources, audio::Part::All, Some(&e.rack), None);
        assert_eq!(r.expect_err(note).code, Code::ClipEditRefused, "{note}");
    }
    e.close();
}
