//! Audio files and the offline mix: import, place, waveform peaks, render, export.
//!
//! Rules from `docs/04-audio-quality.md` this file keeps:
//! - **Unity is exact.** 0 dB and centre pan multiply by exactly 1.0, so a lone clip at unity
//!   exports the same samples it imported (the null test).
//! - **No silent resampling.** A file at another sample rate is refused with E5017 unless the
//!   person agrees to convert it (`--convert`; the window asks). A converted clip says so.
//! - **No hidden processing.** Dither only when the user exports 16-bit with it on (the default
//!   there, shown in the reply); no limiter, no normalising. Overs are clipped in fixed-point files
//!   and reported (W5020), never squashed.
//! - **One render path.** `render` mixes one block and gets each clip's samples through a
//!   callback: from files during export, from a disk thread's buffers during playback (M2).
//!
//! Where the sound comes from while mixing (2026-11-25, D-039):
//! - A WAV at the project's rate is streamed from disk in blocks, never loaded whole.
//! - Anything else (MP3, FLAC, or a file at another rate) is decoded, and converted to the
//!   project's rate if needed, once, into memory (`Sources`), and played from there. The file in
//!   the project folder stays exactly as it was imported. Memory: about 23 MB per stereo minute
//!   at 48 kHz, four times that at 192 kHz.
//!
//! Conversion: rubato's FFT resampler, in 64-bit floating point, one channel at a time. The
//! rates Crucible offers all have exact ratios, which is what that resampler is made for.
//!
//! Pan law (D-030, proposed): balance. Centre passes both channels unchanged; turning toward one
//! side fades the other with a cosine, reaching silence at the hard side. Nothing is boosted.
//!
//! Imported files are used where they are, never copied or changed (D-049, Dzyan 2026-11-29, as
//! Reaper does); a clip names its file by full path. Until then every import was copied into the
//! project's `audio` folder. Save as can copy the files into the project's folder
//! (`--copy-audio`), for taking a project to another machine. A file that is not there plays as
//! silence and is shown as missing; `audio.locate` points the project at where it went. Placing
//! a file on a track (`clip.place`) is an ordinary journaled edit, so crash recovery works.
//!
//! A file that is changed, removed or put back while the project is open is noticed at the next
//! Play, export or import (`refresh`, 2026-12-22). In playback a file that cannot be used silences
//! its own clips and nothing else; an export names it and refuses.
//!
//! Portability: std file I/O, `wav.rs` and `hound` (reading and writing WAV) and `symphonia` (MP3,
//! FLAC), all pure Rust. No OS-specific code.

use super::{Engine, REPLACE, already_there, clean_name, same_file};
use crate::command::{Args, Kind, Reply, Spec, opt, req};
use crate::Effect;
use crate::wav::Wav;
use crucible_diagnostics::{self as diag, Code, DawError};
use crucible_project::{Clip, Content, Look, Project, look};
use serde_json::json;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Peak resolution for waveforms: one value per this many frames (5.3 ms at 48 kHz).
const FRAMES_PER_PEAK: usize = 256;
/// The waveform outline's byte for full scale: bytes go to 255, +6 dBFS, so the window can mark
/// where a loud file goes over the ceiling even with its track turned down (2026-11-29).
const PEAK_FULL: f32 = 127.5;
const BLOCK: usize = 4096;

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "audio.import",
        args: &[req("file", Kind::Text, "path to a WAV, MP3 or FLAC file"), opt("convert", Kind::Bool, "agree to convert it to the project's rate if it has another one")],
        help: "Check a WAV, MP3 or FLAC file for the project; it is used where it is, never copied. Then clip.place with the path it reports.",
        effect: Effect::File,
        run: audio_import,
    },
    Spec {
        name: "clip.place",
        args: &[
            req("track", Kind::Track, "a track: name, position or id"),
            req("at", Kind::Number, "position in beats from the song start"),
            req("source", Kind::Text, "the audio file: its full path, as audio.import reported it, or one relative to the project's folder"),
            opt("name", Kind::Text, "clip name (default: the file name)"),
            opt("convert", Kind::Bool, "agree to convert it to the project's rate if it has another one"),
        ],
        help: "Put an imported audio file on a track as a new clip, full length.",
        effect: Effect::Edit,
        run: clip_place,
    },
    Spec {
        name: "audio.peaks",
        args: &[req("source", Kind::Text, "the audio file, as a clip names it")],
        help: "Waveform outline of an imported file: one 0-255 level per 256 frames, base64.",
        effect: Effect::Read,
        run: audio_peaks,
    },
    Spec {
        name: "audio.locate",
        args: &[
            req("missing", Kind::Text, "the missing file, as the project names it"),
            req("file", Kind::Text, "where that file is now"),
        ],
        help: "A file the project uses has moved: use it from where it is now. Other missing files found in that same folder are used from there too. It must be the same recording (length and rate).",
        effect: Effect::Edit,
        run: audio_locate,
    },
    Spec {
        name: "project.export",
        args: &[
            req("file", Kind::Text, "where to write it: a .wav file, or .mp3 for an MP3 (320 kbps)"),
            opt("bits", Kind::Choice(&["16", "24", "32f"]), "WAV: 16, 24 (default) or 32f (32-bit float)"),
            opt("rate", Kind::Int, "sample rate to write: 44100, 48000, 88200, 96000, 176400 or 192000 (default: the project's; MP3 at most 48000)"),
            opt("dither", Kind::Choice(&["on", "off"]), "TPDF dither for 16-bit (default on there; ignored otherwise)"),
            opt("start", Kind::Number, "from this beat (default 0)"),
            opt("end", Kind::Number, "to this beat (default: the end of the last audible clip)"),
            REPLACE,
        ],
        help: "Render the mix offline to a stereo WAV or MP3: clip gain and fades, track gain, pan, mute, solo, master. At the project rate unless --rate converts it. Refuses to write over a file that is there unless --replace.",
        effect: Effect::File,
        run: project_export,
    },
];

// ---------------------------------------------------------------- files

pub(crate) struct Info {
    pub frames: u64,
    pub rate: u32,
    pub channels: u16,
    pub kind: String,
    /// The frames its header promises, where the file holds fewer: it was cut short.
    pub promised: Option<u64>,
}

pub(crate) fn unreadable(path: &Path, why: impl std::fmt::Display) -> DawError {
    DawError::new(Code::AudioFileUnreadable, format!("{}: {why}", path.display()))
}

/// Header facts of a WAV file: length, rate, channels, format. Clips are mono or stereo; impulse
/// responses for IR Reverb may also have four channels (true stereo), and `open_clip` refuses those.
pub(crate) fn info(path: &Path) -> Result<Info, DawError> {
    let w = Wav::open(path)?;
    Ok(Info { frames: w.frames, rate: w.rate, channels: w.channels as u16, kind: w.kind().to_string(), promised: w.promised })
}

/// A whole impulse response, one buffer per channel. IRs are short, so reading it all is fine;
/// longer than 30 s is refused rather than quietly eating memory.
pub(crate) fn read_ir(path: &Path) -> Result<(Vec<Vec<f32>>, u32), DawError> {
    let i = info(path)?;
    if i.frames as f64 / f64::from(i.rate) > 30.0 {
        return Err(DawError::new(Code::EffectRefused, format!("{}: {:.0} s is too long for an impulse response (30 s at most)", path.display(), i.frames as f64 / f64::from(i.rate))));
    }
    read_wav(path)
}

/// An impulse response at the project's `rate`: converted if the file is at another (review
/// D2; the caller has the person's yes). A convolution adds up one product per IR sample, so the
/// same reverb at twice the rate has twice the samples and would be twice as loud: the converted
/// IR is scaled by `file rate / rate`, which keeps the sound the same (test
/// `an_impulse_response_at_another_rate_sounds_the_same_converted`).
pub(crate) fn read_ir_at(path: &Path, rate: u32) -> Result<Vec<Vec<f32>>, DawError> {
    let (ch, from) = read_ir(path)?;
    if from == rate {
        return Ok(ch);
    }
    let k = (f64::from(from) / f64::from(rate)) as f32;
    ch.iter()
        .map(|c| convert_channel(c, from, rate).map(|mut v| {
            v.iter_mut().for_each(|s| *s *= k);
            v
        }))
        .collect()
}

/// Every channel of a WAV file, as floats, and its rate.
fn read_wav(path: &Path) -> Result<(Vec<Vec<f32>>, u32), DawError> {
    let mut w = Wav::open(path)?;
    let (ch, rate, frames) = (w.channels, w.rate, w.frames);
    let mut out = vec![Vec::with_capacity(frames as usize); ch];
    let mut at = 0;
    while at < frames {
        let x = w.read(at, 65_536)?;
        at += (x.len() / ch) as u64;
        for (c, o) in out.iter_mut().enumerate() {
            o.extend(x.iter().skip(c).step_by(ch));
        }
    }
    Ok((out, rate))
}

/// A WAV as a clip plays it: mono or stereo.
fn open_clip(path: &Path) -> Result<Wav, DawError> {
    let w = Wav::open(path)?;
    if w.channels > 2 {
        return Err(unreadable(path, format!("{} channels: an impulse response for IR Reverb, not a clip", w.channels)));
    }
    Ok(w)
}

/// Audio held in memory at the project's rate, shared by every clip that plays it.
pub(crate) struct Decoded {
    /// The file's name in the audio folder, for the log.
    pub name: String,
    /// One buffer per channel (one or two), at the project's rate.
    pub ch: Vec<Vec<f32>>,
    /// What the file itself is: its rate, its length in its own frames, its format.
    pub file_rate: u32,
    pub file_frames: u64,
    pub kind: String,
}

impl Decoded {
    pub(crate) fn frames(&self) -> u64 {
        self.ch[0].len() as u64
    }
    pub(crate) fn megabytes(&self) -> f64 {
        (self.ch.len() * self.ch[0].len() * 4) as f64 / 1_048_576.0
    }
}

/// Where a clip's sound comes from while mixing.
#[derive(Clone)]
pub(crate) enum Src {
    /// A WAV at the project's rate, streamed from disk.
    File(PathBuf),
    /// Decoded or converted into memory.
    Memory(Arc<Decoded>),
}

impl Src {
    pub(crate) fn name(&self) -> String {
        match self {
            Src::File(p) => p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned()),
            Src::Memory(d) => format!("{} (in memory)", d.name),
        }
    }
}

/// Reads a clip's sound: from a WAV on disk, or from memory.
pub(crate) enum Reader {
    Wav(Wav),
    Memory(Arc<Decoded>),
}

impl Reader {
    pub(crate) fn open(src: &Src) -> Result<Reader, DawError> {
        Ok(match src {
            Src::File(p) => Reader::Wav(open_clip(p)?),
            Src::Memory(d) => Reader::Memory(d.clone()),
        })
    }

    /// Frames starting at `from` into `l` and `r`; mono fills both; past the end, silence.
    pub(crate) fn read(&mut self, from: u64, l: &mut [f32], r: &mut [f32]) -> Result<(), DawError> {
        match self {
            Reader::Wav(w) => w.read_stereo(from, l, r),
            Reader::Memory(d) => {
                let (a, b) = (&d.ch[0], d.ch.get(1).unwrap_or(&d.ch[0]));
                let start = (from as usize).min(a.len());
                let n = l.len().min(a.len() - start);
                l[..n].copy_from_slice(&a[start..start + n]);
                r[..n].copy_from_slice(&b[start..start + n]);
                l[n..].fill(0.0);
                r[n..].fill(0.0);
                Ok(())
            }
        }
    }
}

/// The frames of a WAV at `rate` with one or two channels: one that plays straight from disk.
/// `None` for anything else.
pub(crate) fn plain_wav(path: &Path, rate: u32) -> Option<u64> {
    open_clip(path).ok().filter(|w| w.rate == rate).map(|w| w.frames)
}

/// Every channel of a WAV, MP3 or FLAC file, its rate, and its format in words.
fn load_whole(path: &Path) -> Result<(Vec<Vec<f32>>, u32, String), DawError> {
    if !path.is_file() {
        return Err(DawError::new(Code::AudioMissing, path.display().to_string()));
    }
    let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "wav" || ext == "wave" {
        let i = info(path)?;
        if i.channels > 2 {
            return Err(unreadable(path, format!("{} channels: an impulse response for IR Reverb, not a clip", i.channels)));
        }
        let (ch, rate) = read_wav(path)?;
        Ok((ch, rate, format!("{} WAV", i.kind)))
    } else {
        decode_file(path)
    }
}

/// The one rate converter, for import and export: rubato's FFT resampler in 64-bit floating
/// point with each 4096-frame chunk in a single FFT, which gives its sharpest filter. Measured
/// 2026-12-03 between 44.1, 48, 96 and 192 kHz: flat to 0.001 dB up to 23 kHz, error and
/// leftovers from above the new Nyquist near -150 dB. `Fft::new` cuts the chunk into 256-frame
/// pieces to keep a live stream's delay low; a file has no use for that, and it cost 15 dB at
/// 20 kHz from 192 to 48 kHz.
fn resampler(from: u32, to: u32, channels: usize) -> Result<rubato::Fft<f64>, String> {
    rubato::Fft::new_custom(from as usize, to as usize, 4096, 1, channels, rubato::WindowFunction::BlackmanHarris2, rubato::FixedSync::Input)
        .map_err(|e| e.to_string())
}

/// Convert one channel from `from` Hz to `to` Hz (`resampler`), a chunk at a time, its start-up
/// delay trimmed, its length the exact ratio rounded up.
fn convert_channel(x: &[f32], from: u32, to: u32) -> Result<Vec<f32>, DawError> {
    use rubato::audioadapter_buffers::direct::SequentialSlice;
    use rubato::{Indexing, Resampler};
    let fail = |e: String| DawError::new(Code::ConvertFailed, format!("{from} Hz to {to} Hz: {e}"));
    let mut rs = resampler(from, to, 1).map_err(fail)?;
    // In whole numbers, so a clip's length counted elsewhere (`project.tempo`) is the same.
    let expected = crucible_project::frames_at(x.len() as u64, from, to) as usize;
    let mut skip = rs.output_delay();
    let (mut inbuf, mut outbuf) = (vec![0.0f64; rs.input_frames_max()], vec![0.0f64; rs.output_frames_max()]);
    let mut out = Vec::with_capacity(expected);
    let mut pos = 0;
    while out.len() < expected {
        let need = rs.input_frames_next();
        let n = need.min(x.len() - pos);
        for (d, s) in inbuf[..n].iter_mut().zip(&x[pos..pos + n]) {
            *d = f64::from(*s);
        }
        pos += n;
        let input = SequentialSlice::new(&inbuf[..need], 1, need).map_err(|e| fail(e.to_string()))?;
        let cap = outbuf.len();
        let mut output = SequentialSlice::new_mut(&mut outbuf[..], 1, cap).map_err(|e| fail(e.to_string()))?;
        let idx = Indexing { partial_len: (n < need).then_some(n), ..Default::default() };
        let (_, made) = rs.process_into_buffer(&input, &mut output, Some(&idx)).map_err(|e| fail(e.to_string()))?;
        let dropped = skip.min(made);
        skip -= dropped;
        out.extend(outbuf[dropped..made].iter().take(expected - out.len()).map(|v| *v as f32));
    }
    Ok(out)
}

/// File and rate to the sound held for them.
type Held_ = std::collections::HashMap<(PathBuf, u32), Arc<Decoded>>;


/// How long Play and an export wait to hear how the project's files are. A disk says at once; a
/// network share that has gone away takes half a minute.
const LOOK_WAIT: std::time::Duration = std::time::Duration::from_millis(400);

/// Sounds held in memory, by file and rate, and how each file the project names looked when last
/// looked at. Shared between the engine and the mixers it builds; the sound is kept until another
/// project is opened, so undoing a removed clip does not decode it again.
#[derive(Clone, Default)]
pub(crate) struct Sources {
    held: Arc<Mutex<Held_>>,
    looks: Arc<Mutex<std::collections::HashMap<String, Look>>>,
    /// The drives and shares `look_within` is still asking, and the files found changed that it has
    /// not told of yet.
    asked: Arc<Mutex<std::collections::HashSet<PathBuf>>>,
    news: Arc<Mutex<Vec<String>>>,
}

impl Sources {
    fn lock(&self) -> MutexGuard<'_, Held_> {
        self.held.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn looks(&self) -> MutexGuard<'_, std::collections::HashMap<String, Look>> {
        self.looks.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn asked(&self) -> MutexGuard<'_, std::collections::HashSet<PathBuf>> {
        self.asked.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn news(&self) -> MutexGuard<'_, Vec<String>> {
        self.news.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether `file` is there, looked for once (D-049): a network share that has gone away
    /// stalls the engine once, not on every redraw. The lock is not held while looking.
    pub(crate) fn there(&self, file: &str) -> bool {
        if let Some(l) = self.looks().get(file) {
            return l.is_some();
        }
        let l = look(Path::new(file));
        self.looks().insert(file.to_string(), l);
        l.is_some()
    }

    /// `file` was just read or copied, so it is there.
    pub(crate) fn mark_there(&self, file: &str) {
        let l = look(Path::new(file));
        self.looks().insert(file.to_string(), l);
    }

    /// `file` was gone when it was to be read.
    pub(crate) fn mark_gone(&self, file: &str) {
        self.looks().insert(file.to_string(), None);
    }

    /// Look for every file again (a project was opened).
    pub(crate) fn forget_looks(&self) {
        self.looks().clear();
    }

    /// Look at `files` once more, and return those that were changed, removed or put back since the
    /// last look. Asked beside the engine, one thread for each drive or share, and waited for this
    /// long at most: what a slow one says after that is told the next time. (Until 2026-12-23 it was
    /// cut off there, and the next time began again with the same first files.)
    fn look_within(&self, files: Vec<String>, wait: std::time::Duration) -> Vec<String> {
        let mut by_drive = std::collections::HashMap::<PathBuf, Vec<String>>::new();
        for f in files {
            let drive = Path::new(&f).components().next().map(|c| PathBuf::from(c.as_os_str())).unwrap_or_default();
            by_drive.entry(drive).or_default().push(f);
        }
        // Nothing is sent: the channel ends when the last thread is done.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        for (drive, files) in by_drive {
            if !self.asked().insert(drive.clone()) {
                continue;
            }
            let (tx, me, name) = (tx.clone(), self.clone(), drive.clone());
            let started = std::thread::Builder::new().name("crucible files".into()).spawn(move || {
                for f in files {
                    let now = look(Path::new(&f));
                    let was = me.looks().insert(f.clone(), now);
                    if was.is_some_and(|was| was != now) {
                        me.news().push(f);
                    }
                }
                me.asked().remove(&name);
                drop(tx);
            });
            if started.is_err() {
                self.asked().remove(&drive);
            }
        }
        drop(tx);
        let _ = rx.recv_timeout(wait);
        // An earlier look may still be under way on one of the drives; whoever has the time waits
        // for that one as well.
        let t0 = std::time::Instant::now();
        while wait > LOOK_WAIT && !self.asked().is_empty() && t0.elapsed() < wait {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut news = std::mem::take(&mut *self.news());
        news.sort();
        news.dedup();
        news
    }

    /// The file at `path`, at `rate`, loading (decoding, converting) it first if needed.
    pub(crate) fn get(&self, path: &Path, rate: u32) -> Result<Arc<Decoded>, DawError> {
        if let Some(d) = self.lock().get(&(path.to_path_buf(), rate)) {
            return Ok(d.clone());
        }
        let (ch, file_rate, kind) = load_whole(path)?;
        self.hold(path, rate, ch, file_rate, kind)
    }

    /// Hold sound already read from `path` (at `file_rate`), converting it to `rate` if needed.
    pub(crate) fn hold(&self, path: &Path, rate: u32, ch: Vec<Vec<f32>>, file_rate: u32, kind: String) -> Result<Arc<Decoded>, DawError> {
        let t0 = std::time::Instant::now();
        let file_frames = ch.first().map_or(0, |c| c.len() as u64);
        if file_frames == 0 {
            return Err(unreadable(path, "no audio in the file"));
        }
        let ch = if file_rate == rate { ch } else { ch.iter().map(|c| convert_channel(c, file_rate, rate)).collect::<Result<Vec<_>, _>>()? };
        let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let d = Arc::new(Decoded { name, ch, file_rate, file_frames, kind });
        diag::event(
            "AUDIO",
            format!(
                "into memory: {} ({}, {} Hz{}, {:.1} s) | {:.0} MB | {:.0} ms",
                d.name,
                d.kind,
                file_rate,
                if file_rate == rate { String::new() } else { format!(", converted to {rate} Hz") },
                file_frames as f64 / f64::from(file_rate),
                d.megabytes(),
                t0.elapsed().as_secs_f64() * 1000.0
            ),
        );
        self.lock().insert((path.to_path_buf(), rate), d.clone());
        Ok(d)
    }

    pub(crate) fn clear(&self) {
        self.lock().clear();
    }

    /// The project's rate changed: let go of everything held at another one. Whoever still plays
    /// it keeps his own hold on it.
    pub(crate) fn keep_rate(&self, rate: u32) {
        self.lock().retain(|(_, r), _| *r == rate);
    }

    /// Let go of the sound held for these files, at any rate. Returns the megabytes let go.
    pub(crate) fn release(&self, files: &[PathBuf]) -> f64 {
        let mut held = self.lock();
        let before: f64 = held.values().map(|d| d.megabytes()).sum();
        held.retain(|(p, _), _| !files.contains(p));
        before - held.values().map(|d| d.megabytes()).sum::<f64>()
    }

    /// The files under `from` were copied to `to` (a save somewhere new): hold their sound under
    /// the new paths, so it is not decoded again.
    pub(crate) fn moved(&self, from: &Path, to: &Path) {
        let mut held = self.lock();
        let old: Vec<(PathBuf, u32)> = held.keys().filter(|(p, _)| p.starts_with(from)).cloned().collect();
        for key in old {
            if let (Ok(rel), Some(d)) = (key.0.strip_prefix(from).map(Path::to_path_buf), held.remove(&key)) {
                // A file itself (rel empty) keeps its new name: joining "" would add a separator.
                held.insert((if rel.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rel) }, key.1), d);
            }
        }
    }

    /// Memory held, in MB.
    pub(crate) fn megabytes(&self) -> f64 {
        self.lock().values().map(|d| d.megabytes()).sum()
    }
}

/// Decode a whole MP3 or FLAC file: one buffer per channel, its rate, and its format in words. A
/// damaged frame is skipped, as players do; where the file breaks off, its sound ends. A drive or
/// share that fails while it is read is an error: tried again, it may well give the rest.
fn decode_file(path: &Path) -> Result<(Vec<Vec<f32>>, u32, String), DawError> {
    decode(path, Box::new(File::open(path).map_err(|e| unreadable(path, e))?))
}

fn decode(path: &Path, file: Box<dyn symphonia::core::io::MediaSource>) -> Result<(Vec<Vec<f32>>, u32, String), DawError> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::errors::Error;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    let mss = MediaSourceStream::new(file, Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|x| x.to_str()) {
        hint.with_extension(ext);
    }
    let what = "not an audio format Crucible reads (WAV, MP3, FLAC)";
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| unreadable(path, format!("{what}: {e}")))?;
    let (id, params) = {
        let t = format.default_track(TrackType::Audio).ok_or_else(|| unreadable(path, "no audio track"))?;
        let p = t.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(|| unreadable(path, what))?;
        (t.id, p.clone())
    };
    let mut dec = symphonia::default::get_codecs().make_audio_decoder(&params, &AudioDecoderOptions::default()).map_err(|e| unreadable(path, e))?;
    let (mut ch, mut rate, mut buf) = (Vec::<Vec<f32>>::new(), 0u32, Vec::<f32>::new());
    let mut kind = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_uppercase();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(Error::IoError(e)) if e.kind() != std::io::ErrorKind::UnexpectedEof => return Err(unreadable(path, e)),
            Err(e) if ch.first().is_some_and(|c| !c.is_empty()) => {
                kind.push_str(&format!(", broken off at {:.2} s ({e})", ch[0].len() as f64 / f64::from(rate.max(1))));
                break;
            }
            Err(e) => return Err(unreadable(path, e)),
        };
        if packet.track_id != id {
            continue;
        }
        let b = match dec.decode(&packet) {
            Ok(b) => b,
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(unreadable(path, e)),
        };
        if ch.is_empty() {
            let n = b.spec().channels().count();
            if !(1..=2).contains(&n) {
                return Err(unreadable(path, format!("{n} channels; Crucible reads mono and stereo files")));
            }
            rate = b.spec().rate();
            ch = vec![Vec::new(); n];
        }
        buf.resize(b.samples_interleaved(), 0.0);
        b.copy_to_slice_interleaved(&mut buf);
        let n = ch.len();
        for (k, v) in buf.iter().enumerate() {
            ch[k % n].push(*v);
        }
    }
    if ch.is_empty() || ch[0].is_empty() {
        return Err(unreadable(path, "no audio in the file"));
    }
    Ok((ch, rate, kind))
}

/// A file named in a command (D-049): a full path, or one relative to the project's folder (to
/// the current folder for a project never saved). Always returned in full.
pub(crate) fn file_arg(e: &Engine, text: &str) -> PathBuf {
    let p = match e.folder() {
        Some(f) if Path::new(text).is_relative() => f.join(text),
        _ => PathBuf::from(text),
    };
    std::path::absolute(&p).unwrap_or(p)
}

/// The audio files the project uses that are not where it says (D-049), in its order. Each file
/// is looked for once (`Sources::there`); opening a project forgets the answers.
pub(crate) fn missing(p: &Project, sources: &Sources) -> Vec<String> {
    crucible_project::audio_files(p).into_iter().filter(|f| !sources.there(f)).collect()
}

/// Files the project uses may have been changed, removed or put back since they were last looked
/// at (a take exported again from another program, a drive unplugged): their sound and outline are
/// let go and read again when next needed, and the window fetches the outline anew (`sync`,
/// `outlines`). Until 2026-12-22 an open project went on playing and drawing the old file.
pub(crate) fn refresh(e: &mut Engine, files: Vec<String>) {
    refresh_within(e, files, LOOK_WAIT);
}

fn refresh_within(e: &mut Engine, files: Vec<String>, wait: std::time::Duration) {
    let changed = e.sources.look_within(files, wait);
    if changed.is_empty() {
        return;
    }
    let paths: Vec<PathBuf> = changed.iter().map(PathBuf::from).collect();
    e.sources.release(&paths);
    for (file, path) in changed.iter().zip(&paths) {
        e.peaks.remove(path);
        *e.outlines.entry(file.clone()).or_default() += 1;
    }
    diag::event("AUDIO", format!("files changed, gone or back since they were last looked at: {}", changed.join(", ")));
}

/// The same for every file of the project, before Play.
pub(crate) fn refresh_all(e: &mut Engine) {
    refresh(e, crucible_project::audio_files(&e.project));
}

/// Copy into the folder `into` the audio files the project uses that `wanted` picks and that are
/// not in that folder already, and use the copies from then on (Save as with `--copy-audio`; a
/// file in the unsaved project's own folder, which goes once it is saved). A file of the same
/// name and bytes already there is used as it is; a different one gets a free name ("take 2.wav").
///
/// Every copy made goes into `made`, also when a later one fails.
pub(crate) fn gather(e: &mut Engine, into: &Path, made: &mut Vec<PathBuf>, wanted: impl Fn(&Path) -> bool) -> Result<Gathered, DawError> {
    let fail = |what: &Path, err: std::io::Error| DawError::new(Code::ProjectSaveFailed, format!("copying {} into {}: {err}", what.display(), into.display()));
    let Gathered { mut bytes, mut moved, mut missing } = Gathered::default();
    for f in crucible_project::audio_files(&e.project) {
        let from = PathBuf::from(&f);
        if !wanted(&from) || from.parent().is_some_and(|d| super::same_folder(d, into)) {
            continue;
        }
        if !from.is_file() {
            let why = format!("{} is missing, so it is not in the project's folder", from.display());
            diag::warn(Code::AudioMissing, &why);
            missing.push(why);
            continue;
        }
        std::fs::create_dir_all(into).map_err(|err| fail(&from, err))?;
        let name = from.file_name().and_then(|n| n.to_str()).unwrap_or("audio.wav");
        let (name, there) = free_name(into, name, &from);
        let to = into.join(name);
        if !there {
            let tmp = to.with_extension("copy.part");
            bytes += std::fs::copy(&from, &tmp).and_then(|n| std::fs::rename(&tmp, &to).map(|()| n)).map_err(|err| {
                let _ = std::fs::remove_file(&tmp);
                fail(&from, err)
            })?;
            made.push(to.clone());
        }
        e.sources.moved(&from, &to);
        if let Some(p) = e.peaks.remove(&from) {
            e.peaks.insert(to.clone(), p);
        }
        e.sources.mark_there(&to.to_string_lossy());
        moved.insert(f, to.to_string_lossy().into_owned());
    }
    crucible_project::rename_files(&mut e.project, |f| moved.get(f).cloned());
    Ok(Gathered { bytes, moved, missing })
}

/// What `gather` did.
#[derive(Default)]
pub(crate) struct Gathered {
    pub bytes: u64,
    /// What each file used was called, and is called now.
    pub moved: std::collections::HashMap<String, String>,
    /// Those that were not there to be copied, in words.
    pub missing: Vec<String>,
}

/// After an edit: let go of sound held in memory for files that were on the timeline before it
/// and are on it no longer (a clip or a track removed, an undo). Found by Dzyan 2026-11-26: two
/// long songs converted to 192 kHz held 1.1 GB, and still did after both were removed. The sound
/// used to be kept until another project was opened, so that undoing a removal was instant; now
/// an undone removal reads its file again the next time it plays.
pub(crate) fn release_unused(e: &Engine, before: &Project) {
    let files = |p: &Project| -> std::collections::HashSet<String> {
        p.clips.iter().filter(|c| c.has_audio_file()).filter_map(|c| match &c.content {
            Content::Audio { source, .. } => Some(source.to_string()),
            _ => None,
        }).collect()
    };
    let (was, now) = (files(before), files(&e.project));
    let gone: Vec<&String> = was.difference(&now).collect();
    if gone.is_empty() {
        return;
    }
    let freed = e.sources.release(&gone.iter().map(PathBuf::from).collect::<Vec<_>>());
    if freed > 0.0 {
        diag::event("AUDIO", format!("out of memory: {} | {freed:.0} MB let go, no clip uses it now", gone.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
    }
}

/// Where playback stops, in frames (D-043): after the last sound, effect tails included; after
/// the last clip of any kind, muted or not (a MIDI clip is silent until instruments are hosted,
/// but the song is still that long, and the window draws its end there); or where the person
/// moved the end to, if that is further out. 0 for a project with nothing in it.
pub(crate) fn song_end(p: &Project, m: &Mixer) -> u64 {
    let last_clip = p.clips.iter().map(|c| c.start + c.length).max().unwrap_or(0).max(0);
    m.end_frame().max((last_clip as f64 * p.frames_per_tick()).round() as u64).max(set_end(p))
}

/// The frame the person moved the song's end to (D-043), or 0 if it is at the last sound.
pub(crate) fn set_end(p: &Project) -> u64 {
    (p.end.max(0) as f64 * p.frames_per_tick()).round() as u64
}

/// Whether two files hold the same bytes. Sizes first, then 64 KB at a time.
fn same_bytes(a: &Path, b: &Path) -> bool {
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    if size(a).is_none() || size(a) != size(b) {
        return false;
    }
    let (Ok(fa), Ok(fb)) = (File::open(a), File::open(b)) else { return false };
    let (mut fa, mut fb) = (BufReader::new(fa), BufReader::new(fb));
    let (mut x, mut y) = (vec![0u8; 65536], vec![0u8; 65536]);
    loop {
        // A read error is "not the same" (review A5): never reuse a file that could not be read.
        let Ok(n) = fa.read(&mut x) else { return false };
        if n == 0 {
            return true;
        }
        if fb.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return false;
        }
    }
}

/// A file name for `wanted` in `dir` that is free, or already holds the same bytes as `file`.
fn free_name(dir: &Path, wanted: &str, file: &Path) -> (String, bool) {
    let p = Path::new(wanted);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("audio");
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("wav");
    for n in 1.. {
        let name = if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} {n}.{ext}") };
        let there = dir.join(&name);
        if !there.exists() {
            return (name, false);
        }
        if same_bytes(&there, file) {
            return (name, true);
        }
    }
    unreachable!()
}

// ---------------------------------------------------------------- commands

/// E5017 for a file at another rate, saying what can be done about it.
pub(crate) fn rate_refused(what: &str, file_rate: u32, rate: u32, seconds: f64) -> DawError {
    DawError::new(
        Code::SampleRateMismatch,
        format!("{what} is {file_rate} Hz, {seconds:.1} s long; the project is {rate} Hz. Add --convert to convert it to {rate} Hz while it plays (the file itself is kept as it is), or set the project to {file_rate} Hz with project.rate"),
    )
}

fn audio_import(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    // Used where it is (D-049): nothing is copied, and the file is never written to.
    let src = file_arg(e, a.need_text("file")?);
    if !src.is_file() {
        return Err(unreadable(&src, "no such file"));
    }
    // One imported before and changed since is read afresh.
    refresh(e, vec![src.to_string_lossy().into_owned()]);
    let ext = src.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
    let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("audio").to_string();
    let (rate, convert) = (e.project.sample_rate, a.flag("convert") == Some(true));
    // What is in the file. A WAV says so in its header; MP3 and FLAC are decoded now, which is
    // needed anyway for the waveform and for playing.
    let wav = ext == "wav" || ext == "wave";
    let (file_rate, channels, promised, mut raw) = if wav {
        let i = info(&src)?;
        if i.frames == 0 {
            return Err(unreadable(&src, "no audio in the file"));
        }
        (i.rate, i.channels, i.promised, None)
    } else {
        let (ch, r, kind) = decode_file(&src)?;
        (r, ch.len() as u16, None, Some((ch, kind)))
    };
    // A four-channel WAV is an impulse response for IR Reverb (fx.file), never a clip.
    let ir = channels > 2;
    if file_rate != rate && !convert && !ir {
        let frames = match &raw { Some((ch, _)) => ch[0].len() as u64, None => info(&src)?.frames };
        return Err(rate_refused(&src.display().to_string(), file_rate, rate, frames as f64 / f64::from(file_rate)));
    }
    // A WAV at the project's rate plays from disk; anything else is held in memory.
    let (file_frames, kind, held) = match plain_wav(&src, rate) {
        _ if ir => {
            let i = info(&src)?;
            (i.frames, format!("{}, {} channels (an impulse response for IR Reverb)", i.kind, i.channels), None)
        }
        Some(frames) => {
            if let Ok(p) = cached_peaks(&src, e.side().as_deref()) {
                e.peaks.insert(src.clone(), Arc::new(p));
            }
            (frames, info(&src)?.kind, None)
        }
        None => {
            let d = match raw.take() {
                Some((ch, kind)) => e.sources.hold(&src, rate, ch, file_rate, kind)?,
                None => e.sources.get(&src, rate)?,
            };
            e.peaks.insert(src.clone(), Arc::new(peaks_from(&d)));
            (d.file_frames, d.kind.clone(), Some(d))
        }
    };
    let source = src.to_string_lossy().into_owned();
    e.sources.mark_there(&source);
    let secs = file_frames as f64 / f64::from(file_rate);
    let mut what = format!("{kind}, {file_rate} Hz, {}{secs:.2} s", match channels { 1 => "mono, ", 2 => "stereo, ", _ => "" });
    if file_rate != rate && !ir {
        what.push_str(&format!(", converted to {rate} Hz while it plays"));
    }
    if let Some(d) = &held {
        what.push_str(&format!("; held in memory: {:.0} MB", d.megabytes()));
    }
    if let Some(n) = promised {
        what.push_str(&format!("; the file was cut short: it says it is {:.2} s long", n as f64 / f64::from(file_rate)));
    }
    Ok(Reply::new(
        format!("Imported '{name}' ({what}), used where it is: {source}"),
        json!({ "source": source, "name": name, "frames": file_frames, "rate": file_rate, "channels": channels, "format": kind, "seconds": secs,
                "converted": file_rate != rate && !ir, "memory_mb": held.map(|d| d.megabytes()) }),
    ))
}

fn clip_place(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let ti = e.track_at(a, "track")?;
    let track = e.project.tracks[ti].id;
    let path = file_arg(e, a.need_text("source")?);
    if !path.is_file() {
        return Err(DawError::new(Code::AudioMissing, path.display().to_string()));
    }
    let source = path.to_string_lossy().into_owned();
    let rate = e.project.sample_rate;
    let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "wav" || ext == "wave" {
        let i = info(&path)?;
        if i.channels > 2 {
            return Err(DawError::new(Code::ClipEditRefused, format!("{source} has {} channels: it is an impulse response for IR Reverb (fx.file), not a clip", i.channels)));
        }
        if i.frames == 0 {
            return Err(unreadable(&path, "no audio in the file"));
        }
        if i.rate != rate && a.flag("convert") != Some(true) {
            return Err(rate_refused(&source, i.rate, rate, i.frames as f64 / f64::from(i.rate)));
        }
    }
    // Its length at the project's rate, and what the file itself is.
    let (at_rate, file_frames, file_rate) = match plain_wav(&path, rate) {
        Some(n) => (n, n, rate),
        None => {
            let d = e.sources.get(&path, rate)?;
            if d.file_rate != rate && a.flag("convert") != Some(true) {
                return Err(rate_refused(&source, d.file_rate, rate, d.file_frames as f64 / f64::from(d.file_rate)));
            }
            (d.frames(), d.file_frames, d.file_rate)
        }
    };
    let start = super::clips::ticks(a.need_number("at")?)?;
    let source_length = (at_rate as f64 / e.project.frames_per_tick()).ceil().max(1.0) as i64;
    let name = match a.text("name") {
        Some(n) => clean_name(n)?,
        // A file's name can be longer than a clip's may be.
        None => {
            let stem = path.file_stem().map(|s| s.to_string_lossy().chars().filter(|c| !c.is_control()).take(100).collect::<String>());
            clean_name(&stem.unwrap_or_default()).unwrap_or_else(|_| "Audio".into())
        }
    };
    let clip = Clip {
        id: 0,
        track,
        name,
        start,
        length: source_length,
        offset: 0,
        gain_db: 0.0,
        fade_in: 0,
        fade_out: 0,
        content: Content::Audio { source, source_length, frames: file_frames, rate: file_rate },
    };
    e.project.check_clip(&clip).map_err(|m| DawError::new(Code::ClipEditRefused, m))?;
    let id = e.project.add_clip(clip);
    let c = &e.project.clips[e.project.clips.len() - 1];
    Ok(Reply::new(
        format!(
            "Placed clip #{id} '{}' at beat {} ({:.2} s{})",
            c.name,
            super::clips::beats(start),
            file_frames as f64 / f64::from(file_rate),
            if file_rate == rate { String::new() } else { format!(", converted from {file_rate} Hz") }
        ),
        json!({ "id": id, "created": [id], "track": track, "start": super::clips::beats(start), "length": super::clips::beats(source_length) }),
    ))
}

fn audio_peaks(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let source = a.need_text("source")?.to_string();
    let path = file_arg(e, &source);
    let peaks = match e.peaks.get(&path) {
        Some(p) => p.clone(),
        None => {
            // Peaks are at the project's rate: from the disk cache for a WAV that plays from
            // disk, from memory for anything held there.
            let p = Arc::new(match plain_wav(&path, e.project.sample_rate) {
                Some(_) => cached_peaks(&path, e.side().as_deref())?,
                None => peaks_from(&*e.sources.get(&path, e.project.sample_rate)?),
            });
            e.peaks.insert(path.clone(), p.clone());
            p
        }
    };
    Ok(Reply::new(
        format!("{source}: {} peaks, {FRAMES_PER_PEAK} frames each", peaks.len()),
        json!({ "source": source, "frames_per_peak": FRAMES_PER_PEAK, "full": PEAK_FULL, "peaks": base64(&peaks) }),
    ))
}

/// A missing file has moved (D-049): use it from where it is now, and look beside it for the
/// other files the project is missing, as files usually move together. One undo step.
fn audio_locate(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let old = a.need_text("missing")?.to_string();
    let new = file_arg(e, a.need_text("file")?);
    if !crucible_project::audio_files(&e.project).contains(&old) {
        return Err(DawError::new(Code::BadArgument, format!("no clip or effect uses {old}")));
    }
    if !new.is_file() {
        return Err(DawError::new(Code::AudioMissing, new.display().to_string()));
    }
    same_recording(e, &old, &new)?;
    let mut moved = std::collections::HashMap::from([(old.clone(), new.to_string_lossy().into_owned())]);
    if let Some(dir) = new.parent() {
        for f in missing(&e.project, &e.sources).into_iter().filter(|f| *f != old) {
            let Some(there) = Path::new(&f).file_name().map(|n| dir.join(n)) else { continue };
            if there.is_file() && same_recording(e, &f, &there).is_ok() {
                moved.insert(f, there.to_string_lossy().into_owned());
            }
        }
    }
    for to in moved.values() {
        e.sources.mark_there(to);
    }
    crucible_project::rename_files(&mut e.project, |f| moved.get(f).cloned());
    let still = missing(&e.project, &e.sources);
    let mut text = format!("Using {} for {old}", new.display());
    if moved.len() > 1 {
        text.push_str(&format!("; {} more missing file{} found beside it", moved.len() - 1, if moved.len() == 2 { "" } else { "s" }));
    }
    if !still.is_empty() {
        text.push_str(&format!("\nStill missing: {}", still.join(", ")));
    }
    Ok(Reply::new(text, json!({ "found": moved.len(), "missing": still })))
}

/// Whether `new` can stand in for the project's missing file `old`: for a clip, the same length
/// and rate (E5027 names both if not); for an impulse response, one IR Reverb can use, at the
/// rate the old one was used at (so a yes to convert is never carried over to another rate).
fn same_recording(e: &Engine, old: &str, new: &Path) -> Result<(), DawError> {
    let want = e.project.clips.iter().find_map(|c| match &c.content {
        Content::Audio { source, frames, rate, .. } if source == old && *frames > 0 => Some((*frames, *rate)),
        _ => None,
    });
    let Some((frames, rate)) = want else {
        let i = super::fx::check_ir(new)?;
        let agreed = e.project.tracks.iter().flat_map(|t| &t.effects).find(|f| f.file.as_deref() == Some(old)).map_or(0, |f| f.rate);
        let was = if agreed != 0 { agreed } else { e.project.sample_rate };
        if i.rate != was {
            return Err(DawError::new(Code::AudioNotTheSame, format!("{} is {} Hz; the missing impulse response {old} was used at {was} Hz", new.display(), i.rate)));
        }
        return Ok(());
    };
    let ext = new.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
    let (n, r) = if ext == "wav" || ext == "wave" {
        let i = info(new)?;
        (i.frames, i.rate)
    } else {
        let (ch, r, _) = decode_file(new)?;
        (ch.first().map_or(0, |c| c.len() as u64), r)
    };
    if (n, r) != (frames, rate) {
        let secs = |n: u64, r: u32| n as f64 / f64::from(r.max(1));
        return Err(DawError::new(
            Code::AudioNotTheSame,
            format!("{} is {:.3} s at {r} Hz; the missing {old} was {:.3} s at {rate} Hz", new.display(), secs(n, r), secs(frames, rate)),
        ));
    }
    Ok(())
}

/// Peaks for a WAV, from its cache file when that is current. The cache sits in the project's
/// working folder, `peaks/<name>-<path key>.pk3` (D-046; 02-architecture.md, "Project store"):
/// the file's frame count, its size in bytes and when it was last written (8 bytes each,
/// little-endian), then one byte per block. The key tells apart two `take.wav` in different folders
/// (D-049). Delete it and it is rebuilt. With no working folder nothing is cached.
fn cached_peaks(path: &Path, side: Option<&Path>) -> Result<Vec<u8>, DawError> {
    let frames = open_clip(path)?.frames;
    let (Some(side), Some((size, written))) = (side, look(path)) else { return peaks_of(path) };
    // `.pk2` (before 2026-12-22) knew only the frame count: a take recorded over with one of the
    // same length kept the old outline. `.peaks` (before 2026-11-29) were full scale at 255.
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("x");
    let cache = side.join("peaks").join(format!("{name}-{:016x}.pk3", crucible_project::path_key(path)));
    let head: Vec<u8> = [frames, size, written].iter().flat_map(|v| v.to_le_bytes()).collect();
    if let Ok(bytes) = std::fs::read(&cache)
        && let Some(peaks) = bytes.strip_prefix(head.as_slice())
        && peaks.len() as u64 == frames.div_ceil(FRAMES_PER_PEAK as u64)
    {
        return Ok(peaks.to_vec());
    }
    let peaks = peaks_of(path)?;
    // Best effort: a read-only project folder still works, it just recomputes next time.
    if cache.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) {
        let tmp = cache.with_extension("part");
        let mut bytes = head;
        bytes.extend_from_slice(&peaks);
        if std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, &cache)).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    Ok(peaks)
}

/// Loudest sample of each 256-frame block, over both channels, as 0-255 (linear). Streams.
fn peaks_of(path: &Path) -> Result<Vec<u8>, DawError> {
    let mut w = open_clip(path)?;
    let blocks = w.frames.div_ceil(FRAMES_PER_PEAK as u64);
    let mut out = Vec::with_capacity(blocks as usize);
    for k in 0..blocks {
        let m = w.read(k * FRAMES_PER_PEAK as u64, FRAMES_PER_PEAK)?.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        out.push((m.min(2.0) * PEAK_FULL).round() as u8);
    }
    Ok(out)
}

/// The same outline, for sound held in memory.
fn peaks_from(d: &Decoded) -> Vec<u8> {
    let (a, b) = (&d.ch[0], d.ch.get(1).unwrap_or(&d.ch[0]));
    a.chunks(FRAMES_PER_PEAK)
        .zip(b.chunks(FRAMES_PER_PEAK))
        .map(|(x, y)| (x.iter().chain(y).fold(0.0f32, |m, v| m.max(v.abs())).min(2.0) * PEAK_FULL).round() as u8)
        .collect()
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for (k, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if k <= c.len() { T[(n >> shift & 63) as usize] as char } else { '=' });
        }
    }
    out
}

// ---------------------------------------------------------------- the mix

/// Linear gain for a dB value. 0 dB is exactly 1.0. Uses Crucible's own exp, so every machine
/// computes the same factor (priority 5).
fn gain(db: f64) -> f32 {
    crucible_dsp::math::db_to_gain(db) as f32
}

/// Balance pan (D-030): (left, right) gains. Centre is (1, 1) exactly; hard sides are exactly 0.
pub(crate) fn pan_gains(pan: f64) -> (f32, f32) {
    let fade = |p: f64| if p >= 1.0 { 0.0 } else if p <= 0.0 { 1.0 } else { crucible_dsp::math::cos_turns(p / 4.0) as f32 };
    (fade(pan), fade(-pan))
}

/// One audio clip, ready to mix: which file, where it plays on the timeline and how loud.
pub(crate) struct Voice {
    src: Src,
    /// Timeline frame where the clip's first audible frame plays.
    at: u64,
    /// First frame inside the file, and how many frames play.
    from: u64,
    len: u64,
    /// Clip gain. Track gain, pan and master come after the track's effects.
    gain: f32,
    /// Fade-in and fade-out lengths in frames, inside `len`.
    fade_in: u64,
    fade_out: u64,
}

/// A clip's fade curve: 0 at the silent end, 1 at full level, smooth at both ends (a raised
/// cosine, no corner to click). Deterministic maths, so every machine fades identically.
fn fade_curve(p: f64) -> f64 {
    if p <= 0.0 {
        0.0
    } else if p >= 1.0 {
        1.0
    } else {
        (0.5 - 0.5 * crucible_dsp::math::cos_turns(p * 0.5)).clamp(0.0, 1.0)
    }
}

impl Voice {
    /// The fade gain at frame `pos` of the clip (0 = its first audible frame).
    fn fade_at(&self, pos: u64) -> f32 {
        let mut g = 1.0;
        if pos < self.fade_in {
            g *= fade_curve(pos as f64 / self.fade_in as f64);
        }
        let left = self.len.saturating_sub(pos + 1); // frames after this one
        if left < self.fade_out {
            g *= fade_curve(left as f64 / self.fade_out as f64);
        }
        g as f32
    }
}

impl Voice {
    /// The timeline frame just after the clip.
    pub(crate) fn end(&self) -> u64 {
        self.at + self.len
    }
    pub(crate) fn src(&self) -> &Src {
        &self.src
    }
}

/// A strip's gain per side, as f32 bits, where a fader drag reaches the running mixers without a
/// new mixer being built (review D10). `render` reads it once a block and ramps to it.
pub(crate) struct Level {
    pub track: u32,
    out: [std::sync::atomic::AtomicU32; 2],
}

impl Level {
    fn new(track: u32, out: (f32, f32)) -> Arc<Level> {
        Arc::new(Level { track, out: [out.0.to_bits().into(), out.1.to_bits().into()] })
    }
    pub(crate) fn set(&self, out: (f32, f32)) {
        use std::sync::atomic::Ordering::Relaxed;
        self.out[0].store(out.0.to_bits(), Relaxed);
        self.out[1].store(out.1.to_bits(), Relaxed);
    }
    fn get(&self) -> (f32, f32) {
        use std::sync::atomic::Ordering::Relaxed;
        (f32::from_bits(self.out[0].load(Relaxed)), f32::from_bits(self.out[1].load(Relaxed)))
    }
}

/// How long a changed gain or pan takes to arrive, so a fader move never steps (review D10).
const RAMP_SECONDS: f64 = 0.005;

/// That time in frames.
pub(crate) fn ramp_frames(rate: u32) -> u32 {
    (RAMP_SECONDS * f64::from(rate)).round() as u32
}

/// A track's gain x pan x master per side, as the mix applies it. Silenced tracks are 0.
pub(crate) fn strip_out(p: &Project, t: &crucible_project::Track, any_solo: bool) -> (f32, f32) {
    let audible = !t.mute && (!any_solo || t.solo);
    let (l, r) = pan_gains(t.pan);
    let g = if audible { gain(t.gain_db) * gain(p.master_gain_db) } else { 0.0 };
    (g * l, g * r)
}

/// One audible track: its clips (a range of `Mixer::voices`), its effects, its gain and pan.
struct Strip {
    /// The track's id, for meters.
    track: u32,
    voices: std::ops::Range<usize>,
    effects: Vec<Box<dyn crucible_dsp::Effect>>,
    /// Per effect: its id in the project, and whether it is a stand-in for one the running
    /// mixer already holds (`Mixer::inherit`).
    ids: Vec<(u32, bool)>,
    /// Loudest sample on each side since the meters were last read.
    pub(crate) peak: (f32, f32),
    /// Track gain x pan x master, per side: where it is headed (shared with the engine, which
    /// moves it while a fader is dragged), what `render` last read there, and what is applied
    /// now. `ramp` frames remain of the way from `now` to `aim` (review D10).
    level: Arc<Level>,
    aim: (f32, f32),
    now: (f32, f32),
    ramp: u32,
    buf: (Vec<f32>, Vec<f32>),
    /// Samples the effects keep sounding after the last clip ends.
    tail: u64,
    /// The track's plugin and notes, if it has an instrument (D-044), and the block it fills: a
    /// buffer of its own, because the plugin overwrites what it is given, and `buf` holds the
    /// same track's clips of audio and its input (D-060).
    inst: Option<Box<crate::rack::InstSource>>,
    made: (Vec<f32>, Vec<f32>),
    /// Where the instrument's last clip note has rung out.
    inst_end: u64,
    /// Where the audio thread leaves this track's level for the meters (live strips only).
    meter: Option<Arc<crate::rack::Meter>>,
    /// Its instrument and effects may run on a mixing thread (D-055, D-056): it has either.
    crewed: bool,
    /// A track that hears the interface live (D-057): the device channels, from 0, that
    /// become its left and right. One input is the same channel twice: heard in the middle.
    input: Option<(usize, usize)>,
}

impl Strip {
    /// The part of a block that is the track's own business, once its clips have filled its
    /// buffer: its input, its instrument added to both, and its effects. Touches nothing
    /// outside the strip but the instrument's plugin, which is the track's own, so strips can do
    /// this side by side on several threads.
    fn process(&mut self, start: u64, n: usize, live: &LiveIn) {
        let (tl, tr) = (&mut self.buf.0[..n], &mut self.buf.1[..n]);
        if let Some((a, b)) = self.input {
            // What came in from the interface for this block, as the device's callback left it.
            let ch = live.in_ch;
            let at = |j: usize, c: usize| if c < ch { live.input.get(j * ch + c).copied().unwrap_or(0.0) } else { 0.0 };
            for j in 0..n {
                (tl[j], tr[j]) = (at(j, a), at(j, b));
            }
        }
        // While an export has the plugins (`paused`) this mixer leaves them alone.
        if let Some(inst) = self.inst.as_mut().filter(|_| !live.paused) {
            let (il, ir) = (&mut self.made.0[..n], &mut self.made.1[..n]);
            inst.fill(start, live.rolling, &live.keys, il, ir);
            for j in 0..n {
                tl[j] += il[j];
                tr[j] += ir[j];
            }
        }
        // Only numbers reach the effects (review 2026-12-03, A1): a NaN or infinity from a float
        // file would stick in an effect's state for good and silence the whole mix. Plugins are
        // cleaned (and counted) where their sound comes out. Finite samples are untouched.
        for v in tl.iter_mut().chain(tr.iter_mut()) {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
        for e in &mut self.effects {
            e.process(start, tl, tr);
        }
    }
}

/// The strips of a mixer, handed to its crew for one block. Each job touches one strip and no
/// two jobs the same one.
struct Strips(*mut Strip);
// SAFETY: see `render`: every strip is reached by exactly one thread during a round.
unsafe impl Sync for Strips {}

impl Strips {
    /// Strip `i`. The caller makes sure no other thread has the same one.
    #[allow(clippy::mut_from_ref)]
    unsafe fn at(&self, i: usize) -> &mut Strip {
        unsafe { &mut *self.0.add(i) }
    }
}

/// Which tracks a mixer is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// The audio clips: what playback's feeder mixes ahead of time.
    Tape,
    /// The instruments: mixed in the audio device's own callback, so a key is heard at once.
    Live,
    /// Everything, for an export.
    All,
}

/// Which instruments the device's callback mixes while the song plays (D-056); every other one is
/// mixed ahead by the feeder, like the audio. `live`: the tracks the keyboards played when Play
/// was pressed, and any they were given since; a track only ever joins it until Stop, so its
/// plugin changes threads at most once per run, and only in that direction. `handovers`: for each
/// track that joined during the run, the frame from which the callback has it (`u64::MAX` until
/// the feeder has let go of it, at the first block it mixes without it).
#[derive(Default, Clone)]
pub(crate) struct Split {
    pub live: Vec<u32>,
    pub handovers: Vec<(u32, Arc<AtomicU64>)>,
}

/// What the audio thread hands a live mixer before each block.
#[derive(Default)]
pub(crate) struct LiveIn {
    /// The song is running: clips' notes play. Otherwise only the keyboards do.
    pub rolling: bool,
    /// An export has the plugins (`play::pause_live`): instruments are silent and left alone.
    pub paused: bool,
    /// Keys played since the last block. Never grows past the room it was made with.
    pub keys: Vec<crate::rack::Key>,
    /// Some track hears the interface's inputs (D-057): the callback fills `input` before each
    /// block, `in_ch` samples a frame, interleaved, silence where none came.
    pub listens: bool,
    pub input: Vec<f32>,
    pub in_ch: usize,
}

/// Everything needed to mix a project, built once (it allocates and reads impulse responses),
/// then run block by block by `render` without allocating.
pub(crate) struct Mixer {
    pub voices: Vec<Voice>,
    strips: Vec<Strip>,
    /// Playback only: files that could not be used as they were placed. Their clips are silent (or
    /// end early), their effects pass the sound through.
    pub problems: Vec<DawError>,
    /// The effects that do, for want of a file: tried again by the next mixer.
    without: Vec<u32>,
    block: usize,
    /// The master, summed in 64-bit and rounded to 32-bit once (review D11).
    sum: (Vec<f64>, Vec<f64>),
    /// Frames a changed gain takes to arrive.
    ramp: u32,
    /// The threads that share out the tracks' instruments and effects (D-055, D-056), where the
    /// owner gave it some: playback's feeder and an export always; the device's callback only
    /// when the person turned that on (`audio.output --spread`). Owned with whoever made it, so
    /// a mixer that is replaced never ends the threads on the audio thread.
    pub crew: Option<Arc<crate::crew::Crew>>,
    /// Which strips the crew may take.
    shared: Vec<u16>,
    /// Feeder only: instruments this mixer no longer has because the callback takes them over
    /// (`Split::handovers`). The feeder writes the frame where it took this mixer.
    pub handovers: Vec<Arc<AtomicU64>>,
    pub live: LiveIn,
    /// Mixers the audio thread is done with are strung together here until another thread
    /// frees them (`play.rs`): the audio thread itself never frees memory.
    pub next: Option<Box<Mixer>>,
}

/// A clip's file ready to play, and how much of it there is at the project's rate: a WAV at that
/// rate streams from disk; anything else plays from memory, converted if it has another rate
/// (agreed to when it was placed). The file must still be what was placed (review A3), `was` its
/// rate and frames then: at another rate it is refused, as it would be converted silently; one that
/// is shorter now comes with the error that says so, for the caller to judge.
fn clip_source(path: &Path, was: (u32, u64), rate: u32, sources: &Sources) -> Result<(Src, u64, Option<DawError>), DawError> {
    let (src, frames, now) = match plain_wav(path, rate) {
        Some(n) => (Src::File(path.to_path_buf()), n.min(was.1), (rate, n)),
        None => {
            let d = sources.get(path, rate)?;
            let (n, now) = (d.frames(), (d.file_rate, d.file_frames));
            (Src::Memory(d), n, now)
        }
    };
    let changed = || {
        let what = |(r, n): (u32, u64)| format!("{r} Hz, {:.2} s ({n} frames)", n as f64 / f64::from(r.max(1)));
        DawError::new(Code::AudioChanged, format!("{}: placed as {}, now {}", path.display(), what(was), what(now)))
    };
    if now.0 != was.0 {
        return Err(changed());
    }
    Ok((src, frames, (now.1 < was.1).then(changed)))
}

/// Build the mixer. Muted tracks are left out; if any track is soloed, only soloed tracks play.
/// MIDI clips are silent until instruments exist (M3); placeholder audio clips have no file. Each
/// file's header is checked here. One that is missing, unreadable or changed (E5028) stops an
/// export; playback goes on without it, and `Mixer::problems` says why.
///
/// `held` is for playback: the effects the running mixer holds, by id, with the settings and
/// tempo they were built from. An effect found there unchanged is not built again; a stand-in
/// takes its place until `Mixer::inherit` swaps the running one in, sound and all.
#[cfg(test)]
pub(crate) fn mixer(p: &Project, block: usize, held: Option<&Held>, sources: &Sources) -> Result<Mixer, DawError> {
    mixer_for(p, block, held, sources, Part::Tape, None, None)
}

/// The mixer for one part of the project. Instruments come from `rack`.
///
/// A mixer that has instruments holds a strip for every one it is given, also a muted one: the
/// plugin must hear every note-off even while silenced, or it would resume with notes stuck on.
///
/// `split` (D-056): while the song plays, which instruments are the callback's (`Part::Live`)
/// and which the feeder's (`Part::Tape`). `None`: the callback has them all (the song is
/// stopped), and the feeder none.
pub(crate) fn mixer_for(p: &Project, block: usize, held: Option<&Held>, sources: &Sources, part: Part, rack: Option<&crate::rack::Rack>, split: Option<&Split>) -> Result<Mixer, DawError> {
    let any_solo = p.tracks.iter().any(|t| t.solo);
    let fpt = p.frames_per_tick();
    let rate = f64::from(p.sample_rate);
    // By file and by what it was when the clip was placed: two clips of one file can differ in that.
    let mut checked = std::collections::HashMap::<(PathBuf, u32, u64), Option<(Src, u64)>>::new();
    let (mut voices, mut strips) = (Vec::new(), Vec::new());
    let (mut problems, mut without) = (Vec::new(), Vec::new());
    for t in p.tracks.iter() {
        let audible = !t.mute && (!any_solo || t.solo);
        let in_callback = split.is_none_or(|s| s.live.contains(&t.id));
        let wanted = match part {
            Part::All => audible,
            Part::Live => in_callback,
            Part::Tape => !in_callback,
        };
        let mut inst = if wanted { rack.and_then(|r| r.source(p, t, part == Part::All)) } else { None };
        if part == Part::Live
            && let (Some(i), Some((_, at))) = (&mut inst, split.and_then(|s| s.handovers.iter().find(|h| h.0 == t.id)))
        {
            i.take_over_at(at.clone());
        }
        // A track whose input is heard live (D-057): the callback's, like a keyboard's instrument.
        let input = (part == Part::Live).then(|| t.sound_inputs()).flatten().map(|(l, r)| (usize::from(l.max(1)) - 1, usize::from(r.max(1)) - 1));
        if (part == Part::Live && inst.is_none() && input.is_none()) || (part != Part::Live && !audible && inst.is_none()) {
            continue;
        }
        let first = voices.len();
        for c in p.clips.iter().filter(|c| part != Part::Live && c.track == t.id && c.has_audio_file()) {
            let Content::Audio { source, frames, rate: placed_rate, .. } = &c.content else { continue };
            let path = PathBuf::from(source);
            let as_placed = (path.clone(), *placed_rate, *frames);
            let got = match checked.get(&as_placed) {
                Some(x) => x.clone(),
                None => {
                    let found = |sources: &Sources| clip_source(&path, (*placed_rate, *frames), p.sample_rate, sources);
                    let x = if held.is_none() {
                        // An export never leaves a hole silently: it names the file.
                        if !path.is_file() {
                            return Err(DawError::new(Code::AudioMissing, path.display().to_string()));
                        }
                        let (src, n, shorter) = found(sources)?;
                        if let Some(err) = shorter {
                            return Err(err);
                        }
                        Some((src, n))
                    } else if !sources.there(source) {
                        None // the window shows its clips as missing (D-049)
                    } else {
                        match found(sources) {
                            Ok((src, n, shorter)) => {
                                problems.extend(shorter);
                                Some((src, n))
                            }
                            Err(err) => {
                                if err.code == Code::AudioMissing {
                                    sources.mark_gone(source); // it went between the look and now
                                }
                                problems.push(err);
                                None
                            }
                        }
                    };
                    checked.insert(as_placed, x.clone());
                    x
                }
            };
            let Some((src, file_frames)) = got else { continue };
            let from = (c.offset as f64 * fpt).round() as u64;
            let len = ((c.length as f64 * fpt).round() as u64).min(file_frames.saturating_sub(from));
            let frames_of = |t: i64| ((t as f64 * fpt).round() as u64).min(len);
            voices.push(Voice { src, at: (c.start as f64 * fpt).round() as u64, from, len, gain: gain(c.gain_db), fade_in: frames_of(c.fade_in), fade_out: frames_of(c.fade_out) });
        }
        if voices.len() == first && inst.is_none() && input.is_none() {
            continue; // nothing on this track makes sound yet
        }
        let (mut effects, mut ids) = (Vec::new(), Vec::new());
        for f in t.effects.iter().filter(|f| !f.bypass) {
            let same = held.and_then(|h| h.get(&f.id)).is_some_and(|(old, tempo)| old == f && *tempo == p.tempo_bpm.to_bits());
            // Playback only: an IR Reverb with no file yet, a missing one or one it cannot use passes
            // sound through, instead of stopping the music. An export still refuses it.
            let no_file_yet = held.is_some() && f.file.as_deref().is_none_or(|x| !sources.there(x)) && crucible_dsp::kind(&f.kind).is_some_and(|k| k.needs_file);
            effects.push(if same {
                Box::new(crucible_dsp::Hole)
            } else {
                match if no_file_yet { Ok(None) } else { super::fx::build(f, p, rate).map(Some) } {
                    Ok(Some(x)) => x,
                    Err(err) if held.is_none() => return Err(err),
                    silent => {
                        problems.extend(silent.err());
                        without.push(f.id);
                        Box::new(crucible_dsp::Hole)
                    }
                }
            });
            ids.push((f.id, same));
        }
        let tail = effects.iter().map(|e| e.tail()).sum();
        let out = strip_out(p, t, any_solo);
        let inst_end = inst.as_ref().map_or(0, |i| i.end(p.sample_rate));
        let meter = (part == Part::Live).then(|| Arc::new(crate::rack::Meter { track: t.id, peak: Default::default() }));
        let crewed = !effects.is_empty() || inst.is_some();
        let room = if inst.is_some() { block } else { 0 };
        strips.push(Strip { track: t.id, voices: first..voices.len(), effects, ids, peak: (0.0, 0.0), level: Level::new(t.id, out), aim: out, now: out, ramp: 0, buf: (vec![0.0; block], vec![0.0; block]), tail, inst, made: (vec![0.0; room], vec![0.0; room]), inst_end, meter, crewed, input });
    }
    let listens = strips.iter().any(|s| s.input.is_some());
    let ramp = ramp_frames(p.sample_rate);
    let shared = strips.iter().enumerate().filter(|(_, s)| s.crewed).map(|(i, _)| i as u16).collect();
    // The feeder lets go of a track the callback takes over at the first block it mixes without it.
    let handovers = match (part, split) {
        (Part::Tape, Some(s)) => s.handovers.iter().map(|h| h.1.clone()).collect(),
        _ => Vec::new(),
    };
    Ok(Mixer { voices, strips, problems, without, block, sum: (vec![0.0; block], vec![0.0; block]), ramp, crew: None, shared, handovers, live: LiveIn { rolling: part != Part::Live, paused: false, keys: Vec::with_capacity(256), listens, input: if listens { vec![0.0; block * crucible_audio_io::input::MAX_CHANNELS] } else { Vec::new() }, in_ch: 0 }, next: None })
}

impl Mixer {
    /// A mixer with nothing in it: what the audio thread holds before the first real one.
    pub(crate) fn empty() -> Mixer {
        Mixer { voices: Vec::new(), strips: Vec::new(), problems: Vec::new(), without: Vec::new(), block: 0, sum: (Vec::new(), Vec::new()), ramp: 0, crew: None, shared: Vec::new(), handovers: Vec::new(), live: LiveIn::default(), next: None }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.strips.is_empty()
    }

    /// Each strip's level, for the engine to move while a fader is dragged.
    pub(crate) fn levels(&self) -> Vec<Arc<Level>> {
        self.strips.iter().map(|s| s.level.clone()).collect()
    }

    /// The live strips' meters, for whoever shows them.
    pub(crate) fn meters(&self) -> Vec<Arc<crate::rack::Meter>> {
        self.strips.iter().filter_map(|s| s.meter.clone()).collect()
    }

    /// The audio thread, after a block: leave each track's level where the meters read it.
    pub(crate) fn publish_peaks(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        for s in &mut self.strips {
            if let Some(m) = &s.meter {
                m.peak[0].fetch_max(s.peak.0.to_bits(), Relaxed);
                m.peak[1].fetch_max(s.peak.1.to_bits(), Relaxed);
            }
            s.peak = (0.0, 0.0);
        }
    }
}

/// Effects a running mixer holds: id to (settings, tempo bits).
pub(crate) type Held = std::collections::HashMap<u32, (crucible_project::Effect, u64)>;

impl Mixer {
    /// What this mixer's effects were built from, to pass as `held` when building its successor.
    pub(crate) fn held(&self, p: &Project) -> Held {
        let ids: std::collections::HashSet<u32> = self.strips.iter().flat_map(|s| s.ids.iter().map(|i| i.0)).filter(|i| !self.without.contains(i)).collect();
        p.tracks.iter().flat_map(|t| &t.effects).filter(|f| ids.contains(&f.id)).map(|f| (f.id, (f.clone(), p.tempo_bpm.to_bits()))).collect()
    }

    /// Playback, after an edit: take the running effects out of `old`, the mixer this one
    /// replaces. An unchanged effect moves over whole; a changed one was built fresh and adopts
    /// the old one's sound. Pointer swaps only.
    pub(crate) fn inherit(&mut self, old: &mut Mixer) {
        let ramp = self.ramp.max(1);
        for s in &mut self.strips {
            // The gain carries on from where the old mixer had it, and glides to the new one.
            if let Some(o) = old.strips.iter().find(|o| o.track == s.track)
                && o.now != s.aim
            {
                (s.now, s.ramp) = (o.now, ramp);
            }
            for (k, (id, stand_in)) in s.ids.iter_mut().enumerate() {
                let Some((o, j)) = old.strips.iter_mut().find_map(|o| o.ids.iter().position(|i| i.0 == *id).map(|j| (o, j))) else { continue };
                if *stand_in {
                    std::mem::swap(&mut s.effects[k], &mut o.effects[j]);
                    // `old` may itself never have run (a mixer replaced before the audio thread
                    // took it): then what it held for this effect was a stand-in too.
                    *stand_in = o.ids[j].1;
                } else {
                    s.effects[k].adopt(&mut *o.effects[j]);
                }
            }
            if let Some(new) = &mut s.inst
                && let Some(was) = old.strips.iter_mut().find_map(|o| o.inst.as_deref_mut().filter(|i| i.track() == new.track()))
            {
                new.adopt(was);
            }
        }
    }

    /// The feeder, as playback ends (D-056): the instruments it mixed let go of every note their
    /// clips hold, so nothing is left sounding when the callback has them again after Stop.
    pub(crate) fn let_go(&mut self, at: u64) {
        for s in &mut self.strips {
            if let Some(inst) = &mut s.inst {
                let k = s.made.0.len().min(64);
                inst.fill(at, false, &[], &mut s.made.0[..k], &mut s.made.1[..k]);
            }
        }
    }

    /// Before an export: what the instruments still sound of (a key held down, a long release) rings
    /// out unheard, for ten seconds of sound at most. Until 2026-12-23 the file began with it.
    fn ring_out(&mut self, rate: u32, stop: &AtomicBool) {
        let _no_denormals = crucible_dsp::denormal::NoDenormals::new();
        let (enough, most) = (rate as usize / 10, rate as usize * 10);
        for s in &mut self.strips {
            let Some(inst) = &mut s.inst else { continue };
            let (l, r) = (&mut s.made.0, &mut s.made.1);
            let (mut done, mut quiet) = (0, 0);
            while quiet < enough && done < most && !stop.load(Relaxed) {
                inst.fill(0, false, &[], l, r);
                let loud = l.iter().chain(r.iter()).any(|x| x.abs() >= RING_FLOOR);
                (done, quiet) = (done + l.len(), if loud { 0 } else { quiet + l.len() });
            }
        }
    }

    /// The keyboards' keys and pedals go up at the next block, on every track.
    pub(crate) fn drop_keys(&mut self) {
        self.strips.iter_mut().filter_map(|s| s.inst.as_mut()).for_each(|i| i.drop_keys());
    }

    /// Each audible track's id and its peak since the last call.
    pub(crate) fn take_peaks(&mut self, into: &mut Vec<(u32, f32, f32)>) {
        for s in &mut self.strips {
            match into.iter_mut().find(|m| m.0 == s.track) {
                Some(m) => (m.1, m.2) = (m.1.max(s.peak.0), m.2.max(s.peak.1)),
                None => into.push((s.track, s.peak.0, s.peak.1)),
            }
            s.peak = (0.0, 0.0);
        }
    }
    /// The frame just after the last sound, effect tails included.
    pub(crate) fn end_frame(&self) -> u64 {
        self.strips.iter().map(|s| self.voices[s.voices.clone()].iter().map(|v| v.at + v.len).max().unwrap_or(0).max(s.inst_end) + s.tail).max().unwrap_or(0)
    }

    /// The frame just after the last clip, without tails.
    pub(crate) fn clips_end(&self) -> u64 {
        self.voices.iter().map(|v| v.at + v.len).max().unwrap_or(0)
    }
}

/// Mix timeline frames `start .. start + left.len()` (at most the mixer's block size) into `left`
/// and `right`, overwriting them. Per track: its clips are summed, its effects run, then its gain
/// and pan, into the master. `fetch(voice, file_frame, l, r)` supplies a clip's samples into the
/// scratch buffers. Nothing here allocates or touches files itself, so the audio callback can use
/// it with a fetch that reads buffers a disk thread keeps filled (one render path, rule 5).
pub(crate) fn render(
    m: &mut Mixer,
    start: u64,
    left: &mut [f32],
    right: &mut [f32],
    scratch: (&mut [f32], &mut [f32]),
    mut fetch: impl FnMut(usize, u64, &mut [f32], &mut [f32]) -> Result<(), DawError>,
) -> Result<(), DawError> {
    // Denormals are zero while mixing, plugins included (review D4): on the feeder, in the
    // device's callback and in an export alike, so all three still give the same samples.
    let _no_denormals = crucible_dsp::denormal::NoDenormals::new();
    let n = left.len();
    debug_assert!(n <= m.block);
    let end = start + n as u64;
    let Mixer { voices, strips, live, sum, ramp, crew, shared, .. } = m;
    let (ml, mr) = (&mut sum.0[..n], &mut sum.1[..n]);
    ml.fill(0.0);
    mr.fill(0.0);
    // 1. Each track's clips of audio go into its buffer, on this thread: it owns the open files.
    for s in strips.iter_mut() {
        let (tl, tr) = (&mut s.buf.0[..n], &mut s.buf.1[..n]);
        tl.fill(0.0);
        tr.fill(0.0);
        for i in s.voices.clone() {
            let v = &voices[i];
            let (a, b) = (v.at.max(start), (v.at + v.len).min(end));
            if a >= b {
                continue;
            }
            let k = (b - a) as usize;
            let (sl, sr) = (&mut scratch.0[..k], &mut scratch.1[..k]);
            fetch(i, v.from + (a - v.at), sl, sr)?;
            let o = (a - start) as usize;
            let p0 = a - v.at; // where this block starts inside the clip
            if p0 >= v.fade_in && p0 + (k as u64) + v.fade_out <= v.len {
                for j in 0..k {
                    tl[o + j] += sl[j] * v.gain;
                    tr[o + j] += sr[j] * v.gain;
                }
            } else {
                for j in 0..k {
                    let g = v.gain * v.fade_at(p0 + j as u64);
                    tl[o + j] += sl[j] * g;
                    tr[o + j] += sr[j] * g;
                }
            }
        }
    }
    // 2. Each track's instrument and effects. With a crew and more than one track for it, side by
    //    side on several threads (D-055, D-056); the rest, and everything without a crew, here.
    let live = &*live;
    match crew.as_ref().filter(|_| shared.len() >= 2) {
        Some(crew) => {
            let (all, count) = (Strips(strips.as_mut_ptr()), strips.len());
            // SAFETY: `shared` lists each crewed strip once, so no two jobs reach the same strip;
            // `meanwhile` reaches only the strips that are not crewed; and `strips` itself is
            // not used again until `run` has returned, which it does only when every job is done.
            let ok = crew.run(shared.len(), &|k| unsafe { all.at(usize::from(shared[k])) }.process(start, n, live), || {
                for i in 0..count {
                    let s = unsafe { all.at(i) };
                    if !s.crewed {
                        s.process(start, n, live);
                    }
                }
            });
            if !ok {
                return Err(DawError::new(Code::Panic, "an instrument or effect failed on a mixing thread; the log has the place"));
            }
        }
        None => strips.iter_mut().for_each(|s| s.process(start, n, live)),
    }
    // 3. Gain and pan, then the master, track by track in the project's order: the sum does not
    //    depend on which thread finished first.
    for s in strips.iter_mut() {
        let (tl, tr) = (&s.buf.0[..n], &s.buf.1[..n]);
        // Where the fader is now. A new value is reached over a few milliseconds, never in one
        // step (review D10). An export's gains never move, so it takes the plain path below.
        let aim = s.level.get();
        if aim != s.aim {
            (s.aim, s.ramp) = (aim, (*ramp).max(1));
        }
        let (mut pl, mut pr) = s.peak;
        for j in 0..n {
            if s.ramp > 0 {
                let left_to_go = s.ramp as f32;
                s.now.0 += (s.aim.0 - s.now.0) / left_to_go;
                s.now.1 += (s.aim.1 - s.now.1) / left_to_go;
                s.ramp -= 1;
                if s.ramp == 0 {
                    s.now = s.aim;
                }
            }
            // An effect's own fault stays on its track instead of reaching the master. The
            // product of two 32-bit floats is exact in 64 bits, and so is every track's share
            // of the master until it is rounded once at the end (review D11).
            let (a, b) = (f64::from(finite(tl[j])) * f64::from(s.now.0), f64::from(finite(tr[j])) * f64::from(s.now.1));
            ml[j] += a;
            mr[j] += b;
            pl = pl.max(a.abs() as f32);
            pr = pr.max(b.abs() as f32);
        }
        s.peak = (pl, pr);
    }
    for j in 0..n {
        (left[j], right[j]) = (ml[j] as f32, mr[j] as f32);
    }
    Ok(())
}

/// The sample, or silence if it is not a number.
fn finite(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

/// Small deterministic noise source for dither, so two exports of one project are identical.
struct Xorshift(u64);
impl Xorshift {
    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Rate conversion for an export, streamed a block at a time: the same converter as on import
/// (`resampler`), both channels together. Its start-up delay
/// is trimmed and its length is the exact ratio rounded up, so a converted export lines up with
/// the project's timeline.
struct Converter {
    rs: rubato::Fft<f64>,
    from: u32,
    to: u32,
    /// One input chunk, channel 0 then channel 1; `filled` frames of it are real so far.
    chunk: usize,
    inbuf: Vec<f64>,
    filled: usize,
    /// Room for one chunk's output, channel 0 then channel 1, and the same as f32 to hand on.
    cap: usize,
    outbuf: Vec<f64>,
    l: Vec<f32>,
    r: Vec<f32>,
    skip: usize,
    fed: u64,
    made: u64,
}

type Out<'a> = dyn FnMut(&[f32], &[f32]) -> Result<(), DawError> + 'a;

impl Converter {
    fn new(from: u32, to: u32) -> Result<Converter, DawError> {
        use rubato::Resampler;
        let rs = resampler(from, to, 2).map_err(|e| Self::fail(from, to, e))?;
        let (chunk, cap, skip) = (rs.input_frames_next(), rs.output_frames_max(), rs.output_delay());
        Ok(Converter { rs, from, to, chunk, inbuf: vec![0.0; 2 * chunk], filled: 0, cap, outbuf: vec![0.0; 2 * cap], l: vec![0.0; cap], r: vec![0.0; cap], skip, fed: 0, made: 0 })
    }

    fn fail(from: u32, to: u32, why: String) -> DawError {
        DawError::new(Code::ConvertFailed, format!("export, {from} Hz to {to} Hz: {why}"))
    }

    fn push(&mut self, l: &[f32], r: &[f32], out: &mut Out) -> Result<(), DawError> {
        let mut i = 0;
        while i < l.len() {
            let n = (self.chunk - self.filled).min(l.len() - i);
            for j in 0..n {
                self.inbuf[self.filled + j] = f64::from(l[i + j]);
                self.inbuf[self.chunk + self.filled + j] = f64::from(r[i + j]);
            }
            (self.filled, self.fed, i) = (self.filled + n, self.fed + n as u64, i + n);
            if self.filled == self.chunk {
                self.run(None, u64::MAX, out)?;
                self.filled = 0;
            }
        }
        Ok(())
    }

    /// The rest: the frames still buffered, then silence through the resampler until the whole
    /// converted length is out.
    fn finish(&mut self, out: &mut Out) -> Result<(), DawError> {
        let expected = crucible_project::frames_at(self.fed, self.from, self.to);
        let mut real = self.filled;
        while self.made < expected {
            self.inbuf[real..self.chunk].fill(0.0);
            self.inbuf[self.chunk + real..].fill(0.0);
            self.run(Some(real), expected - self.made, out)?;
            real = 0;
        }
        Ok(())
    }

    fn run(&mut self, partial: Option<usize>, limit: u64, out: &mut Out) -> Result<(), DawError> {
        use rubato::audioadapter_buffers::direct::SequentialSlice;
        use rubato::{Indexing, Resampler};
        let (from, to) = (self.from, self.to);
        let input = SequentialSlice::new(&self.inbuf[..], 2, self.chunk).map_err(|e| Self::fail(from, to, e.to_string()))?;
        let mut output = SequentialSlice::new_mut(&mut self.outbuf[..], 2, self.cap).map_err(|e| Self::fail(from, to, e.to_string()))?;
        let idx = Indexing { partial_len: partial, ..Default::default() };
        let (_, made) = self.rs.process_into_buffer(&input, &mut output, Some(&idx)).map_err(|e| Self::fail(from, to, e.to_string()))?;
        let dropped = self.skip.min(made);
        self.skip -= dropped;
        let take = ((made - dropped) as u64).min(limit) as usize;
        for j in 0..take {
            self.l[j] = self.outbuf[dropped + j] as f32;
            self.r[j] = self.outbuf[self.cap + dropped + j] as f32;
        }
        self.made += take as u64;
        if take > 0 { out(&self.l[..take], &self.r[..take]) } else { Ok(()) }
    }
}

/// Where an export's samples go: a WAV writer, or the MP3 encoder and its file. Either one
/// measures the peak of what it is given and counts the samples it had to clip.
enum Sink {
    Wav { w: hound::WavWriter<std::io::BufWriter<File>>, bits: String, dither: bool, full: f32, noise: Xorshift },
    Mp3 { enc: Box<mp3lame_encoder::Encoder>, file: std::io::BufWriter<File>, buf: Vec<u8> },
}

impl Sink {
    fn write(&mut self, l: &[f32], r: &[f32], peak: &mut f32, overs: &mut u64) -> Result<(), String> {
        match self {
            Sink::Wav { w, bits, dither, full, noise } => {
                for k in 0..l.len() {
                    for s in [l[k], r[k]] {
                        *peak = peak.max(s.abs());
                        let res = if bits == "32f" {
                            w.write_sample(s)
                        } else {
                            let d = if *dither { noise.unit() - noise.unit() } else { 0.0 };
                            let v = (s * *full + d).round();
                            if v > *full - 1.0 || v < -*full {
                                *overs += 1;
                            }
                            w.write_sample(v.clamp(-*full, *full - 1.0) as i32)
                        };
                        res.map_err(|e| e.to_string())?;
                    }
                }
                Ok(())
            }
            Sink::Mp3 { enc, file, buf } => {
                for (a, b) in l.iter().zip(r) {
                    *peak = peak.max(a.abs()).max(b.abs());
                    *overs += u64::from(a.abs() > 1.0) + u64::from(b.abs() > 1.0);
                }
                buf.clear();
                buf.reserve(mp3lame_encoder::max_required_buffer_size(l.len()));
                enc.encode_to_vec(mp3lame_encoder::DualPcm { left: l, right: r }, buf).map_err(|e| e.to_string())?;
                std::io::Write::write_all(file, buf).map_err(|e| e.to_string())
            }
        }
    }

    fn finish(self) -> Result<(), String> {
        use std::io::{Seek, SeekFrom, Write};
        match self {
            Sink::Wav { w, .. } => w.finalize().map_err(|e| e.to_string()),
            Sink::Mp3 { mut enc, mut file, mut buf } => {
                buf.clear();
                buf.reserve(7200);
                enc.flush_to_vec::<mp3lame_encoder::FlushGap>(&mut buf).map_err(|e| e.to_string())?;
                file.write_all(&buf).map_err(|e| e.to_string())?;
                // The LAME tag in the first frame tells players how much padding to skip, so the
                // song starts and ends where it should.
                let mut tag = Vec::with_capacity(enc.lame_tag_size());
                if enc.lame_tag_encode_to_vec(&mut tag).is_some() {
                    file.seek(SeekFrom::Start(enc.id3v2_tag_size() as u64)).map_err(|e| e.to_string())?;
                    file.write_all(&tag).map_err(|e| e.to_string())?;
                }
                file.flush().map_err(|e| e.to_string())
            }
        }
    }
}

/// Below this level (-96 dBFS, the smallest step of a 16-bit file) a ringing instrument counts as
/// silent, and the longest a whole-song export waits for that, in seconds.
const RING_FLOOR: f32 = 1.584_893_2e-5;
const RING_CAP: u64 = 60;

/// Sample rates an export can be written at.
pub(crate) const EXPORT_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];

fn project_export(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let file = PathBuf::from(a.need_text("file")?);
    let fail = |why: String| DawError::new(Code::ExportFailed, format!("{}: {why}", file.display()));
    // The name says what is in the file, so any other ending would name it wrongly.
    let mp3 = match file.extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("mp3") => true,
        Some("wav" | "wave") => false,
        _ => return Err(fail("give it a name ending in .wav or .mp3".into())),
    };
    if let Some(why) = file.file_name().and_then(|n| crucible_project::name_problem(&n.to_string_lossy())) {
        return Err(fail(why));
    }
    if let Some(folder) = file.parent().filter(|d| !d.as_os_str().is_empty() && !d.is_dir()) {
        return Err(fail(format!("there is no folder {}", folder.display())));
    }
    // Never over a recording this project plays: audio is used where it is (D-049), so that would
    // destroy the original, and the export reads it while it writes.
    if let Some(used) = crucible_project::audio_files(&e.project).into_iter().find(|f| same_file(Path::new(f), &file)) {
        return Err(fail(format!("this project plays that file ({used}); choose another name")));
    }
    if file.exists() {
        if a.flag("replace") != Some(true) {
            return Err(already_there(&file));
        }
        // Found out now, not after minutes of mixing.
        if let Err(err) = std::fs::OpenOptions::new().append(true).open(&file) {
            return Err(fail(format!("it cannot be replaced: it is read-only, or another program has it open ({err})")));
        }
    }
    // What is on the disk now, not what was read when the project was opened. A slow share is heard
    // out: the export opens every file on it anyway.
    refresh_within(e, crucible_project::audio_files(&e.project), std::time::Duration::from_secs(60));
    let bits = a.text("bits").unwrap_or("24").to_string();
    let dither = !mp3 && bits == "16" && a.text("dither") != Some("off");
    let p = &e.project;
    // MP3 holds 32, 44.1 or 48 kHz: a project at a higher rate becomes 48 kHz unless told.
    let out_rate = match a.int("rate") {
        Some(r) => {
            let r = u32::try_from(r).unwrap_or(0);
            if !EXPORT_RATES.contains(&r) {
                return Err(DawError::new(Code::BadArgument, format!("--rate {r}: choose one of {EXPORT_RATES:?}")));
            }
            if mp3 && r > 48_000 {
                return Err(DawError::new(Code::BadArgument, format!("--rate {r}: an MP3 holds 44100 or 48000 Hz at most")));
            }
            r
        }
        None if mp3 && p.sample_rate > 48_000 => 48_000,
        None => p.sample_rate,
    };
    let fpt = p.frames_per_tick();
    let mut m = mixer_for(p, BLOCK, None, &e.sources, Part::All, Some(&e.rack), None)?;
    // The tracks' instruments and effects on several cores (D-055, D-056): the same samples, sooner.
    m.crew = crate::crew::Crew::new(crate::crew::hands(), false).map(Arc::new);
    let start = (super::clips::ticks(a.number("start").unwrap_or(0.0))?.max(0) as f64 * fpt).round() as u64;
    let mut end = match a.number("end") {
        Some(b) => (super::clips::ticks(b)? as f64 * fpt).round() as u64,
        None => m.end_frame().max(set_end(p)),
    };
    if end <= start {
        return Err(DawError::new(
            Code::ExportFailed,
            if a.number("end").is_none() { "nothing to export: no audible audio clips, and no notes on a track with a loaded instrument".to_string() } else { "the end is not after the start".to_string() },
        ));
    }
    // A whole-song export does not cut an instrument that is still ringing where the song would
    // end (a held pedal, a long release): it plays on until the mix has stayed under RING_FLOOR
    // for a second, RING_CAP seconds at most (Q23, asked for 2026-11-28).
    let ring_out = a.number("end").is_none() && e.rack.any_loaded();
    let (first_end, settle) = (end, u64::from(p.sample_rate));
    let ring_cap = end + RING_CAP * u64::from(p.sample_rate);
    let mut quiet = 0u64;
    // A WAV file counts its bytes in 32 bits. Past that the writer starts again from 0 and the
    // file is damaged without a word, so it is refused before anything is written.
    if !mp3 {
        let wide = match bits.as_str() { "16" => 2, "24" => 3, _ => 4 };
        let bytes = crucible_project::frames_at(if ring_out { ring_cap } else { end } - start, p.sample_rate, out_rate) * 2 * wide;
        if bytes > u64::from(u32::MAX) - 4096 {
            let hours = (end - start) as f64 / f64::from(p.sample_rate) / 3600.0;
            return Err(fail(format!("{hours:.1} hours at these settings is {:.1} GB, and a WAV file holds 4 GB at most. Export part of the song, a lower rate or fewer bits, or an MP3", bytes as f64 / 1_073_741_824.0)));
        }
    }
    // Written beside the target and renamed at the end, so a failed export never leaves a
    // half-file under the real name.
    let tmp = file.with_extension(if mp3 { "mp3.part" } else { "wav.part" });
    let mut conv = if out_rate != p.sample_rate { Some(Converter::new(p.sample_rate, out_rate)?) } else { None };
    let sink = if mp3 {
        let mut b = mp3lame_encoder::Builder::new().ok_or_else(|| fail("the MP3 encoder could not start".into()))?;
        b.set_num_channels(2).map_err(|err| fail(format!("MP3 encoder: {err}")))?;
        b.set_sample_rate(out_rate).map_err(|err| fail(format!("MP3 encoder: {err}")))?;
        b.set_brate(mp3lame_encoder::Bitrate::Kbps320).map_err(|err| fail(format!("MP3 encoder: {err}")))?;
        b.set_quality(mp3lame_encoder::Quality::Best).map_err(|err| fail(format!("MP3 encoder: {err}")))?;
        let enc = b.build().map_err(|err| fail(format!("MP3 encoder: {err}")))?;
        let f = File::create(&tmp).map_err(|err| fail(err.to_string()))?;
        Sink::Mp3 { enc: Box::new(enc), file: std::io::BufWriter::new(f), buf: Vec::new() }
    } else {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: out_rate,
            bits_per_sample: match bits.as_str() { "16" => 16, "24" => 24, _ => 32 },
            sample_format: if bits == "32f" { hound::SampleFormat::Float } else { hound::SampleFormat::Int },
        };
        let w = hound::WavWriter::create(&tmp, spec).map_err(|err| fail(err.to_string()))?;
        let full = match bits.as_str() { "16" => 32768.0f32, "24" => 8_388_608.0, _ => 1.0 };
        Sink::Wav { w, bits: bits.clone(), dither, full, noise: Xorshift(0x9E37_79B9_7F4A_7C15) }
    };
    let mut sink = Some(sink);
    let (mut left, mut right, mut sl, mut sr) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK], vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    // One reader per clip, opened when the clip starts and closed when it ends.
    let mut readers: Vec<Option<Reader>> = m.voices.iter().map(|_| None).collect();
    let spans: Vec<(u64, Src)> = m.voices.iter().map(|v| (v.at + v.len, v.src.clone())).collect();
    let (mut peak, mut overs) = (0.0f32, 0u64);
    let mut pos = start;
    let t0 = std::time::Instant::now();
    // For the window's progress bar and its Cancel (`Engine::progress`).
    let progress = e.progress();
    progress.cancel.store(false, Relaxed);
    progress.total.store(end - start, Relaxed);
    let mut cancelled = false;
    // Instruments leave the live sound for the length of the export and are told it is one, so
    // a sampled instrument takes the time it needs per block instead of skipping notes.
    let instruments = e.rack.any_loaded();
    if instruments {
        super::play::pause_live(e, true);
        e.rack.offline(true, p.sample_rate);
        m.ring_out(p.sample_rate, &progress.cancel);
    }
    let result = (|| -> Result<(), DawError> {
        let out = sink.as_mut().expect("made above");
        let mut put = |l: &[f32], r: &[f32]| out.write(l, r, &mut peak, &mut overs).map_err(fail);
        loop {
            if pos >= end {
                if !ring_out || quiet >= settle || pos >= ring_cap {
                    break;
                }
                end = (pos + BLOCK as u64).min(ring_cap);
            }
            progress.done.store(pos - start, Relaxed);
            if progress.cancel.load(Relaxed) {
                cancelled = true;
                return Ok(());
            }
            let n = BLOCK.min((end - pos) as usize);
            render(&mut m, pos, &mut left[..n], &mut right[..n], (&mut sl, &mut sr), |i, from, l, r| {
                if readers[i].is_none() {
                    readers[i] = Some(Reader::open(&spans[i].1)?);
                }
                readers[i].as_mut().expect("opened above").read(from, l, r)
            })?;
            for (i, (until, _)) in spans.iter().enumerate() {
                if *until <= pos + n as u64 {
                    readers[i] = None;
                }
            }
            let loud = left[..n].iter().chain(&right[..n]).any(|s| s.abs() >= RING_FLOOR);
            quiet = if loud { 0 } else { quiet + n as u64 };
            match &mut conv {
                Some(c) => c.push(&left[..n], &right[..n], &mut put)?,
                None => put(&left[..n], &right[..n])?,
            }
            pos += n as u64;
        }
        if let Some(c) = &mut conv {
            c.finish(&mut put)?;
        }
        Ok(())
    })();
    let (mixed_end, clips_end) = (m.end_frame(), m.clips_end());
    m.let_go(pos); // an export stopped in the middle of a note leaves it sounding otherwise
    drop(m);
    if instruments {
        e.rack.offline(false, e.project.sample_rate);
        super::play::pause_live(e, false);
    }
    progress.done.store(0, Relaxed);
    progress.total.store(0, Relaxed);
    let p = &e.project;
    let sink = sink.expect("made above");
    // Whatever goes wrong, and when it is stopped: no half-written file stays behind.
    let written = match result {
        Err(err) => {
            drop(sink);
            Err(err)
        }
        Ok(()) if cancelled => {
            drop(sink);
            let _ = std::fs::remove_file(&tmp);
            return Ok(Reply::new("Export stopped; no file was written", json!({ "cancelled": true })));
        }
        Ok(()) => sink.finish().and_then(|()| std::fs::rename(&tmp, &file).map_err(|err| err.to_string())).map_err(fail),
    };
    if let Err(err) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    let frames = end - start;
    let secs = frames as f64 / f64::from(p.sample_rate);
    let rang = (end - first_end) as f64 / f64::from(p.sample_rate);
    let ring_cut = ring_out && end >= ring_cap && quiet < settle;
    if ring_cut {
        diag::warn(Code::ExportRingCut, format!("{}: still sounding {RING_CAP} s after the song's end, cut there", file.display()));
    }
    let tail_s = if a.number("end").is_none() && clips_end > 0 { mixed_end.saturating_sub(clips_end) as f64 / f64::from(p.sample_rate) } else { 0.0 };
    let peak_db = if peak > 0.0 { 20.0 * f64::from(peak).log10() } else { f64::NEG_INFINITY };
    if overs > 0 {
        diag::warn(Code::ExportClipped, format!("{}: {overs} samples clipped, peak {peak_db:+.2} dBFS", file.display()));
    }
    let format = if mp3 {
        "MP3, 320 kbps"
    } else {
        match bits.as_str() { "16" => if dither { "16-bit, dithered" } else { "16-bit, no dither" }, "24" => "24-bit", _ => "32-bit float" }
    };
    let converted = if out_rate != p.sample_rate { format!(", converted from {} Hz", p.sample_rate) } else { String::new() };
    let mut text = format!(
        "Exported {} ({format}, {out_rate} Hz{converted}, {secs:.2} s{}{}, peak {}) in {:.2} s",
        file.display(),
        if tail_s > 0.0 { format!(" including a {tail_s:.1} s effects tail") } else { String::new() },
        if rang > 0.0 { format!(" and {rang:.1} s more while an instrument rang out") } else { String::new() },
        if peak > 0.0 { format!("{peak_db:+.2} dBFS") } else { "silence".to_string() },
        t0.elapsed().as_secs_f64()
    );
    if overs > 0 {
        let fix = if mp3 { "; MP3 players will clip them" } else { " or export 32-bit float" };
        text.push_str(&format!("\nW5020: {overs} samples were above full scale and were clipped. Lower the master by {peak_db:.1} dB{fix}."));
    }
    if ring_cut {
        text.push_str(&format!("\nW5025: an instrument was still sounding {RING_CAP} s after the song's end; the file stops there. To choose the end yourself, drag the song's end tab."));
    }
    Ok(Reply::new(
        text,
        json!({ "file": file, "frames": frames, "seconds": secs, "rate": out_rate, "tail_seconds": tail_s, "ring_seconds": rang, "ring_cut": ring_cut, "format": format, "peak_dbfs": if peak > 0.0 { Some(peak_db) } else { None }, "clipped": overs }),
    ))
}

#[cfg(test)]
mod tests {
    //! The machine-checkable tests from docs/04-audio-quality.md, plus the refusals.
    use super::*;
    use crate::command;

    fn run(e: &mut Engine, line: &str) -> Result<Reply, DawError> {
        let mut last = Reply::text("");
        for t in command::split_statements(line).unwrap() {
            last = e.execute(&t)?;
        }
        Ok(last)
    }

    fn temp(name: &str) -> PathBuf {
        let d = crucible_diagnostics::test_folder(&format!("audio-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Write interleaved samples. Integer depths are written exactly from values on their grid.
    fn wav(path: &Path, rate: u32, channels: u16, bits: &str, samples: &[f32]) {
        let spec = hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: match bits { "16" => 16, "24" => 24, _ => 32 },
            sample_format: if bits == "32f" { hound::SampleFormat::Float } else { hound::SampleFormat::Int },
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        let full = match bits { "16" => 32768.0f32, "24" => 8_388_608.0, _ => 1.0 };
        for &s in samples {
            if bits == "32f" {
                w.write_sample(s).unwrap()
            } else {
                w.write_sample(((s * full).round() as i32).clamp(-full as i32, full as i32 - 1)).unwrap()
            }
        }
        w.finalize().unwrap();
    }

    fn noise(n: usize) -> Vec<f32> {
        let mut x = Xorshift(12345);
        (0..n).map(|_| (x.unit() - 0.5) * 1.6).collect()
    }

    fn ints(path: &Path) -> Vec<i32> {
        hound::WavReader::open(path).unwrap().samples::<i32>().map(Result::unwrap).collect()
    }
    fn floats(path: &Path) -> Vec<f32> {
        hound::WavReader::open(path).unwrap().samples::<f32>().map(Result::unwrap).collect()
    }

    /// A saved project with one track, its folder, and a folder for input files.
    fn project(name: &str) -> (Engine, PathBuf, PathBuf) {
        let root = temp(name);
        let (dir, inputs) = (root.join("song"), root.join("in"));
        std::fs::create_dir_all(&inputs).unwrap();
        let mut e = Engine::new();
        run(&mut e, &format!("track.add Gtr; project.save \"{}\"", dir.display())).unwrap();
        (e, dir, inputs)
    }

    fn import_place(e: &mut Engine, file: &Path, track: &str, at: f64) -> String {
        let r = run(e, &format!("audio.import \"{}\"", file.display())).unwrap();
        let source = r.data["source"].as_str().unwrap().to_string();
        run(e, &format!("clip.place {track} {at} \"{source}\"")).unwrap();
        source
    }

    #[test]
    fn null_test_every_format_round_trips_exactly() {
        for bits in ["16", "24", "32f"] {
            let (mut e, dir, inp) = project(&format!("null{bits}"));
            let src = inp.join("take.wav");
            wav(&src, 48_000, 2, bits, &noise(2 * 20_000));
            import_place(&mut e, &src, "Gtr", 0.0);
            let out = dir.join("mix.wav");
            run(&mut e, &format!("project.export \"{}\" --bits {bits} --dither off", out.display())).unwrap();
            if bits == "32f" {
                assert_eq!(floats(&src), floats(&out), "{bits}");
            } else {
                assert_eq!(ints(&src), ints(&out), "{bits}");
            }
            // Used where it is (D-049): nothing is copied into the project's folder.
            assert!(!dir.join("audio").exists() && !dir.join("take.wav").exists());
        }
    }

    #[test]
    fn gain_and_pan_laws() {
        let (mut e, dir, inp) = project("laws");
        let src = inp.join("dc.wav");
        wav(&src, 48_000, 1, "32f", &[0.5; 4800]);
        import_place(&mut e, &src, "Gtr", 0.0);
        let out = dir.join("x.wav");
        let export = |e: &mut Engine, setup: &str| -> (f32, f32) {
            run(e, setup).unwrap();
            run(e, &format!("project.export \"{}\" --replace --bits 32f", out.display())).unwrap();
            let f = floats(&out);
            (f[100], f[101])
        };
        assert_eq!(export(&mut e, "track.gain Gtr 0"), (0.5, 0.5), "unity, centre: exact");
        let g = crucible_dsp::math::db_to_gain(-6.0) as f32;
        assert!((f64::from(g) / 10f64.powf(-0.3) - 1.0).abs() < 1e-7, "Crucible's exp agrees with the library's");
        assert_eq!(export(&mut e, "track.gain Gtr -6"), (0.5 * g, 0.5 * g), "gain law");
        run(&mut e, "track.gain Gtr 0").unwrap();
        assert_eq!(export(&mut e, "track.pan Gtr -100"), (0.5, 0.0), "hard left");
        assert_eq!(export(&mut e, "track.pan Gtr 100"), (0.0, 0.5), "hard right");
        let half = crucible_dsp::math::cos_turns(0.125) as f32;
        assert!((half - std::f64::consts::FRAC_PI_4.cos() as f32).abs() < 1e-7);
        assert_eq!(export(&mut e, "track.pan Gtr 50"), (0.5 * half, 0.5), "half right: left at -3 dB");
        assert_eq!(export(&mut e, "track.pan Gtr 0; master.gain -6"), (0.5 * g, 0.5 * g), "master gain");
    }

    #[test]
    fn silence_determinism_mute_and_solo() {
        let (mut e, dir, inp) = project("mix");
        let out = dir.join("a.wav");
        run(&mut e, &format!("project.export \"{}\" --end 4", out.display())).unwrap();
        assert!(ints(&out).iter().all(|&s| s == 0), "an empty project renders silence");
        assert!(run(&mut e, &format!("project.export \"{}\" --replace", out.display())).is_err(), "nothing to export");

        let (a, b) = (inp.join("a.wav"), inp.join("b.wav"));
        wav(&a, 48_000, 1, "24", &[0.25; 4800]);
        wav(&b, 48_000, 1, "24", &[0.125; 4800]);
        run(&mut e, "track.add Keys").unwrap();
        import_place(&mut e, &a, "Gtr", 0.0);
        import_place(&mut e, &b, "Keys", 0.0);
        let level = |e: &mut Engine| {
            run(e, &format!("project.export \"{}\" --replace --bits 32f", out.display())).unwrap();
            floats(&out)[10]
        };
        assert_eq!(level(&mut e), 0.375, "both tracks sum");
        run(&mut e, "track.solo Keys").unwrap();
        assert_eq!(level(&mut e), 0.125, "solo plays only Keys");
        run(&mut e, "track.mute Keys").unwrap();
        assert!(run(&mut e, &format!("project.export \"{}\" --replace", out.display())).is_err(), "soloed but muted: nothing audible");
        run(&mut e, "track.mute Keys --state off; track.solo Keys --state off").unwrap();

        // Determinism, including the 16-bit dither noise.
        let (x, y) = (dir.join("x.wav"), dir.join("y.wav"));
        run(&mut e, &format!("project.export \"{}\" --bits 16", x.display())).unwrap();
        run(&mut e, &format!("project.export \"{}\" --bits 16", y.display())).unwrap();
        assert_eq!(std::fs::read(&x).unwrap(), std::fs::read(&y).unwrap());
    }

    /// Q12, decided by Dzyan 2026-11-23: overlapping clips on one track both play (they are
    /// summed). The later clip does not silence the earlier one.
    #[test]
    fn overlapping_clips_on_one_track_both_play() {
        let (mut e, dir, inp) = project("overlap");
        let (a, b) = (inp.join("a.wav"), inp.join("b.wav"));
        wav(&a, 48_000, 1, "24", &[0.25; 4800]);
        wav(&b, 48_000, 1, "24", &[0.125; 4800]);
        import_place(&mut e, &a, "Gtr", 0.0);
        import_place(&mut e, &b, "Gtr", 0.1); // 0.1 beat at 120 BPM and 48 kHz: 2,400 samples in
        let out = dir.join("o.wav");
        run(&mut e, &format!("project.export \"{}\" --bits 32f", out.display())).unwrap();
        let s = floats(&out);
        let at = |frame: usize| s[frame * s.len() / 7200];
        assert_eq!(s.len() % 7200, 0, "7,200 frames: the first clip's start to the second clip's end");
        assert_eq!((at(10), at(2410), at(4810)), (0.25, 0.375, 0.125), "first alone, both, second alone");
    }

    #[test]
    fn split_renders_the_same_audio_and_tempo_keeps_duration() {
        let (mut e, dir, inp) = project("edit");
        let src = inp.join("n.wav");
        wav(&src, 48_000, 2, "24", &noise(2 * 48_000)); // one second of stereo
        import_place(&mut e, &src, "Gtr", 1.0);
        let (a, b) = (dir.join("a.wav"), dir.join("b.wav"));
        run(&mut e, &format!("project.export \"{}\"", a.display())).unwrap();
        run(&mut e, "clip.split #1 1.5").unwrap();
        run(&mut e, &format!("project.export \"{}\"", b.display())).unwrap();
        assert_eq!(ints(&a), ints(&b), "a split clip plays the same samples");

        // At 120 BPM one second is two beats. At 60 BPM the clip stays on beat 1 and is one beat long,
        // so it now starts one second in instead of half a second: the same audio, later.
        run(&mut e, "undo; project.tempo 60").unwrap();
        let c = &e.project().clips[0];
        assert_eq!((c.start, c.length), (crucible_project::PPQ, crucible_project::PPQ));
        run(&mut e, &format!("project.export \"{}\" --replace", b.display())).unwrap();
        let (before, after) = (ints(&a), ints(&b));
        assert_eq!(after.len(), 2 * 96_000);
        assert_eq!(&after[2 * 48_000..], &before[2 * 24_000..], "same samples, starting one second in");
    }

    /// D-050 (review D1): a clip lands on the exact frame it was placed at, at any tempo and rate.
    /// With 960 ticks a beat it could only land every 600 frames at 20 BPM and 192 kHz.
    #[test]
    fn a_clip_lands_on_its_exact_frame_at_any_tempo_and_rate() {
        for (rate, bpm, frame) in [(192_000u32, 20.0, 12_346u64), (44_100, 133.7, 7_777), (48_000, 999.0, 2_885)] {
            let (mut e, dir, inp) = project(&format!("frame{rate}"));
            run(&mut e, &format!("project.rate {rate}; project.tempo {bpm}")).unwrap();
            let click = inp.join("click.wav");
            let mut x = vec![0.0f32; 100];
            x[0] = 0.5;
            wav(&click, rate, 1, "32f", &x);
            let beat = frame as f64 * bpm / (60.0 * f64::from(rate));
            import_place(&mut e, &click, "Gtr", beat);
            let out = dir.join("x.wav");
            run(&mut e, &format!("project.export \"{}\" --bits 32f", out.display())).unwrap();
            let got = floats(&out).chunks(2).position(|f| f[0] != 0.0);
            assert_eq!(got, Some(frame as usize), "{rate} Hz, {bpm} BPM");
            let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        }
    }

    /// D-050 (review D1): an audio clip trimmed at odd frames keeps every frame through tempo
    /// changes, down to 20 BPM and up to 999: each tempo plays the same samples from its beat, and
    /// back at the first tempo the export is identical.
    #[test]
    fn tempo_changes_never_lose_a_frame_of_audio() {
        let (mut e, dir, inp) = project("tempo-frames");
        let src = inp.join("n.wav");
        wav(&src, 48_000, 1, "24", &noise(48_001));
        import_place(&mut e, &src, "Gtr", 1.0);
        // 120 BPM: a beat is 24,000 frames. Trim 1,001 frames off the front and end 40,007 in.
        let b = |frames: f64| 1.0 + frames / 24_000.0;
        run(&mut e, &format!("clip.trim #1 --start {} --end {}", b(1_001.0), b(40_007.0))).unwrap();
        let want: Vec<i32> = ints(&src)[1_001..40_007].to_vec();
        let out = dir.join("x.wav");
        let export = |e: &mut Engine| {
            run(e, &format!("project.export \"{}\" --replace --bits 24", out.display())).unwrap();
            let p = e.project();
            let at = (p.clips[0].start as f64 * p.frames_per_tick()).round() as usize;
            (ints(&out), at)
        };
        let (first, at) = export(&mut e);
        let left = |s: &[i32], at: usize| s.chunks(2).skip(at).take(want.len()).map(|f| f[0]).collect::<Vec<_>>();
        assert_eq!(left(&first, at), want, "the trimmed window, exactly");
        for (k, bpm) in [20.0, 999.0, 97.3, 133.7, 61.13, 120.0, 37.5, 20.0, 999.0].into_iter().enumerate() {
            run(&mut e, &format!("project.tempo {bpm}")).unwrap();
            let (s, at) = export(&mut e);
            assert_eq!(s.len() / 2, at + want.len(), "change {k}, {bpm} BPM: the clip ends where its audio does");
            assert_eq!(left(&s, at), want, "change {k}, {bpm} BPM: every frame, none lost or added");
        }
        run(&mut e, "project.tempo 120").unwrap();
        assert_eq!(export(&mut e).0, first, "back at 120 BPM the export is identical");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    /// Review D2: an impulse response at another rate is used only with a yes, and converted it
    /// sounds as it does at its own rate. A convolution sums one product per IR sample, so twice
    /// the samples would be 6 dB louder without the level correction in `read_ir_at`. With
    /// Normalise on, too (review D9): its energy is measured per second, not per sample.
    #[test]
    fn an_impulse_response_at_another_rate_sounds_the_same_converted() {
        for normalise in ["off", "on"] {
            let mut level = Vec::new();
            for rate in [48_000u32, 96_000] {
                let (mut e, dir, inp) = project(&format!("ir{rate}{normalise}"));
                let ir = inp.join("ir.wav");
                let mut x = Xorshift(7);
                // 0.2 s of decaying noise, recorded at 48 kHz.
                let h: Vec<f32> = (0..9_600).map(|k| (x.unit() - 0.5) * (-(k as f32) / 1_500.0).exp()).collect();
                wav(&ir, 48_000, 1, "32f", &h);
                run(&mut e, &format!("project.rate {rate}")).unwrap();
                let tone = inp.join("tone.wav");
                wav(&tone, rate, 2, "32f", &sine_stereo(f64::from(rate), 1_000.0, rate as usize));
                import_place(&mut e, &tone, "Gtr", 0.0);
                run(&mut e, &format!("fx.add Gtr irreverb; fx.set Gtr 1 mix 100; fx.set Gtr 1 normalise {normalise}")).unwrap();
                let choose = format!("fx.file Gtr 1 \"{}\"", ir.display());
                if rate != 48_000 {
                    assert_eq!(run(&mut e, &choose).unwrap_err().code, Code::SampleRateMismatch, "another rate needs a yes");
                    run(&mut e, &format!("{choose} --convert")).unwrap();
                } else {
                    run(&mut e, &choose).unwrap();
                }
                assert_eq!(e.project().tracks[0].effects[0].rate, 48_000, "the yes is recorded with the file's rate");
                let out = dir.join("x.wav");
                run(&mut e, &format!("project.export \"{}\" --bits 32f", out.display())).unwrap();
                // The steady part, from 0.4 s to 0.9 s, left channel.
                let s: Vec<f64> = floats(&out).chunks(2).map(|f| f64::from(f[0])).collect();
                let w = &s[(0.4 * f64::from(rate)) as usize..(0.9 * f64::from(rate)) as usize];
                level.push(10.0 * (w.iter().map(|v| v * v).sum::<f64>() / w.len() as f64).log10());

                if rate == 96_000 {
                    // A file whose rate changed since it was chosen is refused (review A3).
                    wav(&ir, 44_100, 1, "32f", &h);
                    assert_eq!(run(&mut e, &format!("project.export \"{}\" --replace", out.display())).unwrap_err().code, Code::AudioChanged);
                } else {
                    // Changing the project's rate asks about impulse responses too, and records the yes.
                    let _ = run(&mut e, "clip.remove #1");
                    assert_eq!(run(&mut e, "project.rate 96000").unwrap_err().code, Code::SampleRateMismatch, "the IR is at 48 kHz");
                    run(&mut e, "project.rate 96000 --convert").unwrap();
                    assert_eq!(e.project().tracks[0].effects[0].rate, 48_000);
                }
                let _ = std::fs::remove_dir_all(dir.parent().unwrap());
            }
            assert!((level[0] - level[1]).abs() < 0.05, "normalise {normalise}: the reverb's level at 48 kHz {:.3} dB, converted to 96 kHz {:.3} dB", level[0], level[1]);
        }
    }

    /// D-049: audio is used where it is, saved or not, and nothing is copied; Save as with
    /// --copy-audio copies it into the project's folder and uses the copies, so the project
    /// travels whole. A missing file is silent in playback, named by an export and on open, and
    /// audio.locate finds it, and the others missing beside it, where they went.
    #[test]
    fn audio_is_linked_where_it_is_and_save_as_can_copy_it() {
        let root = temp("linked");
        let (ok, other) = (root.join("in").join("ok.wav"), root.join("in").join("other.wav"));
        std::fs::create_dir_all(root.join("in")).unwrap();
        wav(&ok, 48_000, 1, "16", &noise(4_800));
        wav(&other, 48_000, 1, "16", &noise(2_400));
        let mut e = Engine::new();
        run(&mut e, "track.add Gtr; track.add Bass").unwrap();
        let source = import_place(&mut e, &ok, "Gtr", 0.0);
        import_place(&mut e, &other, "Bass", 0.0);
        assert_eq!(Path::new(&source), ok);
        assert!(e.work().is_none(), "an unsaved project needs no folder of its own for imports");
        let before = root.join("before.wav");
        run(&mut e, &format!("project.export \"{}\"", before.display())).unwrap();

        let song = root.join("My Song");
        let r = run(&mut e, &format!("project.save \"{}\"", song.display())).unwrap();
        assert!(!r.text.contains("copied"), "{}", r.text);
        assert_eq!(std::fs::read_dir(&song).unwrap().count(), 1, "the project's folder holds its one file");

        // Save as, copying the audio in: the copy opens whole with the originals gone.
        let copy = root.join("Copy");
        let r = run(&mut e, &format!("project.save \"{}\" --copy-audio", copy.display())).unwrap();
        assert!(r.text.contains("2 audio files copied"), "{}", r.text);
        assert!(copy.join("ok.wav").is_file() && copy.join("other.wav").is_file());
        let text = std::fs::read_to_string(copy.join("My Song.crucible")).unwrap();
        assert!(text.contains("\"source\": \"ok.wav\""), "inside its folder: stored relative\n{text}");
        std::fs::rename(root.join("in"), root.join("moved")).unwrap();
        drop(e); // one Crucible at a time has a project open
        let mut reopened = Engine::new();
        let r = run(&mut reopened, &format!("project.open \"{}\"", copy.display())).unwrap();
        assert_eq!(r.data["missing"].as_array().unwrap().len(), 0, "{}", r.text);
        // What was copied to the clipboard before such a save pastes the copy too.
        let (paste, there) = (root.join("Paste"), root.join("moved").join("ok.wav"));
        run(&mut reopened, &format!("audio.import \"{0}\"; clip.place Gtr 60 \"{0}\"; edit.copy #3", there.display())).unwrap();
        run(&mut reopened, &format!("project.save \"{}\" --copy-audio; edit.paste Gtr 90; undo; undo", paste.display())).unwrap();
        run(&mut reopened, "redo; redo").unwrap();
        assert!(crucible_project::audio_files(reopened.project()).iter().all(|f| Path::new(f).starts_with(&paste)), "{:?}", crucible_project::audio_files(reopened.project()));
        run(&mut reopened, "undo; undo").unwrap();
        let again = root.join("again.wav");
        run(&mut reopened, &format!("project.export \"{}\"", again.display())).unwrap();
        assert_eq!(ints(&before), ints(&again), "the copy plays the same");

        // The first save still names the originals, which have moved: open says so, an export
        // refuses, playback plays the rest.
        let mut lost = Engine::new();
        let r = run(&mut lost, &format!("project.open \"{}\"", song.display())).unwrap();
        assert!(r.text.contains("E5018: 2 audio files are missing"), "{}", r.text);
        assert_eq!(lost.sync(None)["missing"].as_array().unwrap().len(), 2);
        assert_eq!(run(&mut lost, &format!("project.export \"{}\" --replace", again.display())).unwrap_err().code, Code::AudioMissing);
        assert!(mixer(lost.project(), 512, Some(&Held::new()), &lost.sources).unwrap().voices.is_empty(), "playback skips them");
        // An edit while the song plays builds a mixer without looking at the disk: a share that has
        // gone away must not stall every edit. Play and an export look first (`refresh_all`), so a
        // file put back is heard at the next Play, and one taken away again is missing again.
        std::fs::create_dir_all(root.join("in")).unwrap();
        std::fs::copy(root.join("moved").join("ok.wav"), root.join("in").join("ok.wav")).unwrap();
        let heard = |e: &Engine| mixer(e.project(), 512, Some(&Held::new()), &e.sources).unwrap().voices.len();
        assert_eq!(heard(&lost), 0, "an edit does not look again");
        refresh_all(&mut lost);
        assert_eq!((heard(&lost), lost.sync(None)["missing"].as_array().unwrap().len()), (1, 1), "Play finds the file that was put back");
        std::fs::remove_dir_all(root.join("in")).unwrap();
        refresh_all(&mut lost);
        assert_eq!((heard(&lost), lost.sync(None)["missing"].as_array().unwrap().len()), (0, 2), "and sees that it is gone again");

        // A different recording is refused; the right one is used, and its neighbour found too.
        let moved_ok = root.join("moved").join("ok.wav");
        let q = |p: &Path| format!("\"{}\"", p.display());
        let wrong = run(&mut lost, &format!("audio.locate \"{source}\" {}", q(&root.join("moved").join("other.wav")))).unwrap_err();
        assert_eq!(wrong.code, Code::AudioNotTheSame, "{}", wrong.message);
        let r = run(&mut lost, &format!("audio.locate \"{source}\" {}", q(&moved_ok))).unwrap();
        assert_eq!((r.data["found"].as_u64(), r.data["missing"].as_array().unwrap().len()), (Some(2), 0), "{}", r.text);
        run(&mut lost, &format!("project.export \"{}\" --replace", again.display())).unwrap();
        assert_eq!(ints(&before), ints(&again), "found: plays the same");
        run(&mut lost, "undo").unwrap();
        assert_eq!(lost.sync(None)["missing"].as_array().unwrap().len(), 2, "one undo step puts it back");

        // D-043: the end moved out past the last sound makes a whole-song export that long;
        // nearer than the last clip means "at the last sound" again.
        run(&mut reopened, "project.end 8").unwrap(); // 8 beats at 120 BPM = 4 s = 192,000 stereo frames
        run(&mut reopened, &format!("project.export \"{}\" --replace", again.display())).unwrap();
        assert_eq!(ints(&again).len(), 2 * 192_000);
        assert_eq!(run(&mut reopened, "project.end 0.01").unwrap().data["end"], 0.0);
    }

    /// Removing the last clip that uses a file lets its sound out of memory (2026-11-26); an
    /// undone removal plays the same again.
    #[test]
    fn sound_no_clip_uses_is_let_go() {
        let (mut e, dir, inp) = project("letgo");
        let cd = inp.join("cd.wav");
        wav(&cd, 44_100, 2, "16", &noise(2 * 4_410));
        let r = run(&mut e, &format!("audio.import \"{}\" --convert", cd.display())).unwrap();
        let source = r.data["source"].as_str().unwrap().to_string();
        run(&mut e, &format!("clip.place Gtr 0 \"{source}\" --convert")).unwrap();
        let (a, b) = (dir.join("a.wav"), dir.join("b.wav"));
        run(&mut e, &format!("project.export \"{}\"", a.display())).unwrap();
        assert!(e.sources.megabytes() > 0.0, "a converted file plays from memory");
        run(&mut e, "track.add Other").unwrap();
        assert!(e.sources.megabytes() > 0.0, "an edit that removes nothing lets nothing go");
        run(&mut e, "clip.remove #1").unwrap();
        assert_eq!(e.sources.megabytes(), 0.0, "removed: let go");
        run(&mut e, "undo").unwrap();
        run(&mut e, &format!("project.export \"{}\"", b.display())).unwrap();
        assert_eq!(ints(&a), ints(&b), "undone: read again, the same");
    }

    /// D-060 (Dzyan, 2026-12-05: "A track is a track, adjustable"): one track holds an audio clip
    /// and a MIDI clip, hears an input, is saved and comes back the same; the export plays its audio.
    #[test]
    fn a_track_is_a_track() {
        let (mut e, dir, inp) = project("one-kind");
        let f = inp.join("gtr.wav");
        wav(&f, 48_000, 1, "16", &[0.25; 4_800]);
        import_place(&mut e, &f, "Gtr", 0.0);
        run(&mut e, "clip.add Gtr 4 4; track.source Gtr 1").unwrap();
        let t = &e.project().tracks[0];
        assert_eq!(t.sound_in, vec![1]);
        let kinds: Vec<bool> = e.project().clips.iter().map(|c| c.is_audio()).collect();
        assert_eq!(kinds, vec![true, false], "an audio clip and a MIDI clip on one track");
        run(&mut e, "project.save").unwrap();
        let before = e.project().clone();
        run(&mut e, &format!("project.open \"{}\" --discard", dir.display())).unwrap();
        assert_eq!(e.project(), &before, "saved and opened the same");
        let out = dir.join("mix.wav");
        run(&mut e, &format!("project.export \"{}\" --bits 32f", out.display())).unwrap();
        let peak = hound::WavReader::open(&out).unwrap().into_samples::<f32>().map(|s| s.unwrap().abs()).fold(0.0f32, f32::max);
        assert!(peak > 0.1, "the audio clip is heard in the export ({peak})");
    }

    #[test]
    fn refusals_are_coded() {
        let (mut e, dir, inp) = project("refuse2");
        let f441b = inp.join("cd.wav");
        wav(&f441b, 44_100, 2, "16", &[0.0; 200]);
        assert_eq!(run(&mut e, &format!("audio.import \"{}\"", f441b.display())).unwrap_err().code, Code::SampleRateMismatch);
        let ok = inp.join("ok.wav");
        wav(&ok, 48_000, 1, "16", &[0.1; 200]);
        let source = import_place(&mut e, &ok, "Gtr", 0.0);
        run(&mut e, "track.add Synth --kind instrument").unwrap();
        // Any track takes audio (D-060), one with an instrument too.
        run(&mut e, &format!("clip.place Synth 0 \"{source}\"")).unwrap();
        run(&mut e, "undo").unwrap();
        assert_eq!(run(&mut e, "project.rate 44100").unwrap_err().code, Code::SampleRateMismatch);
        assert_eq!(run(&mut e, "clip.place Gtr 0 nothing-here.wav").unwrap_err().code, Code::AudioMissing);
        // The same file again is the same file: its own path.
        let again = run(&mut e, &format!("audio.import \"{}\"", ok.display())).unwrap();
        assert_eq!(again.data["source"], source.as_str());
        assert_eq!(Path::new(&source), ok, "a clip names its file by full path (D-049)");
        // A missing file is named when exporting.
        std::fs::remove_file(&ok).unwrap();
        let err = run(&mut e, &format!("project.export \"{}\"", dir.join("m.wav").display())).unwrap_err();
        assert_eq!(err.code, Code::AudioMissing);
        assert!(err.message.contains("ok.wav"));
    }

    #[test]
    fn render_allocates_nothing() {
        let (mut e, _dir, inp) = project("noalloc");
        let (a, b) = (inp.join("a.wav"), inp.join("b.wav"));
        wav(&a, 48_000, 2, "24", &noise(2 * 10_000));
        wav(&b, 48_000, 1, "16", &noise(10_000));
        run(&mut e, "track.add Keys; track.pan Keys 30; track.gain Gtr -4; fx.add Gtr reverb; fx.add Keys echo").unwrap();
        import_place(&mut e, &a, "Gtr", 0.0);
        import_place(&mut e, &b, "Keys", 0.25);
        let mut m = mixer(e.project(), 512, None, &e.sources).unwrap();
        // The callback hands out preloaded samples, as a disk thread's buffers will.
        let data: Vec<Vec<f32>> = m.voices.iter().map(|_| noise(20_000)).collect();
        let (mut l, mut r, mut sl, mut sr) = (vec![0.0f32; 512], vec![0.0f32; 512], vec![0.0f32; 512], vec![0.0f32; 512]);
        let n = crate::alloc_count::during(|| {
            for block in 0..30u64 {
                render(&mut m, block * 512, &mut l, &mut r, (&mut sl, &mut sr), |i, from, dl, dr| {
                    let s = &data[i][from as usize..from as usize + dl.len()];
                    dl.copy_from_slice(s);
                    dr.copy_from_slice(s);
                    Ok(())
                })
                .unwrap();
            }
        });
        assert_eq!(n, 0, "render allocated {n} times");
        assert!(crate::alloc_count::during(|| drop(std::hint::black_box(vec![1u8; 64]))) >= 1, "the counter itself works");
        assert!(l.iter().any(|v| *v != 0.0), "and it did mix something");
    }

    /// A4: a Save as that fails leaves the project as it was: same name, same files, no
    /// unsaved changes.
    #[test]
    fn a_failed_save_as_changes_nothing() {
        let (mut e, dir, inp) = project("save-fails");
        let f = inp.join("take.wav");
        wav(&f, 48_000, 1, "24", &noise(4_800));
        let source = import_place(&mut e, &f, "Gtr", 0.0);
        run(&mut e, "project.save").unwrap();
        let (name, before) = (e.project().name.clone(), e.project().clone());
        let other = dir.parent().unwrap().join("not-a-project");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("notes.txt"), "someone else's folder").unwrap();
        let err = run(&mut e, &format!("project.save \"{}\" --copy-audio", other.join("New Name.crucible").display())).unwrap_err();
        assert_eq!(err.code, Code::ProjectSaveFailed, "{}", err.message);
        assert_eq!(e.project().name, name, "not renamed");
        assert!(e.project() == &before, "nothing else changed either");
        assert!(e.project().clips.iter().any(|c| matches!(&c.content, Content::Audio { source: s, .. } if *s == source)));
        assert!(!e.is_dirty(), "no unsaved changes appeared");
    }

    /// A3: a linked file replaced by one at another rate, or by a shorter one, is refused by
    /// export and playback alike, never converted or cut silently.
    /// A file replaced by another at the same place (a take exported again) does not play at the
    /// wrong pitch or length without a word. An export refuses. Playback says so and goes on: at
    /// another rate the clip is silent, and a shorter file plays as far as it goes (2026-12-22:
    /// until then one such file stopped the whole song).
    #[test]
    fn a_file_changed_since_it_was_placed_is_refused() {
        let (mut e, dir, inp) = project("changed");
        let f = inp.join("take.wav");
        wav(&f, 48_000, 1, "24", &noise(48_000));
        import_place(&mut e, &f, "Gtr", 0.0);
        let out = dir.join("x.wav");
        let export = |e: &mut Engine| run(e, &format!("project.export \"{}\" --replace", out.display()));
        export(&mut e).unwrap();
        for (rate, frames, why, voices) in [(44_100, 44_100, "another rate", 0), (48_000, 24_000, "shorter", 1)] {
            wav(&f, rate, 1, "24", &noise(frames));
            let err = export(&mut e).unwrap_err();
            assert_eq!(err.code, Code::AudioChanged, "{why}: {}", err.message);
            assert!(err.message.contains("placed as 48000 Hz"), "{}", err.message);
            let m = mixer(e.project(), 512, Some(&Held::new()), &e.sources).unwrap();
            assert_eq!(m.problems.iter().map(|x| x.code).collect::<Vec<_>>(), [Code::AudioChanged], "{why}: playback says so");
            assert_eq!(m.voices.len(), voices, "{why}: and goes on");
            assert!(m.voices.iter().all(|v| v.len == 24_000), "{why}: as far as the file goes");
        }
        wav(&f, 48_000, 1, "24", &noise(48_000));
        export(&mut e).unwrap();

        // Two clips of one file that grew between placing them: each plays as long as it was placed.
        // One that shrank is noticed, whichever clip comes first (2026-12-23: the first one's answer
        // served both, so a clip fell silent early, and an export had the same hole).
        wav(&f, 48_000, 1, "24", &noise(96_000));
        import_place(&mut e, &f, "Gtr", 4.0);
        let lens = |e: &Engine| mixer(e.project(), 512, Some(&Held::new()), &e.sources).unwrap().voices.iter().map(|v| v.len).collect::<Vec<_>>();
        assert_eq!(lens(&e), [48_000, 96_000]);
        export(&mut e).unwrap();
        run(&mut e, "track.add Top; track.move Top 1").unwrap();
        wav(&f, 48_000, 1, "24", &noise(24_000));
        import_place(&mut e, &f, "Top", 0.0);
        assert_eq!(lens(&e), [24_000, 24_000, 24_000]);
        assert_eq!(export(&mut e).unwrap_err().code, Code::AudioChanged);
    }

    /// A share that answers slowly is not waited for, but what it says late is told the next time
    /// (2026-12-23: it was asked about the same first files for ever).
    #[test]
    fn a_slow_share_is_heard_out() {
        let dir = temp("slow");
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<String> = (0..40).map(|n| dir.join(format!("{n}.wav")).to_string_lossy().into_owned()).collect();
        let write = |text: &str| files.iter().for_each(|f| std::fs::write(f, text).unwrap());
        write("one");
        let s = Sources::default();
        files.iter().for_each(|f| s.mark_there(f));
        write("another");
        let mut told = s.look_within(files.clone(), std::time::Duration::ZERO);
        let t0 = std::time::Instant::now();
        while !s.asked().is_empty() && t0.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        told.extend(s.look_within(Vec::new(), LOOK_WAIT));
        told.sort();
        let mut all = files.clone();
        all.sort();
        assert_eq!(told, all, "each one once");
        assert!(s.look_within(files, LOOK_WAIT).is_empty(), "nothing changed since");
    }

    /// The sound of a project's files and their outlines follow the disk: changed, gone and put
    /// back, whether a file plays from the disk or was converted into memory. Play and an export
    /// look; the window fetches an outline again when its number moves.
    #[test]
    fn a_file_changed_gone_or_back_is_heard_and_drawn_as_it_is_now() {
        let (mut e, dir, inp) = project("again");
        let (a, b) = (inp.join("a.wav"), inp.join("b.wav"));
        let write = |level: f32| {
            wav(&a, 48_000, 1, "32f", &[level; 24_000]);
            wav(&b, 44_100, 1, "32f", &[level; 22_050]);
        };
        write(0.25);
        for (f, at) in [(&a, 0), (&b, 4)] {
            run(&mut e, &format!("audio.import \"{0}\" --convert; clip.place Gtr {at} \"{0}\" --convert", f.display())).unwrap();
        }
        let files = crucible_project::audio_files(e.project());
        let peaks = |e: &mut Engine, f: &str| run(e, &format!("audio.peaks \"{f}\"")).unwrap().data["peaks"].as_str().unwrap().to_string();
        let out = dir.join("x.wav");
        // The middle of each clip in the mix, and the outlines' numbers as the window gets them.
        let heard = |e: &mut Engine| run(e, &format!("project.export \"{}\" --replace --bits 32f", out.display())).map(|_| {
            let x = floats(&out);
            [x[2 * 12_000], x[2 * (96_000 + 12_000)]].map(|v| (f64::from(v) * 1000.0).round() / 1000.0)
        });
        let numbers = |e: &mut Engine| {
            let s = e.sync(None);
            files.iter().map(|f| s["outlines"][f].as_u64().unwrap_or(0)).collect::<Vec<_>>()
        };
        assert_eq!(heard(&mut e).unwrap(), [0.25, 0.25]);
        let before = files.iter().map(|f| peaks(&mut e, f)).collect::<Vec<_>>();
        assert_eq!(numbers(&mut e), [0, 0]);

        write(0.5); // the same length and rate, another sound
        assert_eq!(heard(&mut e).unwrap(), [0.5, 0.5]);
        assert_eq!(numbers(&mut e), [1, 1]);
        for (f, was) in files.iter().zip(&before) {
            assert_ne!(peaks(&mut e, f), *was, "{f} is drawn as it was");
        }
        assert_eq!(heard(&mut e).unwrap(), [0.5, 0.5]);
        assert_eq!(numbers(&mut e), [1, 1], "nothing changed since");

        std::fs::remove_file(&b).unwrap();
        assert_eq!(heard(&mut e).unwrap_err().code, Code::AudioMissing);
        assert_eq!(e.sync(None)["missing"].as_array().map(Vec::len), Some(1));
        write(0.125);
        assert_eq!(heard(&mut e).unwrap(), [0.125, 0.125]);
        assert_eq!(e.sync(None)["missing"].as_array().map(Vec::len), Some(0));
        assert_eq!(numbers(&mut e), [2, 3]);
    }

    /// Save as with "Copy its audio files": a file that is not there cannot be copied, and the
    /// answer says so. It only said how many it had copied, as if that were all.
    #[test]
    fn a_copy_that_is_not_complete_says_so() {
        let (mut e, dir, inp) = project("incomplete");
        for name in ["here.wav", "gone.wav"] {
            wav(&inp.join(name), 48_000, 1, "24", &noise(4_800));
            import_place(&mut e, &inp.join(name), "Gtr", 0.0);
        }
        std::fs::remove_file(inp.join("gone.wav")).unwrap();
        let r = run(&mut e, &format!("project.save \"{}\" --copy-audio", dir.with_file_name("copy").display())).unwrap();
        let problems = r.data["problems"].as_array().unwrap();
        assert!(problems.len() == 1 && problems[0].as_str().unwrap().contains("gone.wav"), "{problems:?}");
        assert!(r.text.contains("gone.wav") && dir.with_file_name("copy").join("here.wav").is_file(), "{}", r.text);
        assert!(run(&mut e, "project.save").unwrap().data["problems"].as_array().unwrap().is_empty(), "a plain save copies nothing, so it lacks nothing");
    }

    /// An export over a file that cannot be replaced (read-only, or a player has it open) is
    /// refused before anything is mixed, and leaves nothing behind.
    #[test]
    fn an_export_that_cannot_be_written_is_refused_at_once() {
        let (mut e, dir, inp) = project("held");
        wav(&inp.join("a.wav"), 48_000, 1, "24", &noise(4_800));
        import_place(&mut e, &inp.join("a.wav"), "Gtr", 0.0);
        let out = dir.join("mix.wav");
        std::fs::write(&out, b"mine").unwrap();
        let protect = |on: bool| {
            let mut p = std::fs::metadata(&out).unwrap().permissions();
            p.set_readonly(on);
            std::fs::set_permissions(&out, p).unwrap();
        };
        protect(true);
        let err = run(&mut e, &format!("project.export \"{}\" --replace", out.display())).unwrap_err();
        assert!(err.code == Code::ExportFailed && err.message.contains("cannot be replaced"), "{err}");
        assert_eq!((std::fs::read(&out).unwrap().as_slice(), dir.join("mix.wav.part").exists()), (&b"mine"[..], false));
        protect(false);
        run(&mut e, &format!("project.export \"{}\" --replace", out.display())).unwrap();
    }

    /// A mono 16-bit FLAC of whole blocks, as plainly as the format allows: its samples not
    /// compressed at all. For the tests of reading one.
    fn flac(samples: &[i16]) -> Vec<u8> {
        const BLOCK: usize = 4096;
        fn crc(bits: u32, poly: u32, data: &[u8]) -> u32 {
            let top = 1 << (bits - 1);
            data.iter().fold(0, |c, b| (0..8).fold(c ^ (u32::from(*b) << (bits - 8)), |c, _| if c & top != 0 { (c << 1) ^ poly } else { c << 1 })) & ((1 << bits) - 1)
        }
        assert!(samples.len().is_multiple_of(BLOCK) && samples.len() / BLOCK < 128);
        let mut f = b"fLaC\x80\0\0\x22".to_vec(); // one block of facts, 34 bytes, the last one
        f.extend([(BLOCK as u16).to_be_bytes(), (BLOCK as u16).to_be_bytes()].concat());
        f.extend([0; 6]); // frame sizes: unknown
        f.extend(((48_000u64 << 44) | (15 << 36) | samples.len() as u64).to_be_bytes()); // rate, mono, 16 bits, length
        f.extend([0; 16]); // no checksum of the whole
        for (n, block) in samples.chunks(BLOCK).enumerate() {
            let mut frame = vec![0xFF, 0xF8, 0xCA, 0x08, n as u8]; // 4096 samples, 48 kHz, mono, 16 bits
            frame.push(crc(8, 0x07, &frame) as u8);
            frame.push(0x02); // as they are
            frame.extend(block.iter().flat_map(|s| s.to_be_bytes()));
            let c = crc(16, 0x8005, &frame) as u16;
            frame.extend(c.to_be_bytes());
            f.extend(frame);
        }
        f
    }

    /// Files cut short (a download or a copy that broke off) play as far as they go, and one
    /// without any sound is refused with a reason, not imported as a clip of no length.
    #[test]
    fn a_broken_file_plays_as_far_as_it_goes() {
        let (mut e, dir, inp) = project("broken");
        let tone: Vec<i16> = sine_stereo(48_000.0, 440.0, 24 * 4096).as_chunks::<2>().0.iter().map(|f| (f[0] * 32_767.0) as i16).collect();
        let whole = flac(&tone);
        std::fs::write(inp.join("whole.flac"), &whole).unwrap();
        let (ch, rate, _) = decode_file(&inp.join("whole.flac")).unwrap();
        assert!(rate == 48_000 && ch.len() == 1 && ch[0].iter().map(|v| (v * 32_768.0) as i16).eq(tone.iter().copied()), "a whole one, bit for bit");
        // The same two seconds as an MP3, made by Crucible.
        import_place(&mut e, &inp.join("whole.flac"), "Gtr", 0.0);
        run(&mut e, &format!("project.export \"{}\"", inp.join("whole.mp3").display())).unwrap();
        for ext in ["flac", "mp3"] {
            let whole = std::fs::read(inp.join(format!("whole.{ext}"))).unwrap();
            let cut = inp.join(format!("cut.{ext}"));
            std::fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
            let r = run(&mut e, &format!("audio.import \"{}\"", cut.display())).unwrap();
            let frames = r.data["frames"].as_u64().unwrap();
            assert!((40_000..=52_000).contains(&frames), "{ext}: about half of 98,304 frames: {frames}");
            run(&mut e, &format!("clip.place Gtr 8 \"{0}\"; project.export \"{1}\" --replace; undo", cut.display(), dir.join("x.wav").display())).unwrap();
        }
        // A share that fails in the middle is not the end of the file: tried again, it may give the
        // rest (2026-12-23: the half stayed in memory, and every export was refused).
        struct Failing(std::io::Cursor<Vec<u8>>);
        impl std::io::Read for Failing {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0.position() > self.0.get_ref().len() as u64 / 2 { Err(std::io::Error::other("the network name is gone")) } else { self.0.read(buf) }
            }
        }
        impl std::io::Seek for Failing {
            fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
                self.0.seek(to)
            }
        }
        impl symphonia::core::io::MediaSource for Failing {
            fn is_seekable(&self) -> bool {
                true
            }
            fn byte_len(&self) -> Option<u64> {
                Some(self.0.get_ref().len() as u64)
            }
        }
        for ext in ["flac", "mp3"] {
            let path = inp.join(format!("whole.{ext}"));
            let err = decode(&path, Box::new(Failing(std::io::Cursor::new(std::fs::read(&path).unwrap())))).unwrap_err();
            assert!(err.code == Code::AudioFileUnreadable && err.message.contains("the network name is gone"), "{ext}: {err}");
        }
        wav(&inp.join("none.wav"), 48_000, 1, "24", &[]);
        std::fs::write(inp.join("none.mp3"), b"").unwrap();
        std::fs::write(inp.join("text.flac"), b"not a sound file at all").unwrap();
        for name in ["none.wav", "none.mp3", "text.flac"] {
            let err = run(&mut e, &format!("audio.import \"{}\"", inp.join(name).display())).unwrap_err();
            assert_eq!(err.code, Code::AudioFileUnreadable, "{name}: {}", err.message);
        }
    }

    /// A1: a NaN or infinity in a file is silence for that one sample. It does not stick in an
    /// effect and silence everything after it.
    #[test]
    fn a_sample_that_is_not_a_number_does_not_silence_the_mix() {
        let (mut e, dir, inp) = project("nan");
        let f = inp.join("bad.wav");
        let mut x = vec![0.25f32; 48_000];
        x[1_000] = f32::NAN;
        x[2_000] = f32::INFINITY;
        wav(&f, 48_000, 1, "32f", &x);
        import_place(&mut e, &f, "Gtr", 0.0);
        run(&mut e, "fx.add Gtr echo; fx.add Gtr reverb").unwrap();
        let out = dir.join("x.wav");
        run(&mut e, &format!("project.export \"{}\" --bits 32f", out.display())).unwrap();
        let y = floats(&out);
        assert!(y.iter().all(|v| v.is_finite()), "nothing but numbers in the file");
        let late = y[2 * 40_000..2 * 48_000].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(late > 0.1, "the track still sounds long after the bad samples: {late}");
    }

    #[test]
    fn effects_are_commands_and_shape_the_export() {
        let (mut e, dir, inp) = project("fx");
        let f = inp.join("click.wav");
        let mut x = vec![0.0f32; 48_000];
        x[0] = 0.5;
        wav(&f, 48_000, 1, "32f", &x);
        import_place(&mut e, &f, "Gtr", 0.0);
        let out = dir.join("x.wav");
        let export = |e: &mut Engine| {
            let r = run(e, &format!("project.export \"{}\" --replace --bits 32f", out.display())).unwrap();
            (floats(&out), r.data["tail_seconds"].as_f64().unwrap())
        };
        let (dry, tail) = export(&mut e);
        assert_eq!(tail, 0.0);
        assert_eq!(dry.len(), 2 * 48_000);

        // Echo: a quarter note at 120 BPM later, the click comes back.
        run(&mut e, "fx.add Gtr delay; fx.set Gtr 1 mix 100; fx.set Gtr 1 sync 1/4; fx.set Gtr 1 feedback 0").unwrap();
        let (wet, tail) = export(&mut e);
        assert!(tail > 0.4, "the export runs on for the echo ({tail} s)");
        assert_eq!(wet[0], 0.0, "mix 100: no dry click");
        assert!((wet[2 * 24_000] - 0.5).abs() < 1e-6, "echo exactly one beat later");

        // Bypass, undo, refusals and the reverb.
        run(&mut e, "fx.bypass Gtr 1").unwrap();
        assert_eq!(export(&mut e).0[0], 0.5, "bypassed: the dry click is back");
        run(&mut e, "undo; fx.add Gtr reverb --at 1; fx.set Gtr 1 character plate; fx.set Gtr 1 decay 1.5").unwrap();
        assert_eq!(e.project().tracks[0].effects.len(), 2);
        assert_eq!(e.project().tracks[0].effects[0].kind, "reverb");
        assert_eq!(run(&mut e, "fx.set Gtr 1 decay 99").unwrap_err().code, Code::EffectRefused);
        assert_eq!(run(&mut e, "fx.set Gtr 1 colour red").unwrap_err().code, Code::EffectRefused);
        assert_eq!(run(&mut e, "fx.remove Gtr 9").unwrap_err().code, Code::EffectNotFound);
        assert_eq!(run(&mut e, "fx.add Gtr chorus").unwrap_err().code, Code::EffectRefused);
        let (rev, _) = export(&mut e);
        assert!(rev.iter().all(|v| v.is_finite()));

        // IR Reverb: refused without a file, then a unit impulse IR passes the sound through.
        run(&mut e, "fx.remove Gtr 1; fx.remove Gtr 1; fx.add Gtr irreverb; fx.set Gtr 1 mix 100; fx.set Gtr 1 normalise off").unwrap();
        let err = run(&mut e, &format!("project.export \"{}\" --replace", out.display())).unwrap_err();
        assert_eq!(err.code, Code::EffectRefused);
        let ir = inp.join("ir.wav");
        let mut h = vec![0.0f32; 4 * 1000];
        h[4 * 100] = 1.0; // 4 channels, left-to-left path, 100 samples in
        wav(&ir, 48_000, 4, "32f", &h);
        run(&mut e, &format!("audio.import \"{0}\"; fx.file Gtr 1 \"{0}\"", ir.display())).unwrap();
        assert_eq!(run(&mut e, &format!("clip.place Gtr 1 \"{}\"", ir.display())).unwrap_err().code, Code::ClipEditRefused, "a 4-channel IR is not a clip");
        let (conv, _) = export(&mut e);
        assert!((conv[2 * 100] - 0.5).abs() < 1e-6 && conv[2 * 100 + 1] == 0.0, "left to left only, 100 samples late");

        // The effects survive a save and reopen.
        run(&mut e, "project.save").unwrap();
        let was = e.project().tracks[0].effects.clone();
        drop(e);
        let mut again = Engine::new();
        run(&mut again, &format!("project.open \"{}\"", dir.display())).unwrap();
        assert_eq!(again.project().tracks[0].effects, was);
    }

    #[test]
    fn placing_audio_survives_a_crash() {
        let (mut e, dir, inp) = project("crash");
        let f = inp.join("t.wav");
        wav(&f, 48_000, 1, "24", &[0.1; 480]);
        import_place(&mut e, &f, "Gtr", 2.0);
        let expected = e.project().clone();
        drop(e); // never saved: the journal holds the place command, and the file is already in audio/
        let mut again = Engine::new();
        run(&mut again, &format!("project.open \"{}\"", dir.display())).unwrap();
        assert_eq!(again.project(), &expected);
    }

    #[test]
    fn peaks_and_base64() {
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"M"), "TQ==");
        let dir = temp("peaks");
        std::fs::create_dir_all(dir.join("audio")).unwrap();
        let f = dir.join("audio").join("p.wav");
        let mut x = vec![0.0f32; 2 * 300];
        x[2 * 299 + 1] = 0.5; // right channel, last frame: the second block
        x[2 * 10] = -1.0; // left channel, first block
        wav(&f, 48_000, 2, "32f", &x);
        assert_eq!(peaks_of(&f).unwrap(), vec![128, 64], "full scale is 127.5, half of it 63.75");
        // The cache file is written once and then used; a changed file invalidates it.
        let cache = dir.join("side").join("peaks").join(format!("p.wav-{:016x}.pk3", crucible_project::path_key(&f)));
        assert_eq!(cached_peaks(&f, Some(&dir.join("side"))).unwrap(), vec![128, 64]);
        assert_eq!(std::fs::read(&cache).unwrap().len(), 24 + 2, "three numbers that say which file it was, then one byte for each block");
        wav(&f, 48_000, 2, "32f", &[0.0; 2 * 100]);
        assert_eq!(cached_peaks(&f, Some(&dir.join("side"))).unwrap(), vec![0]);
        assert_eq!(cached_peaks(&f, None).unwrap(), vec![0], "no working folder: computed, not cached");
    }

    /// The converter: exact length for the ratio, pitch kept, and an error far below hearing.
    /// A 1 kHz sine at 48 kHz converted to 192 kHz is compared with a perfect 1 kHz sine at
    /// 192 kHz, away from the ends (where any converter rings a little).
    #[test]
    fn conversion_is_clean_and_exact_in_length() {
        let sine = |rate: f64, n: usize| (0..n).map(|k| (0.5 * (2.0 * std::f64::consts::PI * 1000.0 * k as f64 / rate).sin()) as f32).collect::<Vec<f32>>();
        let x = sine(48_000.0, 48_000);
        let y = convert_channel(&x, 48_000, 192_000).unwrap();
        assert_eq!(y.len(), 192_000, "one second stays one second");
        let want = sine(192_000.0, 192_000);
        let (mut err, mut sig) = (0.0f64, 0.0f64);
        for k in 20_000..172_000 {
            err += (f64::from(y[k]) - f64::from(want[k])).powi(2);
            sig += f64::from(want[k]).powi(2);
        }
        let snr = 10.0 * (sig / err).log10();
        assert!(snr > 100.0, "the converted sine is off by more than -100 dB: {snr:.1} dB");
        let z = convert_channel(&sine(44_100.0, 44_100), 44_100, 48_000).unwrap();
        assert_eq!(z.len(), 48_000);
        assert_eq!(convert_channel(&x, 48_000, 48_000).unwrap().len(), 48_000, "same rate: same length");
    }

    /// A file at another rate is refused unless the person agrees; agreed, it plays converted, and
    /// the file in the project stays exactly as it was. The project's rate can change the same way.
    #[test]
    fn another_rate_is_converted_only_when_agreed() {
        let (mut e, dir, inp) = project("convert");
        let cd = inp.join("cd.wav");
        let tone: Vec<f32> = (0..44_100).flat_map(|k| { let v = (0.25 * (2.0 * std::f64::consts::PI * 441.0 * k as f64 / 44_100.0).sin()) as f32; [v, v] }).collect();
        wav(&cd, 44_100, 2, "24", &tone);
        assert_eq!(run(&mut e, &format!("audio.import \"{}\"", cd.display())).unwrap_err().code, Code::SampleRateMismatch);
        let r = run(&mut e, &format!("audio.import \"{}\" --convert", cd.display())).unwrap();
        assert_eq!(r.data["converted"], true);
        assert!(r.text.contains("converted to 48000 Hz"), "{}", r.text);
        let cdq = format!("\"{}\"", cd.display());
        assert_eq!(run(&mut e, &format!("clip.place Gtr 0 {cdq}")).unwrap_err().code, Code::SampleRateMismatch, "placing asks again");
        let placed = run(&mut e, &format!("clip.place Gtr 0 {cdq} --convert")).unwrap();
        assert!(placed.text.contains("converted from 44100 Hz"), "{}", placed.text);
        let out = dir.join("c.wav");
        run(&mut e, &format!("project.export \"{}\" --bits 32f", out.display())).unwrap();
        let s = floats(&out);
        assert_eq!(s.len() / 2, 48_000, "one second at 48 kHz");
        // 441 Hz: 882 sign changes a second, whatever the rate.
        let crossings = s.chunks(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        assert!((878..=886).contains(&crossings), "pitch changed: {crossings} crossings");
        let peak = s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.25).abs() < 0.01, "level changed: peak {peak}");
        // The project's rate: refused while files are at other rates, unless agreed.
        assert_eq!(run(&mut e, "project.rate 96000").unwrap_err().code, Code::SampleRateMismatch);
        assert!(run(&mut e, "project.rate 96000 --convert").unwrap().text.contains("converted"));
        run(&mut e, &format!("project.export \"{}\" --replace --bits 32f", out.display())).unwrap();
        assert_eq!(floats(&out).len() / 2, 96_000, "the same second at 96 kHz");
        // Back at the file's own rate nothing is converted: the export is the file, exactly.
        run(&mut e, "project.rate 44100 --convert").unwrap();
        run(&mut e, &format!("project.export \"{}\" --replace --bits 24", out.display())).unwrap();
        assert_eq!(ints(&out), ints(&cd), "at its own rate the file plays untouched");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Review D4: denormals are zero while mixing, so a tail decaying into them (ours or a
    /// plugin's) cannot make the processor crawl. The visible cost: a sample below about
    /// 1.2e-38 (−758 dBFS) in a 32-bit float file plays as zero. Everything else is untouched,
    /// and the thread that exported has its own setting back afterwards.
    #[test]
    fn denormals_are_flushed_while_mixing_and_only_then() {
        let (mut e, dir, inp) = project("denormal");
        let tiny = f32::from_bits(0x0000_4000); // about 2.3e-41
        let f = inp.join("tiny.wav");
        wav(&f, 48_000, 1, "32f", &[0.25, tiny, -tiny, 1.0e-30, f32::MIN_POSITIVE, 0.25]);
        import_place(&mut e, &f, "Gtr", 0.0);
        let out = dir.join("x.wav");
        assert!(!crucible_dsp::denormal::NoDenormals::active());
        run(&mut e, &format!("project.export \"{}\" --bits 32f", out.display())).unwrap();
        assert!(!crucible_dsp::denormal::NoDenormals::active(), "the exporting thread got its setting back");
        let left: Vec<u32> = floats(&out).chunks(2).take(6).map(|s| s[0].to_bits()).collect();
        assert_eq!(left, [0.25f32, 0.0, 0.0, 1.0e-30, f32::MIN_POSITIVE, 0.25].map(f32::to_bits), "only the two denormals became zero");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    /// Review D11: the master is summed in 64-bit and rounded to 32-bit once. Four tracks: one at
    /// 0.5, three a quarter of its last bit each. Added one by one in 32-bit, each small one is
    /// rounded away and the sum stays 0.5; together they are three quarters of a bit, which
    /// rounds up. One track alone still comes out exactly as it went in.
    #[test]
    fn the_master_is_summed_in_64_bit() {
        let (mut e, dir, inp) = project("sum64");
        let (big, small) = (inp.join("big.wav"), inp.join("small.wav"));
        wav(&big, 48_000, 1, "32f", &[0.5; 64]);
        wav(&small, 48_000, 1, "32f", &[2.0f32.powi(-26); 64]);
        import_place(&mut e, &big, "Gtr", 0.0);
        let out = dir.join("x.wav");
        run(&mut e, &format!("project.export \"{}\" --bits 32f", out.display())).unwrap();
        assert_eq!(floats(&out)[0], 0.5, "one track at unity: exact");
        for name in ["B", "C", "D"] {
            run(&mut e, &format!("track.add {name}")).unwrap();
            import_place(&mut e, &small, name, 0.0);
        }
        run(&mut e, &format!("project.export \"{}\" --replace --bits 32f", out.display())).unwrap();
        let got = floats(&out)[0];
        let in_32_bit = ((0.5f32 + 2.0f32.powi(-26)) + 2.0f32.powi(-26)) + 2.0f32.powi(-26);
        assert_eq!(in_32_bit, 0.5, "added one at a time in 32-bit, the small tracks vanish");
        assert_eq!(got, 0.5 + 2.0f32.powi(-24), "summed in 64-bit they count");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    /// Review D12: the tracks' effects run on several threads. Which thread mixes which track
    /// must never show: an export with no extra threads, with one and with five is the same
    /// file, sample for sample, and so is a second run with the same number.
    #[test]
    fn an_export_is_the_same_samples_on_any_number_of_threads() {
        let (mut e, dir, inp) = project("threads");
        let ir = inp.join("ir.wav");
        let mut x = Xorshift(11);
        let h: Vec<f32> = (0..4_800).map(|k| (x.unit() - 0.5) * (-(k as f32) / 900.0).exp()).collect();
        wav(&ir, 48_000, 1, "32f", &h);
        for (k, name) in ["Gtr", "B", "C", "D", "E", "F", "G"].into_iter().enumerate() {
            if k > 0 {
                run(&mut e, &format!("track.add {name}")).unwrap();
            }
            let f = inp.join(format!("{name}.wav"));
            let mut x = Xorshift(100 + k as u64);
            wav(&f, 48_000, 2, "24", &(0..2 * 9_000).map(|_| (x.unit() - 0.5) * 0.4).collect::<Vec<f32>>());
            import_place(&mut e, &f, name, k as f64 * 0.25);
            run(&mut e, &format!("track.pan {name} {}; track.gain {name} {}", k as i32 * 25 - 75, -(k as f64) * 1.5)).unwrap();
            match k % 3 {
                0 => drop(run(&mut e, &format!("fx.add {name} reverb; fx.add {name} echo")).unwrap()),
                1 => drop(run(&mut e, &format!("fx.add {name} irreverb; fx.file {name} 1 \"{}\"", ir.display())).unwrap()),
                _ => {} // no effects: stays on the exporting thread
            }
        }
        let out = dir.join("x.wav");
        let mut export = |hands: usize| {
            crate::crew::force(hands);
            run(&mut e, &format!("project.export \"{}\" --replace --bits 32f", out.display())).unwrap();
            floats(&out).iter().map(|v| v.to_bits()).collect::<Vec<u32>>()
        };
        let alone = export(0);
        assert!(alone.iter().filter(|b| **b != 0).count() > 10_000, "the export has sound in it");
        for hands in [1, 5, 5, 2] {
            assert!(export(hands) == alone, "with {hands} more threads the export differs");
        }
        crate::crew::force(usize::MAX);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    fn sine_stereo(rate: f64, hz: f64, frames: usize) -> Vec<f32> {
        (0..2 * frames).map(|k| (0.5 * (2.0 * std::f64::consts::PI * hz * (k / 2) as f64 / rate).sin()) as f32).collect()
    }

    /// D-045: fades shape the clip where they say, smoothly, and nowhere else; a split keeps them
    /// on the outer edges, so the sound does not change; a tempo change keeps their length in time.
    #[test]
    fn fades_shape_the_clip_edges_only() {
        let (mut e, dir, inp) = project("fades");
        let src = inp.join("dc.wav");
        wav(&src, 48_000, 2, "24", &vec![0.5f32; 2 * 48_000]); // one second, both channels at 0.5
        import_place(&mut e, &src, "Gtr", 0.0);
        // 120 BPM: one beat is 24,000 frames. Fade in a quarter of a second, out half a second.
        run(&mut e, "clip.fade #1 --in 0.5 --out 1").unwrap();
        let (a, b) = (dir.join("a.wav"), dir.join("b.wav"));
        run(&mut e, &format!("project.export \"{}\" --bits 32f", a.display())).unwrap();
        let x = floats(&a);
        let l = |k: usize| x[2 * k];
        assert_eq!(l(0), 0.0, "a fade in starts from silence");
        assert!((l(6_000) - 0.25).abs() < 1e-6, "half way through the fade in: half level, {}", l(6_000));
        assert!((1..12_000).all(|k| l(k) >= l(k - 1)), "the fade in only rises");
        assert!((12_000..24_000).all(|k| l(k) == 0.5), "untouched between the fades");
        assert!((l(35_999) - 0.25).abs() < 1e-6, "half way through the fade out, {}", l(35_999));
        assert!((24_001..48_000).all(|k| l(k) <= l(k - 1)), "the fade out only falls");
        assert_eq!(l(47_999), 0.0, "a fade out ends in silence");
        assert_eq!(x[1], x[0], "both channels alike");

        run(&mut e, "clip.split #1 1").unwrap();
        let c = &e.project().clips;
        assert_eq!((c[0].fade_in, c[0].fade_out, c[1].fade_in, c[1].fade_out), (crucible_project::PPQ / 2, 0, 0, crucible_project::PPQ), "the outer fades stay, none at the cut");
        run(&mut e, &format!("project.export \"{}\" --bits 32f", b.display())).unwrap();
        assert_eq!(floats(&b), x, "a split clip with fades sounds the same");

        run(&mut e, "undo; project.tempo 60").unwrap();
        let c = &e.project().clips[0];
        assert_eq!((c.fade_in, c.fade_out), (crucible_project::PPQ / 4, crucible_project::PPQ / 2), "a quarter and a half second at 60 BPM");
        run(&mut e, "project.tempo 120").unwrap();
        assert!(run(&mut e, "clip.fade #1 --in -1").is_err(), "a negative fade is refused");
        run(&mut e, "clip.fade #1 --in 5").unwrap();
        let c = &e.project().clips[0];
        assert_eq!((c.fade_in, c.fade_out), (2 * crucible_project::PPQ, 0), "a fade longer than the clip is shortened to fit, the other gives way");
        run(&mut e, "track.add Keys --kind instrument; clip.add Keys 0 4").unwrap();
        assert!(run(&mut e, "clip.fade #2 --in 1").is_err(), "MIDI clips have no fades");
    }

    /// D-045: a marked part is cut into its own clip, deleted, or faded, each as one undo step,
    /// and cutting it alone changes nothing in the sound.
    #[test]
    fn marked_parts_split_delete_and_fade() {
        let (mut e, dir, inp) = project("marked");
        let src = inp.join("n.wav");
        wav(&src, 48_000, 2, "24", &noise(2 * 48_000)); // one second: beats 0 to 2
        import_place(&mut e, &src, "Gtr", 0.0);
        let (a, b) = (dir.join("a.wav"), dir.join("b.wav"));
        run(&mut e, &format!("project.export \"{}\" --bits 32f", a.display())).unwrap();
        let before = floats(&a);

        let r = run(&mut e, "range.split #1 0.5 1.5").unwrap();
        assert_eq!(e.project().clips.len(), 3);
        let inside = r.data["inside"].as_array().unwrap().clone();
        assert_eq!(inside.len(), 1);
        let mid = e.project().clips.iter().find(|c| u64::from(c.id) == inside[0].as_u64().unwrap()).unwrap();
        assert_eq!((mid.start, mid.length), (crucible_project::PPQ / 2, crucible_project::PPQ), "the marked half second is its own clip");
        run(&mut e, &format!("project.export \"{}\" --bits 32f", b.display())).unwrap();
        assert_eq!(floats(&b), before, "cutting changes nothing in the sound");
        run(&mut e, "undo").unwrap();
        assert_eq!(e.project().clips.len(), 1, "one undo step");

        run(&mut e, "range.delete #1 0.5 1.5").unwrap();
        assert_eq!(e.project().clips.len(), 2);
        run(&mut e, &format!("project.export \"{}\" --replace --bits 32f --end 2", b.display())).unwrap();
        let after = floats(&b);
        assert_eq!(&after[..2 * 12_000], &before[..2 * 12_000], "before the marked part: untouched");
        assert!(after[2 * 12_000..2 * 36_000].iter().all(|v| *v == 0.0), "the marked part is silent");
        assert_eq!(&after[2 * 36_000..], &before[2 * 36_000..], "after it: untouched, not moved");
        run(&mut e, "undo").unwrap();

        // Out: marked from half way to past the end, the clip fades out over its last half.
        run(&mut e, "range.fade #1 1 3 out").unwrap();
        assert_eq!(e.project().clips[0].fade_out, crucible_project::PPQ);
        run(&mut e, "range.fade #1 0 0.5 in").unwrap();
        assert_eq!(e.project().clips[0].fade_in, crucible_project::PPQ / 2);
        assert!(run(&mut e, "range.fade #1 0.5 1 in").is_err(), "no clip starts in the marked part");
        assert!(run(&mut e, "range.delete #1 3 4").is_err(), "nothing to delete there");
        assert!(run(&mut e, "range.split #1 1 0.5").is_err(), "the end must come after the start");
        assert!(run(&mut e, "range.split #9 0 1").is_err(), "no such track");
    }

    /// D-045: an MP3 export is a real 320 kbps MP3 that decodes back to the mix, at 48 kHz at most.
    #[test]
    fn mp3_export_decodes_back_to_the_mix() {
        let (mut e, dir, inp) = project("mp3");
        let src = inp.join("sine.wav");
        wav(&src, 48_000, 2, "24", &sine_stereo(48_000.0, 440.0, 96_000)); // two seconds
        import_place(&mut e, &src, "Gtr", 0.0);
        let out = dir.join("song.mp3");
        let r = run(&mut e, &format!("project.export \"{}\"", out.display())).unwrap();
        assert_eq!(r.data["rate"], 48_000);
        assert_eq!(r.data["format"], "MP3, 320 kbps");
        let bytes = std::fs::metadata(&out).unwrap().len();
        assert!((80_000..90_000).contains(&bytes), "2 s at 320 kbps is 80,000 bytes plus a few frames: {bytes}");
        let (ch, rate, _) = decode_file(&out).unwrap();
        assert_eq!((rate, ch.len()), (48_000, 2));
        assert_eq!(ch[0].len(), 96_000, "the LAME tag lets the decoder trim the padding: exactly the mix's length");
        let peak = ch[0].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.5).abs() < 0.03, "a 0.5 sine comes back near 0.5: {peak}");
        assert!(!dir.join("song.mp3.part").exists(), "no half-file left behind");
        assert!(run(&mut e, &format!("project.export \"{}\" --replace --rate 96000", out.display())).is_err(), "an MP3 cannot hold 96 kHz");
    }

    /// D-045: an export at another rate is converted cleanly and keeps its length exactly.
    #[test]
    fn export_converts_to_the_rate_asked_for() {
        let (mut e, dir, inp) = project("rate");
        let src = inp.join("sine.wav");
        wav(&src, 48_000, 2, "24", &sine_stereo(48_000.0, 1000.0, 48_000)); // one second
        import_place(&mut e, &src, "Gtr", 0.0);
        let out = dir.join("hi.wav");
        let r = run(&mut e, &format!("project.export \"{}\" --bits 32f --rate 192000", out.display())).unwrap();
        assert_eq!(r.data["rate"], 192_000);
        assert_eq!(hound::WavReader::open(&out).unwrap().spec().sample_rate, 192_000);
        let x = floats(&out);
        assert_eq!(x.len(), 2 * 192_000, "one second stays one second");
        let want = sine_stereo(192_000.0, 1000.0, 192_000);
        let (mut err, mut sig) = (0.0f64, 0.0f64);
        for k in 2 * 20_000..2 * 172_000 {
            err += (f64::from(x[k]) - f64::from(want[k])).powi(2);
            sig += f64::from(want[k]).powi(2);
        }
        let snr = 10.0 * (sig / err).log10();
        assert!(snr > 100.0, "the converted sine is off by more than -100 dB: {snr:.1} dB");
        run(&mut e, &format!("project.export \"{}\" --replace --bits 24 --rate 44100", out.display())).unwrap();
        assert_eq!(ints(&out).len(), 2 * 44_100);
        assert!(run(&mut e, &format!("project.export \"{}\" --replace --rate 50000", out.display())).is_err(), "only the listed rates");
    }

    /// Error of `y` against a 0.5 sine at `hz` and `rate`, over its middle (the ends hold the
    /// converter's filter edges), in dB below the sine. `hz` 0 means "should be silence".
    fn off_by_db(y: &[f32], rate: u32, hz: f64) -> f64 {
        let (a, b) = (y.len() / 4, 3 * y.len() / 4);
        let err: f64 = (a..b).map(|n| (f64::from(y[n]) - 0.5 * (std::f64::consts::TAU * hz * n as f64 / f64::from(rate)).sin()).powi(2)).sum();
        10.0 * (err / ((b - a) as f64 * 0.125)).log10()
    }

    /// Rate conversion leaves the audible band alone, top octave included, and removes what the
    /// new rate cannot hold (2026-12-03: it took 15 dB off 20 kHz from 192 to 48 kHz).
    #[test]
    fn conversion_is_flat_to_20_khz_and_removes_what_will_not_fit() {
        for (from, to) in [(44_100u32, 48_000u32), (48_000, 44_100), (96_000, 48_000), (192_000, 48_000), (176_400, 44_100), (48_000, 96_000)] {
            let sine = |hz: f64| -> Vec<f32> { (0..from as usize).map(|n| (0.5 * (std::f64::consts::TAU * hz * n as f64 / f64::from(from)).sin()) as f32).collect() };
            let y = convert_channel(&sine(20_000.0), from, to).unwrap();
            assert_eq!(y.len(), to as usize, "{from} to {to}: one second stays one second");
            let off = off_by_db(&y, to, 20_000.0);
            assert!(off < -120.0, "{from} to {to}: 20 kHz is off by {off:.1} dB");
            if to < from {
                let above = f64::from(to) / 2.0 + 1_000.0;
                let left = off_by_db(&convert_channel(&sine(above), from, to).unwrap(), to, 0.0);
                assert!(left < -120.0, "{from} to {to}: {above} Hz should be gone, {left:.1} dB is left");
            }
        }
    }

    /// The export's converter is the same one: a 192 kHz project's top octave survives an
    /// export at 48 kHz.
    #[test]
    fn export_from_192_khz_keeps_the_top_octave() {
        let (mut e, dir, inp) = project("rate-down");
        run(&mut e, "project.rate 192000").unwrap();
        let src = inp.join("sine.wav");
        wav(&src, 192_000, 2, "32f", &sine_stereo(192_000.0, 20_000.0, 192_000));
        import_place(&mut e, &src, "Gtr", 0.0);
        let out = dir.join("down.wav");
        run(&mut e, &format!("project.export \"{}\" --bits 32f --rate 48000", out.display())).unwrap();
        let left: Vec<f32> = floats(&out).iter().step_by(2).copied().collect();
        assert_eq!(left.len(), 48_000);
        let off = off_by_db(&left, 48_000, 20_000.0);
        assert!(off < -120.0, "20 kHz is off by {off:.1} dB after 192 to 48 kHz");
    }
}
