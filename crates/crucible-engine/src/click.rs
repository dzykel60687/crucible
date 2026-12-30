//! The metronome and the bar that is counted in before a take (Q31).
//!
//! The click is for the ears alone: it is added to what the device gets as the very last thing, after
//! Peak, the clip light and the meters have looked (`play.rs`, `Stage`). No effect hears it, and an export
//! never runs this code.
//!
//! A beat is one of the time signature's lower number (6/8 has six), counted from the start of the song like
//! the grid. It lies on the frame the project puts it on (`crucible_project::frame_of`), worked out for
//! the very frames that are handed over, so a new tempo, a jump and the loop's turn need nothing of their own.
//!
//! How loud it is and whether a bar is counted in are remembered on this computer (`metronome.json`, beside
//! `audio-output.json`). Whether it is on is not: each start begins with it off.
//!
//! Portability: no OS-specific code.

use crate::command::{Args, Kind, Reply, Spec, opt};
use crate::{Effect, Engine};
use crucible_diagnostics::{self as diag, Code, DawError};
use crucible_project::PPQ;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

/// The levels it can have, in dB full scale, and the one it has at first ("Normal").
const LEVELS: (f64, f64) = (-30.0, 0.0);
const LEVEL: f64 = -12.0;
/// How long one click sounds.
pub(crate) const RINGS_MS: f64 = 40.0;

pub(crate) static SPECS: &[Spec<Engine>] = &[Spec {
    name: "transport.metronome",
    args: &[
        opt("state", Kind::Choice(crate::ON_OFF), "on or off"),
        opt("level", Kind::Number, "how loud, -30 to 0 dB full scale (at first -12)"),
        opt("count-in", Kind::Bool, "count one bar before a take that begins from a stop"),
    ],
    help: "Show or set the metronome: a click on every beat while the song plays. Only the ears get it, never an export or a meter.",
    effect: Effect::System,
    run: transport_metronome,
}];

// ---------------------------------------------------------------- what the engine and the callback share

pub(crate) struct Metro {
    on: AtomicBool,
    /// The level in dB as the person set it (f64 bits), and as the callback multiplies by it (f32 bits).
    level: AtomicU64,
    gain: AtomicU32,
    /// The time signature: beats << 8 | unit.
    meter: AtomicU32,
    count_in: AtomicBool,
}

impl Metro {
    /// Off, and otherwise as this computer remembers it.
    pub(crate) fn new() -> Metro {
        let (level, count_in) = load(settings_file().as_deref());
        let m = Metro { on: AtomicBool::new(false), level: AtomicU64::new(0), gain: AtomicU32::new(0), meter: AtomicU32::new(4 << 8 | 4), count_in: AtomicBool::new(count_in) };
        m.set_level(level);
        m
    }
    pub(crate) fn is_on(&self) -> bool {
        self.on.load(Relaxed)
    }
    pub(crate) fn counts_in(&self) -> bool {
        self.count_in.load(Relaxed)
    }
    fn level(&self) -> f64 {
        f64::from_bits(self.level.load(Relaxed))
    }
    fn set_level(&self, db: f64) {
        self.level.store(db.to_bits(), Relaxed);
        self.gain.store((crucible_dsp::math::db_to_gain(db) as f32).to_bits(), Relaxed);
    }
    pub(crate) fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Relaxed))
    }
    pub(crate) fn meter(&self) -> u32 {
        self.meter.load(Relaxed)
    }
    pub(crate) fn set_meter(&self, [beats, unit]: [u8; 2]) {
        self.meter.store(u32::from(beats) << 8 | u32::from(unit), Relaxed);
    }
    pub(crate) fn json(&self) -> serde_json::Value {
        json!({ "on": self.is_on(), "level": self.level(), "count_in": self.counts_in() })
    }
}

/// Ticks from one beat of the time signature to the next: a whole number for every one there is.
pub(crate) fn beat_ticks(unit: u8) -> i64 {
    PPQ * 4 / i64::from(unit.max(1))
}

// ---------------------------------------------------------------- the callback's half

/// The two sounds, and what is sounding now.
pub(crate) struct Click {
    /// The first beat of a bar, and the others.
    sound: [Vec<f32>; 2],
    /// Which of the two, and its next sample; below 0 it begins later in this buffer. Beats can be 7.5 ms
    /// apart (999 BPM, x/32): six sound at once then, and 25 begin in the largest buffer there is.
    voices: [Option<(u8, i32)>; 40],
}

impl Click {
    /// Makes the sounds by formula, at the device's rate. Allocates: outside the callback.
    pub(crate) fn new(rate: f64) -> Click {
        use std::f64::consts::{PI, TAU};
        let make = |hz: f64, loud: f64| -> Vec<f32> {
            let n = (RINGS_MS / 1000.0 * rate) as usize;
            let (rise, fall) = (0.0005 * rate, 0.002 * rate);
            let shape = |k: f64| {
                let edge = |x: f64| 0.5 - 0.5 * (PI * x.clamp(0.0, 1.0)).cos();
                edge(k / rise) * edge((n as f64 - 1.0 - k) / fall) * (-(k - rise).max(0.0) / (0.008 * rate)).exp()
            };
            let mut x: Vec<f64> = (0..n).map(|k| (TAU * hz * k as f64 / rate).sin() * shape(k as f64)).collect();
            let peak = x.iter().fold(0.0f64, |m, v| m.max(v.abs()));
            x.iter_mut().for_each(|v| *v *= loud / peak);
            x.into_iter().map(|v| v as f32).collect()
        };
        Click { sound: [make(1_600.0, 1.0), make(1_067.0, crucible_dsp::math::db_to_gain(-4.0))], voices: [None; 40] }
    }

    /// The beats among the `frames` frames of the song that begin at frame `at`, which are handed over
    /// `offset` frames into this buffer. `at` is below 0 in a count before the start of the song. `fpt`:
    /// frames a tick; `meter` as `Metro` has it. Real-time safe, as is `play`.
    pub(crate) fn beats(&mut self, offset: usize, at: i64, frames: usize, fpt: f64, meter: u32) {
        let (beats, tpb) = (i64::from((meter >> 8).max(1)), beat_ticks(meter as u8));
        let mut k = (at as f64 / (tpb as f64 * fpt)).floor() as i64 - 1;
        loop {
            let frame = crucible_project::frame_of(k * tpb, fpt);
            if frame >= at + frames as i64 {
                return;
            }
            if frame >= at {
                let voice = (u8::from(k.rem_euclid(beats) != 0), -((offset as i64 + frame - at) as i32));
                // A free one; or the one that has sounded for longest.
                let slot = self.voices.iter_mut().max_by_key(|v| v.map_or(i32::MAX, |v| v.1));
                *slot.expect("there are forty") = Some(voice);
            }
            k += 1;
        }
    }

    /// Add what sounds to the buffer, the same to both ears.
    pub(crate) fn play(&mut self, buf: &mut [f32], gain: f32) {
        let frames = (buf.len() / 2) as i32;
        for v in &mut self.voices {
            let Some((which, place)) = v else { continue };
            let sound = &self.sound[usize::from(*which)];
            let from = (*place).max(0) as usize;
            let out = &mut buf[2 * (-*place).clamp(0, frames) as usize..];
            for (o, x) in out.as_chunks_mut::<2>().0.iter_mut().zip(&sound[from.min(sound.len())..]) {
                o[0] += x * gain;
                o[1] += x * gain;
            }
            *place += frames;
            if *place >= sound.len() as i32 {
                *v = None;
            }
        }
    }
}

// ---------------------------------------------------------------- what this computer remembers

/// `None` in the engine's own tests: they run side by side and share one folder, and one that turned the
/// count-in on would have every other test's take counted in.
fn settings_file() -> Option<PathBuf> {
    if cfg!(test) { None } else { Some(diag::data_dir()?.join("metronome.json")) }
}

/// The level and whether to count in. Whatever is missing or damaged is as at first.
fn load(file: Option<&Path>) -> (f64, bool) {
    let Some(file) = file else { return (LEVEL, !cfg!(test)) };
    let v: serde_json::Value = std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    (v["level"].as_f64().map_or(LEVEL, |l| l.clamp(LEVELS.0, LEVELS.1)), v["count_in"].as_bool().unwrap_or(true))
}

fn save(file: Option<&Path>, m: &Metro) -> Result<(), DawError> {
    let Some(file) = file else { return Ok(()) };
    let fail = |e: std::io::Error| DawError::new(Code::FileWrite, format!("{}: {e}; the metronome is set for this session only", file.display()));
    if let Some(dir) = file.parent() {
        diag::files::create_dir_all(dir).map_err(fail)?;
    }
    diag::files::save(file, json!({ "level": m.level(), "count_in": m.counts_in() }).to_string().as_bytes()).map_err(fail)
}

fn transport_metronome(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let m = &e.metro;
    if let Some(db) = a.number("level") {
        crate::range("level", db, LEVELS.0, LEVELS.1, " dB")?;
        m.set_level(db);
    }
    if let Some(on) = a.flag("count-in") {
        m.count_in.store(on, Relaxed);
    }
    if let Some(state) = a.text("state") {
        m.on.store(state == "on", Relaxed);
    }
    if (a.number("level").is_some() || a.flag("count-in").is_some())
        && let Err(err) = save(settings_file().as_deref(), m)
    {
        diag::warn(err.code, &err.message);
    }
    let text = format!("Metronome {}, {} dB, {}", if m.is_on() { "on" } else { "off" }, m.level(), if m.counts_in() { "one bar before recording" } else { "no bar before recording" });
    Ok(Reply::new(text, m.json()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chaos::{Dice, Place, ok, run};
    use crucible_project::Project;

    /// Beat for beat where the project puts it, to the sample, whatever the driver asks for at a time; the
    /// first of the bar is the high one, and clicks that overlap add up.
    #[test]
    fn a_click_falls_on_every_beat_to_the_sample() {
        let mut d = Dice(77);
        for rate in [44_100u32, 48_000, 96_000] {
            for tempo_bpm in [60.0, 120.0, 133.33, 999.0] {
                for sign in [[4u8, 4u8], [3, 4], [6, 8], [7, 8], [5, 32]] {
                    let p = Project { sample_rate: rate, tempo_bpm, time_signature: sign, ..Project::default() };
                    let (fpt, m) = (p.frames_per_tick(), Metro::new());
                    m.set_meter(sign);
                    let mut c = Click::new(f64::from(rate));
                    let frames = (rate as usize).min(40 * (beat_ticks(sign[1]) as f64 * fpt) as usize);
                    let mut want = vec![0.0f32; frames];
                    for k in 0.. {
                        let at = p.frame_at(k * beat_ticks(sign[1])) as usize;
                        if at >= frames {
                            break;
                        }
                        let sound = &c.sound[usize::from(k % i64::from(sign[0]) != 0)];
                        want[at..].iter_mut().zip(sound).for_each(|(w, x)| *w += x);
                    }
                    let (mut got, sizes) = (Vec::new(), [1usize, 7, 64, 480, 1_025, 8_192]);
                    while got.len() < 2 * frames {
                        let n = d.of(&sizes).to_owned().min(frames - got.len() / 2);
                        let mut buf = vec![0.0f32; 2 * n];
                        // Two stretches in one buffer, as at the loop's turn.
                        let (at, cut) = ((got.len() / 2) as i64, d.roll(n + 1));
                        c.beats(0, at, cut, fpt, m.meter());
                        c.beats(cut, at + cut as i64, n - cut, fpt, m.meter());
                        c.play(&mut buf, 1.0);
                        got.extend(buf);
                    }
                    for (k, w) in want.iter().enumerate() {
                        let g = [got[2 * k], got[2 * k + 1]];
                        assert!((g[0] - w).abs() < 1e-5 && g[0] == g[1], "{rate} Hz, {tempo_bpm} BPM, {sign:?}: frame {k} is {g:?}, not {w}");
                    }
                }
            }
        }
    }

    /// The sounds: as loud as they say, no step at either end, over in 40 ms.
    #[test]
    fn a_click_begins_and_ends_in_silence() {
        for rate in [44_100.0, 48_000.0, 192_000.0] {
            let c = Click::new(rate);
            for (x, loud) in c.sound.iter().zip([1.0f32, 0.631]) {
                let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                assert!((peak - loud).abs() < 1e-3, "{peak}, not {loud}");
                assert_eq!(x.len(), (0.04 * rate) as usize);
                assert!(x[0].abs() < 1e-6 && x[x.len() - 1].abs() < 1e-6, "{} .. {}", x[0], x[x.len() - 1]);
            }
        }
    }

    /// The count before the song: beats below 0 have the accents of the bar they lie in.
    #[test]
    fn beats_before_the_song_have_their_place_in_the_bar() {
        let p = Project::default();
        let (fpt, m) = (p.frames_per_tick(), 3 << 8 | 4);
        let mut c = Click::new(48_000.0);
        let beat = p.frame_at(PPQ);
        for (k, high) in [(-4, false), (-3, true), (-2, false), (-1, false), (0, true)] {
            c.voices = [None; 40];
            c.beats(0, k * beat, 1, fpt, m);
            assert_eq!(c.voices.iter().flatten().collect::<Vec<_>>(), [&(u8::from(!high), 0)], "beat {k}");
        }
    }

    /// The level and the count-in are there again in the next session; damage gives what is at first, each
    /// value by itself; and a disk that is full costs only the remembering.
    #[test]
    fn what_was_set_is_there_the_next_time() {
        use crucible_diagnostics::files::faults;
        let at = Place::new("metronome");
        let file = at.0.join("deeper/metronome.json");
        assert_eq!(load(Some(&file)), (-12.0, true), "at first");
        let m = Metro::new();
        assert_eq!((m.is_on(), m.level(), m.counts_in()), (false, -12.0, false), "a test's own engine reads no file, and counts nothing in");
        m.set_level(-18.0);
        save(Some(&file), &m).unwrap();
        assert_eq!(load(Some(&file)), (-18.0, false));
        for (text, want) in [("", (-12.0, true)), ("{", (-12.0, true)), ("[1]", (-12.0, true)), (r#"{"level":"loud","count_in":false}"#, (-12.0, false)), (r#"{"level":-400}"#, (-30.0, true)), (r#"{"level":1e300,"count_in":3}"#, (0.0, true))] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(load(Some(&file)), want, "{text}");
        }
        std::fs::write(&file, r#"{"level":-6.0,"count_in":true}"#).unwrap();
        faults::start(1, 112);
        let err = save(Some(&file), &m).unwrap_err();
        faults::stop();
        assert_eq!(err.code, Code::FileWrite);
        assert_eq!(load(Some(&file)), (-6.0, true), "what was there is there still");
    }

    /// What the command answers; nothing in the song changes, and nothing can be undone.
    #[test]
    fn the_metronome_command_says_what_it_did() {
        let mut e = Engine::new();
        let first = e.project().clone();
        assert_eq!(ok(&mut e, "transport.metronome").text, "Metronome off, -12 dB, no bar before recording");
        let r = ok(&mut e, "transport.metronome on --level -6 --count-in on");
        assert_eq!((r.text.as_str(), &r.data), ("Metronome on, -6 dB, one bar before recording", &json!({ "on": true, "level": -6.0, "count_in": true })));
        assert_eq!(e.sync(None)["metronome"], r.data);
        for line in ["transport.metronome --level 1", "transport.metronome --level -31", "transport.metronome --level nan", "transport.metronome maybe"] {
            assert!(run(&mut e, line).is_err(), "{line}");
        }
        assert_eq!(ok(&mut e, "transport.metronome --state off").data, json!({ "on": false, "level": -6.0, "count_in": true }));
        assert!(*e.project() == first && !e.is_dirty() && e.undo.is_empty());
        ok(&mut e, "transport.metronome on; project.new");
        assert!(e.metro.is_on(), "the metronome is the session's, not the song's");
    }
}
