//! A second mixer, slow and plain, that random projects are compared with, sample by sample; and
//! edits that must not change the sound, or must change it in a known way.
//!
//! It is written from the documents and shares no arithmetic with `audio.rs` or `rack.rs`. What it
//! holds the engine to:
//!
//! 1. A place in the song is a frame: the nearest one to it, and half way between two (within a
//!    thousandth of a frame) the later one (D-050).
//! 2. A clip sounds from the frame of its start up to the frame of its end. The file's first frame
//!    lies where the clip's content begins, `start - offset`, so the two halves of a cut go on
//!    from each other (D-045). A file that ends sooner ends the clip.
//! 3. Clips that lie over each other add up (Q12), and so do an instrument and its track's audio
//!    (D-060).
//! 4. A fade is a raised cosine from silence to full level (D-045). Gains are dB; pan is balance:
//!    the middle passes both sides unchanged, a side fades the other with a cosine (D-030).
//! 5. A muted track or clip is silent; once any track is soloed, so is every track that is not (docs/02).
//! 6. A note sounds where it lies inside its clip. A key struck again ends its earlier note, and
//!    where the song starts inside a note, the note is struck there (docs/04).
//! 7. At 0 dB, in the middle and alone, a clip is its file, bit for bit (docs/04, rule 3).
//!
//! The files are noise by formula, so the oracle never reads one, and a wrong sample cannot be
//! right by chance. A failure names its seed and the shortest list of commands that still shows it.
//! `CRUCIBLE_CHAOS=<how many>` or `<from>-<to>` runs other seeds, as in `chaos.rs`.

use crate::Engine;
use crate::audio::{self, Part, Reader, Src};
use crate::chaos::{Dice, Place, ok, run, runs};
use crate::wav::tests::{comm, form, ssnd};
use crucible_project::{Clip, Content, Project};
use std::path::Path;

const BLOCK: usize = 4096;

/// Says which seed it was when a test panics somewhere inside the engine.
pub(crate) struct Seed(pub &'static str, pub u64);

impl Drop for Seed {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}: that was seed {1}; again with CRUCIBLE_CHAOS={1}-{1}", self.0, self.1);
        }
    }
}

// ---------------------------------------------------------------- the files

/// Sample `frame` of channel `ch` of file number `no`: noise, in 24-bit steps.
fn noise(no: u64, frame: u64, ch: u64) -> f32 {
    let mut h = ((no << 40) ^ (frame << 2) ^ ch).wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h = (h ^ (h >> 31)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    ((((h ^ (h >> 29)) >> 40) as i32) - 0x80_0000) as f32 / 8_388_608.0
}

/// The files a song at `rate` is made of, written when they are first wanted. All there is to know
/// of one is in its name. Two of them are AIFF, one with its bytes the way round a WAV has them.
fn files(at: &Place, rate: u32) -> Vec<String> {
    [(1u64, rate / 2 + 1, 2u16, "wav"), (2, rate / 5 + 1, 1, "aif"), (3, 7_919, 2, "aifc"), (4, 1, 1, "wav"), (5, 2, 2, "wav")]
        .into_iter()
        .map(|(no, frames, channels, kind)| {
            let name = format!("n{no}-{rate}-{frames}-{channels}.{kind}");
            if kind != "wav" && !at.0.join(&name).exists() {
                let packing = (kind == "aifc").then_some(b"sowt");
                let mut sound = Vec::new();
                for (f, c) in (0..frames).flat_map(|f| (0..channels).map(move |c| (f, c))) {
                    let v = (noise(no, f.into(), c.into()) * 8_388_608.0) as i32;
                    sound.extend(if packing.is_some() { [v as u8, (v >> 8) as u8, (v >> 16) as u8] } else { [(v >> 16) as u8, (v >> 8) as u8, v as u8] });
                }
                std::fs::write(at.0.join(&name), form(&[comm(channels, frames, 24, rate, packing), ssnd(0, &sound)], packing.is_some())).unwrap();
            }
            if !at.0.join(&name).exists() {
                let spec = hound::WavSpec { channels, sample_rate: rate, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
                let mut w = hound::WavWriter::create(at.0.join(&name), spec).unwrap();
                for f in 0..frames {
                    for c in 0..channels {
                        w.write_sample((noise(no, f.into(), c.into()) * 8_388_608.0) as i32).unwrap();
                    }
                }
                w.finalize().unwrap();
            }
            name
        })
        .collect()
}

// ---------------------------------------------------------------- the oracle

/// The frame a tick lies on, in whole numbers: tempos here have three decimals at most.
fn frame(p: &Project, tick: i64) -> i64 {
    const TICKS_A_BEAT: i128 = 9_600_000;
    let num = i128::from(tick) * i128::from(p.sample_rate) * 60_000;
    let den = (p.tempo_bpm * 1_000.0).round() as i128 * TICKS_A_BEAT;
    (2_048 * num + 1_026 * den).div_euclid(2_048 * den) as i64
}

fn from_db(db: f64) -> f64 {
    if db == 0.0 { 1.0 } else { 10f64.powf(db / 20.0) }
}

/// One frame of the oracle's mix: both sides, the sum of all that went into it without its sign,
/// how many things did, and whether each of them did so unchanged.
#[derive(Clone, Copy)]
struct Want {
    side: [f64; 2],
    room: f64,
    parts: u32,
    plain: bool,
}

/// What `n` frames of the song from frame `from` must sound like.
fn expect(e: &Engine, from: i64, n: usize) -> Vec<Want> {
    let p = e.project();
    let mut out = vec![Want { side: [0.0; 2], room: 0.0, parts: 0, plain: true }; n];
    let mut add = |at: i64, x: [f64; 2], g: [f64; 2], plain: bool| {
        let w = &mut out[(at - from) as usize];
        for s in 0..2 {
            w.side[s] += x[s] * g[s];
            w.room += (x[s] * g[s]).abs();
        }
        w.parts += 1;
        w.plain &= plain;
    };
    let half_turn = |x: f64| (x * std::f64::consts::FRAC_PI_2).cos();
    let end = from + n as i64;
    for t in &p.tracks {
        if t.mute || (p.tracks.iter().any(|t| t.solo) && !t.solo) {
            continue;
        }
        let g = from_db(t.gain_db) * from_db(p.master_gain_db);
        // Each of them, not their product: +5 dB and -5 dB are 1 on paper only.
        let plain = t.gain_db == 0.0 && p.master_gain_db == 0.0 && t.pan == 0.0;
        let side = [if t.pan > 0.0 { g * half_turn(t.pan) } else { g }, if t.pan < 0.0 { g * half_turn(-t.pan) } else { g }];
        let mut notes: Vec<(u8, i64, i64, u8)> = Vec::new();
        for c in p.clips.iter().filter(|c| c.track == t.id && !c.mute) {
            match &c.content {
                Content::Audio { source, frames, rate, .. } => {
                    let held = (*rate != p.sample_rate).then(|| e.sources.get(Path::new(source), p.sample_rate).unwrap());
                    let of: Vec<u64> = Path::new(source).file_stem().unwrap().to_str().unwrap()[1..].split('-').map(|x| x.parse().unwrap()).collect();
                    let sample = |f: i64, s: usize| match &held {
                        // Converted: the converter's own sound; only its place is checked here.
                        Some(d) => d.ch[s.min(d.ch.len() - 1)][f as usize],
                        None => noise(of[0], f as u64, (s as u64).min(of[3] - 1)),
                    };
                    let frames = held.as_ref().map_or(*frames, |d| d.frames()) as i64;
                    let (first, origin) = (frame(p, c.start), frame(p, c.start - c.offset));
                    let last = frame(p, c.start + c.length).min(origin + frames); // the frame after it
                    let [fin, fout] = [c.fade_in, c.fade_out].map(|t| frame(p, t).min(last - first)); // never longer than the clip
                    for at in first.max(from)..last.min(end) {
                        let rise = |k: i64, of: i64| if k < of { 0.5 - 0.5 * (std::f64::consts::PI * k as f64 / of as f64).cos() } else { 1.0 };
                        let g = from_db(c.gain_db) * rise(at - first, fin) * rise(last - 1 - at, fout);
                        add(at, [0, 1].map(|s| f64::from(sample(at - origin, s))), side.map(|x| x * g), plain && g == 1.0);
                    }
                }
                Content::Midi { notes: all } => {
                    for n in all {
                        // The part of it inside the clip, in the song's own time.
                        let (on, off) = (n.start.max(c.offset), (n.start + n.length).min(c.offset + c.length));
                        if on < off {
                            let (a, b) = (frame(p, on - c.offset + c.start), frame(p, off - c.offset + c.start));
                            notes.push((n.pitch, a, b.max(a + 1), n.velocity));
                        }
                    }
                }
            }
        }
        if t.instrument.is_none() {
            continue;
        }
        // One key, one note at a time: struck again, the earlier one ends. Struck twice at once: once,
        // as hard and as long as the more so.
        for (i, &(pitch, on, off, velocity)) in notes.iter().enumerate() {
            let same = |other: &&(u8, i64, i64, u8)| other.0 == pitch;
            if notes[..i].iter().any(|o| (o.0, o.1) == (pitch, on)) {
                continue;
            }
            let velocity = notes.iter().filter(same).filter(|o| o.1 == on).map(|o| o.3).max().unwrap_or(velocity);
            let off = notes.iter().filter(same).filter(|o| o.1 == on).map(|o| o.2).max().unwrap_or(off);
            let off = notes.iter().filter(same).filter(|o| o.1 > on).map(|o| o.1).min().unwrap_or(off).min(off);
            let step = 440.0 * 2f64.powf((f64::from(pitch) - 69.0) / 12.0) / f64::from(p.sample_rate);
            let struck = on.max(from);
            for at in struck..off.min(end) {
                let x = f64::from(velocity) / 127.0 * 0.25 * (((at - struck) as f64 * step).fract() * std::f64::consts::TAU).sin();
                add(at, [x, x], side, false);
            }
        }
    }
    out
}

/// The same frames from the engine: its own mixer, in blocks of any size.
pub(crate) fn mix(e: &Engine, from: i64, n: usize, d: &mut Dice) -> Vec<[f32; 2]> {
    let mut m = audio::mixer_for(e.project(), BLOCK, None, &e.sources, Part::All, Some(&e.rack), None).unwrap();
    let sources: Vec<Src> = m.voices.iter().map(|v| v.src().clone()).collect();
    let mut readers: Vec<Option<Reader>> = sources.iter().map(|_| None).collect();
    let (mut l, mut r, mut sl, mut sr) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK], vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let k = (1 + d.roll(BLOCK)).min(n - out.len());
        audio::render(&mut m, from as u64 + out.len() as u64, &mut l[..k], &mut r[..k], (&mut sl, &mut sr), |i, at, a, b| {
            if readers[i].is_none() {
                readers[i] = Some(Reader::open(&sources[i])?);
            }
            readers[i].as_mut().unwrap().read(at, a, b)
        })
        .unwrap();
        out.extend(l[..k].iter().zip(&r[..k]).map(|(l, r)| [*l, *r]));
    }
    m.let_go(0);
    out
}

/// The frames worth looking at: from just before the first clip to just after the last, a
/// quarter of a million at most.
pub(crate) fn stretch(p: &Project) -> (i64, usize) {
    let from = p.clips.iter().map(|c| frame(p, c.start)).min().unwrap_or(0).saturating_sub(100).max(0);
    let to = p.clips.iter().map(|c| frame(p, c.end())).max().unwrap_or(0) + 100;
    (from, (to - from).clamp(0, 250_000) as usize)
}

/// The first frame where the engine and the oracle disagree, in words.
fn differs(e: &Engine, d: &mut Dice) -> Option<String> {
    let (from, n) = stretch(e.project());
    let (want, got) = (expect(e, from, n), mix(e, from, n, d));
    // Exact where nothing is added or multiplied; else within the last bits of a 32-bit number, or
    // 200 dB down (near zero two ways to a sine differ by more than its own last bit).
    let wrong = |w: &Want, g: &[f32; 2]| {
        let exact = w.plain && w.parts < 2;
        let near = w.room * (4e-7 + 1e-7 * f64::from(w.parts)) + 1e-10;
        (0..2).any(|s| if exact { f64::from(g[s]) != w.side[s] } else { (f64::from(g[s]) - w.side[s]).abs() > near })
    };
    let all = want.iter().zip(&got).filter(|(w, g)| wrong(w, g)).count();
    let k = want.iter().zip(&got).position(|(w, g)| wrong(w, g))?;
    let (p, at) = (e.project(), from + k as i64);
    let edge = p.clips.iter().flat_map(|c| [(frame(p, c.start), c.id, "start"), (frame(p, c.end()), c.id, "end")]).min_by_key(|x| (x.0 - at).abs());
    Some(format!("frame {at} is {:?}, not {:?} ({all} frames differ; the nearest edge is the {} of clip #{} at frame {})", got[k], want[k].side, edge?.2, edge?.1, edge?.0))
}

// ---------------------------------------------------------------- random songs

/// A place in the first two seconds: on the grid, on thirds, anywhere, or on a clip's edge.
fn time(e: &Engine, d: &mut Dice) -> String {
    let p = e.project();
    let beats = 2.0 * p.tempo_bpm / 60.0;
    match d.roll(10) {
        0..=4 => format!("{}", d.roll((beats * 4.0) as usize + 1) as f64 / 4.0),
        5 => format!("{:.7}", d.roll((beats * 3.0) as usize + 1) as f64 / 3.0),
        6 | 7 if !p.clips.is_empty() => {
            let c = &p.clips[d.roll(p.clips.len())];
            format!("{}", *d.of(&[c.start, c.end(), c.start + c.length / 2, c.start - c.offset]) as f64 / 9_600_000.0)
        }
        _ => format!("{:.7}", d.roll(1_000_000) as f64 / 1_000_000.0 * beats),
    }
}

/// A place inside a clip: on the grid if one lies in it, or anywhere.
fn inside(c: &Clip, d: &mut Dice) -> String {
    let at = c.start + 1 + (d.roll(1_000_000) as i64 * (c.length - 1).max(1)) / 1_000_000;
    let grid = *d.of(&[1i64, 600_000, 2_400_000, 3_200_000, 9_600_000]);
    let on = at / grid * grid;
    format!("{}", if on > c.start { on } else { at } as f64 / 9_600_000.0)
}

/// The commands of a random song. `notes`: some tracks have the test instrument.
pub(crate) fn song(at: &Place, d: &mut Dice, notes: bool, many: usize) -> Vec<String> {
    let mut e = Engine::new();
    let mut lines = Vec::new();
    let mut rate = *d.of(&[44_100u32, 44_100, 48_000, 48_000, 48_000, 88_200, 96_000, 176_400, 192_000]);
    let tempo = |d: &mut Dice| -> f64 { *d.of(&[120.0, 110.0, 117.3, 133.7, 85.0, 20.0, 999.0, 60.5, 97.531]) };
    let tracks = 1 + d.roll(5);
    let mut say = |e: &mut Engine, line: String| {
        if run(e, &line).is_ok() {
            lines.push(line);
        }
    };
    say(&mut e, format!("project.rate {rate}; project.tempo {}", tempo(d)));
    for k in 0..tracks {
        say(&mut e, format!("track.add T{k}"));
        if notes && k < 2 {
            say(&mut e, format!("instrument.set T{k} \"{}\"; clip.add T{k} {} 4", crate::rack::test_synth(), k * 2));
        }
    }
    for k in 0..3 + d.roll(many) {
        let p = e.project();
        let track = format!("#{}", p.tracks[d.roll(p.tracks.len())].id);
        let some = |d: &mut Dice, n: usize| (0..n).map(|_| format!("#{}", p.clips[d.roll(p.clips.len())].id)).collect::<Vec<_>>().join(",");
        let ids = d.of(&[1usize, 1, 1, 2, 4]).to_owned();
        let place = |d: &mut Dice, e: &Engine| {
            // Now and then a file at another rate, converted while it plays.
            let r = if d.percent(8) { *d.of(&[44_100, 48_000]) } else { rate };
            let f = files(at, r)[*d.of(&[0usize, 0, 0, 0, 1, 1, 1, 2, 2, 3, 4])].clone();
            format!("clip.place {track} {} {} --convert", time(e, d), at.q(&f))
        };
        let line = if k < 3 || p.clips.is_empty() {
            place(d, &e)
        } else {
            let (a, b) = (time(&e, d), time(&e, d));
            // What cuts goes where there is something to cut.
            let c = &p.clips[d.roll(p.clips.len())];
            let (id, own, cut) = (c.id, c.track, inside(c, d));
            // Notes are in MIDI clips.
            let midi: Vec<u32> = p.clips.iter().filter(|c| !c.is_audio()).map(|c| c.id).collect();
            let tune = |d: &mut Dice| format!("#{}", if midi.is_empty() { id } else { *d.of(&midi) });
            match d.roll(if notes { 32 } else { 23 }) {
                0 | 1 => place(d, &e),
                2 | 3 => format!("clip.trim #{id} --start {cut}"),
                4 => format!("clip.trim #{id} --end {cut}"),
                5..=8 => format!("clip.split #{id},{} {cut}", some(d, ids)),
                9 => format!("range.split #{own} {cut} {b}"),
                10 => format!("range.delete #{own} {cut} {b}"),
                11 => format!("range.fade #{own} {cut} {b} {}", d.of(&["in", "out"])),
                12 => format!("clip.fade {} --in {} --out {}", some(d, 1), d.roll(8) as f64 / 8.0, d.roll(5) as f64 / 4.0),
                13 => format!("clip.move {} --to {a} --tracks {}", some(d, ids), d.roll(3) as i64 - 1),
                14 => format!("clip.copy {} --to {a}", some(d, ids)),
                15 => format!("{} {}; edit.paste {track} {a} --convert", d.of(&["edit.cut", "edit.copy"]), some(d, ids)),
                16 => format!("project.tempo {}", tempo(d)),
                17 => format!("clip.gain {} {}", some(d, 1), d.roll(30) as f64 / 2.0 - 9.0),
                18 => format!("{} {}", d.of(&[format!("track.gain {track}"), "master.gain".into()]), d.roll(40) as f64 / 3.0 - 9.0),
                19 => format!("track.pan {track} {}", d.of(&[-100, -37, 0, 0, 50, 100])),
                20 if d.percent(20) => {
                    rate = *d.of(&[44_100, 48_000, 96_000]);
                    format!("project.rate {rate} --convert")
                }
                20 => format!("track.{} {track} --state {}", d.of(&["mute", "solo"]), d.of(&["on", "off", "off"])),
                21 => format!("clip.mute {} --state {}", some(d, ids), d.of(&["on", "on", "off"])),
                22 => format!("clip.keep {}", some(d, 1)),
                23 => format!("clip.quantize {} --grid {}", some(d, 1), d.of(&["0.25", "0.5", "1"])),
                24 => format!("clip.add {track} {a} {}", 1 + d.roll(4)),
                27 => format!("notes.move {} {} --by {} --pitch {} --copy {}", tune(d), d.of(&["all", "1", "2-3"]), d.roll(17) as f64 / 4.0 - 2.0, d.roll(5) as i64 - 2, d.of(&["on", "off"])),
                28 => format!("notes.resize {} {} {}", tune(d), d.of(&["all", "1"]), d.roll(9) as f64 / 8.0 - 0.5),
                29 => format!("notes.velocity {} all {}", tune(d), d.roll(120) as i64 - 60),
                30 => format!("notes.remove {} {}", tune(d), d.of(&["1", "2-3"])),
                31 => format!("edit.copy {} --notes all; notes.paste {} {}", tune(d), tune(d), d.roll(20) as f64 / 4.0),
                _ => (0..4).map(|_| format!("note.add {} {} {} {} {}; ", some(d, 1), 60 + d.roll(3), d.roll(12) as f64 / 4.0, (1 + d.roll(9)) as f64 / 4.0, 1 + d.roll(127))).collect(),
            }
        };
        say(&mut e, line);
    }
    e.close();
    lines
}

pub(crate) fn sung(lines: &[String]) -> Engine {
    let mut e = Engine::new();
    for l in lines {
        let _ = run(&mut e, l);
    }
    e
}

/// Leave out every command that is not needed to show the difference.
fn shortest(mut lines: Vec<String>, wrong: impl Fn(&[String]) -> Option<String>) -> Option<String> {
    let mut why = wrong(&lines)?;
    for i in (0..lines.len()).rev() {
        let mut fewer = lines.clone();
        fewer.remove(i);
        if let Some(w) = wrong(&fewer) {
            (lines, why) = (fewer, w);
        }
    }
    Some(format!("{why}\nafter:\n{}", lines.join("\n")))
}

/// Random songs, every sample as the oracle says: in the engine's own mixer, and now and then in
/// an exported file.
#[test]
fn random_songs_sound_as_the_oracle_says() {
    let at = Place::new("oracle");
    let mut heard = 0usize;
    for seed in runs(24) {
        let _seed = Seed("the oracle", seed);
        let mut d = Dice(seed.wrapping_mul(0xA24B_AED4_963E_E407) | 1);
        let lines = song(&at, &mut d, seed % 3 == 0, 30);
        let wrong = |lines: &[String]| {
            let mut e = sung(lines);
            let why = differs(&e, &mut Dice(seed | 1));
            e.close();
            why
        };
        if wrong(&lines).is_some() {
            panic!("seed {seed}: {}", shortest(lines, wrong).unwrap());
        }
        let mut e = sung(&lines);
        let (from, n) = stretch(e.project());
        heard += n;
        if seed % 5 == 0 && n > 0 {
            // Exported from the same frame on, in the depths a file can have.
            let beats = |f: i64| f as f64 * e.project().tempo_bpm / 60.0 / f64::from(e.project().sample_rate);
            let (a, b) = (beats(from), beats(from + n as i64));
            let want = mix(&e, from, n, &mut d);
            for (bits, full) in [("32f", 1.0f32), ("24", 8_388_608.0), ("16", 32_768.0)] {
                ok(&mut e, &format!("project.export {} --replace --dither off --bits {bits} --start {a} --end {b}", at.q("mix.wav")));
                let mut r = hound::WavReader::open(at.0.join("mix.wav")).unwrap();
                let got: Vec<f32> = if full == 1.0 { r.samples::<f32>().map(Result::unwrap).collect() } else { r.samples::<i32>().map(|v| v.unwrap() as f32).collect() };
                assert_eq!(got.len(), 2 * n, "seed {seed}: {bits}");
                for (i, (g, w)) in got.iter().zip(want.iter().flatten()).enumerate() {
                    let w = if full == 1.0 { *w } else { (w * full).round().clamp(-full, full - 1.0) };
                    assert_eq!(*g, w, "seed {seed}: the {bits} export at frame {}", from + i as i64 / 2);
                }
            }
        }
        e.close();
    }
    assert!(heard > 0, "nothing was compared");
}

// ---------------------------------------------------------------- what an edit may change

/// The first frame where two mixes differ by more than `near`, in words.
fn unlike(a: &[[f32; 2]], b: &[[f32; 2]], near: f32) -> Option<String> {
    let k = a.iter().zip(b).position(|(a, b)| (0..2).any(|s| (a[s] - b[s]).abs() > near))?;
    Some(format!("frame {k} is {:?}, it was {:?}", a[k], b[k]))
}

/// A cut, a detour or another way round must sound the same, bit for bit; adding up in another order
/// may move the last bit; and what moves or gets louder does so by exactly as much as it was told.
#[test]
fn edits_change_only_what_they_should() {
    let at = Place::new("relations");
    let mut tried = std::collections::BTreeMap::<&str, u32>::new();
    for seed in runs(8) {
        let _seed = Seed("the relations", seed);
        let mut d = Dice(seed.wrapping_mul(0x8EBC_6AF0_9C88_C6E3) | 1);
        let notes = seed % 4 == 0;
        let lines = song(&at, &mut d, notes, 14);
        let mut e = sung(&lines);
        let (from, n) = stretch(e.project());
        let n = n.min(60_000);
        let hear = |e: &Engine, from: i64| mix(e, from, n, &mut Dice(seed | 1));
        let (was, mut played) = (hear(&e, from), Vec::new());
        let start = e.project().clone();
        let loud = was.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs())) * 1e-6;
        let mut same = |what: &'static str, got: &[[f32; 2]], want: &[[f32; 2]], near: f32| {
            *tried.entry(what).or_default() += 1;
            if let Some(why) = unlike(got, want, near) {
                panic!("seed {seed}, {what}: {why}, after:\n{}", lines.join("\n"));
            }
        };
        let back = |e: &mut Engine| {
            while *e.project() != start {
                ok(e, "undo");
            }
        };
        let ids: Vec<u32> = start.clips.iter().filter(|c| c.has_audio_file()).map(|c| c.id).collect();
        let tracks: Vec<u32> = start.tracks.iter().map(|t| t.id).collect();
        let beat = |t: i64| format!("{}", t as f64 / 9_600_000.0);
        // Three clips at once on a track, added up in another order, may differ in the last bit.
        let crowd = start.clips.iter().any(|a| start.clips.iter().filter(|b| a.track == b.track && a.start < b.end() && b.start < a.end()).count() > 2);
        let cut_near = if crowd { loud } else { 0.0 };

        for _ in 0..3 {
            let _ = run(&mut e, "undo");
        }
        while !ok(&mut e, "redo").data["redone"].is_null() {}
        same("undo and redo", &hear(&e, from), &was, 0.0);

        // Cut anywhere outside a fade, up to ten times.
        for _ in 0..1 + d.roll(10) {
            let c = e.project().clips[d.roll(e.project().clips.len())].clone();
            let room = c.length - c.fade_in - c.fade_out;
            if c.has_audio_file() && room > 2 {
                let cut = c.start + c.fade_in + 1 + (d.roll(1_000_000) as i64 * (room - 2)) / 1_000_000;
                ok(&mut e, &format!("clip.split #{} {}", c.id, beat(cut)));
            }
        }
        same("cuts", &hear(&e, from), &was, cut_near);
        back(&mut e);

        // Both halves moved are the whole moved.
        if let Some(c) = start.clips.iter().find(|c| c.has_audio_file() && c.fade_in + c.fade_out == 0 && c.length > 2) {
            let by = d.roll(40_000_000) as i64;
            ok(&mut e, &format!("clip.move #{} --by {}", c.id, beat(by)));
            let whole = hear(&e, from);
            ok(&mut e, "undo");
            let r = ok(&mut e, &format!("clip.split #{} {}", c.id, beat(c.start + c.length / 3 + 1)));
            ok(&mut e, &format!("clip.move #{},#{} --by {}", c.id, r.data["created"][0], beat(by)));
            same("halves moved", &hear(&e, from), &whole, loud);
            back(&mut e);
        }

        // A muted track is one that is not there; one solo is all the others muted.
        let t = tracks[d.roll(tracks.len())];
        if !start.tracks.iter().any(|x| x.id == t && x.solo) {
            ok(&mut e, &format!("track.mute #{t} --state on"));
            let muted = hear(&e, from);
            ok(&mut e, &format!("track.remove #{t}"));
            same("mute and remove", &hear(&e, from), &muted, 0.0);
            back(&mut e);
        }
        for x in &tracks {
            ok(&mut e, &format!("track.solo #{x} --state off"));
        }
        let clear = e.project().clone();
        ok(&mut e, &format!("track.solo #{t}"));
        let alone = hear(&e, from);
        ok(&mut e, "undo");
        for x in tracks.iter().filter(|x| **x != t) {
            ok(&mut e, &format!("track.mute #{x} --state on"));
        }
        same("solo", &hear(&e, from), &alone, 0.0);

        // The tracks apart add up to all of them.
        while *e.project() != clear {
            ok(&mut e, "undo");
        }
        let whole = hear(&e, from);
        let mut sum = vec![[0.0f32; 2]; n];
        for t in &tracks {
            ok(&mut e, &format!("track.solo #{t}"));
            for (s, x) in sum.iter_mut().zip(hear(&e, from)) {
                *s = [s[0] + x[0], s[1] + x[1]];
            }
            ok(&mut e, "undo");
        }
        same("tracks apart", &sum, &whole, whole.iter().chain(&sum).flatten().fold(0.0f32, |m, v| m.max(v.abs())) * 4e-6);
        back(&mut e);

        // An effect that is bypassed is one that is not there; one that is taken off leaves nothing.
        ok(&mut e, &format!("fx.add #{t} {}; fx.bypass #{t} 1", d.of(&["reverb", "echo", "delay"])));
        same("bypass", &hear(&e, from), &was, 0.0);
        back(&mut e);

        // Another order of tracks, another order of clips.
        ok(&mut e, &format!("track.move #{t} {}", 1 + d.roll(tracks.len())));
        same("order of tracks", &hear(&e, from), &was, loud);
        back(&mut e);
        if let Some(c) = start.clips.first() {
            ok(&mut e, &format!("edit.cut #{}; edit.paste #{} {} --convert", c.id, c.track, beat(c.start)));
            same("cut and pasted in place", &hear(&e, from), &was, loud);
            back(&mut e);
        }

        // A muted clip is one that is not there.
        if let Some(c) = start.clips.get(d.roll(start.clips.len().max(1))) {
            ok(&mut e, &format!("clip.mute #{}", c.id));
            let muted = hear(&e, from);
            ok(&mut e, &format!("clip.remove #{}", c.id));
            same("clip muted and clip removed", &hear(&e, from), &muted, 0.0);
            back(&mut e);
        }

        // Of clips over each other one is kept: where it lies the song sounds as with the others muted,
        // elsewhere as before. (Not with notes: a key struck in one clip ends the same key of another, and
        // that is heard beyond the clip. Not where a fade was cut, or a sliver under 30 ms went.)
        let near = |c: &Clip| start.clips.iter().filter(|o| o.track == c.track && o.id != c.id && o.start < c.end() && o.end() > c.start).cloned().collect::<Vec<_>>();
        if let Some(c) = start.clips.iter().find(|c| !notes && !near(c).is_empty()) {
            let sliver = |x: i64| x > 0 && (x as f64) < 0.03 * start.tempo_bpm / 60.0 * 9_600_000.0;
            let whole = !near(c).iter().any(|o| sliver(c.start - o.start) || sliver(o.end() - c.end()));
            let r = ok(&mut e, &format!("clip.keep #{}", c.id));
            if whole && r.data["fade_cut"] == false {
                let got = hear(&e, from);
                back(&mut e);
                let others = near(c).iter().map(|o| format!("#{}", o.id)).collect::<Vec<_>>().join(",");
                ok(&mut e, &format!("clip.mute #{} --state off; clip.mute {others}", c.id));
                let [a, b] = [c.start, c.end()].map(|t| (frame(&start, t) - from).clamp(0, n as i64) as usize);
                let want = [&was[..a], &hear(&e, from)[a..b], &was[b..]].concat();
                same("one kept", &got, &want, cut_near);
            }
            back(&mut e);
        }

        // Another tempo and back.
        ok(&mut e, &format!("project.tempo {}; project.tempo {}", d.of(&[33.3, 71.0, 240.0, 999.0]), start.tempo_bpm));
        same("tempo and back", &hear(&e, from), &was, 0.0);
        back(&mut e);

        // Moved by whole minutes, up to ten hours: the same samples, so many minutes later.
        let all = start.clips.iter().map(|c| format!("#{}", c.id)).collect::<Vec<_>>().join(",");
        if !all.is_empty() {
            let minutes = 1 + d.roll(600) as i64;
            ok(&mut e, &format!("clip.move {all} --by {}", minutes as f64 * start.tempo_bpm));
            same("minutes later", &hear(&e, from + minutes * 60 * i64::from(start.sample_rate)), &was, 0.0);
            back(&mut e);
        }

        // Notes moved somewhere, and those same notes back.
        for c in &start.clips {
            let Content::Midi { notes } = &c.content else { continue };
            let (by, up) = (d.roll(9_600_000) as i64 - 4_800_000, d.roll(13) as i64 - 6);
            let there = |sign: i64| format!("notes.move #{} 1-{} --by {} --pitch {}", c.id, notes.len(), beat(by * sign), up * sign);
            if !notes.is_empty() && run(&mut e, &there(1)).is_ok() {
                ok(&mut e, &there(-1));
                same("notes there and back", &hear(&e, from), &was, 0.0);
            }
            back(&mut e);
        }

        // 6 dB on the clips of a track is 6 dB on the track.
        if !notes && !ids.is_empty() {
            let mine: Vec<&_> = start.clips.iter().filter(|c| c.track == t).collect();
            for c in &mine {
                ok(&mut e, &format!("clip.gain #{} {}", c.id, c.gain_db + 6.0));
            }
            let clips = hear(&e, from);
            back(&mut e);
            let g = start.tracks.iter().find(|x| x.id == t).unwrap().gain_db;
            ok(&mut e, &format!("track.gain #{t} {}", g + 6.0));
            same("gain on the clips or the track", &hear(&e, from), &clips, 4.0 * loud);
            back(&mut e);
        }

        // Played, from anywhere and after a jump: what the driver gets is what an export from there holds.
        if n > 10 {
            let [x, y] = [0, 1].map(|_| from + d.roll(n) as i64);
            let s = crate::play::Session::start_with(e.project(), x as u64, &e.sources, Some((&e.rack, Default::default()))).unwrap();
            let mut driver = s.callback();
            for (what, place) in [("played", x), ("played after a jump", y)] {
                if place != x {
                    s.seek(place as u64);
                }
                let got: Vec<[f32; 2]> = crate::play::tests::pull(&s, &mut driver, 9_000).as_chunks::<2>().0.to_vec();
                played.push((what, place, got));
            }
        }
        for (what, place, got) in played.drain(..) {
            same(what, &got, &mix(&e, place, got.len(), &mut d), 0.0);
        }

        // Begun later it is the end of the whole. (Not with notes: one that is held is struck anew.)
        if !notes && n > 10 {
            let x = d.roll(n - 1);
            let late = mix(&e, from + x as i64, n - x, &mut d);
            same("begun later", &late, &was[x..], 0.0);
        }

        // Saved and opened again.
        ok(&mut e, &format!("project.save {}", at.q(&format!("song {seed}"))));
        e.close();
        let mut e = Engine::new();
        ok(&mut e, &format!("project.open {}", at.q(&format!("song {seed}"))));
        same("saved and opened", &hear(&e, from), &was, 0.0);
        e.close();
    }
    assert!(tried.len() >= 17, "only these were tried: {tried:?}");
}

// ---------------------------------------------------------------- faults that were found

/// How loud `n` frames from beat `beat` are in the engine's mix of a song begun at beat `from`.
fn loud(e: &Engine, from: f64, beat: f64, n: usize) -> f32 {
    let f = |b: f64| frame(e.project(), (b * 9_600_000.0) as i64);
    let all = mix(e, f(from), (f(beat) - f(from)) as usize + n, &mut Dice(3));
    all[all.len() - n..].iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// A cut on the grid is not heard, at any tempo and rate. Until 2026-12-28 a quarter of all cuts
/// played one frame twice or left one out, and moved the rest of the clip by it.
#[test]
fn a_cut_plays_every_frame_once() {
    let at = Place::new("cuts");
    for (rate, tempo) in [(48_000, 110.0), (48_000, 133.7), (44_100, 120.0), (44_100, 97.3), (192_000, 20.0)] {
        let mut e = Engine::new();
        ok(&mut e, &format!("project.rate {rate}; project.tempo {tempo}; track.add One; clip.place One 0.25 {}", at.q(&files(&at, rate)[0])));
        let was = mix(&e, 0, 2 * rate as usize, &mut Dice(1));
        for cut in ["0.5", "0.75", "1", "1.25", "0.3333333"] {
            let id = e.project().clips.last().unwrap().id;
            let _ = run(&mut e, &format!("clip.split #1,#{id} {cut}"));
        }
        assert_eq!(unlike(&mix(&e, 0, 2 * rate as usize, &mut Dice(1)), &was, 0.0), None, "{rate} Hz, {tempo} BPM");
    }
}

/// A cut through a fade leaves each part only what is left of it, and the answer says so.
#[test]
fn a_cut_through_a_fade_is_told() {
    let at = Place::new("fade-cut");
    let mut e = Engine::new();
    ok(&mut e, &format!("track.add One; clip.place One 0 {}; clip.fade 1 --in 0.25 --out 0.25", at.q(&files(&at, 48_000)[0])));
    for (line, told) in [("clip.split 1 0.125", true), ("clip.split 1 0.5", false), ("clip.split 1 0.875", true), ("range.split 1 0.5 0.8", true), ("range.delete 1 0.3 0.5", false), ("range.delete 1 0.1 0.5", true)] {
        let r = ok(&mut e, line);
        assert_eq!((r.text.contains("fade was cut"), r.data["fade_cut"].as_bool()), (told, Some(told)), "{line}");
        ok(&mut e, "undo");
    }
}

/// Play, a jump or an export that begins inside a held note sounds it; so does the right half of a
/// clip cut through a note, and a clip whose left edge was moved past the note's start.
#[test]
fn a_held_note_sounds_wherever_the_song_begins() {
    let mut e = Engine::new();
    ok(&mut e, &format!("track.add Keys; instrument.set Keys \"{}\"; clip.add Keys 1 8; note.add 1 60 0 4", crate::rack::test_synth()));
    let ear = |e: &Engine| [(0.0, 2.0), (3.0, 3.0), (3.0, 4.9), (3.0, 5.01), (0.0, 5.01)].map(|(from, beat)| loud(e, from, beat, 500) > 0.1);
    assert_eq!(ear(&e), [true, true, true, false, false], "the note is from beat 1 to 5");
    ok(&mut e, "clip.split 1 3");
    assert_eq!(ear(&e), [true, true, true, false, false], "cut at beat 3");
    let r = ok(&mut e, "clip.notes 2");
    assert_eq!((r.data[0]["start"].as_f64(), r.data[0]["length"].as_f64()), (Some(0.0), Some(2.0)), "{}", r.text);
    ok(&mut e, "undo; clip.trim 1 --start 2");
    assert_eq!(ear(&e), [true, true, true, false, false], "the left edge at beat 2");
    assert_eq!(loud(&e, 0.0, 1.5, 500), 0.0, "nothing before the edge");
    e.close();
}

/// A key struck again while it sounds: the earlier note ends there and the later one lasts as long as
/// it is drawn. Until 2026-12-28 the earlier one's end cut it off.
#[test]
fn a_repeated_note_lasts_as_long_as_it_is_drawn() {
    let mut e = Engine::new();
    ok(&mut e, &format!("track.add Keys; instrument.set Keys \"{}\"; clip.add Keys 0 8; note.add 1 60 0 4; note.add 1 60 2 4", crate::rack::test_synth()));
    assert_eq!([1.0, 3.0, 5.0, 6.01].map(|b| loud(&e, 0.0, b, 500) > 0.1), [true, true, true, false]);
    // The same from two clips.
    ok(&mut e, "note.remove 1 60 2; clip.add Keys 2 4; note.add 2 60 0 4");
    assert_eq!([1.0, 3.0, 5.0, 6.01].map(|b| loud(&e, 0.0, b, 500) > 0.1), [true, true, true, false]);
    // Quantized, a repeated note that the one before now runs into is still there, and so drawn.
    ok(&mut e, "clip.remove 2; note.remove 1 60 0; note.add 1 60 0.4 0.65; note.add 1 60 1.05 0.5; clip.quantize 1 --grid 0.5");
    let r = ok(&mut e, "clip.notes 1");
    let drawn: Vec<(f64, f64)> = r.data.as_array().unwrap().iter().map(|n| (n["start"].as_f64().unwrap(), n["length"].as_f64().unwrap())).collect();
    assert_eq!(drawn, [(0.5, 0.5), (1.0, 0.5)]);
    assert_eq!([0.6, 1.1, 1.4, 1.51].map(|b| loud(&e, 0.0, b, 500) > 0.1), [true, true, true, false]);
    e.close();
}

/// An export says which tracks are not in it and why, before and after it is made; only those that
/// hold something in the exported part. Until 2026-12-28 it said "Exported", whatever was missing.
#[test]
fn an_export_says_what_is_not_in_it() {
    let at = Place::new("left-out");
    let (wav, synth) = (at.q(&files(&at, 48_000)[0]), crate::rack::test_synth());
    let mut e = Engine::new();
    ok(&mut e, &format!("track.add Vox; track.add Bass; track.add Keys; track.add Sketch; clip.place Vox 0 {wav}; clip.place Bass 0 {wav}; clip.place Bass 16 {wav}"));
    ok(&mut e, &format!("clip.add Keys 4 4; note.add 4 60 1 1; clip.add Sketch 0 4; note.add 5 60 0 1; instrument.set Keys \"{synth}\"; project.save {}", at.q("Song")));
    let told = |e: &mut Engine, part: &str| -> Vec<String> {
        let before = ok(e, &format!("project.export_check {part}")).data["left_out"].clone();
        let r = ok(e, &format!("project.export {} --replace {part}", at.q("mix.wav")));
        assert_eq!(r.data["left_out"], before, "{part}");
        let left: Vec<String> = before.as_array().unwrap().iter().map(|l| format!("{} {} {}", l["track"], l["name"].as_str().unwrap(), l["why"].as_str().unwrap())).collect();
        assert_eq!((r.text.contains("Not in the file"), r.text.contains("W5040")), (!left.is_empty(), left.iter().any(|l| l.contains("not loaded"))), "{}", r.text);
        left
    };
    assert_eq!(told(&mut e, ""), [""; 0], "notes without an instrument were never heard: nobody misses them");
    ok(&mut e, "track.mute Bass");
    assert_eq!(told(&mut e, ""), ["2 Bass muted"]);
    assert_eq!(told(&mut e, "--start 4 --end 8"), [""; 0], "nothing of it lies there");
    ok(&mut e, "track.solo Vox");
    assert_eq!(told(&mut e, ""), ["2 Bass muted", "3 Keys not soloed"]);
    assert_eq!(told(&mut e, "--end 5"), ["2 Bass muted"], "its first note is at beat 5");
    // Muted clips: said once for a track, whatever else is muted there.
    ok(&mut e, "track.solo Vox --state off; track.mute Bass --state off; clip.mute 1,2,5");
    assert_eq!(told(&mut e, ""), ["1 Vox muted clips", "2 Bass muted clips"], "and still nobody misses the notes without an instrument");
    assert_eq!(told(&mut e, "--start 4"), [""; 0], "none of them lies there");
    ok(&mut e, "track.mute Vox");
    assert_eq!(told(&mut e, ""), ["1 Vox muted clips", "2 Bass muted clips"], "nothing on it would be heard with the track unmuted");
    ok(&mut e, "clip.mute 1,2,3,4,5");
    let nothing = run(&mut e, &format!("project.export {} --replace", at.q("mix.wav"))).expect_err("all clips muted");
    assert!(nothing.message.contains("Vox (muted clips), Bass (muted clips), Keys (muted clips)"), "{nothing}");
    ok(&mut e, "clip.mute 1,2,3,4,5 --state off; track.mute Vox --state off");
    ok(&mut e, "track.mute Vox; track.mute Keys; clip.remove 2,3");
    let nothing = run(&mut e, &format!("project.export {} --replace", at.q("mix.wav"))).expect_err("all muted");
    assert!(nothing.message.contains("Vox (muted), Keys (muted)"), "{nothing}");
    e.close();

    // The same project on a computer without the plugin.
    let file = at.0.join("Song/Song.crucible");
    let text = std::fs::read_to_string(&file).unwrap();
    let class = text.split("\"class_id\"").nth(1).unwrap().split('"').nth(1).unwrap().to_string();
    std::fs::write(&file, text.replace(&class, "00000000000000000000000000000000")).unwrap();
    let mut e = Engine::new();
    ok(&mut e, &format!("project.open {} --discard", at.q("Song")));
    assert_eq!(told(&mut e, ""), [format!("3 Keys {synth} is not loaded")]);
    ok(&mut e, "track.mute Keys");
    assert_eq!(told(&mut e, ""), ["3 Keys muted"], "one reason is enough");

    // One that fails on the way.
    ok(&mut e, &format!("project.new --discard; track.add Keys; instrument.set Keys \"{synth}\"; clip.add Keys 0 4; note.add 1 60 0 1; note.add 1 124 2 0.5"));
    let r = ok(&mut e, &format!("project.export {} --replace", at.q("mix.wav")));
    assert!(r.data["failed"][0].as_str().is_some_and(|f| f.contains("'Keys' failed")) && r.text.contains("W5040"), "{}", r.text);
    ok(&mut e, "note.remove 1 124 2");
    assert_eq!(ok(&mut e, &format!("project.export {} --replace", at.q("mix.wav"))).data["failed"], serde_json::json!([]));
    e.close();
}

/// Plugins hear the song's own tempo, time and place, from a clip as from an export of its middle.
/// (What the test instrument says it was told: see its keys 125 and 126.)
#[test]
fn an_instrument_follows_the_song() {
    let mut e = Engine::new();
    ok(&mut e, &format!("project.tempo 90; project.signature 6 8; track.add Keys; instrument.set Keys \"{}\"; clip.add Keys 0 64; note.add 1 126 0 32; note.add 1 125 32 32", crate::rack::test_synth()));
    let hear = |e: &Engine, beat: i64| mix(e, frame(e.project(), beat * 9_600_000), 1, &mut Dice(1))[0];
    let near = |a: [f32; 2], b: [f32; 2]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6);
    for (beat, want) in [(0, [0.09, 0.0]), (12, [0.09, 0.012]), (31, [0.09, 0.031]), (40, [6.0 / 32.0, 0.5])] {
        let got = hear(&e, beat);
        assert!(near(got, want), "beat {beat}: {got:?}, not {want:?}");
    }
    e.close();
}
