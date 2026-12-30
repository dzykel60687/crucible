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
//! - A WAV or AIFF at the project's rate is streamed from disk in blocks, never loaded whole.
//! - Anything else (MP3, FLAC, M4A, OGG, or a file at another rate) is decoded, and converted to the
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
//! FLAC, M4A, OGG), all pure Rust. No OS-specific code.

use super::{Engine, JOIN, REPLACE, already_there, clean_name, is_temporary, same_file};
use crate::command::{Args, Kind, Reply, Spec, opt, req};
use crate::Effect;
use crate::formats::{self, AUDIO, MIDI};
use crate::laps::HandOver;
use crate::smf;
use crate::wav::Wav;
use crucible_diagnostics::{self as diag, Code, DawError, files};
use crucible_project::{Clip, Content, Look, Project, look};
use serde_json::json;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Peak resolution for waveforms: one value per this many frames (5.3 ms at 48 kHz).
const FRAMES_PER_PEAK: usize = 256;
/// The waveform outline's byte for full scale: bytes go to 255, +6 dBFS, so the window can mark
/// where a loud file goes over the ceiling even with its track turned down (2026-11-29).
const PEAK_FULL: f32 = 127.5;
const BLOCK: usize = 4096;

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "audio.import",
        args: &[req("file", Kind::Text, "path to a WAV, AIFF, MP3, FLAC, M4A or OGG file"), opt("convert", Kind::Bool, "agree to convert it to the project's rate if it has another one")],
        help: "Check a WAV, AIFF, MP3, FLAC, M4A or OGG file for the project; it is used where it is, not copied, unless it is in the system's temporary folder. Then clip.place with the path it reports.",
        effect: Effect::File,
        run: audio_import,
    },
    Spec {
        name: "audio.folder",
        args: &[req("folder", Kind::Text, "a folder")],
        help: "The WAV, AIFF, MP3, FLAC, M4A, OGG and MIDI files directly in a folder, in the order Explorer shows them by name (and, as `songs`, its Crucible projects).",
        effect: Effect::Read,
        run: audio_folder,
    },
    Spec {
        name: "clip.place",
        args: &[
            req("track", Kind::Track, "a track: name, position or id"),
            req("at", Kind::Number, "position in beats from the song start"),
            req("source", Kind::Text, "the audio file: its full path, as audio.import reported it, or one relative to the project's folder"),
            opt("name", Kind::Text, "clip name (default: the file name)"),
            opt("convert", Kind::Bool, "agree to convert it to the project's rate if it has another one"),
            JOIN,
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
        help: "A file the project uses has moved: use it from where it is now. Other missing files that moved along with it, in the same folder or one beside it, are used from there too. It must be the same recording (length and rate).",
        effect: Effect::Edit,
        run: audio_locate,
    },
    Spec {
        name: "project.export_check",
        args: &[opt("start", Kind::Number, "from this beat (default 0)"), opt("end", Kind::Number, "to this beat (default: the whole song)")],
        help: "Which tracks an export of this part would leave out though they hold something there, and why: muted, not soloed, or the instrument is not loaded.",
        effect: Effect::Read,
        run: export_check,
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
    /// "WAV" or "AIFF".
    pub name: &'static str,
    /// The frames its header promises, where the file holds fewer: it was cut short.
    pub promised: Option<u64>,
}

pub(crate) fn unreadable(path: &Path, why: impl std::fmt::Display) -> DawError {
    // Windows fetches it when it is read; offline, all it says is that the read failed.
    let online = if diag::only_online(path) { ". This file is only online (OneDrive or a similar service), and it could not be fetched" } else { "" };
    DawError::new(Code::AudioFileUnreadable, format!("{}: {why}{online}", path.display()))
}

pub(crate) const NO_ROOM: &str = "there is not enough memory for it";

/// Room for `n` more. How much a file needs is the file's word, and memory that is not there would end the program.
pub(crate) fn room(v: &mut Vec<f32>, n: usize) -> Result<(), &'static str> {
    v.try_reserve(n).map_err(|_| NO_ROOM)
}

/// What a reader says of a damaged file ("vorbis: codebook overspecified") is for the log, not for a musician.
fn damaged(path: &Path, e: impl std::fmt::Display) -> String {
    diag::info(format!("{}: {e}", path.display()));
    "it is damaged".into()
}

/// Why a file could not be read. A disk or a share says it in its own words; a file that is over too soon is damaged.
pub(crate) fn reason(path: &Path, e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::UnexpectedEof => damaged(path, e),
        std::io::ErrorKind::OutOfMemory => NO_ROOM.into(),
        _ => e.to_string(),
    }
}

/// The same for what symphonia says. It reads bits from memory with errors like a disk's.
fn reason_of(path: &Path, e: symphonia::core::errors::Error) -> String {
    match e {
        symphonia::core::errors::Error::IoError(e) if e.to_string() != "unexpected end of bitstream" => reason(path, e),
        e => damaged(path, e),
    }
}

/// The rate a file states, if a sound can have it. What is converted grows with it: at 1 Hz, or at 4 GHz, that took
/// gigabytes, and the program ended (2026-12-29).
pub(crate) fn rate_fits(path: &Path, rate: f64) -> Result<u32, DawError> {
    if (1_000.0..=1_000_000.0).contains(&rate) {
        return Ok(rate as u32);
    }
    let says = if (0.0..=f64::from(u32::MAX)).contains(&rate) { format!("a sample rate of {rate} Hz") } else { "no sample rate".into() };
    Err(unreadable(path, format!("its header makes no sense: {says}")))
}

/// Header facts of a WAV or AIFF file: length, rate, channels, format. Clips are mono or stereo; impulse
/// responses for IR Reverb may also have four channels (true stereo), and `open_clip` refuses those.
pub(crate) fn info(path: &Path) -> Result<Info, DawError> {
    let w = Wav::open(path)?;
    Ok(Info { frames: w.frames, rate: w.rate, channels: w.channels as u16, kind: w.kind().to_string(), name: w.name, promised: w.promised })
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

/// Every channel of a WAV or AIFF file, as floats, and its rate.
fn read_wav(path: &Path) -> Result<(Vec<Vec<f32>>, u32), DawError> {
    let mut w = Wav::open(path)?;
    let (ch, rate, frames) = (w.channels, w.rate, w.frames);
    let mut out = vec![Vec::new(); ch];
    for c in &mut out {
        room(c, frames as usize).map_err(|e| unreadable(path, e))?;
    }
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
    /// What is wrong with the file, in words, if anything is.
    pub damaged: Option<String>,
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

/// A file read whole: each channel, its rate, its format in words, and what is wrong with it, for the
/// person (W5041).
pub(crate) type Whole = (Vec<Vec<f32>>, u32, String, Option<String>);

/// What to say of a file that holds less than it says it does.
fn too_short(says: u64, has: u64, rate: u32) -> String {
    let seconds = |frames: u64| frames as f64 / f64::from(rate.max(1));
    format!("it says it is {:.2} s long, but only {:.2} s could be read", seconds(says), seconds(has))
}

/// Every channel of an audio file, its rate, and its format in words.
fn load_whole(path: &Path) -> Result<Whole, DawError> {
    if !path.is_file() {
        return Err(DawError::new(Code::AudioMissing, path.display().to_string()));
    }
    let Some(i) = formats::on_disk(path)? else { return decode_file(path) };
    if i.channels > 2 {
        return Err(unreadable(path, format!("{} channels: an impulse response for IR Reverb, not a clip", i.channels)));
    }
    let (ch, rate) = read_wav(path)?;
    Ok((ch, rate, format!("{} {}", i.kind, i.name), i.promised.map(|n| too_short(n, i.frames, rate))))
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
    let mut out = Vec::new();
    room(&mut out, expected).map_err(|e| fail(e.into()))?;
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
/// The same to a waveform's outline (`peaks_of`): it is as wide as the project's rate makes it.
type Outlines = std::collections::HashMap<(PathBuf, u32), Arc<Vec<u8>>>;

/// How long Play and an export wait to hear how the project's files are. A disk says at once; a
/// network share that has gone away takes half a minute.
const LOOK_WAIT: std::time::Duration = std::time::Duration::from_millis(400);

/// Where a MIDI file is, what was in it, and whether it was read for a `midi.import` still to come (`Ahead`).
type ReadMidi = (PathBuf, Arc<smf::Song>, bool);

/// Sounds held in memory, by file and rate, and how each file the project names looked when last
/// looked at. Shared between the engine and the mixers it builds; the sound is kept until another
/// project is opened, so undoing a removed clip does not decode it again.
#[derive(Clone, Default)]
pub(crate) struct Sources {
    held: Arc<Mutex<Held_>>,
    outlines: Arc<Mutex<Outlines>>,
    looks: Arc<Mutex<std::collections::HashMap<String, Look>>>,
    /// The drives and shares `look_within` is still asking, and the files found changed that it has
    /// not told of yet.
    asked: Arc<Mutex<std::collections::HashSet<PathBuf>>>,
    news: Arc<Mutex<Vec<String>>>,
    /// The MIDI file read last (`midi.import`), until it is placed.
    midi: Arc<Mutex<Option<ReadMidi>>>,
}

impl Sources {
    fn lock(&self) -> MutexGuard<'_, Held_> {
        self.held.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn outlines(&self) -> MutexGuard<'_, Outlines> {
        self.outlines.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The outline of the file at `path`, at the project's `rate`: from the disk cache in `side` for a WAV
    /// that plays from disk, from memory for anything held there. Reads the whole file the first time.
    fn outline(&self, path: &Path, rate: u32, side: Option<&Path>) -> Result<Arc<Vec<u8>>, DawError> {
        let key = (path.to_path_buf(), rate);
        if let Some(p) = self.outlines().get(&key) {
            return Ok(p.clone());
        }
        let p = Arc::new(match plain_wav(path, rate) {
            Some(_) => cached_peaks(path, side)?,
            None => peaks_from(&*self.get(path, rate)?),
        });
        self.outlines().insert(key, p.clone());
        Ok(p)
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

    fn midi(&self) -> MutexGuard<'_, Option<ReadMidi>> {
        self.midi.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Let go of the MIDI file at `path`: what was read of it, and whether that was for an import still to come.
    pub(crate) fn take_midi(&self, path: &Path) -> Option<(Arc<smf::Song>, bool)> {
        self.midi().take_if(|(p, ..)| p == path).map(|(_, s, ahead)| (s, ahead))
    }

    pub(crate) fn hold_midi(&self, path: &Path, song: Arc<smf::Song>, ahead: bool) {
        *self.midi() = Some((path.to_path_buf(), song, ahead));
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
        self.hold(path, rate, load_whole(path)?)
    }

    /// The same, if it is held already.
    fn held(&self, path: &Path, rate: u32) -> Option<Arc<Decoded>> {
        self.lock().get(&(path.to_path_buf(), rate)).cloned()
    }

    /// Hold sound already read from `path` (at `file_rate`), converting it to `rate` if needed.
    pub(crate) fn hold(&self, path: &Path, rate: u32, (ch, file_rate, kind, damaged): Whole) -> Result<Arc<Decoded>, DawError> {
        let t0 = std::time::Instant::now();
        let file_frames = ch.first().map_or(0, |c| c.len() as u64);
        if file_frames == 0 {
            return Err(unreadable(path, "no audio in the file"));
        }
        let ch = if file_rate == rate { ch } else { ch.iter().map(|c| convert_channel(c, file_rate, rate)).collect::<Result<Vec<_>, _>>()? };
        let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let d = Arc::new(Decoded { name, ch, file_rate, file_frames, kind, damaged });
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

    /// The project's rate changed: let go of everything held at another one. Whoever still plays
    /// it keeps his own hold on it.
    pub(crate) fn keep_rate(&self, rate: u32) {
        self.lock().retain(|(_, r), _| *r == rate);
    }

    /// Let go of the sound held for these files, at any rate. Returns the megabytes let go.
    pub(crate) fn release(&self, files: &[PathBuf]) -> f64 {
        self.outlines().retain(|(p, _), _| !files.contains(p));
        let mut held = self.lock();
        let before: f64 = held.values().map(|d| d.megabytes()).sum();
        held.retain(|(p, _), _| !files.contains(p));
        before - held.values().map(|d| d.megabytes()).sum::<f64>()
    }

    /// The files under `from` were copied to `to` (a save somewhere new): hold their sound under
    /// the new paths, so it is not decoded again.
    pub(crate) fn moved(&self, from: &Path, to: &Path) {
        fn rename<T>(all: &mut std::collections::HashMap<(PathBuf, u32), T>, from: &Path, to: &Path) {
            let old: Vec<(PathBuf, u32)> = all.keys().filter(|(p, _)| p.starts_with(from)).cloned().collect();
            for key in old {
                if let (Ok(rel), Some(d)) = (key.0.strip_prefix(from).map(Path::to_path_buf), all.remove(&key)) {
                    // A file itself (rel empty) keeps its new name: joining "" would add a separator.
                    all.insert((if rel.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rel) }, key.1), d);
                }
            }
        }
        rename(&mut *self.lock(), from, to);
        rename(&mut *self.outlines(), from, to);
    }

    /// Memory held, in MB.
    pub(crate) fn megabytes(&self) -> f64 {
        self.lock().values().map(|d| d.megabytes()).sum()
    }
}

/// Put `gap` frames of silence into `ch`: at its end, or at the `hole` a page left, in front of the sound that came
/// since. The first packet behind a hole (its length is the other number) was blended with the last one before it,
/// which is noise, so it is silent too. How many frames are silent now.
fn silence(ch: &mut [Vec<f32>], gap: usize, hole: Option<(usize, usize)>) -> Result<usize, &'static str> {
    let (at, noise) = hole.unwrap_or((ch[0].len(), 0));
    for c in ch {
        room(c, gap)?;
        c.resize(c.len() + gap, 0.0);
        c[at..].rotate_right(gap);
        c[at + gap..at + gap + noise].fill(0.0);
    }
    Ok(gap + noise)
}

/// Decode a whole MP3, FLAC, M4A or OGG file. A damaged stretch is silent for as long as it was, so what follows
/// stays in its place (until 2026-12-28 it was skipped, and the rest of the take came early); where the
/// file breaks off, its sound ends; both are said, here in the log. A drive or share that fails while
/// it is read is an error: tried again, it may well give the rest.
///
/// The silence an MP3 encoder adds at both ends is cut off here, and only where the file says how
/// much it is. The decoder's own way goes by the length it has worked out, which for a file without
/// a length in front is a guess from its first frames: until 2026-12-28 one with a varying bit rate
/// lost its end that way, up to half the song, and of two files joined into one only the first was heard.
/// For an M4A `mp4.rs` finds both ends.
fn decode_file(path: &Path) -> Result<Whole, DawError> {
    let whole = decode(path, Box::new(File::open(path).map_err(|e| unreadable(path, e))?))?;
    if let Some(wrong) = &whole.3 {
        diag::warn(Code::AudioDamaged, format!("{}: {wrong}", path.display()));
    }
    Ok(whole)
}

pub(crate) fn decode(path: &Path, file: Box<dyn symphonia::core::io::MediaSource>) -> Result<Whole, DawError> {
    // Some damaged OGGs stop symphonia's Vorbis decoder with a panic (2026-12-29).
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode_any(path, file))).unwrap_or_else(|_| Err(unreadable(path, "it is damaged")))
}

/// Where the file itself begins: behind the tags in front of it. Until 2026-12-29 the reader looked for the
/// sound inside the tag as well, and gave up after a megabyte of cover picture.
fn behind_tags(s: &mut (impl Read + Seek), bytes: u64) -> std::io::Result<u64> {
    let mut at = 0;
    loop {
        let mut head = Vec::new();
        s.seek(SeekFrom::Start(at))?;
        s.take(10).read_to_end(&mut head)?;
        let [b'I', b'D', b'3', _, _, flags, a, b, c, d] = head[..] else { return Ok(at) };
        let len = [a, b, c, d].iter().fold(0, |n, v| n << 7 | u64::from(*v));
        let next = at + 10 + len + if flags & 0x10 != 0 { 10 } else { 0 };
        if (a | b | c | d) & 0x80 != 0 || next >= bytes {
            return Ok(at);
        }
        at = next;
    }
}

fn decode_any(path: &Path, mut file: Box<dyn symphonia::core::io::MediaSource>) -> Result<Whole, DawError> {
    use symphonia::core::codecs::audio::{AudioDecoderOptions, well_known as codec};
    use symphonia::core::errors::Error;
    use symphonia::core::formats::probe::{Hint, Probe};
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::default::formats::{FlacReader, IsoMp4Reader, MpaReader, OggReader};
    let no = |why: &str| unreadable(path, why);
    let bytes = file.byte_len().unwrap_or(0) as usize;
    if bytes == 0 {
        return Err(no("there is nothing in it"));
    }
    let disk = |e: std::io::Error| no(&reason(path, e));
    let mut start = behind_tags(&mut file, bytes as u64).map_err(disk)?;
    let (mut head, mut facts, mut pages) = (Vec::new(), Vec::new(), None);
    file.seek(SeekFrom::Start(start)).and_then(|_| (&mut file).take(12).read_to_end(&mut head)).map_err(disk)?;
    // The reader goes by the file's first bytes. One that knows every kind takes the first mark it sees in the
    // first megabyte, and refused an MP3 whose cover picture held the letters of an M4A or OGG by chance.
    let (kind, mut readers) = (formats::kind(&head), Probe::default());
    match kind {
        // The window knows it by its ending, so there the first is never read.
        formats::Kind::Midi if path.extension().is_some_and(|x| ["mid", "midi"].iter().any(|m| x.eq_ignore_ascii_case(m))) => return Err(no("it is a MIDI file; midi.import reads it")),
        formats::Kind::Midi => return Err(no("it is a MIDI file; give it a name that ends in .mid")),
        formats::Kind::Mp4 => {
            file.seek(SeekFrom::Start(start)).map_err(disk)?;
            facts = crate::mp4::facts(&mut file).map_err(disk)?.map_err(no)?;
            file = crate::mp4::to_its_end(file, start).map_err(disk)?;
            readers.register_format::<IsoMp4Reader<'_>>();
        }
        formats::Kind::Ogg => {
            let mut all = Vec::new();
            file.seek(SeekFrom::Start(start)).and_then(|_| file.read_to_end(&mut all)).map_err(disk)?;
            let mut p = crate::ogg::pages(all).map_err(no)?;
            (file, start) = (Box::new(std::io::Cursor::new(std::mem::take(&mut p.good))), 0);
            pages = Some(p);
            readers.register_format::<OggReader<'_>>();
        }
        formats::Kind::Disk | formats::Kind::Other => {
            readers.register_format::<FlacReader<'_>>();
            readers.register_format::<MpaReader<'_>>();
        }
    }
    let (mp4, ogg) = (kind == formats::Kind::Mp4, kind == formats::Kind::Ogg);
    let unfit = |f: Option<&crate::mp4::Facts>| match f {
        Some(f) if f.protected => Err(no("it is copy-protected, as songs bought from the iTunes Store before 2009 are")),
        Some(f) if f.he_aac => Err(no(HE_AAC)),
        _ => Ok(()),
    };
    if facts.iter().all(|f| f.protected) {
        unfit(facts.first())?;
    }
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|x| x.to_str()) {
        hint.with_extension(ext);
    }
    let what = format!("not an audio format Crucible reads ({})", formats::WORDS);
    // It counts from where it is made, so it is made at the front.
    let mut mss = file.rewind().map(|_| MediaSourceStream::new(file, Default::default())).map_err(disk)?;
    mss.seek(SeekFrom::Start(start)).map_err(disk)?;
    let mut format = readers.probe(&hint, mss, FormatOptions::default(), MetadataOptions::default()).map_err(|e| match e {
        // Its words say no more, in words nobody knows: "core (probe): no suitable format reader found".
        Error::Unsupported(_) if !mp4 => no(&what),
        // A few letters of text end before a mark is found. A FLAC has its own right in front.
        Error::IoError(e) if kind == formats::Kind::Other && !head.starts_with(b"fLaC") && e.kind() == std::io::ErrorKind::UnexpectedEof => no(&what),
        e => no(&reason_of(path, e)),
    })?;
    let Some(track) = format.default_track(TrackType::Audio) else {
        unfit(facts.first())?;
        return Err(no(if mp4 { "its sound is of a kind Crucible does not read" } else { &what }));
    };
    let (id, scale) = (track.id, track.time_base.filter(|_| mp4));
    let facts = facts.into_iter().find(|f| f.track == id);
    unfit(facts.as_ref())?;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(|| no(&what))?.clone();
    if params.codec == codec::CODEC_ID_OPUS {
        return Err(no("it holds Opus sound (voice messages often do), which Crucible does not read. It reads OGG Vorbis. Convert it to WAV or FLAC first"));
    }
    let count = |n: usize| if (1..=2).contains(&n) { Ok(()) } else { Err(no(&format!("{n} channels; Crucible reads mono and stereo files"))) };
    if let Some(c) = &params.channels {
        count(c.count())?;
    }
    // A FLAC says how long it is, and so does an MP3 whose encoder left a note of what it added, and an M4A
    // or OGG. Any other MP3's length is a guess.
    let (flac, mut lead, tail) = (params.codec == codec::CODEC_ID_FLAC, track.delay.unwrap_or(0) as usize, track.padding.unwrap_or(0) as usize);
    // Where the clock stands at the first frame.
    let mut clock = -(lead as i64);
    let mut length = track.num_frames.filter(|n| if mp4 { *n > 0 } else { flac || ogg || lead + tail > 0 }).map(|n| n as usize);
    let decoder = || {
        symphonia::default::get_codecs().make_audio_decoder(&params, &AudioDecoderOptions::default().gapless(false)).map_err(|e| match e {
            Error::Unsupported(_) if params.codec == codec::CODEC_ID_AAC => no("it is a kind of AAC Crucible does not read. Convert it to WAV or FLAC first"),
            e => no(&reason_of(path, e)),
        })
    };
    // Not damaged, and another copy would not help.
    if symphonia::default::get_codecs().get_audio_decoder(params.codec).is_none() {
        return Err(no("its sound is of a kind Crucible does not read. Convert it to WAV or FLAC first"));
    }
    let mut dec = decoder()?;
    let (mut ch, mut rate, mut buf) = (Vec::<Vec<f32>>::new(), 0u32, Vec::<f32>::new());
    // Silence goes in for what is damaged, as far as the length the file states; but a number that
    // so few bytes cannot hold is itself damage (silence packs to 300 frames a byte). Where nothing is
    // stated, a minute of it at most. `early`: how much is missing before the sound read last.
    let within = |length: Option<usize>| length.map_or(0, |n| n.min(bytes.saturating_mul(300)));
    let mut most = within(length);
    // The times in an OGG can jump by hours, and are not believed that far.
    let fits = |lost: usize, has: usize, gap: usize, most: usize, rate: u32| {
        let minutes = (lost + gap).div_ceil(60 * rate as usize);
        minutes <= 1 || has + gap < most && (!ogg || minutes <= 10)
    };
    // What an OGG lost, and the hole whose length is not known yet: where the sound behind it begins, how long its
    // first packet is, and the time from which on the clock is right again.
    let mut missing = pages.as_ref().map(|p| p.lost(id));
    let mut hole = None::<(usize, usize, i64)>;
    let (mut lost, mut early, mut broken, mut joined) = (0, 0, None, false);
    // Of the first packets of an AAC: how many there were, and how many hold the upper half of HE-AAC.
    let (mut seen, mut upper, mut packets, mut hurt, mut begun) = (0, 0, 0, false, false);
    let mut failed = 0;
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(Error::IoError(e)) if e.kind() != std::io::ErrorKind::UnexpectedEof => return Err(disk(e)),
            Err(e) if ch.first().is_some_and(|c| !c.is_empty()) => {
                joined = matches!(e, Error::ResetRequired);
                broken = (!joined).then(|| damaged(path, e));
                break;
            }
            Err(e) => return Err(no(&reason_of(path, e))),
        };
        // An index can name the same bytes again and again: no file has more packets than bytes.
        packets += 1;
        if packets > bytes {
            return Err(no("it is damaged"));
        }
        if packet.track_id != id {
            continue;
        }
        let pts = packet.pts.get();
        if let Some(l) = missing.as_mut().filter(|_| !begun) {
            // One cut out of a longer one begins late, and what it calls its length is the time at its end; one
            // that begins below 0 has that much more in front. One whose first pages of sound are damaged began at 0.
            begun = true;
            (clock, lead) = if l.began_at_0(pts) { (pts.min(0), 0) } else { (pts, lead) };
            lead = lead.max(usize::try_from(clock.saturating_neg()).unwrap_or(0));
            length = length.and_then(|end| usize::try_from((end as i64).checked_sub(clock)?.checked_sub(lead as i64)?).ok());
            most = within(length);
        }
        if params.codec == codec::CODEC_ID_AAC && seen < 32 {
            (seen, upper) = (seen + 1, upper + usize::from(crate::mp4::carries_sbr(&packet.data)));
            if upper > 16 {
                return Err(no(HE_AAC));
            }
        }
        let b = match dec.decode(&packet) {
            Ok(b) => b,
            // Damaged bits can mean anything: that they go on after the end, or a kind of sound nobody makes. The
            // packet is in memory, so no error here is the disk's.
            Err(e) => {
                if !hurt && lost == 0 {
                    damaged(path, e); // once is enough for the log
                }
                hurt = true;
                // Whether there are one or two channels an AAC decoder takes from the first packet for good. (A new one
                // takes its time, and a file can be damaged from end to end.)
                failed += 1;
                if ch.is_empty() && params.codec == codec::CODEC_ID_AAC && (failed <= 100 || failed % 100 == 0) {
                    dec = decoder()?;
                }
                continue;
            }
        };
        if ch.is_empty() {
            let n = b.spec().channels().count();
            count(n)?;
            rate = rate_fits(path, f64::from(b.spec().rate()))?;
            ch = vec![Vec::new(); n];
        }
        buf.resize(b.samples_interleaved(), 0.0);
        b.copy_to_slice_interleaved(&mut buf);
        // Where this packet belongs, counted from the first one: past the end of what there is if one
        // before it was damaged. The clock of an M4A can be a coarse one, so there only then.
        let at = match scale {
            Some(t) => i64::try_from(i128::from(pts) * i128::from(rate) * i128::from(t.numer.get()) / i128::from(t.denom.get())).unwrap_or(0),
            None => pts.saturating_sub(clock),
        };
        let gap = if mp4 && !hurt { 0 } else { usize::try_from(at).unwrap_or(0).saturating_sub(ch[0].len()) };
        // Behind a lost page symphonia lets the clock go on as if there were none, up to the end of the next page.
        // Only then is it seen how much is missing.
        let behind = hole.take_if(|h| h.2 <= pts).map(|h| (h.0, h.1));
        let fit = fits(lost, ch[0].len(), gap, most, rate);
        if gap > 0 && fit {
            lost += silence(&mut ch, gap, behind).map_err(no)?;
        }
        early = if fit { 0 } else { gap };
        hurt = false;
        let n = ch.len();
        while let Some((_, until)) = missing.as_mut().and_then(|l| l.holes.pop_front_if(|h| h.0 <= pts)) {
            let blended = if params.codec == codec::CODEC_ID_VORBIS { buf.len() / n } else { 0 };
            hole = Some((ch[0].len(), blended, until));
        }
        for c in &mut ch {
            room(c, buf.len() / n).map_err(no)?;
        }
        for (k, v) in buf.iter().enumerate() {
            ch[k % n].push(*v);
        }
    }
    if upper > 2 && upper * 2 > seen {
        return Err(no(HE_AAC));
    }
    if let (Some(l), Some((from, blended, _))) = (&missing, hole) {
        // The stream's last page is behind a hole. It ends sooner than its packets do, so its start says more. (How long
        // its first packet counts depends on the lost one before it: it can be 10 ms off, and there is no page behind it
        // that would put it right.)
        let has = ch[0].len();
        let (is, was) = l.last.map_or((l.end, has), |start| (start, from));
        let gap = usize::try_from(is.saturating_sub(clock)).unwrap_or(0).saturating_sub(was);
        // The silence may reach right up to the length the file states.
        if gap > 0 && fits(lost, was, gap, most + lead + 1, rate) {
            lost += silence(&mut ch, gap, Some((from, blended))).map_err(no)?;
        } else {
            early = early.max(gap);
        }
    }
    if pages.is_some_and(|p| p.joined) {
        (joined, broken) = (true, None);
    }
    let slack = if flac { 0 } else { 1_152 }; // an MP3 encoder may count a frame more or less than there are
    for c in &mut ch {
        c.drain(..lead.min(c.len()));
        // The end is cut only where this is all there is: another file may have been joined on.
        if let Some(n) = length.filter(|n| c.len() <= n + tail + slack) {
            c.truncate(n);
        }
    }
    if ch.is_empty() || ch[0].is_empty() {
        return Err(no(if hurt { "it is damaged" } else { "no audio in the file" }));
    }
    let long = |frames: usize| match frames as f64 / f64::from(rate.max(1)) {
        s if s < 1.0 => format!("{:.0} ms", s * 1000.0),
        s => format!("{s:.2} s"),
    };
    let (has, mut wrong) = (ch[0].len(), Vec::new());
    if lost > 0 {
        wrong.push(format!("{} of it cannot be read and are silent", long(lost)));
    }
    if early > 0 {
        wrong.push(format!("{} of it are missing, and what follows comes that much too early", long(early)));
    }
    match (length, broken) {
        (Some(n), _) if has + slack < n => wrong.push(too_short(n as u64, has as u64, rate)),
        (_, Some(_)) => wrong.push(format!("it breaks off after {}", long(has))),
        _ => {}
    }
    // Damage at the very end, or in front of the sound: no silence shows it.
    if wrong.is_empty() && (hurt && (mp4 || ogg) || missing.is_some_and(|l| l.damaged)) {
        wrong.push("a part of it is damaged".into());
    }
    if joined {
        wrong.push("a second recording follows in the same file; only the first came in".into());
    }
    if let Some(why) = facts.map_or(Ok(None), |f| f.trim(&mut ch, rate)).map_err(no)? {
        diag::info(format!("{}: {why}", path.display()));
    }
    let bits = params.bits_per_sample.or_else(|| params.extra_data.as_ref()?.get(5).map(|b| u32::from(*b)));
    let words = match (params.codec, bits) {
        (codec::CODEC_ID_AAC, _) => "AAC".into(),
        (codec::CODEC_ID_ALAC, Some(bits)) => format!("ALAC {bits}-bit"),
        (codec::CODEC_ID_VORBIS, _) => "OGG Vorbis".into(),
        (codec::CODEC_ID_FLAC, _) => "FLAC".into(),
        (codec::CODEC_ID_MP3, _) => "MP3".into(),
        _ => path.extension().and_then(|x| x.to_str()).unwrap_or("").to_uppercase(),
    };
    Ok((ch, rate, words, (!wrong.is_empty()).then(|| wrong.join("; "))))
}

const HE_AAC: &str = "it is HE-AAC, a low-bitrate kind of AAC. Crucible would play it without its treble, so it does not take it. Convert it to WAV or FLAC first";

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
    for file in &changed {
        *e.outlines.entry(file.clone()).or_default() += 1;
    }
    diag::event("AUDIO", format!("files changed, gone or back since they were last looked at: {}", changed.join(", ")));
}

/// The same for every file of the project, before Play.
pub(crate) fn refresh_all(e: &mut Engine) {
    refresh(e, crucible_project::audio_files(&e.project));
}

/// Copy into the folder `into` the audio files the project uses that `wanted` picks and that are
/// not in that folder already, however deep, and use the copies from then on (Save as with
/// `--copy-audio`; a file in the unsaved project's own folder, which goes once it is saved). A file of
/// the same name and bytes already there is used as it is; a different one gets a free name ("take 2.wav").
///
/// Every file that is in that folder is named by its path there, whichever way it was reached: another case
/// of the letters, a link, a share with a letter and without. Named by another one (until 2026-12-29) it was
/// missing as soon as the folder went somewhere else. And those that went along with the folder the project
/// was in are named by where they are now (`moved_along`).
///
/// Every copy made goes into `made`, also when a later one fails. `also`: files that are not the project's.
/// `None`: stopped after one of them (`Engine::progress`), and the project is as it was.
pub(crate) fn gather(e: &mut Engine, into: &Path, made: &mut Vec<PathBuf>, also: Vec<String>, wanted: impl Fn(&Path) -> bool) -> Result<Option<Gathered>, DawError> {
    let fail = |what: &Path, err: std::io::Error| DawError::new(Code::ProjectSaveFailed, format!("copying {} into {}: {err}", what.display(), into.display()));
    let Gathered { mut bytes, mut moved, mut missing } = Gathered::default();
    let progress = e.progress();
    progress.cancel.store(false, Relaxed);
    let same = e.folder.as_deref() == Some(into);
    // In full, as the files are: by a short path (a command's) none was seen to lie in it.
    let into = &std::path::absolute(into).unwrap_or_else(|_| into.to_path_buf());
    // Saved again in its place, only what came since is asked about: a share takes its time for each file.
    let (known, mut went) = match e.file.clone() {
        Some(_) if same => (crucible_project::audio_files(&e.saved).into_iter().collect(), Default::default()),
        Some(was) => {
            // The folder it was in, by its new name, or the one above, if Save as made a folder in it: with it
            // went the song's own file.
            let along: Vec<&Path> = into.ancestors().take(2).filter(|d| was.file_name().is_some_and(|n| d.join(n).is_file())).collect();
            (std::collections::HashSet::new(), moved_along(e, &was, &along))
        }
        None => Default::default(),
    };
    let here = std::fs::canonicalize(into).ok();
    // Where a folder really is, asked once for each: one on a share that is gone takes half a minute to say so.
    let mut really = std::collections::HashMap::new();
    let all: Vec<String> = crucible_project::audio_files(&e.project).into_iter().chain(also).collect();
    progress.total.store(all.len() as u64, Relaxed);
    for (n, f) in all.into_iter().enumerate() {
        progress.done.store(n as u64, Relaxed);
        let from = went.remove(&f).map_or_else(|| PathBuf::from(&f), PathBuf::from);
        let (inside, copy) = (from.starts_with(into), wanted(&from));
        let ask = copy || (!inside && !known.contains(&f) && e.sources.there(&f));
        if copy && !from.is_file() {
            let why = format!("{} is missing, so it is not in the project's folder", from.display());
            diag::warn(Code::AudioMissing, &why);
            missing.push(why);
            continue;
        }
        let own = here.as_ref().filter(|_| ask).and_then(|h| {
            let folder = from.parent()?;
            let there: &Option<PathBuf> = really.entry(folder.to_path_buf()).or_insert_with(|| std::fs::canonicalize(folder).ok());
            Some(into.join(there.as_ref()?.strip_prefix(h).ok()?).join(from.file_name()?))
        });
        let to = match own {
            Some(own) if !inside => own,
            None if copy => {
                let (to, copied) = files::create_dir_all(into).and_then(|()| bring(&from, into)).map_err(|err| fail(&from, err))?;
                if let Some(n) = copied {
                    bytes += n;
                    made.push(to.clone());
                }
                if progress.cancel.load(Relaxed) {
                    return Ok(None);
                }
                to
            }
            _ => from,
        };
        if to != Path::new(&f) {
            moved.insert(f, to.to_string_lossy().into_owned());
        }
    }
    moved.extend(went); // what only undo and redo use
    for (f, to) in &moved {
        e.sources.moved(Path::new(f), Path::new(to));
        e.sources.mark_there(to);
    }
    crucible_project::rename_files(&mut e.project, |f| moved.get(f).cloned());
    Ok(Some(Gathered { bytes, moved, missing }))
}

/// The folder of the project's file `was` has been moved or renamed in Explorer, and is one of `places` now:
/// the recordings that are gone from it and have the same place there. What each was called, and is. It has
/// to be the same recording, as for `audio.locate`; one that is not found is shown as missing from here on.
/// (Until 2026-12-29 the song was "Saved", and looked for every one of them in the old folder.)
pub(crate) fn moved_along(e: &Engine, was: &Path, places: &[&Path]) -> std::collections::HashMap<String, String> {
    let mut found = std::collections::HashMap::new();
    let Some(old) = std::path::absolute(was).ok().and_then(|w| w.parent().map(Path::to_path_buf)) else { return found };
    let gone = !old.is_dir(); // asked once: a share that is gone takes half a minute to say so
    for f in crucible_project::audio_files(&e.project).into_iter().chain(super::only_in_steps(e)) {
        let Ok(rel) = Path::new(&f).strip_prefix(&old) else { continue };
        if !gone && Path::new(&f).is_file() {
            continue;
        }
        match places.iter().filter_map(|d| std::path::absolute(d.join(rel)).ok()).find(|p| p.is_file() && same_recording(e, &f, p).is_ok()) {
            Some(p) => drop(found.insert(f, p.to_string_lossy().into_owned())),
            None => e.sources.mark_gone(&f),
        }
    }
    found
}

/// Copy a file into a folder, unless the same one is there already. Where it is now, and how many bytes
/// were copied, if they were. The folder is there: only a save makes one.
fn bring(from: &Path, into: &Path) -> std::io::Result<(PathBuf, Option<u64>)> {
    let name = from.file_name().and_then(|n| n.to_str()).unwrap_or("audio.wav");
    let (name, there) = free_name(into, name, from);
    let to = into.join(name);
    if there {
        return Ok((to, None));
    }
    let tmp = to.with_extension("copy.part");
    match files::copy(from, &tmp).and_then(|n| files::replace(&tmp, &to).map(|()| n)) {
        Ok(n) => Ok((to, Some(n))),
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            Err(err)
        }
    }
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
    let last_clip = p.clips.iter().map(|c| c.end()).max().unwrap_or(0).max(0);
    m.end_frame().max(p.frame_at(last_clip) as u64).max(set_end(p))
}

/// The frame the person moved the song's end to (D-043), or 0 if it is at the last sound.
pub(crate) fn set_end(p: &Project) -> u64 {
    p.frame_at(p.end.max(0)) as u64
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

/// Numbers in a name count as numbers, and capitals as small letters: "take 2" before "Take 10".
fn explorer_order(a: &str, b: &str) -> std::cmp::Ordering {
    let (x, y) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (x.chars().peekable(), y.chars().peekable());
    while let (Some(&c), Some(&d)) = (x.peek(), y.peek()) {
        if c.is_ascii_digit() && d.is_ascii_digit() {
            let number = |s: &mut std::iter::Peekable<std::str::Chars>| {
                let mut n = String::new();
                while let Some(c) = s.next_if(char::is_ascii_digit) {
                    n.push(c);
                }
                n.trim_start_matches('0').to_string()
            };
            let (m, n) = (number(&mut x), number(&mut y));
            match m.len().cmp(&n.len()).then_with(|| m.cmp(&n)) {
                std::cmp::Ordering::Equal => continue,
                o => return o,
            }
        }
        match c.cmp(&d) {
            std::cmp::Ordering::Equal => (x.next(), y.next()),
            o => return o,
        };
    }
    x.peek().is_some().cmp(&y.peek().is_some()).then_with(|| a.cmp(b))
}

/// For a folder dropped on the window (2026-12-28: it was "no such file").
fn audio_folder(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let dir = file_arg(e, a.need_text("folder")?);
    let all = std::fs::read_dir(&dir).map_err(|err| DawError::new(Code::FileRead, format!("{}: {err}", dir.display())))?;
    let (mut names, songs): (Vec<String>, Vec<String>) = all.flatten()
        // A name that begins with a dot is a Mac's own note beside the real file. The kind comes with the
        // list: asking the disk about each file of a big folder takes seconds.
        .filter(|f| f.file_type().is_ok_and(|t| !t.is_dir()))
        .filter_map(|f| f.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.') && [AUDIO, MIDI, &["crucible"]].iter().any(|k| formats::ends_in(Path::new(n), k)))
        .partition(|n| !n.to_ascii_lowercase().ends_with(".crucible"));
    names.sort_by(|a, b| explorer_order(a, b));
    let full = |names: &[String]| -> Vec<PathBuf> { names.iter().map(|n| dir.join(n)).collect() };
    let files = full(&names);
    Ok(Reply::new(format!("{}: {}\n{}", dir.display(), super::clips::plural(files.len(), "file"), names.join("\n")).trim_end().to_string(), json!({ "files": files, "songs": full(&songs) })))
}

fn audio_import(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    // Used where it is (D-049): the file is never written to.
    let asked = file_arg(e, a.need_text("file")?);
    let mut src = match e.brought.get(&asked) {
        Some(copy) if !asked.is_file() => copy.clone(),
        _ => asked.clone(),
    };
    if !src.is_file() {
        return Err(unreadable(&asked, if asked.is_dir() { "that is a folder; audio.folder lists the audio files in it" } else { "no such file" }));
    }
    // One imported before and changed since is read afresh.
    refresh(e, vec![src.to_string_lossy().into_owned()]);
    let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("audio").to_string();
    let (rate, convert) = (e.project.sample_rate, a.flag("convert") == Some(true));
    // What is in the file. A WAV or AIFF says so in its header; the others are decoded now, which is
    // needed anyway for the waveform and for playing.
    let (file_rate, channels, damaged, mut raw) = if let Some(i) = formats::on_disk(&src)? {
        if i.frames == 0 {
            return Err(unreadable(&src, "no audio in the file"));
        }
        let damaged = i.promised.map(|n| too_short(n, i.frames, i.rate));
        if let Some(wrong) = &damaged {
            diag::warn(Code::AudioDamaged, format!("{}: {wrong}", src.display()));
        }
        (i.rate, i.channels, damaged, None)
    } else if let Some(d) = e.sources.held(&src, rate) {
        (d.file_rate, d.ch.len() as u16, d.damaged.clone(), None)
    } else {
        let (ch, r, kind, damaged) = decode_file(&src)?;
        (r, ch.len() as u16, damaged, Some((ch, kind)))
    };
    // A four-channel WAV is an impulse response for IR Reverb (fx.file), never a clip.
    let ir = channels > 2;
    // One that an archive or mail program unpacked for the moment is gone when that program is closed,
    // so it is brought along: at once, also when the person is still to be asked about its rate. (Until
    // 2026-12-28 the clip was red the next day.) By now it is known to be something a clip can use.
    if !ir && is_temporary(&src) {
        if let Some(folder) = &e.folder {
            crate::folder_there(folder)?;
        }
        let into = e.work_folder()?;
        let (to, _) = bring(&src, &into).map_err(|err| DawError::new(Code::FileWrite, format!("copying {} into {}: {err}", src.display(), into.display())))?;
        refresh(e, vec![to.to_string_lossy().into_owned()]);
        e.sources.moved(&src, &to);
        e.brought.insert(asked.clone(), to.clone());
        src = to;
    }
    if file_rate != rate && !convert && !ir {
        let frames = match (&raw, e.sources.held(&src, rate)) {
            (Some((ch, _)), _) => ch[0].len() as u64,
            (None, Some(d)) => d.file_frames,
            (None, None) => info(&src)?.frames,
        };
        return Err(rate_refused(&asked.display().to_string(), file_rate, rate, frames as f64 / f64::from(file_rate)));
    }
    // A WAV at the project's rate plays from disk; anything else is held in memory.
    let (file_frames, kind, held) = match plain_wav(&src, rate) {
        _ if ir => {
            let i = info(&src)?;
            (i.frames, format!("{}, {} channels (an impulse response for IR Reverb)", i.kind, i.channels), None)
        }
        Some(frames) => {
            let _ = e.sources.outline(&src, rate, e.side().as_deref()); // the window asks for it next
            (frames, info(&src)?.kind, None)
        }
        None => {
            let d = match raw.take() {
                Some((ch, kind)) => e.sources.hold(&src, rate, (ch, file_rate, kind, damaged.clone()))?,
                None => e.sources.get(&src, rate)?,
            };
            let _ = e.sources.outline(&src, rate, None);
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
    let place = if src == asked { "used where it is".to_string() } else { format!("copied out of the temporary folder {}, which is cleared away by itself", asked.parent().unwrap_or(&asked).display()) };
    let wrong = damaged.as_ref().map_or(String::new(), |w| format!("\n{}: the file is damaged or incomplete: {w}", Code::AudioDamaged.id()));
    Ok(Reply::new(
        format!("Imported '{name}' ({what}), {place}: {source}{wrong}"),
        json!({ "source": source, "name": name, "frames": file_frames, "rate": file_rate, "channels": channels, "format": kind, "seconds": secs,
                "converted": file_rate != rate && !ir, "memory_mb": held.map(|d| d.megabytes()), "copied": src != asked, "damaged": damaged }),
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
    if let Some(i) = formats::on_disk(&path)? {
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
        mute: false,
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
    let peaks = e.sources.outline(&path, e.project.sample_rate, e.side().as_deref())?;
    Ok(Reply::new(
        format!("{source}: {} peaks, {FRAMES_PER_PEAK} frames each", peaks.len()),
        json!({ "source": source, "frames_per_peak": FRAMES_PER_PEAK, "full": PEAK_FULL, "peaks": base64(&peaks) }),
    ))
}

/// What `audio.peaks`, `audio.import` or `midi.import` is going to read from the disk, to be read before the command
/// runs and without the engine, which would do nothing else meanwhile: a file that is only online comes
/// down first, and a share can be slow. (Until 2026-12-28 Play, Stop and Save waited for every outline.)
/// What is read is where the command looks for it (`Sources`), so the command itself is the same.
pub struct Ahead {
    path: PathBuf,
    rate: u32,
    side: Option<PathBuf>,
    sources: Sources,
    /// An import: whether another rate may be converted.
    import: Option<bool>,
    /// A MIDI file: nothing of the above but its path.
    midi: bool,
}

impl Engine {
    /// See [`Ahead`]. `None`: nothing to be read, or not known here; the command says what is wrong.
    pub fn ahead(&mut self, tokens: &[crate::command::Token]) -> Option<Ahead> {
        let name = tokens.first()?.text.as_str();
        let (specs, arg, import, midi) = match name {
            "audio.peaks" => (SPECS, "source", false, false),
            "audio.import" => (SPECS, "file", true, false),
            "midi.import" => (smf::SPECS, "file", false, true),
            _ => return None,
        };
        let args = crate::command::parse(crate::command::find(specs, name)?, &tokens[1..]).ok()?;
        let path = file_arg(self, args.text(arg)?);
        // Out of the temporary folder it is copied, which must not wait.
        if import && is_temporary(&path) {
            return None;
        }
        if import {
            refresh(self, vec![path.to_string_lossy().into_owned()]);
        }
        Some(Ahead { path, rate: self.project.sample_rate, side: self.side(), sources: self.sources.clone(), import: import.then(|| args.flag("convert") == Some(true)), midi })
    }

    /// An error if another project was opened since this was asked for. The command is not to be run then:
    /// what was read went with the project before, so the engine would read it all again, for nobody.
    pub fn wants(&self, ahead: &Ahead) -> Result<(), DawError> {
        if Arc::ptr_eq(&self.sources.held, &ahead.sources.held) {
            return Ok(());
        }
        Err(DawError::new(Code::AudioFileUnreadable, format!("{}: left alone, as another project was opened meanwhile", ahead.path.display())))
    }
}

impl Ahead {
    /// Read it. An error is the command's answer: run now, it would only wait for the same again.
    pub fn read(&self) -> Result<(), DawError> {
        let (path, rate) = (&self.path, self.rate);
        if self.midi {
            self.sources.hold_midi(path, Arc::new(smf::read(path)?), true);
            return Ok(());
        }
        if !path.is_file() {
            return Ok(());
        }
        if let Some(convert) = self.import {
            // Four channels, or another rate and no yes to it: the command asks, and needs no sound for that.
            if Wav::open(path).is_ok_and(|w| w.channels > 2 || (w.rate != rate && !convert)) {
                return Ok(());
            }
            if plain_wav(path, rate).is_none() && self.sources.held(path, rate).is_none() {
                let whole = load_whole(path)?;
                let (frames, file_rate) = (whole.0[0].len(), whole.1);
                if file_rate != rate && !convert {
                    return Err(rate_refused(&path.display().to_string(), file_rate, rate, frames as f64 / f64::from(file_rate)));
                }
                self.sources.hold(path, rate, whole)?;
            }
        }
        self.sources.outline(path, rate, self.side.as_deref()).map(|_| ())
    }
}

/// A missing file has moved (D-049): use it from where it is now, and look for the other files the
/// project is missing where they are if they moved along with it, as files usually do: in the same folder,
/// in one inside it, or in one beside it whose place has moved in the same way. One undo step.
///
/// By their place, never by their name alone: two mixes have a "Vocals.wav" each, equally long, and
/// until 2026-12-28 finding the one gave its file to both.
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
    let mut used = crucible_project::audio_files(&e.project);
    used.push(new.to_string_lossy().into_owned());
    let (mut was, mut is) = (Path::new(&old).parent(), new.parent());
    while let (Some(a), Some(b)) = (was, is) {
        for f in missing(&e.project, &e.sources) {
            let Some(there) = Path::new(&f).strip_prefix(a).ok().map(|rel| b.join(rel)).filter(|_| !moved.contains_key(&f)) else { continue };
            if there.is_file() && !used.iter().any(|u| same_file(Path::new(u), &there)) && same_recording(e, &f, &there).is_ok() {
                used.push(there.to_string_lossy().into_owned());
                moved.insert(f, there.to_string_lossy().into_owned());
            }
        }
        // One folder further out, while both have the same name: what is beside them moved too.
        let same = a.file_name().zip(b.file_name()).is_some_and(|(x, y)| x.eq_ignore_ascii_case(y));
        (was, is) = if same { (a.parent(), b.parent()) } else { (None, None) };
    }
    for to in moved.values() {
        e.sources.mark_there(to);
    }
    crucible_project::rename_files(&mut e.project, |f| moved.get(f).cloned());
    let still = missing(&e.project, &e.sources);
    let mut text = format!("Using {} for {old}", new.display());
    if moved.len() > 1 {
        text.push_str(&format!("; {} more missing file{} moved along with it and found", moved.len() - 1, if moved.len() == 2 { "" } else { "s" }));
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
    let steps = e.undo.iter().chain(&e.redo).flat_map(|s| &s.before.clips);
    let want = e.project.clips.iter().chain(steps).find_map(|c| match &c.content {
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
    let (n, r) = if let Some(i) = formats::on_disk(new)? {
        (i.frames, i.rate)
    } else {
        let (ch, r, ..) = decode_file(new)?;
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
        let mut bytes = head;
        bytes.extend_from_slice(&peaks);
        let _ = files::save(&cache, &bytes);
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
    pub(crate) fn start(&self) -> u64 {
        self.at
    }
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
            inst.patient(live.until);
            inst.waits(live.waits);
            inst.fill(start, live.rolling, live.queue, &live.keys, il, ir);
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
        // (In a loop their time runs on: going back would jump a reverb's slow modulation inside its tail.)
        for e in &mut self.effects {
            e.process(start + live.turned, tl, tr);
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
/// track that joined during the run, the place from which the callback has it, once the feeder has let
/// go of it, at the first block it mixes without it.
#[derive(Default, Clone)]
pub(crate) struct Split {
    pub live: Vec<u32>,
    pub handovers: Vec<(u32, Arc<HandOver>)>,
}

/// What the audio thread hands a live mixer before each block.
#[derive(Default)]
pub(crate) struct LiveIn {
    /// The song is running: clips' notes play. Otherwise only the keyboards do.
    pub rolling: bool,
    /// It is only waiting for what is mixed ahead: the clips' notes that are down stay down.
    pub waits: bool,
    /// How far the song has gone back in its loop since Play or the last jump (`laps.rs`).
    pub turned: u64,
    /// The callback only: the block's place in the queue, in frames.
    pub queue: u64,
    /// An export has the plugins (`play::pause_live`): instruments are silent and left alone.
    pub paused: bool,
    /// The mixer works ahead, and has until then for a plugin that is busy.
    pub until: Option<std::time::Instant>,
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
    /// The tempo its places are in: the song's frames per tick, as bits.
    pub fpt: u64,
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
    /// (`Split::handovers`). The feeder writes the place where it took this mixer.
    pub handovers: Vec<Arc<HandOver>>,
    /// Feeder only: the block lies in the last moment before the loop turns back.
    pub seam: Option<Seam>,
    /// The clips of that block as they lie before the loop's start.
    before: (Vec<f32>, Vec<f32>),
    pub live: LiveIn,
    /// Mixers the audio thread is done with are strung together here until another thread
    /// frees them (`play.rs`): the audio thread itself never frees memory.
    pub next: Option<Box<Mixer>>,
}

/// The last 5 ms before a loop turns back: each track's clips cross over there to what lies just before the
/// loop's start, so that sound cut off at the end or begun in the middle does not click, and a drum on the
/// first beat keeps its edge. Nothing in an export has one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Seam {
    /// Its first frame, and its length; the loop turns back after it.
    pub from: u64,
    pub len: u64,
    /// How far back the same moment lies before the loop's start: the loop's length.
    pub back: u64,
}

impl Seam {
    /// The share of what lies before the start, at frame `at` of the song.
    fn share(&self, at: u64) -> f32 {
        fade_curve((at + 1).saturating_sub(self.from) as f64 / (self.len + 1) as f64) as f32
    }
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

/// Build the mixer. Muted tracks and clips are left out; if any track is soloed, only soloed tracks play.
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
        for c in p.clips.iter().filter(|c| part != Part::Live && c.track == t.id && !c.mute && c.has_audio_file()) {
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
            // All from places in the song: where the clip starts and ends, and where the first frame
            // of its file lies. The two halves of a cut then share one frame there and one origin.
            // Until 2026-12-28 start, offset and length were rounded each by itself, and a quarter of
            // all cuts on the grid played one frame twice or left one out.
            let (at, end) = (p.frame_at(c.start), p.frame_at(c.end()));
            let from = (at - p.frame_at(c.start - c.offset)) as u64;
            let len = ((end - at) as u64).min(file_frames.saturating_sub(from));
            let frames_of = |t: i64| (p.frame_at(t) as u64).min(len);
            voices.push(Voice { src, at: at as u64, from, len, gain: gain(c.gain_db), fade_in: frames_of(c.fade_in), fade_out: frames_of(c.fade_out) });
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
    Ok(Mixer { fpt: p.frames_per_tick().to_bits(), voices, strips, problems, without, block, sum: (vec![0.0; block], vec![0.0; block]), ramp, crew: None, shared, handovers, seam: None, before: if part == Part::Tape { (vec![0.0; block], vec![0.0; block]) } else { (Vec::new(), Vec::new()) }, live: LiveIn { rolling: part != Part::Live, waits: false, turned: 0, queue: 0, paused: false, until: None, keys: Vec::with_capacity(256), listens, input: if listens { vec![0.0; block * crucible_audio_io::input::MAX_CHANNELS] } else { Vec::new() }, in_ch: 0 }, next: None })
}

impl Mixer {
    /// A mixer with nothing in it: what the audio thread holds before the first real one.
    pub(crate) fn empty() -> Mixer {
        Mixer { fpt: 0, voices: Vec::new(), strips: Vec::new(), problems: Vec::new(), without: Vec::new(), block: 0, sum: (Vec::new(), Vec::new()), ramp: 0, crew: None, shared: Vec::new(), handovers: Vec::new(), seam: None, before: (Vec::new(), Vec::new()), live: LiveIn::default(), next: None }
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
                inst.fill(at, false, 0, &[], &mut s.made.0[..k], &mut s.made.1[..k]);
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
                inst.fill(0, false, 0, &[], l, r);
                let loud = l.iter().chain(r.iter()).any(|x| x.abs() >= RING_FLOOR);
                (done, quiet) = (done + l.len(), if loud { 0 } else { quiet + l.len() });
            }
        }
    }

    /// The keyboards' keys and pedals go up at the next block, on every track.
    pub(crate) fn drop_keys(&mut self) {
        self.strips.iter_mut().filter_map(|s| s.inst.as_mut()).for_each(|i| i.drop_keys());
    }

    /// Before the first block: every fader is where it stands now. There is nothing yet that it could glide on from.
    pub(crate) fn settle(&mut self) {
        for s in &mut self.strips {
            s.aim = s.level.get();
            (s.now, s.ramp) = (s.aim, 0);
        }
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

/// Add a track's clips, as they lie at the frames from `start` on (before the song's first there is silence),
/// into a block that holds nothing yet.
fn clips_into(
    voices: &[Voice],
    which: std::ops::Range<usize>,
    start: i64,
    (tl, tr): (&mut [f32], &mut [f32]),
    (sl, sr): (&mut [f32], &mut [f32]),
    fetch: &mut impl FnMut(usize, u64, &mut [f32], &mut [f32]) -> Result<(), DawError>,
) -> Result<(), DawError> {
    tl.fill(0.0);
    tr.fill(0.0);
    let end = (start + tl.len() as i64).max(0) as u64;
    for i in which {
        let v = &voices[i];
        let (a, b) = (v.at.max(start.max(0) as u64), (v.at + v.len).min(end));
        if a >= b {
            continue;
        }
        let k = (b - a) as usize;
        let (sl, sr) = (&mut sl[..k], &mut sr[..k]);
        fetch(i, v.from + (a - v.at), sl, sr)?;
        let o = (a as i64 - start) as usize;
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
    Ok(())
}

/// Read what the clips hold at the frames from `start` on, for nobody to hear: their files are open then, and this
/// much of them is in the computer's memory.
pub(crate) fn read_ahead(m: &Mixer, start: u64, into: (&mut [f32], &mut [f32]), scratch: (&mut [f32], &mut [f32]), mut fetch: impl FnMut(usize, u64, &mut [f32], &mut [f32]) -> Result<(), DawError>) -> Result<(), DawError> {
    clips_into(&m.voices, 0..m.voices.len(), start as i64, into, scratch, &mut fetch)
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
    let Mixer { voices, strips, live, sum, ramp, crew, shared, seam, before, .. } = m;
    let (ml, mr) = (&mut sum.0[..n], &mut sum.1[..n]);
    ml.fill(0.0);
    mr.fill(0.0);
    // 1. Each track's clips of audio go into its buffer, on this thread: it owns the open files.
    for s in strips.iter_mut() {
        let (tl, tr) = (&mut s.buf.0[..n], &mut s.buf.1[..n]);
        clips_into(voices, s.voices.clone(), start as i64, (&mut *tl, &mut *tr), (&mut *scratch.0, &mut *scratch.1), &mut fetch)?;
        if let Some(seam) = seam.filter(|_| !s.voices.is_empty()) {
            let (pl, pr) = (&mut before.0[..n], &mut before.1[..n]);
            clips_into(voices, s.voices.clone(), start as i64 - seam.back as i64, (&mut *pl, &mut *pr), (&mut *scratch.0, &mut *scratch.1), &mut fetch)?;
            for j in 0..n {
                let w = seam.share(start + j as u64);
                tl[j] += w * (pl[j] - tl[j]);
                tr[j] += w * (pr[j] - tr[j]);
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
    Wav { w: hound::WavWriter<std::io::BufWriter<files::Out>>, bits: String, dither: bool, full: f32, noise: Xorshift },
    Mp3 { enc: Box<mp3lame_encoder::Encoder>, file: std::io::BufWriter<files::Out>, buf: Vec<u8> },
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

/// The finished export gets its name; or, if another program holds the file that has it and does not let
/// go, a free one beside it. (Until 2026-12-28 the export, perhaps minutes of mixing, was deleted.)
fn take_name(tmp: &Path, file: &Path) -> std::io::Result<PathBuf> {
    let Err(err) = files::replace(tmp, file) else { return Ok(file.to_path_buf()) };
    let part = |p: Option<&std::ffi::OsStr>| p.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let free = (2..1000).map(|n| file.with_file_name(format!("{} {n}.{}", part(file.file_stem()), part(file.extension())))).find(|f| !f.exists());
    match free.filter(|_| file.is_file()) {
        Some(other) => std::fs::rename(tmp, &other).map(|()| other),
        None => Err(err),
    }
}

/// A track that an export leaves out: its id, its name, and why.
struct Left {
    track: u32,
    name: String,
    why: String,
    /// Not by the person's own choice.
    missing: bool,
}

/// The tracks that hold something between two places in the song and are not heard there. Notes on a
/// track without an instrument were never heard, so nobody misses them here.
fn left_out(e: &Engine, start: i64, end: i64) -> Vec<Left> {
    let p = &e.project;
    let any_solo = p.tracks.iter().any(|t| t.solo);
    let holds = |t: u32, what: &dyn Fn(&Clip) -> bool| p.clips.iter().any(|c| c.track == t && c.start < end && c.end() > start && what(c));
    let notes = |c: &Clip| {
        let (from, to) = (c.offset + (start - c.start).max(0), c.offset + (end - c.start).min(c.length));
        matches!(&c.content, Content::Midi { notes } if notes.iter().any(|n| n.start < to && n.start + n.length > from))
    };
    let mut out = Vec::new();
    for t in &p.tracks {
        let plays = t.instrument.as_ref().filter(|_| holds(t.id, &|c| !c.mute && notes(c)));
        let sounds = plays.is_some() || holds(t.id, &|c| !c.mute && c.has_audio_file());
        let hushed = holds(t.id, &|c| c.mute && (c.has_audio_file() || t.instrument.is_some() && notes(c)));
        let gone = plays.filter(|_| e.rack.loaded(t.id).is_none());
        let why = match gone {
            _ if sounds && t.mute => "muted".to_string(),
            _ if sounds && any_solo && !t.solo => "not soloed".to_string(),
            Some(i) => format!("{} is not loaded", i.name),
            None if hushed => "muted clips".to_string(),
            None => continue,
        };
        let missing = gone.is_some() && !t.mute && (!any_solo || t.solo);
        out.push(Left { track: t.id, name: t.name.clone(), why, missing });
    }
    out
}

fn left_text(left: &[Left]) -> String {
    left.iter().map(|l| format!("{} ({})", l.name, l.why)).collect::<Vec<_>>().join(", ")
}

fn left_json(left: &[Left]) -> serde_json::Value {
    json!(left.iter().map(|l| json!({ "track": l.track, "name": l.name, "why": l.why })).collect::<Vec<_>>())
}

/// The part of the song `--start` and `--end` name, in ticks.
fn part(a: &Args) -> Result<(i64, i64), DawError> {
    let at = |name: &str, or: i64| a.number(name).map_or(Ok(or), super::clips::ticks);
    Ok((at("start", 0)?.max(0), at("end", i64::MAX)?))
}

fn export_check(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (start, end) = part(a)?;
    let left = left_out(e, start, end);
    let text = if left.is_empty() { "Nothing would be left out".to_string() } else { format!("Not in the file: {}", left_text(&left)) };
    Ok(Reply::new(text, json!({ "left_out": left_json(&left) })))
}

#[cfg(test)]
thread_local! {
    /// Done once in the middle of this thread's next export.
    pub(crate) static MIDWAY: std::cell::RefCell<Option<fn()>> = const { std::cell::RefCell::new(None) };
}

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
        if let Err(err) = files::patiently(|| std::fs::OpenOptions::new().append(true).open(&file)) {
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
    let mut m = mixer_for(p, BLOCK, None, &e.sources, Part::All, Some(&e.rack), None)?;
    // The tracks' instruments and effects on several cores (D-055, D-056): the same samples, sooner.
    m.crew = crate::crew::Crew::new(crate::crew::hands(), false).map(Arc::new);
    let (from, to) = part(a)?;
    let absent = left_out(e, from, to);
    let start = p.frame_at(from) as u64;
    let mut end = if to == i64::MAX { m.end_frame().max(set_end(p)) } else { p.frame_at(to).max(0) as u64 };
    if end <= start {
        return Err(DawError::new(
            Code::ExportFailed,
            match a.number("end") {
                None if absent.is_empty() => "nothing to export: no audible audio clips, and no notes on a track with a loaded instrument".to_string(),
                None => format!("nothing to export: nothing can be heard there. Left out: {}", left_text(&absent)),
                Some(_) => "the end is not after the start".to_string(),
            },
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
        let f = files::create(&tmp).map_err(|err| fail(files::why(&tmp, &err)))?;
        Sink::Mp3 { enc: Box::new(enc), file: std::io::BufWriter::new(f), buf: Vec::new() }
    } else {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: out_rate,
            bits_per_sample: match bits.as_str() { "16" => 16, "24" => 24, _ => 32 },
            sample_format: if bits == "32f" { hound::SampleFormat::Float } else { hound::SampleFormat::Int },
        };
        let f = files::create(&tmp).map_err(|err| fail(files::why(&tmp, &err)))?;
        let w = hound::WavWriter::new(std::io::BufWriter::new(f), spec).map_err(|err| fail(err.to_string()))?;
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
    // How each has done so far, to tell what fails from here on.
    let counted = |i: &crucible_plugin_host::Instance| (i.counters().failed.load(Relaxed), i.counters().bad.load(Relaxed));
    let any_solo = p.tracks.iter().any(|t| t.solo);
    let playing: Vec<_> = p.tracks.iter().filter(|t| !t.mute && (!any_solo || t.solo)).filter_map(|t| e.rack.loaded(t.id).map(|i| (t.id, t.name.clone(), i.clone(), counted(i)))).collect();
    let mut refused = Vec::new();
    if instruments {
        super::play::pause_live(e, true);
        refused = e.rack.offline(true, p.sample_rate);
    }
    // A fault in here is an answer like any other (E9002): what was set up for the export is taken back
    // below. Until 2026-12-28 it was not, and every instrument was silent from then on.
    let mix = std::panic::AssertUnwindSafe(|| -> Result<(), DawError> {
        if instruments {
            m.ring_out(e.project.sample_rate, &progress.cancel);
        }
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
            #[cfg(test)]
            if let Some(f) = MIDWAY.with_borrow_mut(|f| f.take_if(|_| pos > start)) {
                f();
            }
            if progress.cancel.load(Relaxed) {
                cancelled = true;
                return Ok(());
            }
            super::play::lend(e, t0.elapsed());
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
    });
    let result = std::panic::catch_unwind(mix).unwrap_or_else(|fault| Err(DawError::caught(fault)));
    let (mixed_end, clips_end) = (m.end_frame(), m.clips_end());
    // An export stopped in the middle of a note leaves it sounding otherwise.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| m.let_go(pos)));
    drop(m);
    // An instrument that failed left a hole, and nobody hears that until the song is out.
    // Counted before the device plays it again: what fails there is not in the file (until 2026-12-29 it was said).
    let mut failed: Vec<String> = playing
        .iter()
        .filter_map(|(id, track, i, was)| {
            let (now, who) = (counted(i), format!("{} on '{track}'", i.info().name));
            match refused.iter().find(|r| r.0 == *id) {
                Some((_, why)) => Some(format!("{who} would not be set up for an export and may be silent in it: {why}")),
                None if now.0 > was.0 => Some(format!("{who} failed {} times while the file was made; it is silent there", now.0 - was.0)),
                None if now.1 > was.1 => Some(format!("{who} gave {} samples that are not numbers; they are silent", now.1 - was.1)),
                None => None,
            }
        })
        .collect();
    // One that would not be switched back is silent from here on. An export that was stopped, or failed, says
    // so too (until 2026-12-29 only the log did).
    let mut gone = Vec::new();
    if instruments {
        for (id, why) in e.rack.offline(false, e.project.sample_rate).into_iter().filter(|g| !refused.iter().any(|r| r.0 == g.0)) {
            let track = e.project.tracks.iter().find(|t| t.id == id).map_or("", |t| t.name.as_str());
            gone.push(format!("The instrument on '{track}' did not come back after the export and is silent now. Remove it and press Undo to load it again. {why}"));
        }
        super::play::pause_live(e, false);
    }
    let silent: String = gone.iter().map(|g| format!("\nE4013: {g}")).collect();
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
            return Ok(Reply::new(format!("Export stopped; no file was written{silent}"), json!({ "cancelled": true, "failed": gone })));
        }
        Ok(()) => sink.finish().and_then(|()| take_name(&tmp, &file).map_err(|err| err.to_string())).map_err(fail),
    };
    let wanted = file.clone();
    let file = match written {
        Ok(name) => name,
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(DawError { message: gone.iter().fold(err.message, |m, g| format!("{m}. {g}")), ..err });
        }
    };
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
    if file != wanted {
        let why = format!("{} is in use by another program, so the finished export is beside it as {}", wanted.display(), file.display());
        diag::warn(Code::ExportKeptBeside, &why);
        text.push_str(&format!("\nW5034: {why}"));
    }
    if !absent.is_empty() {
        let said = format!("Not in the file: {}", left_text(&absent));
        let code = if absent.iter().any(|l| l.missing) {
            diag::warn(Code::ExportIncomplete, format!("{}: {said}", file.display()));
            "W5040: "
        } else {
            ""
        };
        text.push_str(&format!("\n{code}{said}."));
    }
    for f in &failed {
        diag::warn(Code::ExportIncomplete, format!("{}: {f}", file.display()));
        text.push_str(&format!("\nW5040: {f}."));
    }
    text.push_str(&silent);
    failed.extend(gone);
    if overs > 0 {
        let fix = if mp3 { "; MP3 players will clip them" } else { " or export 32-bit float" };
        text.push_str(&format!("\nW5020: {overs} samples were above full scale and were clipped. Lower the master by {peak_db:.1} dB{fix}."));
    }
    if ring_cut {
        text.push_str(&format!("\nW5025: an instrument was still sounding {RING_CAP} s after the song's end; the file stops there. To choose the end yourself, drag the song's end tab."));
    }
    Ok(Reply::new(
        text,
        json!({ "file": file, "frames": frames, "seconds": secs, "rate": out_rate, "tail_seconds": tail_s, "ring_seconds": rang, "ring_cut": ring_cut, "format": format, "peak_dbfs": if peak > 0.0 { Some(peak_db) } else { None }, "clipped": overs, "left_out": left_json(&absent), "failed": failed }),
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    //! The machine-checkable tests from docs/04-audio-quality.md, plus the refusals.
    use super::*;
    use crate::command;
    use crate::wav::tests::{comm, form, ssnd};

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
        let own = e.work().unwrap().to_path_buf();
        assert!(std::fs::read_dir(&own).unwrap().flatten().all(|f| f.path().extension().is_none_or(|x| x != "wav")), "nothing is copied for an import");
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
        let other = dir.parent().unwrap().join("elsewhere");
        std::fs::create_dir_all(other.join("New Name.crucible.tmp")).unwrap(); // in the way of the file
        let err = run(&mut e, &format!("project.save \"{}\" --copy-audio", other.join("New Name.crucible").display())).unwrap_err();
        assert_eq!(err.code, Code::ProjectSaveFailed, "{}", err.message);
        assert_eq!(e.project().name, name, "not renamed");
        assert!(e.project() == &before, "nothing else changed either");
        assert!(e.project().clips.iter().any(|c| matches!(&c.content, Content::Audio { source: s, .. } if *s == source)));
        assert!(!e.is_dirty(), "no unsaved changes appeared");
        assert_eq!(std::fs::read_dir(&other).unwrap().count(), 1, "the copy it had made is gone again");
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
    pub(crate) fn flac(samples: &[i16]) -> Vec<u8> {
        assert!(samples.len().is_multiple_of(4096));
        let mut f = flac_head(samples.len() as u64);
        f.extend(samples.chunks(4096).enumerate().flat_map(|(n, block)| flac_frame(n as u32, block)));
        f
    }

    /// The front of such a FLAC, which says how many samples it has (0: it does not say).
    pub(crate) fn flac_head(samples: u64) -> Vec<u8> {
        let mut f = b"fLaC\x80\0\0\x22".to_vec(); // one block of facts, 34 bytes, the last one
        f.extend([4096u16.to_be_bytes(), 4096u16.to_be_bytes()].concat());
        f.extend([0; 6]); // frame sizes: unknown
        f.extend(((48_000u64 << 44) | (15 << 36) | samples).to_be_bytes()); // rate, mono, 16 bits, length
        f.extend([0; 16]); // no checksum of the whole
        f
    }

    /// Its frame number `n`: 4096 samples.
    pub(crate) fn flac_frame(n: u32, block: &[i16]) -> Vec<u8> {
        fn crc(bits: u32, poly: u32, data: &[u8]) -> u32 {
            let top = 1 << (bits - 1);
            data.iter().fold(0, |c, b| (0..8).fold(c ^ (u32::from(*b) << (bits - 8)), |c, _| if c & top != 0 { (c << 1) ^ poly } else { c << 1 })) & ((1 << bits) - 1)
        }
        let mut frame = vec![0xFF, 0xF8, 0xCA, 0x08]; // 4096 samples, 48 kHz, mono, 16 bits
        frame.extend(char::from_u32(n).unwrap().to_string().bytes()); // its number is written as UTF-8 writes a letter's
        frame.push(crc(8, 0x07, &frame) as u8);
        frame.push(0x02); // as they are
        frame.extend(block.iter().flat_map(|s| s.to_be_bytes()));
        let c = crc(16, 0x8005, &frame) as u16;
        frame.extend(c.to_be_bytes());
        frame
    }

    /// Files cut short (a download or a copy that broke off) play as far as they go, and one
    /// without any sound is refused with a reason, not imported as a clip of no length.
    #[test]
    fn a_broken_file_plays_as_far_as_it_goes() {
        let (mut e, dir, inp) = project("broken");
        let tone: Vec<i16> = sine_stereo(48_000.0, 440.0, 24 * 4096).as_chunks::<2>().0.iter().map(|f| (f[0] * 32_767.0) as i16).collect();
        let whole = flac(&tone);
        std::fs::write(inp.join("whole.flac"), &whole).unwrap();
        let (ch, rate, _, wrong) = decode_file(&inp.join("whole.flac")).unwrap();
        assert!(rate == 48_000 && ch.len() == 1 && wrong.is_none() && ch[0].iter().map(|v| (v * 32_768.0) as i16).eq(tone.iter().copied()), "a whole one, bit for bit");
        // The same two seconds as an MP3 and a WAV, made by Crucible.
        import_place(&mut e, &inp.join("whole.flac"), "Gtr", 0.0);
        for ext in ["mp3", "wav"] {
            run(&mut e, &format!("project.export \"{}\"", inp.join(format!("whole.{ext}")).display())).unwrap();
        }
        for ext in ["flac", "mp3", "wav"] {
            let whole = std::fs::read(inp.join(format!("whole.{ext}"))).unwrap();
            let cut = inp.join(format!("cut.{ext}"));
            std::fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
            let r = run(&mut e, &format!("audio.import \"{}\"", cut.display())).unwrap();
            let frames = r.data["frames"].as_u64().unwrap();
            assert!((40_000..=52_000).contains(&frames), "{ext}: about half of 98,304 frames: {frames}");
            assert!(r.text.contains("W5041") && r.data["damaged"].as_str().is_some_and(|w| w.starts_with("it says it is 2.05 s long, but only ")), "{ext}: {}", r.text);
            // The window reads it first, beside the engine: said all the same.
            let line = format!("audio.import \"{}\"", inp.join(format!("cut again.{ext}")).display());
            std::fs::copy(&cut, inp.join(format!("cut again.{ext}"))).unwrap();
            e.ahead(&command::split_statements(&line).unwrap()[0]).unwrap().read().unwrap();
            assert!(run(&mut e, &line).unwrap().data["damaged"].is_string(), "{ext}: read ahead");
            let good = run(&mut e, &format!("audio.import \"{}\"", inp.join(format!("whole.{ext}")).display())).unwrap();
            assert!(good.data["damaged"].is_null() && !good.text.contains("W5041"), "{ext}: {}", good.text);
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

    /// Two real files, of the same made-up sound: a quiet tone with a click at every quarter second.
    pub(crate) const TONE_M4A: &[u8] = include_bytes!("testdata/tone.m4a");
    pub(crate) const TONE_OGG: &[u8] = include_bytes!("testdata/tone.ogg");

    /// `f` may change each page of an OGG; its checksum is made again, or no reader would look at it.
    pub(crate) fn each_page(b: &mut [u8], mut f: impl FnMut(&mut [u8])) {
        let mut at = 0;
        while b.len() > at + 27 && b[at..at + 4] == *b"OggS" {
            let n = usize::from(b[at + 26]);
            let Some(sizes) = b.get(at + 27..at + 27 + n) else { return };
            let to = at + 27 + n + sizes.iter().map(|v| usize::from(*v)).sum::<usize>();
            let Some(page) = b.get_mut(at..to) else { return };
            f(page);
            page[22..26].fill(0);
            let sum = page.iter().fold(0u32, |c, v| (0..8).fold(c ^ u32::from(*v) << 24, |c, _| if c >> 31 == 1 { c << 1 ^ 0x04C1_1DB7 } else { c << 1 }));
            page[22..26].copy_from_slice(&sum.to_le_bytes());
            at = to;
        }
    }

    fn decoded(name: &str, b: &[u8]) -> Result<Whole, DawError> {
        decode(Path::new(name), Box::new(std::io::Cursor::new(b.to_vec())))
    }

    /// Where the loudest sample is near each click, which is 4 samples long. Not the first one: an AAC has
    /// lost it where its encoder puts nothing in front.
    fn clicks(x: &[f32]) -> Vec<usize> {
        (1..8).map(|k| &x[k * 12_000..k * 12_000 + 200]).map(|x| (0..200).max_by(|a, b| x[*a].abs().total_cmp(&x[*b].abs())).unwrap()).collect()
    }

    #[test]
    fn real_m4a_and_ogg_come_in_whole() {
        let (_, _, inp) = project("real");
        for (name, b, frames, kind) in [("tone.m4a", TONE_M4A, 96_256, "AAC"), ("tone.ogg", TONE_OGG, 96_000, "OGG Vorbis")] {
            // Whatever its name says.
            for name in [name, "tone.mp3", "tone.wav", "tone"] {
                let f = inp.join(name);
                std::fs::write(&f, b).unwrap();
                let (ch, rate, words, wrong) = load_whole(&f).unwrap_or_else(|e| panic!("{e}"));
                assert_eq!((ch.len(), ch[0].len(), rate, &words[..], wrong), (1, frames, 48_000, kind, None), "{name}");
                assert!(clicks(&ch[0]).iter().all(|at| (99..=104).contains(at)), "{name}: {:?}", clicks(&ch[0]));
            }
        }
        let (ch, _, _, wrong) = decoded("x.ogg", &TONE_OGG[..TONE_OGG.len() * 3 / 4]).unwrap();
        assert!(ch[0].len() > 48_000 && wrong.as_ref().is_some_and(|w| w.contains("it breaks off after 1.")), "{} frames, {wrong:?}", ch[0].len());
    }

    #[test]
    fn a_joined_ogg_gives_its_first_part() {
        let mut other = TONE_OGG.to_vec();
        each_page(&mut other, |page| page[14] ^= 0x55);
        for second in [&other[..], TONE_OGG] {
            let (ch, _, _, wrong) = decoded("radio.ogg", &[TONE_OGG, second].concat()).unwrap();
            assert_eq!((ch[0].len(), wrong.as_deref()), (96_000, Some("a second recording follows in the same file; only the first came in")));
            assert!(clicks(&ch[0]).iter().all(|at| (99..=104).contains(at)));
        }
    }

    /// Cut out of a longer stream: its clock stands at a minute where it begins. (The length in it is the time
    /// at its end, so it was called damaged, and a minute of silence was put in front.)
    #[test]
    fn an_ogg_that_starts_late_is_whole() {
        let whole = decoded("x.ogg", TONE_OGG).unwrap();
        let mut late = TONE_OGG.to_vec();
        each_page(&mut late, |page| {
            let at = u64::from_le_bytes(page[6..14].try_into().unwrap());
            if at > 0 && at < u64::MAX {
                page[6..14].copy_from_slice(&(at + 60 * 48_000).to_le_bytes());
            }
        });
        let (ch, _, _, wrong) = decoded("x.ogg", &late).unwrap();
        assert!(ch == whole.0 && wrong.is_none(), "{} frames, {wrong:?}", ch[0].len());
    }

    /// A drum hit fits into one page, the first and the last; and an encoder ends its last block where it likes.
    #[test]
    fn an_ogg_ends_where_it_says() {
        // Its packets, each whole.
        let (mut packets, mut part) = (Vec::new(), Vec::new());
        each_page(&mut TONE_OGG.to_vec(), |page| {
            let n = usize::from(page[26]);
            let mut at = 27 + n;
            for size in page[27..27 + n].iter().map(|v| usize::from(*v)) {
                part.extend_from_slice(&page[at..at + size]);
                at += size;
                if size < 255 {
                    packets.push(std::mem::take(&mut part));
                }
            }
        });
        let page = |flags: u8, seq: u32, ends: u64, packets: &[Vec<u8>]| {
            let sizes: Vec<u8> = packets.iter().flat_map(|p| std::iter::repeat_n(255u8, p.len() / 255).chain([(p.len() % 255) as u8])).collect();
            [&b"OggS\0"[..], &[flags], &ends.to_le_bytes(), &[7, 0, 0, 0], &seq.to_le_bytes(), &[0; 4], &[u8::try_from(sizes.len()).unwrap()], &sizes, &packets.concat()].concat()
        };
        let hit = |sound: &[Vec<u8>], ends: u64| {
            let mut b = [page(2, 0, 0, &packets[..1]), page(0, 1, 0, &packets[1..3]), page(4, 2, ends, sound)].concat();
            each_page(&mut b, |_| ());
            let (ch, _, _, wrong) = decoded("hit.ogg", &b).unwrap();
            (ch[0].len() as u64, wrong)
        };
        let whole = decoded("x.ogg", TONE_OGG).unwrap().0.remove(0).len() as u64;
        assert_eq!(whole, 96_000);
        for ends in [5_952, 5_951, 5_500, 5_000, 128] {
            assert_eq!(hit(&packets[3..12], ends), (ends, None));
        }
        // Cut out of a longer one, at two seconds.
        assert_eq!(hit(&packets[3..12], 100_000), (5_952, None));
    }

    #[test]
    fn opus_is_named() {
        let page = |flags: u8, seq: u32, at: u64, packet: &[u8]| {
            [&b"OggS\0"[..], &[flags], &at.to_le_bytes(), &[7, 0, 0, 0], &seq.to_le_bytes(), &[0; 4], &[1, packet.len() as u8], packet].concat()
        };
        let mut b = [page(2, 0, 0, b"OpusHead\x01\x01\x38\x01\x80\xBB\0\0\0\0\0"), page(0, 1, 0, b"OpusTags\x04\0\0\0test\0\0\0\0"), page(4, 2, 960, &[0xF8, 0xFF, 0xFE])].concat();
        each_page(&mut b, |_| ());
        let e = decoded("voice.ogg", &b).unwrap_err();
        assert!(e.code == Code::AudioFileUnreadable && e.message.contains("it holds Opus sound (voice messages often do)"), "{e}");
    }

    /// The pages of the real one: two in front of the sound, and six with it.
    fn pages() -> Vec<Vec<u8>> {
        let mut all = Vec::new();
        each_page(&mut TONE_OGG.to_vec(), |p| all.push(p.to_vec()));
        all
    }

    fn ends(page: &[u8]) -> usize {
        u64::from_le_bytes(page[6..14].try_into().unwrap()) as usize
    }

    /// A download program makes the file as long as it will be and fills it from the front.
    #[test]
    fn an_ogg_with_an_empty_tail_comes_in() {
        let whole = decoded("x.ogg", TONE_OGG).unwrap().0;
        for tail in [30_000, 100_000] {
            let (ch, _, _, wrong) = decoded("x.ogg", &[TONE_OGG, &vec![0; tail]].concat()).unwrap_or_else(|e| panic!("{e}"));
            assert!(ch == whole && wrong.is_none(), "{tail} bytes behind it: {} frames, {wrong:?}", ch[0].len());
        }
        // Half of it is there; and half of a page is none.
        let half: usize = pages()[..5].iter().map(Vec::len).sum();
        for there in [half, half + 2_000] {
            let (ch, _, _, wrong) = decoded("x.ogg", &[&TONE_OGG[..there], &[0; 100_000]].concat()).unwrap_or_else(|e| panic!("{e}"));
            assert!(ch[0] == whole[0][..56_000] && wrong.as_deref() == Some("it breaks off after 1.17 s"), "{} frames, {wrong:?}", ch[0].len());
        }
    }

    /// What follows a lost page stays in its place, and what is lost is silent and told. (It came early, by as much
    /// as the page held, with the silence behind it; and near the end nothing was said.)
    #[test]
    fn a_damaged_page_of_an_ogg_is_silent_and_told() {
        let (whole, pages) = (decoded("x.ogg", TONE_OGG).unwrap().0.remove(0), pages());
        // Any one of them, and two at once: side by side, and with a good one between.
        for hit in [&[2][..], &[3], &[4], &[5], &[6], &[3, 4], &[3, 5], &[2, 4, 6]] {
            for lost in [false, true] {
                // One bit of it wrong, or not there at all.
                let b: Vec<u8> = pages.iter().enumerate().filter(|(k, _)| !lost || !hit.contains(k)).flat_map(|(k, p)| {
                    let mut p = p.clone();
                    let middle = p.len() / 2;
                    p[middle] ^= if hit.contains(&k) { 4 } else { 0 };
                    p
                }).collect();
                // Without a trace of it nobody knows that the first one is missing (a recording cut out of a longer
                // one begins as late), and nothing says where the last page begins.
                if lost && (hit.contains(&2) || hit.contains(&6)) {
                    continue;
                }
                let (mut ch, _, _, wrong) = decoded("x.ogg", &b).unwrap_or_else(|e| panic!("{hit:?}: {e}"));
                let (x, wrong) = (ch.remove(0), wrong.unwrap_or_else(|| panic!("{hit:?}: nothing is said")));
                assert!(x.len() == whole.len() && wrong.contains("of it cannot be read and are silent"), "{hit:?}, {lost}: {} frames, {wrong}", x.len());
                // A packet is blended with the one before it, so the first behind a hole is lost as well.
                let mut good = 0;
                for (k, p) in pages.iter().enumerate().skip(2) {
                    if hit.contains(&k) {
                        assert!(x[good..ends(p)].iter().all(|v| *v == 0.0), "{hit:?}, {lost}: page {k} is not silent");
                        good = ends(p) + 1_024;
                    } else {
                        assert!(x[good..ends(p)] == whole[good..ends(p)], "{hit:?}, {lost}: page {k} is not in its place");
                        good = ends(p);
                    }
                }
            }
        }
        // The last one: what is before it comes in. One in front of the sound says how to read it.
        let hurt = |k: usize| {
            let mut all = pages.clone();
            let middle = all[k].len() / 2;
            all[k][middle] ^= 4;
            decoded("x.ogg", &all.concat())
        };
        let (ch, _, _, wrong) = hurt(7).unwrap();
        assert!(ch[0] == whole[..94_016] && wrong.as_deref() == Some("it breaks off after 1.96 s"), "{} frames, {wrong:?}", ch[0].len());
        for k in [0, 1] {
            let e = hurt(k).unwrap_err();
            assert!(e.code == Code::AudioFileUnreadable && e.message.ends_with("x.ogg: it is damaged"), "{e}");
        }
    }

    /// The page with another number, time or stream, and its sum put right.
    fn put(p: &[u8], number: usize, end: usize, stream: Option<u32>) -> Vec<u8> {
        let mut p = p.to_vec();
        p[6..14].copy_from_slice(&(end as u64).to_le_bytes());
        if let Some(s) = stream {
            p[14..18].copy_from_slice(&s.to_le_bytes());
        }
        p[18..22].copy_from_slice(&(number as u32).to_le_bytes());
        each_page(&mut p, |_| ());
        p
    }

    /// One bit in the middle of it is wrong.
    fn hurt(p: &[u8]) -> Vec<u8> {
        let (mut p, middle) = (p.to_vec(), p.len() / 2);
        p[middle] ^= 4;
        p
    }

    /// The tone again and again: two pages of its head, then five a round, then its last one.
    fn long_ogg(rounds: usize) -> Vec<Vec<u8>> {
        // The first packet of all sounds of nothing; behind another round it is 576 frames.
        const ROUND: usize = 94_016 + 576;
        let p = pages();
        let mut all = p[..2].to_vec();
        for k in 0..rounds {
            all.extend(p[2..7].iter().map(|p| put(p, 0, ends(p) + k * ROUND, None)));
        }
        all.push(put(&p[7], 0, ends(&p[7]) + (rounds - 1) * ROUND, None));
        all.iter().enumerate().map(|(k, p)| put(p, k, ends(p), None)).collect()
    }

    /// A stream recorded from the middle begins late, and a piece of a page in front of it is no reason for hours of
    /// silence. Where so many bytes are damaged that the time fits them, the sound stays in its place.
    #[test]
    fn what_is_lost_in_front_of_an_ogg_is_as_long_as_its_bytes() {
        let (whole, p) = (decoded("x.ogg", TONE_OGG).unwrap().0.remove(0), pages());
        for late in [20, 3 * 3_600] {
            let mut b = p[..2].concat();
            b.extend(&p[2][p[2].len() - 1_500..]);
            b.extend(p[3..].iter().enumerate().flat_map(|(k, p)| put(p, 61 + k, ends(p) + late * 48_000, None)));
            let (ch, _, _, wrong) = decoded("x.ogg", &b).unwrap();
            let from = whole.len() - ch[0].len();
            assert!(from.abs_diff(ends(&p[2])) <= 1_024 && ch[0][1_024..] == whole[from + 1_024..], "{late} s: {} frames", ch[0].len());
            assert_eq!(wrong.as_deref(), Some("a part of it is damaged"), "{late} s");
        }
        let long = long_ogg(20);
        let whole = decoded("x.ogg", &long.concat()).unwrap().0.remove(0);
        for (many, zeros) in [(2, false), (2, true), (50, false), (50, true)] {
            let b: Vec<u8> = long.iter().enumerate().flat_map(|(k, p)| if !(2..2 + many).contains(&k) { p.clone() } else if zeros { vec![0; p.len()] } else { hurt(p) }).collect();
            let (ch, _, _, wrong) = decoded("x.ogg", &b).unwrap();
            let from = ends(&long[1 + many]);
            assert!(ch[0].len() == whole.len() && ch[0][..from].iter().all(|v| *v == 0.0) && ch[0][from + 1_024..] == whole[from + 1_024..], "{many} pages, {zeros}: {} of {} frames, {wrong:?}", ch[0].len(), whole.len());
            assert!(wrong.is_some_and(|w| w.contains("cannot be read and are silent")));
        }
    }

    /// Between the pages of the sound lie those of another stream: lyrics, chapters, a video. What is damaged there is
    /// nothing to the sound, and what is damaged of the sound is not that stream's.
    #[test]
    fn a_second_stream_in_an_ogg_changes_nothing() {
        let (whole, p) = (decoded("x.ogg", TONE_OGG).unwrap().0.remove(0), pages());
        let other = |k: usize, flags: u8, end: usize| {
            let mut b = [&b"OggS\0"[..], &[flags], &[0; 20], &[1, 60], &[b'x'; 60]].concat();
            b[14] = 55;
            put(&b, k, end, None)
        };
        // Both first pages in front; or, against the book, all of the first stream's head before the second stream.
        for grouped in [true, false] {
            let mux = |p: &[Vec<u8>], hit: Option<usize>| {
                let first = other(0, 2, 0);
                let mut b = if grouped { [&p[0][..], &first, &p[1]].concat() } else { [&p[0][..], &p[1], &first].concat() };
                for (k, sound) in p[2..].iter().enumerate() {
                    let o = other(k + 1, if k == 5 { 4 } else { 0 }, ends(&pages()[k + 2]));
                    b.extend([if hit == Some(k) { hurt(&o) } else { o }, sound.clone()].concat());
                }
                b
            };
            // In the odd order symphonia does not see where the sound ends inside its last packet.
            let read = |b: &[u8]| {
                let (mut ch, _, _, wrong) = decoded("x.ogg", b).unwrap_or_else(|e| panic!("{grouped}: {e}"));
                assert!(ch[0].len() == whole.len() || !grouped && ch[0].len() == whole.len() + 64, "{grouped}: {} frames, {wrong:?}", ch[0].len());
                ch[0].truncate(whole.len());
                (ch, wrong)
            };
            let (ch, wrong) = read(&mux(&p, None));
            assert!(ch[0] == whole && wrong.is_none(), "{grouped}: {} frames, {wrong:?}", ch[0].len());
            for k in 2..7 {
                let mut q = p.clone();
                q[k] = hurt(&q[k]);
                let (ch, wrong) = read(&mux(&q, None));
                let (from, to) = (if k == 2 { 0 } else { ends(&p[k - 1]) }, ends(&p[k]));
                assert!(ch[0].len() == whole.len() && ch[0][from..to].iter().all(|v| *v == 0.0) && ch[0][to + 1_024..] == whole[to + 1_024..], "{grouped}, {k}: {} frames, {wrong:?}", ch[0].len());
                assert!(wrong.is_some_and(|w| w.contains("cannot be read and are silent")), "{grouped}, {k}");
            }
            // The sound has a radio station's numbers and times, and only the other stream is damaged.
            let q: Vec<Vec<u8>> = p.iter().enumerate().map(|(k, p)| if k < 2 { p.clone() } else { put(p, k + 60, ends(p) + 960_000, None) }).collect();
            let ch = read(&mux(&q, Some(0))).0;
            assert!(ch[0] == whole, "{grouped}: {} frames", ch[0].len());
        }
    }

    /// A download program that fetches the end first and then stops leaves the last page behind a hole of any length.
    #[test]
    fn a_long_hole_before_the_last_page_of_an_ogg_is_silent() {
        let long = long_ogg(60);
        let (whole, n) = (decoded("x.ogg", &long.concat()).unwrap().0.remove(0), long.len());
        for zeros in [true, false] {
            let from = n - 1 - 46 * 5;
            let b: Vec<u8> = long.iter().enumerate().flat_map(|(k, p)| if !(from..n - 1).contains(&k) { p.clone() } else if zeros { vec![0; p.len()] } else { hurt(p) }).collect();
            let (ch, _, _, wrong) = decoded("x.ogg", &b).unwrap();
            let there = ends(&long[from - 1]);
            assert!(ch[0].len() == whole.len() && ch[0][..there] == whole[..there] && ch[0][there..whole.len() - 4_096].iter().all(|v| *v == 0.0), "{zeros}: {} of {} frames, {wrong:?}", ch[0].len(), whole.len());
            assert!(wrong.is_some_and(|w| w.contains("cannot be read and are silent") && !w.contains("early")), "{zeros}");
        }
    }

    /// A healthy file of a kind nobody here reads is not a damaged one: another copy would not help.
    #[test]
    fn a_kind_of_sound_nobody_reads_is_not_called_damaged() {
        // MPEG Layer II, 192 kbit/s at 48 kHz, as radio stations keep their recordings.
        let frame = [&[0xFF, 0xFD, 0xA4, 0x04][..], &[0; 572]].concat();
        for name in ["radio.mp3", "radio.mp2"] {
            let e = decoded(name, &frame.repeat(100)).unwrap_err();
            assert!(e.message.ends_with("its sound is of a kind Crucible does not read. Convert it to WAV or FLAC first"), "{e}");
        }
    }

    /// A recording of a radio station has the station's numbers and times behind its own first pages, and some programs
    /// leave numbers out: where no time is missing, nothing is.
    #[test]
    fn numbers_left_out_in_an_ogg_are_no_loss() {
        let whole = decoded("x.ogg", TONE_OGG).unwrap().0;
        for (every, late) in [(1, 0), (2, 0), (1, 3 * 3_600 * 48_000)] {
            let (mut b, mut k) = (TONE_OGG.to_vec(), 0u32);
            each_page(&mut b, |p| {
                if k > 1 {
                    let at = ends(p) + late;
                    p[6..14].copy_from_slice(&(at as u64).to_le_bytes());
                    p[18..22].copy_from_slice(&(k * every + 48_211).to_le_bytes());
                }
                k += 1;
            });
            let (ch, _, _, wrong) = decoded("x.ogg", &b).unwrap();
            assert!(ch == whole && wrong.is_none(), "{every}, {late}: {} frames, {wrong:?}", ch[0].len());
        }
    }

    /// Its clock jumps an hour ahead in the middle: silence for it was 700 MB of memory, out of a file of 1 MB.
    #[test]
    fn a_jump_of_the_clock_is_not_an_hour_of_silence() {
        let p = pages();
        let mut all = p[..2].to_vec();
        let later = |p: &[u8], round: usize| {
            let at = ends(p) + round * 94_016 + if round < 20 { 0 } else { 3_600 * 48_000 };
            [&p[..6], &(at as u64).to_le_bytes(), &p[14..]].concat()
        };
        for round in 0..40 {
            all.extend(p[2..7].iter().map(|p| later(p, round)));
        }
        all.push(later(&p[7], 39));
        for (k, p) in all.iter_mut().enumerate() {
            p[18..22].copy_from_slice(&(k as u32).to_le_bytes());
        }
        let mut b = all.concat();
        each_page(&mut b, |_| ());
        let (ch, _, _, wrong) = decoded("x.ogg", &b).unwrap();
        let (n, wrong) = (ch[0].len(), wrong.unwrap());
        assert!(n < 41 * 94_016 + 600 * 48_000, "{n} frames, {wrong}");
        assert!(wrong.contains("of it are missing, and what follows comes that much too early"), "{wrong}");
    }

    /// One damaged packet of an M4A costs its own 21 ms, whatever the decoder makes of its bits.
    #[test]
    fn a_damaged_spot_in_an_m4a_is_silent_and_told() {
        // In the middle; and the very first packet, which then says that there are two channels.
        for (at, what) in [(13_000, &[0xFF; 64][..]), (80, &[0x20]), (80, &[0x21])] {
            let mut b = TONE_M4A.to_vec();
            b[at..at + what.len()].copy_from_slice(what);
            let (ch, _, _, wrong) = decoded("x.m4a", &b).unwrap_or_else(|e| panic!("{at}: {e}"));
            assert!(ch[0].len() == 96_256 && wrong.as_ref().is_some_and(|w| w.contains("ms of it cannot be read and are silent")), "{at}: {} frames, {wrong:?}", ch[0].len());
            let c = clicks(&ch[0]);
            assert!(c.iter().filter(|at| !(99..=104).contains(*at)).count() <= 1 && (99..=104).contains(&c[6]), "{at}: {c:?}");
        }
        // Nothing of it can be read.
        let mut b = TONE_M4A.to_vec();
        b[80..24_272].fill(0x20);
        let e = decoded("x.m4a", &b).unwrap_err();
        assert!(e.message.ends_with("x.m4a: it is damaged"), "{e}");
        // The last packet: nothing comes after it that would show the gap.
        let mut b = TONE_M4A.to_vec();
        b[24_272 - 250..24_272].fill(0xFF);
        let wrong = decoded("x.m4a", &b).unwrap().3;
        assert!(wrong.is_some(), "it is told");
    }

    /// The size of what is converted goes by the rate the file states: at 1 Hz, or at 4 GHz, that was gigabytes, and
    /// the program ended.
    #[test]
    fn a_rate_no_sound_has_is_refused() {
        let (mut e, _, inp) = project("odd-rate");
        let x = [1i16; 2_000];
        let files = |rate: u32| {
            let sound: Vec<u8> = x.iter().flat_map(|v| v.to_be_bytes()).collect();
            let mut aiff = form(&[comm(1, 2_000, 16, rate.max(1), None), ssnd(0, &sound)], false);
            let mut m4a = crate::mp4::tests::alac(1, rate, &x);
            m4a.scale = 48_000;
            if rate == 0 {
                aiff[28..38].fill(0);
            }
            let wav = [&b"RIFF\xC4\x0F\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0"[..], &rate.to_le_bytes(), &[0, 0, 0, 0, 2, 0, 16, 0], b"data\xA0\x0F\0\0", &sound].concat();
            [("x.aif", aiff), ("x.wav", wav), ("x.m4a", crate::mp4::tests::m4a(&[m4a], 48_000, None, true))]
        };
        for rate in [0, 1, 999, 1_000_001, 16_000_057, u32::MAX] {
            for (name, b) in files(rate) {
                std::fs::write(inp.join(name), b).unwrap();
                for convert in ["", " --convert"] {
                    let err = run(&mut e, &format!("audio.import \"{}\"{convert}", inp.join(name).display())).unwrap_err();
                    assert!(err.code == Code::AudioFileUnreadable && err.message.contains("its header makes no sense"), "{name} at {rate} Hz: {err}");
                }
            }
        }
        for rate in [1_000, 1_000_000] {
            for (name, b) in files(rate) {
                std::fs::write(inp.join(name), b).unwrap();
                let r = run(&mut e, &format!("audio.import \"{}\" --convert", inp.join(name).display())).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!((r.data["rate"].as_u64(), r.data["frames"].as_u64()), (Some(u64::from(rate)), Some(2_000)), "{name}");
            }
        }
    }

    /// 74 hours at the lowest rate there is would take 200 GB at the highest. The memory for it is asked for, not taken.
    #[test]
    fn a_conversion_too_big_for_the_memory_is_refused() {
        let err = convert_channel(&vec![0.0; 1 << 28], 1_000, 192_000).unwrap_err();
        assert!(err.code == Code::ConvertFailed && err.message.contains("there is not enough memory for it"), "{err}");
    }

    #[test]
    fn an_aiff_plays_from_disk() {
        let (mut e, dir, inp) = project("aiff");
        let (a, out) = (inp.join("take.aif"), dir.join("mix.wav"));
        let x: Vec<i16> = noise(2 * 9_600).iter().map(|v| (v * 32_768.0) as i16).collect();
        let sound: Vec<u8> = x.iter().flat_map(|v| v.to_be_bytes()).collect();
        let file = |rate: u32| form(&[comm(2, 9_600, 16, rate, None), ssnd(0, &sound)], false);
        std::fs::write(&a, file(48_000)).unwrap();
        let r = run(&mut e, &format!("audio.import \"{}\"", a.display())).unwrap();
        assert!(r.data["memory_mb"].is_null() && r.data["format"] == "16-bit" && r.text.contains("used where it is"), "{}", r.text);
        run(&mut e, &format!("clip.place Gtr 0 \"{}\"", a.display())).unwrap();
        assert!(run(&mut e, &format!("audio.peaks \"{}\"", a.display())).is_ok());
        run(&mut e, &format!("project.export \"{}\" --bits 16 --dither off", out.display())).unwrap();
        assert!(ints(&out).iter().copied().eq(x.iter().map(|v| i32::from(*v))), "bit for bit");
        // As an impulse response too, and at another rate the question that a WAV gets.
        run(&mut e, "fx.add Gtr irreverb").and_then(|_| run(&mut e, &format!("fx.file Gtr 1 \"{}\"", a.display()))).unwrap();
        std::fs::write(&a, file(44_100)).unwrap();
        assert_eq!(run(&mut e, &format!("audio.import \"{}\"", a.display())).unwrap_err().code, Code::SampleRateMismatch);
        let r = run(&mut e, &format!("audio.import \"{}\" --convert", a.display())).unwrap();
        assert!(r.data["format"] == "16-bit AIFF" && r.data["converted"] == true, "{}", r.text);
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
        let (ch, rate, ..) = decode_file(&out).unwrap();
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
