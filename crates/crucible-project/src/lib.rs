//! Project store: the project model as plain data, and its files.
//!
//! A project is one file (D-046; docs/02-architecture.md, "Project store"):
//!
//! ```text
//! MySong/
//!   MySong.crucible   the model, human-readable JSON with a format number, and the plugins'
//!                     settings inside it (base64). The file's name is the project's name.
//! ```
//!
//! Audio files are used where they are, never copied in (D-049, as Reaper does). In memory a
//! file is its full path. In the project's file, one inside the project's folder is written
//! relative to it with `/` between names ([`stored_path`]), so the folder can be moved or copied
//! to another machine whole; any other is written in full. Save as can copy them in.
//!
//! Working files are kept out of sight in the per-user folder, `projects/<key>/` ([`side_dir`]):
//! `journal.log` (commands since the last save, one per line, for crash recovery), the waveform
//! cache, and what the project's file held before each save (`versions/`, [`keep_version`]). Losing
//! them loses nothing that was saved. (Until 2026-12-28 also the plugins' settings as loose files,
//! which every save went through: a full system disk then took them out of the project's file.)
//!
//! Before format 8 a project was a folder holding `project.json`, `journal.log`, `plugin-state/`
//! and `cache/`. Such a folder still opens; its first save writes the one file and moves the old
//! files into [`OLD_LAYOUT_DIR`] there.
//!
//! Rules this file keeps:
//! - **Plain data.** `Project` is a struct of values. No behaviour beyond small helpers; the
//!   engine's commands are the only code that changes it.
//! - **Atomic save.** Write a temporary file, flush it to disk, rename it over the old one. A
//!   crash mid-save leaves the previous save intact. Writes go through `crucible_diagnostics::files`,
//!   where a test can make each of them fail.
//! - **Validate on load.** A hand-edited or damaged file is refused with a reason, never half-used.
//! - **Nothing machine-specific.** No device names, buffer sizes or plugin paths. The exception,
//!   accepted with D-049: an audio file outside the project's folder is named by its full path.
//! - **Cheap copies.** Each clip sits behind an `Arc`, so copying the project (every undo step
//!   does) copies pointers, not notes. Editing a clip goes through `clip_mut`, which copies that
//!   one clip if anything else still shares it (copy-on-write). A changed clip therefore always
//!   has a new address, which is how the engine tells a front end what changed.
//!
//! Portability: std file I/O only. `rename` replaces the target atomically on Windows, macOS
//! and Linux. No OS-specific code.

use crucible_diagnostics::{Code, DawError, files};
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// File format version written by this build. Bump it when a change would confuse an older build.
/// 1: tracks only. 2: clips and notes (a format-1 file opens with no clips). 3: audio clips
/// carry their file's length and rate (`frames`, `rate`); an older build would drop them.
/// 4: tracks carry effects. 5: the project carries where it ends (`end`). 6: instrument tracks
/// carry their plugin and which keyboards play them (`instrument`, `input`, `input_channel`).
/// 7: audio clips carry fades (`fade_in`, `fade_out`); an older build would play them without.
/// 8: the project is one `<name>.crucible` file with the plugins' settings inside (D-046).
/// 9: audio files are paths, used where they are (D-049); before, names in an `audio` folder.
/// 10: ticks are 10,000 times finer ([`PPQ`], D-050), and an IR Reverb records its file's rate
/// (`rate`, D2 of the 2026-12-03 review). An older file's ticks are scaled up when it is read.
/// 11: a track is a track (D-060): no `kind`; any track holds audio and MIDI clips, an input and an
/// instrument. An older file's `kind` is ignored when it is read; an older build cannot read this one.
/// 12: a clip can be muted (`mute`); an older build would play it.
pub const FORMAT: u32 = 12;
/// A project file's extension.
pub const EXTENSION: &str = "crucible";
/// Folder for plugin settings as loose files, one per instrument, in a project's folder before format 8.
pub const STATE_DIR: &str = "plugin-state";
/// The project file of the layout before format 8.
pub const PROJECT_FILE: &str = "project.json";
pub const JOURNAL_FILE: &str = "journal.log";
/// Where the first save in the new layout moves an old layout's files, inside the project folder.
pub const OLD_LAYOUT_DIR: &str = "before one-file projects";
const STATES_KEY: &str = "plugin_states";
const SIDE_NOTE: &str = "which project.txt";
const SIDE_NOTE_SAYS: &str = "Crucible's working files for ";
/// Where the working folder keeps what the project's file held before ([`keep_version`]).
const VERSIONS_DIR: &str = "versions";
/// In a working folder: what a crash left there was offered to the project under another path.
const OFFERED: &str = "offered";

/// Musical time resolution: ticks per quarter note. Positions are whole ticks, never floats, so
/// edits never drift. It divides by 2, 3, 4, 5, 6, 8, 10, 12, 15 and 16, as 960 did.
///
/// Fine enough that every sample frame has ticks of its own (D-050): at the slowest tempo
/// (20 BPM) and the highest rate (192 kHz) a beat is 576,000 frames, so a frame is more than 16
/// ticks. A clip placed at a frame therefore plays at exactly that frame, and an audio clip's
/// length survives any number of tempo changes to the frame (`project.tempo` goes through whole
/// frames). Before format 10 it was 960: 25 frames per tick at 120 BPM, 150 at 20 BPM.
pub const PPQ: i64 = 9_600_000;
/// The resolution before format 10. An older file's ticks are multiplied by `PPQ / OLD_PPQ`.
pub const OLD_PPQ: i64 = 960;

/// Further out than any clip can be put. Nothing that adds up positions needs to fear their size:
/// until 2026-12-28 a damaged file could hold one that did not fit, and the sum wrapped round.
const FAR: i64 = 1 << 53;
/// Louder than any fader goes, in dB. Far above it the mix is not sound but numbers that are none.
const LOUD: f64 = 144.0;

/// Sample rates a project may use.
pub const SAMPLE_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub format: u32,
    pub name: String,
    pub sample_rate: u32,
    pub tempo_bpm: f64,
    /// Beats per bar and the note value of one beat, e.g. [3, 4].
    pub time_signature: [u8; 2],
    pub master_gain_db: f64,
    pub tracks: Vec<Track>,
    /// Ids are never reused, so a command journal stays valid after deletions.
    pub next_track_id: u32,
    #[serde(default)]
    pub clips: Vec<Arc<Clip>>,
    #[serde(default = "first_id")]
    pub next_clip_id: u32,
    #[serde(default = "first_id")]
    pub next_effect_id: u32,
    /// Where the song ends, in ticks, when the person has moved the end past the last sound
    /// (D-043): playback stops there and a whole-song export runs to it. 0 = at the last sound.
    #[serde(default)]
    pub end: i64,
}

fn first_id() -> u32 {
    1
}

/// A region on a track's timeline showing a window onto some content.
///
/// The content (audio file or MIDI notes) has its own time origin. The clip shows the part from
/// `offset` to `offset + length` of it, placed at `start` on the timeline. Trimming the left edge
/// moves `start` and `offset` together, so the content stays where it was in time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: u32,
    pub track: u32,
    pub name: String,
    /// Timeline position, in ticks.
    pub start: i64,
    /// Visible length, in ticks. Always above zero.
    pub length: i64,
    /// Where the visible part begins inside the content, in ticks. Never below zero.
    pub offset: i64,
    pub gain_db: f64,
    /// Fade in from the clip's left edge and fade out to its right edge, in ticks. Audio clips
    /// only; together never longer than the clip.
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub fade_in: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub fade_out: i64,
    /// Not heard, in playback or in an export; everything else about it stays (Q35).
    #[serde(default, skip_serializing_if = "is_false")]
    pub mute: bool,
    pub content: Content,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !v
}

/// How many frames `frames` at `from` Hz become at `to` Hz: the exact ratio rounded up, in
/// whole numbers so no rounding error creeps in. The rate converter makes exactly this many,
/// and a clip's length at the project's rate is counted with it.
pub fn frames_at(frames: u64, from: u32, to: u32) -> u64 {
    if from == to || from == 0 {
        return frames;
    }
    (u128::from(frames) * u128::from(to)).div_ceil(u128::from(from)) as u64
}

/// The frame nearest to a tick, at `fpt` frames a tick; half way between two, the later one. Half a
/// frame is common (a sixteenth at 120 BPM is 5,512.5 frames at 44.1 kHz), and the sum may come out a
/// hair below it: a thousandth of a frame is allowed for that, or the same place moved by a whole
/// minute could round the other way.
pub fn frame_of(tick: i64, fpt: f64) -> i64 {
    (tick as f64 * fpt + 0.5 + 1.0 / 1024.0).floor() as i64
}

impl Clip {
    /// Shorten the fades, if needed, so they fit the clip: the fade out keeps its length first.
    pub fn fit_fades(&mut self) {
        self.fade_out = self.fade_out.clamp(0, self.length.max(0));
        self.fade_in = self.fade_in.clamp(0, (self.length - self.fade_out).max(0));
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Content {
    /// `source` is the audio file's full path (D-049; relative to the project's folder only in the
    /// project's file, see [`stored_path`]). `frames` is that file's length in
    /// sample frames and `rate` its sample rate; both are 0 for a placeholder with no file (demo
    /// clips, an empty audio clip). `source_length` is the file's length in ticks at the current
    /// tempo, so a clip's window is checked in one unit; `project.tempo` recomputes it and the
    /// clip's offset and length, so audio keeps its real duration when the tempo changes.
    Audio {
        source: String,
        source_length: i64,
        #[serde(default)]
        frames: u64,
        #[serde(default)]
        rate: u32,
    },
    Midi { notes: Vec<Note> },
}

/// A MIDI note. `start` is in ticks from the content origin, not from the clip start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub pitch: u8,
    pub start: i64,
    pub length: i64,
    pub velocity: u8,
}

impl Clip {
    pub fn end(&self) -> i64 {
        self.start + self.length
    }
    pub fn is_audio(&self) -> bool {
        matches!(self.content, Content::Audio { .. })
    }
    /// An audio clip backed by a real file (not a placeholder).
    pub fn has_audio_file(&self) -> bool {
        matches!(self.content, Content::Audio { frames, .. } if frames > 0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// A track (D-060, Dzyan 2026-12-05: "A track is a track, adjustable"): any track holds audio and
/// MIDI clips, may hear one of the interface's inputs and may have an instrument. Before format 11
/// a track was either an audio track or an instrument track (`kind`, now ignored when read).
pub struct Track {
    pub id: u32,
    pub name: String,
    pub gain_db: f64,
    /// -1.0 is full left, 0.0 centre, 1.0 full right.
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
    /// Insert effects, processed in order before the track's gain and pan.
    #[serde(default)]
    pub effects: Vec<Effect>,
    /// The plugin that plays this track's notes (D-044). `None`: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<Instrument>,
    /// Which MIDI keyboard may play this track: `None` is any of them, else text that the
    /// keyboard's name contains. A name is the one machine-specific thing a project holds; on a
    /// machine without that keyboard the track simply hears none until another is chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// The MIDI channel the track listens to: 0 is all, else 1 to 16.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub input_channel: u8,
    /// Which of the audio interface's inputs this track hears live and will record (D-057),
    /// numbered from 1: one (a guitar or a microphone, heard in the middle) or two (left and right).
    /// Empty: none, the track plays its clips only. Older builds ignore it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sound_in: Vec<u16>,
}

fn is_zero(v: &u8) -> bool {
    *v == 0
}

impl Track {
    /// The inputs this track hears (D-057), numbered from 1, as (left, right): the same one twice
    /// for a single input, which is heard in the middle. `None`: no input.
    pub fn sound_inputs(&self) -> Option<(u16, u16)> {
        match self.sound_in.as_slice() {
            [] => None,
            [one] => Some((*one, *one)),
            [l, r, ..] => Some((*l, *r)),
        }
    }

    /// Those inputs in words: "no input", "input 1", "inputs 1-2".
    pub fn sound_in_text(&self) -> String {
        match self.sound_inputs() {
            None => "no input".to_string(),
            Some((l, r)) if l == r => format!("input {l}"),
            Some((l, r)) => format!("inputs {l}-{r}"),
        }
    }
}

/// A track's instrument plugin. The class id is the plugin's identity on every machine; the
/// name, vendor and version are kept so a machine that lacks the plugin can say what is missing.
/// Never a path: each machine finds the plugin through its own scan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instrument {
    pub class_id: String,
    pub name: String,
    pub vendor: String,
    #[serde(default)]
    pub version: String,
    /// The plugin's settings as of the last save: their name among those inside the project's file
    /// ([`States`]). The plugin's own format; Crucible never looks inside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// One insert effect on a track. `kind` names a built-in effect (`crucible-dsp`'s table); values
/// not stored use that table's defaults, so a project only records what the user changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    pub id: u32,
    pub kind: String,
    #[serde(default)]
    pub bypass: bool,
    #[serde(default)]
    pub params: std::collections::BTreeMap<String, f64>,
    /// IR Reverb: the impulse-response file's full path, as for an audio clip's `source`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// IR Reverb: the file's sample rate when it was chosen, or when the person agreed to convert
    /// it. Another rate than the project's is converted while it plays only if it matches this;
    /// a file whose rate has changed since is refused, as a clip's is. 0: chosen before format 10.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub rate: u32,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

impl Default for Project {
    fn default() -> Self {
        Project {
            format: FORMAT,
            name: "Untitled".into(),
            sample_rate: 48_000,
            tempo_bpm: 120.0,
            time_signature: [4, 4],
            master_gain_db: 0.0,
            tracks: Vec::new(),
            next_track_id: 1,
            clips: Vec::new(),
            next_clip_id: 1,
            next_effect_id: 1,
            end: 0,
        }
    }
}

impl Project {
    /// Add a track at the end and return its id.
    pub fn add_track(&mut self, name: String) -> u32 {
        let id = self.next_track_id;
        self.next_track_id += 1;
        self.tracks.push(Track { id, name, gain_db: 0.0, pan: 0.0, mute: false, solo: false, effects: Vec::new(), instrument: None, input: None, input_channel: 0, sound_in: Vec::new() });
        id
    }

    pub fn track_index(&self, id: u32) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == id)
    }

    pub fn clip_index(&self, id: u32) -> Option<usize> {
        self.clips.iter().position(|c| c.id == id)
    }

    /// Sample frames per tick at the project's tempo and rate.
    pub fn frames_per_tick(&self) -> f64 {
        f64::from(self.sample_rate) * 60.0 / (self.tempo_bpm * PPQ as f64)
    }

    /// The frame a tick lies on. The edges of clips, the notes in them, the song's end and the part an
    /// export writes all come from here, so what meets at a tick meets at a frame.
    pub fn frame_at(&self, tick: i64) -> i64 {
        frame_of(tick, self.frames_per_tick())
    }

    /// Multiply every tick in the project by `k`: positions, lengths, fades, notes and the end.
    /// For reading a file from before format 10. `None` if a value would not fit.
    fn scale_ticks(&mut self, k: i64) -> Option<()> {
        self.end = self.end.checked_mul(k)?;
        for i in 0..self.clips.len() {
            let c = self.clip_mut(i);
            for v in [&mut c.start, &mut c.length, &mut c.offset, &mut c.fade_in, &mut c.fade_out] {
                *v = v.checked_mul(k)?;
            }
            match &mut c.content {
                Content::Audio { source_length, .. } => *source_length = source_length.checked_mul(k)?,
                Content::Midi { notes } => {
                    for n in notes {
                        (n.start, n.length) = (n.start.checked_mul(k)?, n.length.checked_mul(k)?);
                    }
                }
            }
        }
        Some(())
    }

    /// The clip at `i`, for editing. Copies it first if an undo step or a front end's last view
    /// still shares it.
    pub fn clip_mut(&mut self, i: usize) -> &mut Clip {
        Arc::make_mut(&mut self.clips[i])
    }

    /// Add a clip with the next free id and return the id. The caller has checked it with `check_clip`.
    pub fn add_clip(&mut self, mut clip: Clip) -> u32 {
        clip.id = self.next_clip_id;
        self.next_clip_id += 1;
        self.clips.push(Arc::new(clip));
        self.next_clip_id - 1
    }

    /// Why a clip would break the model, if it would. Used by every clip command and by `validate`.
    pub fn check_clip(&self, c: &Clip) -> Result<(), String> {
        if self.track_index(c.track).is_none() {
            return Err(format!("clip #{} is on track #{}, which does not exist", c.id, c.track));
        }
        // Far beyond any song, and far from where two of them no longer add up.
        const FAR: i64 = 1 << 53;
        let far = |ticks: &[i64]| ticks.iter().any(|t| *t > FAR);
        if far(&[c.start, c.length, c.offset, c.fade_in, c.fade_out]) || matches!(&c.content, Content::Midi { notes } if notes.iter().any(|n| far(&[n.start, n.length]))) {
            return Err(format!("clip #{} or a note in it lies too far out", c.id));
        }
        if c.start < 0 {
            return Err(format!("clip #{} would start before bar 1", c.id));
        }
        if c.length <= 0 {
            return Err(format!("clip #{} would have no length", c.id));
        }
        if [c.start, c.length, c.offset, c.fade_in, c.fade_out].into_iter().any(|t| t > FAR) {
            return Err(format!("clip #{} would lie too far out", c.id));
        }
        if c.offset < 0 {
            return Err(format!("clip #{} would start before its content begins", c.id));
        }
        if !c.gain_db.is_finite() || c.gain_db > LOUD {
            return Err(format!("clip #{} has an invalid gain", c.id));
        }
        if c.fade_in < 0 || c.fade_out < 0 || c.fade_in + c.fade_out > c.length {
            return Err(format!("clip #{}'s fades would be longer than the clip", c.id));
        }
        if !c.is_audio() && (c.fade_in != 0 || c.fade_out != 0) {
            return Err(format!("clip #{} is a MIDI clip: fades are for audio clips", c.id));
        }
        match &c.content {
            Content::Audio { source_length, .. } if c.offset + c.length > *source_length => {
                Err(format!("clip #{} would run past the end of its audio", c.id))
            }
            Content::Midi { notes } => notes
                .iter()
                .find(|n| n.pitch > 127 || !(1..=127).contains(&n.velocity) || !(1..=FAR).contains(&n.length) || !(0..=FAR).contains(&n.start))
                .map_or(Ok(()), |n| Err(format!("clip #{} has an invalid note (pitch {}, velocity {})", c.id, n.pitch, n.velocity))),
            _ => Ok(()),
        }
    }

    /// Check the invariants every command relies on. Used after loading a file.
    pub fn validate(&self) -> Result<(), String> {
        if !SAMPLE_RATES.contains(&self.sample_rate) {
            return Err(format!("sample rate {} is not one of {SAMPLE_RATES:?}", self.sample_rate));
        }
        if !(self.tempo_bpm.is_finite() && (20.0..=999.0).contains(&self.tempo_bpm)) {
            return Err(format!("tempo {} is outside 20 to 999 BPM", self.tempo_bpm));
        }
        let [beats, unit] = self.time_signature;
        if !(1..=32).contains(&beats) || ![1, 2, 4, 8, 16, 32].contains(&unit) {
            return Err(format!("time signature {beats}/{unit} is not valid"));
        }
        if !self.master_gain_db.is_finite() || self.master_gain_db > LOUD {
            return Err(format!("master gain {} dB cannot be", self.master_gain_db));
        }
        if !(0..=FAR).contains(&self.end) {
            return Err(format!("the song would end at {}", self.end));
        }
        // They are counted up, and a key on its way to an instrument has 24 bits for its track.
        if self.next_track_id >= 1 << 24 || self.next_clip_id.max(self.next_effect_id) >= 1 << 31 {
            return Err("its numbers for tracks, clips or effects are too high".into());
        }
        let mut ids = std::collections::HashSet::new();
        for t in &self.tracks {
            if !ids.insert(t.id) {
                return Err(format!("track id {} is used twice", t.id));
            }
            if t.id >= self.next_track_id {
                return Err(format!("track id {} is not below next_track_id {}", t.id, self.next_track_id));
            }
            if !t.gain_db.is_finite() || t.gain_db > LOUD || !(-1.0..=1.0).contains(&t.pan) {
                return Err(format!("track {} has an invalid gain or pan", t.id));
            }
            if t.sound_in.len() > 2 || t.sound_in.contains(&0) {
                return Err(format!("track {} hears inputs {:?}, which cannot be", t.id, t.sound_in));
            }
            if t.input_channel > 16 {
                return Err(format!("track {} listens to MIDI channel {}, which does not exist", t.id, t.input_channel));
            }
            if let Some(f) = t.instrument.as_ref().and_then(|i| i.state.as_ref())
                && !is_plain_name(f)
            {
                return Err(format!("track {} keeps its instrument's settings in '{f}', which is not a plain file name", t.id));
            }
        }
        let mut fx_ids = std::collections::HashSet::new();
        for (t, f) in self.tracks.iter().flat_map(|t| t.effects.iter().map(move |f| (t, f))) {
            if !fx_ids.insert(f.id) || f.id >= self.next_effect_id {
                return Err(format!("effect id {} on track {} is used twice or not below next_effect_id", f.id, t.id));
            }
            if f.params.values().any(|v| !v.is_finite()) {
                return Err(format!("effect {} on track {} has a value that is not a number", f.id, t.id));
            }
        }
        let mut clip_ids = std::collections::HashSet::new();
        for c in &self.clips {
            if !clip_ids.insert(c.id) || c.id >= self.next_clip_id {
                return Err(format!("clip id {} is used twice or not below next_clip_id", c.id));
            }
            self.check_clip(c)?;
        }
        Ok(())
    }
}

/// A project read from disk.
#[derive(Debug)]
pub struct Loaded {
    pub project: Project,
    /// The file it was read from: `<name>.crucible`, or an old folder's `project.json`.
    pub file: PathBuf,
    /// Each instrument's settings, by the name the project knows them under.
    pub states: States,
    /// Read from the layout before format 8 (`project.json` and loose files in the folder).
    pub old_layout: bool,
    /// The file as it was read.
    pub stamp: Stamp,
}

/// How a file looks from outside: its bytes and when it was last written. `None`: it is not there.
pub type Look = Option<(u64, u64)>;

pub fn look(path: &Path) -> Look {
    let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let written = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    Some((m.len(), written.map_or(0, |d| d.as_nanos() as u64)))
}

/// A number for what a file holds: FNV-1a, written out, so it never changes between versions of
/// Rust or of Crucible.
pub fn print_of(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// The version of a project's file that was read or written last. Somebody else may save the same
/// file meanwhile: another computer on a network share, which no lock of ours can notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub look: Look,
    pub print: u64,
}

impl Stamp {
    /// Whether `file` holds something else by now. It is read only if it looks different, and one
    /// that is gone, or only has another time on it, does not count.
    pub fn outdated(&self, file: &Path) -> bool {
        let now = look(file);
        now.is_some() && now != self.look && files::patiently(|| std::fs::read(file)).is_ok_and(|b| print_of(b) != self.print)
    }
}

/// Plugin settings by name (`track-3.vststate`): each plugin's own bytes, never looked into.
pub type States = std::collections::BTreeMap<String, Vec<u8>>;

/// Whether a name out of a project file can only mean a file in the folder it is put in.
fn is_plain_name(f: &str) -> bool {
    !f.starts_with('.') && name_problem(f).is_none()
}

fn is_project_file(p: &Path) -> bool {
    p.extension().is_some_and(|x| x.eq_ignore_ascii_case(EXTENSION))
}

/// The project files (`*.crucible`) in a folder.
fn project_files(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path())
        // The name first: asking the disk about each of 27,000 files took 8.6 s (2026-12-23).
        .filter(|p| is_project_file(p) && p.is_file())
        .collect();
    found.sort();
    found
}

/// The file to read for a path that names a project file, a project's folder, or an old
/// folder's `project.json`.
pub fn find(path: &Path) -> Result<PathBuf, DawError> {
    let none = |why: &str| DawError::new(Code::ProjectReadFailed, format!("{}: {why}", path.display()));
    if !path.is_dir() {
        return Ok(path.to_path_buf());
    }
    let mut found = project_files(path);
    match found.len() {
        1 => Ok(found.remove(0)),
        0 if path.join(PROJECT_FILE).is_file() => Ok(path.join(PROJECT_FILE)),
        0 => Err(none("there is no Crucible project in this folder")),
        // A folder may hold several; the one named after the folder is the folder's own.
        _ => {
            let own = path.file_name().map(|n| path.join(format!("{}.{EXTENSION}", n.to_string_lossy())));
            own.filter(|o| found.contains(o)).ok_or_else(|| none("this folder holds several projects: open one of the .crucible files"))
        }
    }
}

/// The folder a project file is in.
pub fn project_folder(path: &Path) -> PathBuf {
    if path.is_dir() { path.to_path_buf() } else { path.parent().map(Path::to_path_buf).unwrap_or_default() }
}

/// Where a project's file goes in a folder: `<name>.crucible`. Check the name with
/// [`name_problem`] first: one with a `/` in it would land in another folder.
pub fn file_in(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{name}.{EXTENSION}"))
}

/// Why no file or folder can have this name, or `None` if one can. The strictest system's rules,
/// on every system, because a project has to open on all of them. Windows is the strict one: a
/// `:` there writes into a hidden part of another file, and a dot or space at the end is dropped
/// without a word.
pub fn name_problem(name: &str) -> Option<String> {
    let device = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")) && device.ends_with(|c: char| c.is_ascii_digit());
    let why = if name.trim().is_empty() {
        "it is empty".to_string()
    } else if name.chars().any(|c| r#"\/:*?"<>|"#.contains(c) || c.is_control()) {
        r#"it cannot contain \ / : * ? " < > |"#.to_string()
    } else if name.ends_with(['.', ' ']) {
        "it cannot end in a dot or a space".to_string()
    } else if numbered || matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        format!("Windows keeps the name {device} for itself")
    } else {
        return None;
    };
    Some(format!("'{name}' cannot be used as a file name: {why}"))
}

/// A number naming a path, the same for `C:\A` and `c:/a`. Names working folders and cache files.
pub fn path_key(path: &Path) -> u64 {
    print_of(path.to_string_lossy().to_lowercase().replace('\\', "/").bytes())
}

/// How an audio file's full path is written into a project's file in `folder` (D-049): relative,
/// with `/` between names, if the file is inside that folder; in full otherwise.
pub fn stored_path(folder: &Path, file: &str) -> String {
    match Path::new(file).strip_prefix(folder) {
        Ok(rel) if Path::new(file).is_absolute() && !rel.as_os_str().is_empty() => {
            rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
        }
        _ => file.to_string(),
    }
}

/// The full path of an audio file as written in a project's file in `folder`: the other way
/// from [`stored_path`]. Either separator is read, so a project from another system opens.
pub fn full_path(folder: &Path, stored: &str) -> String {
    let p = Path::new(stored);
    if p.is_absolute() || p.has_root() {
        return stored.to_string();
    }
    let mut full = folder.to_path_buf();
    full.extend(stored.split(['/', '\\']).filter(|s| !s.is_empty()));
    full.to_string_lossy().into_owned()
}

/// Every audio file the project uses, once each: its audio clips' files, then its impulse
/// responses. Placeholder clips (no file behind them) are not files.
pub fn audio_files(p: &Project) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let clips = p.clips.iter().filter_map(|c| match &c.content {
        Content::Audio { source, frames, .. } if *frames > 0 => Some(source),
        _ => None,
    });
    let irs = p.tracks.iter().flat_map(|t| t.effects.iter().filter_map(|f| f.file.as_ref()));
    clips.chain(irs).filter(|f| seen.insert(f.as_str())).cloned().collect()
}

/// Give every audio file the project uses (as [`audio_files`]) the name `to` returns for it,
/// where that is `Some`. Only the clips that change are copied (see "Cheap copies").
pub fn rename_files(p: &mut Project, to: impl Fn(&str) -> Option<String>) {
    for i in 0..p.clips.len() {
        let new = match &p.clips[i].content {
            Content::Audio { source, frames, .. } if *frames > 0 => to(source).filter(|n| n != source),
            _ => None,
        };
        if let Some(n) = new
            && let Content::Audio { source, .. } = &mut p.clip_mut(i).content
        {
            *source = n;
        }
    }
    for f in p.tracks.iter_mut().flat_map(|t| t.effects.iter_mut()) {
        if let Some(n) = f.file.as_deref().and_then(&to) {
            f.file = Some(n);
        }
    }
}

/// The out-of-sight folder for a saved project's working files (D-046): its crash journal, its
/// waveform cache and its older versions. `<per-user folder>/projects/<key>`,
/// where the key is made from the project file's full path, so a copy of a project made in the
/// file manager never shares it. `None` on a system with no per-user folder.
pub fn side_dir(file: &Path) -> Option<PathBuf> {
    let (dir, full) = side_path(file)?;
    // A note for people, and for telling which project a folder belongs to. Best effort.
    if std::fs::create_dir_all(&dir).is_ok() && !dir.join(SIDE_NOTE).exists() {
        let _ = std::fs::write(dir.join(SIDE_NOTE), format!("{SIDE_NOTE_SAYS}{}\n", full.display()));
    }
    Some(dir)
}

/// Where that is, and the file's full path. Makes nothing.
fn side_path(file: &Path) -> Option<(PathBuf, PathBuf)> {
    let full = std::path::absolute(file).unwrap_or_else(|_| file.to_path_buf());
    Some((crucible_diagnostics::data_dir()?.join("projects").join(format!("{:016x}", path_key(&full))), full))
}

/// Whether this program has saved the project where it is, or worked on it there: that begins a journal for
/// it. By another path to the same file too (`%TEMP%` is often a short one).
pub fn is_known(file: &Path, print: u64) -> bool {
    side_path(file).is_some_and(|(dir, _)| dir.join(JOURNAL_FILE).exists() || others(&dir).any(|d| begun_for(&d) == Some(print) && is_of(&d, file)))
}

/// The project's file whose working folder this is.
pub fn project_of(side: &Path) -> Option<PathBuf> {
    let note = std::fs::read_to_string(side.join(SIDE_NOTE)).ok()?;
    note.strip_prefix(SIDE_NOTE_SAYS).map(|p| PathBuf::from(p.trim_end_matches(['\r', '\n'])))
}

/// The working folders of all other projects.
pub fn others(side: &Path) -> impl Iterator<Item = PathBuf> {
    side.parent().and_then(|root| std::fs::read_dir(root).ok()).into_iter().flatten().flatten().map(|e| e.path()).filter(move |d| *d != side)
}

/// Whether the project this working folder belongs to is `file`, by another path: a share has a letter
/// on one day and none on the other. Asks the disk or share both are on.
pub fn is_of(side: &Path, file: &Path) -> bool {
    project_of(side).is_some_and(|was| matches!((std::fs::canonicalize(&was), std::fs::canonicalize(file)), (Ok(a), Ok(b)) if a == b))
}

/// A working folder this project had under another path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elsewhere {
    pub dir: PathBuf,
    /// The project's file as it was called then.
    pub was: PathBuf,
    /// That path leads to this very file. Otherwise it leads nowhere now: the project was moved, or this
    /// is a copy of one that is out of reach, which nobody can tell. So nothing is taken from that one.
    pub sure: bool,
    /// When its journal was written last.
    written: u64,
}

/// Those there are, the one used last first: the drive or share has another letter now, or the project's
/// folder or file was moved or renamed. Known by the very version of the file they were last used with
/// (`print`). A copy whose original is there is another project, and is given nothing of it.
/// (Until 2026-12-28 nobody looked: what a crash had left and the older versions seemed lost.)
pub fn under_other_paths(file: &Path, print: u64) -> Vec<Elsewhere> {
    let Some(side) = side_dir(file) else { return Vec::new() };
    let mut all: Vec<Elsewhere> = others(&side).filter(|dir| begun_for(dir) == Some(print)).filter_map(|dir| {
        let (was, sure) = (project_of(&dir)?, is_of(&dir, file));
        let written = look(&dir.join(JOURNAL_FILE)).map_or(0, |(_, t)| t);
        (sure || !was.exists()).then_some(Elsewhere { dir, was, sure, written })
    }).collect();
    all.sort_by_key(|e| std::cmp::Reverse((e.sure, e.written)));
    // With a sure one nothing has to be guessed.
    let sure = all.iter().filter(|e| e.sure).count();
    all.truncate(if sure > 0 { sure } else { all.len() });
    all
}

/// Whether what a crash left in `there` is for the project at `file`, whose working folder is `side`. Not
/// if `side` was used later than that: it was given them then, and they were saved or dropped. And under
/// another name it is most likely another song, begun from the same file: only the first is given them.
pub fn left_for(there: &Elsewhere, file: &Path, side: &Path) -> bool {
    let same_name = there.was.file_name().zip(file.file_name()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
    look(&side.join(JOURNAL_FILE)).is_none_or(|(_, written)| there.written > written) && (there.sure || same_name || !there.dir.join(OFFERED).exists())
        && read_journal(&there.dir).is_ok_and(|l| !l.lines.is_empty())
}

/// Bring the crash journal of `there` to the working folder `side`. It is moved if that is surely this
/// project's, and else copied.
pub fn bring_journal(there: &Elsewhere, side: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(side)?;
    let (from, to) = (there.dir.join(JOURNAL_FILE), side.join(JOURNAL_FILE));
    if there.sure {
        return files::replace(&from, &to);
    }
    files::save(&to, &std::fs::read(&from)?)?;
    let _ = std::fs::write(there.dir.join(OFFERED), "");
    Ok(())
}

/// How many of the last versions are kept, and for how many days the last one of each day.
const VERSIONS: usize = 10;
const VERSION_DAYS: u64 = 14;

/// What a project's file held before one of its saves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub file: PathBuf,
    /// When it was saved, in seconds since 1970.
    pub saved: u64,
    pub size: u64,
}

/// The versions kept in a project's working folder, the newest first.
pub fn versions(side: &Path) -> Vec<Version> {
    let mut all: Vec<Version> = std::fs::read_dir(side.join(VERSIONS_DIR)).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| is_project_file(p)).filter_map(|file| {
        let saved = file.file_stem()?.to_str()?.parse().ok()?;
        let size = std::fs::metadata(&file).ok()?.len();
        Some(Version { file, saved, size })
    }).collect();
    all.sort_by_key(|v| std::cmp::Reverse(v.saved));
    all
}

/// Those of the project at `path`, a file or a folder, which may be damaged or gone: by another path to the
/// same file too. Makes nothing.
pub fn versions_of(path: &Path) -> Vec<Version> {
    let file = find(path).unwrap_or_else(|_| path.to_path_buf());
    let side = side_path(&file).map_or_else(|| project_folder(&file), |(dir, _)| dir);
    let own = versions(&side);
    if !own.is_empty() {
        return own;
    }
    // By its name first: each place asked after can be a share that is gone.
    let called = |d: &Path| project_of(d).is_some_and(|was| was.file_name().zip(file.file_name()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b)));
    others(&side).filter(|d| called(d) && is_of(d, &file)).map(|d| versions(&d)).find(|v| !v.is_empty()).unwrap_or_default()
}

/// Keep what `file` holds, byte for byte, before a save takes its place: the last ten versions, and
/// the last one of each day for two weeks. (Until 2026-12-28 every save replaced the only one there
/// was, so one wrong save lost the good version.) They are in the working folder, not beside the
/// project: a folder that is synced or sent to somebody does not grow by them.
pub fn keep_version(file: &Path, side: &Path) -> std::io::Result<()> {
    let old = match files::patiently(|| std::fs::read(file)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        r => r?,
    };
    let before = versions(side);
    if before.first().is_some_and(|v| v.size == old.len() as u64 && std::fs::read(&v.file).is_ok_and(|b| b == old)) {
        return Ok(()); // saved again without a change
    }
    // By when it was saved; and later than the one before it, whatever the clock says.
    let saved = look(file).map_or(0, |(_, written)| written / 1_000_000_000).max(before.first().map_or(0, |v| v.saved + 1));
    let dir = side.join(VERSIONS_DIR);
    files::create_dir_all(&dir)?;
    files::save(&dir.join(format!("{saved}.{EXTENSION}")), &old)?;
    let mut day = u64::MAX;
    for (n, v) in versions(side).into_iter().enumerate() {
        let last_of_its_day = std::mem::replace(&mut day, v.saved / 86_400) != v.saved / 86_400;
        if n >= VERSIONS && !(last_of_its_day && v.saved + VERSION_DAYS * 86_400 > saved) {
            let _ = std::fs::remove_file(v.file);
        }
    }
    Ok(())
}

/// The project has a new name or place, and with it another working folder: its older versions go along.
/// `keep`: they stay there too, as links to the same files, which take no room.
pub fn move_versions(from: &Path, to: &Path, keep: bool) {
    for v in versions(from) {
        let Some(new) = v.file.file_name().map(|n| to.join(VERSIONS_DIR).join(n)).filter(|n| !n.exists()) else { continue };
        let _ = std::fs::create_dir_all(to.join(VERSIONS_DIR));
        let _ = match keep {
            true => std::fs::hard_link(&v.file, &new).or_else(|_| std::fs::copy(&v.file, &new).map(drop)),
            false => std::fs::rename(&v.file, &new),
        };
    }
}

/// The older versions kept in `there` are those of the project whose working folder is `side`. If the
/// drive they were for is not there at all, the project may still be on it, and keeps them too.
pub fn bring_versions(there: &Elsewhere, side: &Path) {
    let away = there.was.ancestors().last().is_some_and(|root| !root.exists());
    move_versions(&there.dir, side, away && !there.sure);
}

/// The project's own file, if `file` is one of its older versions.
pub fn version_of(file: &Path) -> Option<PathBuf> {
    let dir = file.parent().filter(|d| d.file_name().is_some_and(|n| n == VERSIONS_DIR))?;
    project_of(dir.parent()?)
}

pub fn load(path: &Path) -> Result<Loaded, DawError> {
    let file = find(path)?;
    let fail = |why: String| DawError::new(Code::ProjectReadFailed, format!("{}: {why}", file.display()));
    let look = look(&file); // before it is read: a change in between is found by its print
    let text = files::patiently(|| std::fs::read_to_string(&file)).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidData => fail("it is damaged, or not a Crucible project (not text)".into()),
        _ => fail(e.to_string()),
    })?;
    let stamp = Stamp { look, print: print_of(text.bytes()) };
    // A power cut can leave a file empty, or full of nothing.
    let damaged = |e: serde_json::Error| match text.trim_matches(['\0', ' ', '\r', '\n']) {
        "" => fail("the file is empty".into()),
        _ => fail(format!("it is damaged, or not a Crucible project (not valid JSON: {e})")),
    };
    let mut value: serde_json::Value = serde_json::from_str(&text).map_err(damaged)?;
    let format = value.get("format").and_then(|f| f.as_u64()).ok_or_else(|| fail("no format number".into()))?;
    if format > u64::from(FORMAT) {
        return Err(DawError::new(
            Code::ProjectTooNew,
            format!("{} is format {format}; this build reads up to format {FORMAT}", file.display()),
        ));
    }
    let old_layout = !is_project_file(&file);
    let mut states = States::new();
    if let Some(serde_json::Value::Object(inside)) = value.as_object_mut().and_then(|o| o.remove(STATES_KEY)) {
        for (name, text) in inside {
            // They are set out as files under these names: a name like `..\..\x` would let a
            // project file somebody sent write anywhere.
            if !is_plain_name(&name) {
                return Err(fail(format!("it keeps plugin settings under '{name}', which is not a plain file name")));
            }
            let bytes = text.as_str().and_then(base64::decode).ok_or_else(|| fail(format!("the plugin settings '{name}' are damaged")))?;
            states.insert(name, bytes);
        }
    }
    let mut project: Project = serde_json::from_value(value).map_err(|e| fail(e.to_string()))?;
    project.validate().map_err(fail)?;
    // Ticks 10,000 times finer from format 10 (D-050): the same places, in the new unit.
    if format < 10 {
        project.scale_ticks(PPQ / OLD_PPQ).ok_or_else(|| "a position or length is too large".to_string()).and_then(|()| project.validate()).map_err(fail)?;
    }
    // Audio files to full paths (D-049). Before format 9 they were names in the `audio` folder. An
    // older version was written in the project's folder, not where it is kept, and under its name.
    let written = version_of(&file).unwrap_or_else(|| file.clone());
    let folder = if written == file { project_folder(&file) } else { written.parent().map(Path::to_path_buf).unwrap_or_default() };
    let folder = std::path::absolute(&folder).unwrap_or(folder);
    let base = if format < 9 { folder.join("audio") } else { folder };
    rename_files(&mut project, |s| Some(full_path(&base, s)));
    // Older files are upgraded in memory, so the next save writes this build's format number.
    // Before 2026-11-22 the old number was written back, which would have let an older build
    // open (and silently drop) data it does not know.
    project.format = FORMAT;
    if old_layout {
        // Before format 8 the settings were loose files in the folder.
        let dir = project_folder(&file).join(STATE_DIR);
        for name in project.tracks.iter().filter_map(|t| t.instrument.as_ref()?.state.clone()) {
            if let Ok(bytes) = std::fs::read(dir.join(&name)) {
                states.insert(name, bytes);
            }
        }
    } else if let Some(stem) = written.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.trim().is_empty()) {
        // The file is the project: renaming it in the file manager renames the project.
        project.name = stem;
    }
    Ok(Loaded { project, file, states, old_layout, stamp })
}

/// Save atomically as `<name>.crucible` in `folder`, creating it if needed. Returns the file written.
pub fn save(project: &Project, folder: &Path, states: &States) -> Result<PathBuf, DawError> {
    check_target(folder)?;
    let file = file_in(folder, &project.name);
    write(project, &file, states)?;
    Ok(file)
}

/// Whether a project may be saved into `folder`: any there is, or one that does not exist yet. A
/// project is one file (D-046), so it does no harm beside others; the commonest place for one is
/// the folder its recordings are in. (Until 2026-12-28 that was refused: "already holds other files".
/// The rule was from when a save made several.)
pub fn check_target(folder: &Path) -> Result<(), DawError> {
    if folder.exists() && !folder.is_dir() {
        return Err(DawError::new(Code::ProjectSaveFailed, format!("{}: exists and is not a folder", folder.display())));
    }
    Ok(())
}

/// Write the project file atomically, creating its folder if needed: the model as readable JSON,
/// then the plugins' settings as base64 under `plugin_states`. [`check_target`] first.
pub fn write(project: &Project, file: &Path, states: &States) -> Result<Stamp, DawError> {
    let fail = |why: String| DawError::new(Code::ProjectSaveFailed, format!("{}: {why}", file.display()));
    let folder = project_folder(file);
    files::create_dir_all(&folder).map_err(|e| fail(format!("creating the folder: {}", files::why(&folder, &e))))?;
    let mut stored = project.clone();
    let base = std::path::absolute(&folder).unwrap_or_else(|_| folder.clone());
    rename_files(&mut stored, |f| Some(stored_path(&base, f)));
    let mut value = serde_json::to_value(&stored).map_err(|e| fail(e.to_string()))?;
    if !states.is_empty()
        && let Some(o) = value.as_object_mut()
    {
        let inside: serde_json::Map<String, serde_json::Value> = states.iter().map(|(k, v)| (k.clone(), serde_json::Value::String(base64::encode(v)))).collect();
        o.insert(STATES_KEY.into(), serde_json::Value::Object(inside));
    }
    let mut json = serde_json::to_string_pretty(&value).map_err(|e| fail(e.to_string()))?;
    json.push('\n');
    let tmp = folder.join(format!("{}.tmp", file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    let write = || -> std::io::Result<()> {
        let mut f = files::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync()?;
        Ok(())
    };
    let done = write()
        .map_err(|e| fail(format!("writing {}: {}", tmp.display(), files::why(&tmp, &e))))
        .and_then(|()| files::replace(&tmp, file).map_err(|e| match std::fs::metadata(file) {
            Ok(m) if m.permissions().readonly() => fail(format!("it cannot be written over, because it is marked read-only ({e})")),
            _ => fail(format!("replacing the project file: {e}")),
        }));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done.map(|()| Stamp { look: look(file), print: print_of(json.bytes()) })
}

/// After a project from the old layout was saved as one file: move what the old layout left in
/// the folder (`project.json`, its journal, `plugin-state`, `cache`) into [`OLD_LAYOUT_DIR`]
/// there. Nothing is deleted. Returns what could not be moved, in words.
pub fn retire_old_layout(folder: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let old: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        name == PROJECT_FILE || name == JOURNAL_FILE || name == STATE_DIR || name == "cache" || (name.starts_with("journal-set-aside-") && name.ends_with(".log"))
    }).collect();
    if old.is_empty() {
        return problems;
    }
    let keep = folder.join(OLD_LAYOUT_DIR);
    if let Err(e) = std::fs::create_dir_all(&keep) {
        return vec![format!("{}: {e}", keep.display())];
    }
    for p in old {
        let to = keep.join(p.file_name().unwrap_or_default());
        if let Err(e) = std::fs::rename(&p, &to) {
            problems.push(format!("{} could not be moved to {}: {e}", p.display(), keep.display()));
        }
    }
    problems
}

/// Base64 (RFC 4648, with padding) for the plugin settings inside a project file. Twenty lines
/// instead of a dependency.
mod base64 {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for c in bytes.chunks(3) {
            let n = u32::from(c[0]) << 16 | u32::from(*c.get(1).unwrap_or(&0)) << 8 | u32::from(*c.get(2).unwrap_or(&0));
            for k in 0..4 {
                out.push(if k <= c.len() { ABC[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
            }
        }
        out
    }

    pub fn decode(text: &str) -> Option<Vec<u8>> {
        let clean: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        if !clean.len().is_multiple_of(4) {
            return None;
        }
        let mut out = Vec::with_capacity(clean.len() / 4 * 3);
        for q in clean.chunks(4) {
            let pad = q.iter().rev().take_while(|b| **b == b'=').count();
            if pad > 2 || q[..4 - pad].contains(&b'=') {
                return None;
            }
            let mut n = 0u32;
            for b in q {
                n = n << 6 | if *b == b'=' { 0 } else { ABC.iter().position(|a| a == b)? as u32 };
            }
            out.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
        }
        Some(out)
    }
}

/// Append-only list of the commands applied since the last save. Each line is flushed to the
/// operating system as it is written, so it survives a crash of the program. `folder` in these
/// functions is the project's working folder ([`side_dir`]), or the folder of one never saved.
pub struct Journal {
    file: files::Out,
}

impl Journal {
    /// The journal as it is, to go on with; `print`: the version of the project's file that the
    /// changes in it were made on ([`Stamp`]).
    pub fn open(folder: &Path, print: u64) -> Result<Journal, DawError> {
        let path = folder.join(JOURNAL_FILE);
        let off = |e| DawError::new(Code::JournalOff, format!("opening {}: {e}", path.display()));
        let begun = read_journal(folder).map_err(off)?;
        if begun.cut {
            // Written again without the half a line, which would be a whole one with the next behind it.
            return Journal::start_with(folder, begun.print.unwrap_or(print), &begun.lines.join("\n"));
        }
        let mut j = files::append(&path).map(|file| Journal { file }).map_err(off)?;
        if begun.print.is_none() {
            j.append(&format!("{FOR}{print:016x}"))?;
        }
        Ok(j)
    }

    /// An empty journal, after a save. The file is emptied in place, never deleted and made again:
    /// on a network share a deleted file stays "delete pending" while any handle holds it, and
    /// making it again is refused with Access is denied (os error 5). 0.0.4 did that, and every
    /// save after the first on a share failed (Dzyan, 2026-11-28).
    pub fn start(folder: &Path, print: u64) -> Result<Journal, DawError> {
        let path = folder.join(JOURNAL_FILE);
        let mut j = files::create(&path).map(|file| Journal { file }).map_err(|e| DawError::new(Code::JournalOff, format!("starting {}: {e}", path.display())))?;
        j.append(&format!("{FOR}{print:016x}"))?;
        Ok(j)
    }

    /// A journal that holds `lines`, in place of one that could not be gone on with. What was in
    /// that one is there until this one is, whole: the disk may still be full.
    pub fn start_with(folder: &Path, print: u64, lines: &str) -> Result<Journal, DawError> {
        let path = folder.join(JOURNAL_FILE);
        files::save(&path, format!("{FOR}{print:016x}\n{lines}\n").as_bytes()).map_err(|e| DawError::new(Code::JournalOff, format!("writing {}: {e}", path.display())))?;
        Journal::open(folder, print)
    }

    pub fn append(&mut self, command: &str) -> Result<(), DawError> {
        self.file
            .write_all(format!("{command}\n").as_bytes())
            .map_err(|e| DawError::new(Code::JournalOff, format!("writing the journal: {e}")))
    }
}

/// How a line begins that says what the project became, not which command made it so.
const CHANGE: &str = "!change ";
/// How the line begins that names the version of the project's file a journal belongs to. Until
/// 2026-12-23 there was none: a journal left by a crash was replayed on whatever the file held by
/// then, and its `!change` lines took out what another computer had saved into it since.
const FOR: &str = "!for ";

/// See [`change_line`].
#[derive(Serialize, Deserialize)]
struct Change {
    /// The command that did it, if it is an undo step of its own.
    step: Option<String>,
    /// The project now, with only the clips that are new or changed.
    project: Project,
    /// Every clip's id, in order.
    order: Vec<u32>,
}

/// A journal line for a change that running its command again might not repeat: an undo of
/// something done before the journal began, a paste of something copied before it, a command that
/// reads a file or loads a plugin (either may be gone by then). It holds the result: `project`,
/// with the clips that differ from `before`'s. `step` is the command, unless it was an undo.
/// (Until 2026-12-22 the bare command was written, and recovery went wrong or stopped there.)
pub fn change_line(before: &Project, project: &Project, step: Option<&str>) -> String {
    // A changed clip always has a new address ("Cheap copies"), and `before` keeps the old alive.
    let had: std::collections::HashSet<*const Clip> = before.clips.iter().map(Arc::as_ptr).collect();
    let clips = project.clips.iter().filter(|c| !had.contains(&Arc::as_ptr(c))).cloned().collect();
    let order = project.clips.iter().map(|c| c.id).collect();
    let change = Change { step: step.map(String::from), project: Project { clips, ..project.clone() }, order };
    format!("{CHANGE}{}", serde_json::to_string(&change).unwrap_or_default())
}

/// What [`change_line`] wrote, applied to the project as it was then: the command, if it is an
/// undo step, and the project after it. `None` if the line is a command.
pub fn read_change(line: &str, before: &Project) -> Option<Result<(Option<String>, Project), String>> {
    let text = line.strip_prefix(CHANGE)?;
    let read = || {
        let Change { step, mut project, order } = serde_json::from_str(text).map_err(|e| e.to_string())?;
        // The number of the version that crashed. The song goes on in this one, as an opened file does.
        if project.format > FORMAT {
            return Err(format!("it was written by a newer Crucible (format {})", project.format));
        }
        project.format = FORMAT;
        let mut clips: std::collections::HashMap<u32, Arc<Clip>> = before.clips.iter().map(|c| (c.id, c.clone())).collect();
        clips.extend(project.clips.drain(..).map(|c| (c.id, c)));
        for id in order {
            project.clips.push(clips.remove(&id).ok_or_else(|| format!("clip #{id} is not known here"))?);
        }
        project.validate()?;
        Ok((step, project))
    };
    Some(read())
}

/// The project's name in what [`change_line`] wrote.
pub fn name_in_change(line: &str) -> Option<String> {
    serde_json::from_str::<Change>(line.strip_prefix(CHANGE)?).ok().map(|c| c.project.name)
}

/// How a line begins that holds what the keyboards played in a take that runs (`crucible-engine`'s
/// `record.rs`). Not a change to the project until Stop makes one of it.
pub const TAKE: &str = "!take ";
/// What follows it when the take is over.
pub const TAKE_END: &str = "end";

/// A journal as it is on the disk.
#[derive(Debug, Default)]
pub struct Left {
    /// The version of the project's file ([`Stamp`]) its changes were made on. `None`: it does not
    /// say, as before 2026-12-23.
    pub print: Option<u64>,
    /// The commands, changes and takes in it, in order.
    pub lines: Vec<String>,
    /// Its last line has no end: the power went, or the disk was full.
    pub cut: bool,
}

/// What a change that was cut off is marked with, so that it is never taken for a shorter one:
/// `--db -1` may have been `--db -12`.
const CUT: &str = "!cut off: ";

/// Whether a line of a journal changed the project. A take has not yet, and a copy only filled the
/// clipboard: it is there for a paste further on.
pub fn is_change(line: &str) -> bool {
    !line.starts_with(TAKE) && !line.starts_with("edit.copy ")
}

impl Left {
    /// How many changes to the project it holds.
    pub fn changes(&self) -> usize {
        self.lines.iter().filter(|l| is_change(l)).count()
    }
}

/// Read a folder's journal. None there is an empty one; one that cannot be read is an error. Bytes
/// that are not text spoil the line they are in and no other. (Until 2026-12-28 both counted as an
/// empty journal: nothing was said, and the next save emptied it.)
pub fn read_journal(folder: &Path) -> std::io::Result<Left> {
    let bytes = match std::fs::read(folder.join(JOURNAL_FILE)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Left::default()),
        r => r?,
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut left = Left::default();
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match l.strip_prefix(FOR) {
            Some(n) => left.print = left.print.or_else(|| u64::from_str_radix(n.trim(), 16).ok()),
            None => left.lines.push(l.to_string()),
        }
    }
    left.cut = bytes.last().is_some_and(|b| *b != b'\n');
    if left.cut && let Some(l) = left.lines.last_mut() {
        match l.strip_prefix(TAKE) {
            None => l.insert_str(0, CUT),
            Some(TAKE_END) => {}
            // Of a take only the message that was being written is lost, or the line that had none yet.
            Some(rest) => match rest.rfind(',') {
                Some(n) => l.truncate(TAKE.len() + n + 1),
                None => drop(left.lines.pop()),
            },
        }
    }
    Ok(left)
}

/// Commands left in the journal by a session that did not save. Empty if there are none.
pub fn pending_journal(folder: &Path) -> Vec<String> {
    read_journal(folder).unwrap_or_default().lines
}

/// The version of the project's file a folder's journal was begun for. There may be hundreds to ask, so
/// only its first line is read.
fn begun_for(folder: &Path) -> Option<u64> {
    let mut line = [0; FOR.len() + 16];
    std::fs::File::open(folder.join(JOURNAL_FILE)).ok()?.read_exact(&mut line).ok()?;
    u64::from_str_radix(std::str::from_utf8(&line).ok()?.strip_prefix(FOR)?, 16).ok()
}

/// Empty a journal, in place (see [`Journal::start`]). A folder with no journal is left alone. It still
/// says which version of the project's file it was for: see [`under_other_paths`].
pub fn clear_journal(folder: &Path) -> Result<(), DawError> {
    let (path, begun) = (folder.join(JOURNAL_FILE), begun_for(folder));
    match OpenOptions::new().write(true).truncate(true).open(&path) {
        Ok(mut f) => {
            if let Some(print) = begun {
                let _ = f.write_all(format!("{FOR}{print:016x}\n").as_bytes());
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(DawError::new(Code::JournalOff, format!("clearing {}: {e}", path.display()))),
    }
}

/// Move the journal aside, into the folder `into`, instead of replaying it. Never deletes it.
pub fn set_journal_aside(folder: &Path, into: &Path) -> Result<PathBuf, DawError> {
    let from = folder.join(JOURNAL_FILE);
    for n in 1..1000 {
        let to = into.join(format!("journal-set-aside-{n}.log"));
        if !to.exists() {
            return std::fs::rename(&from, &to)
                .map(|()| to)
                .map_err(|e| DawError::new(Code::ProjectSaveFailed, format!("moving {}: {e}", from.display())));
        }
    }
    Err(DawError::new(Code::ProjectSaveFailed, "too many set-aside journals; remove some"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = crucible_diagnostics::test_folder(&format!("project-test-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// D-060: a track from before format 11 says what kind it was; that is read and forgotten, and
    /// an instrument with an audio clip on one track is a valid project.
    #[test]
    fn an_old_track_kind_is_ignored() {
        let old = r#"{"id":1,"name":"Keys","kind":"instrument","gain_db":0.0,"pan":0.0,"mute":false,"solo":false}"#;
        let t: Track = serde_json::from_str(old).unwrap();
        assert_eq!((t.id, t.name.as_str()), (1, "Keys"));
        assert!(!serde_json::to_string(&t).unwrap().contains("kind"), "not written again");
        let mut p = Project::default();
        let id = p.add_track("Keys".into());
        p.tracks[0].instrument = Some(Instrument { class_id: "ABCD".into(), name: "Synth".into(), vendor: "Me".into(), version: String::new(), state: None });
        p.add_clip(Clip { id: p.next_clip_id, track: id, name: "Gtr".into(), start: 0, length: PPQ, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, mute: false, content: Content::Audio { source: "C:/a.wav".into(), source_length: PPQ, frames: 0, rate: 0 } });
        p.add_clip(Clip { id: p.next_clip_id, track: id, name: "Notes".into(), start: 0, length: PPQ, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, mute: false, content: Content::Midi { notes: Vec::new() } });
        p.validate().unwrap();
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = temp("roundtrip");
        let mut p = Project { name: "Song".into(), ..Default::default() };
        p.add_track("Piano".into());
        p.tracks[0].pan = -0.5;
        let file = save(&p, &dir, &States::new()).unwrap();
        assert_eq!(file, dir.join("Song.crucible"));
        assert!(!dir.join("Song.crucible.tmp").exists());
        assert_eq!(load(&dir).unwrap().project, p, "by its folder");
        let back = load(&file).unwrap();
        assert!(back.project == p && back.file == file && !back.old_layout && back.states.is_empty(), "by its file");
        save(&p, &dir, &States::new()).unwrap(); // overwrite in place
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-046: the file is the project. Plugin settings travel inside it, byte for byte; renaming
    /// the file renames the project; a folder with several projects opens the one asked for.
    #[test]
    fn one_file_holds_the_project_and_its_plugin_settings() {
        let dir = temp("onefile");
        let mut p = Project { name: "Song".into(), ..Default::default() };
        p.add_track("Keys".into());
        let mut states = States::new();
        states.insert("track-1.vststate".into(), (0..=255u8).chain([0, 255, 7]).collect());
        states.insert("track-2.vststate".into(), Vec::new());
        states.insert("track-3.vststate".into(), vec![1]);
        states.insert("track-4.vststate".into(), vec![1, 2]);
        let file = save(&p, &dir, &states).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("{\n") && text.contains("\"name\": \"Song\""), "readable JSON");
        assert_eq!(load(&file).unwrap().states, states, "settings come back byte for byte");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing else is written beside it");

        let renamed = dir.join("Song v2.crucible");
        std::fs::rename(&file, &renamed).unwrap();
        assert_eq!(load(&dir).unwrap().project.name, "Song v2", "the file's name is the project's name");
        save(&p, &dir, &States::new()).unwrap();
        assert_eq!(load(&dir).unwrap_err().code, Code::ProjectReadFailed, "two projects in a folder named after neither: say which");
        assert_eq!(load(&renamed).unwrap().project.name, "Song v2");

        let a = side_dir(&file).unwrap();
        assert_eq!(side_dir(&file).unwrap(), a, "the working folder of a file is always the same one");
        assert_ne!(side_dir(&renamed).unwrap(), a, "and never shared with another file");
        assert!(a.join(SIDE_NOTE).is_file());
        for d in [a, side_dir(&renamed).unwrap()] {
            let _ = std::fs::remove_dir_all(d);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The settings inside a project's file are written out under the names it gives them. Such a
    /// name may not lead anywhere else: a project from someone else could have put its own bytes
    /// anywhere on the disk, just by being opened.
    #[test]
    fn settings_under_a_path_are_refused() {
        let dir = temp("sneaky");
        let mut p = Project { name: "Song".into(), ..Default::default() };
        p.add_track("Keys".into());
        let states: States = [("track-1.vststate".to_string(), vec![1u8, 2, 3])].into();
        let file = save(&p, &dir, &states).unwrap();
        let good = std::fs::read_to_string(&file).unwrap();
        for name in [r"..\\..\\x.dll", "../x", "C:/x.exe", r"C:\\x", "/etc/x", "..", ".", "", "a/b", "NUL"] {
            std::fs::write(&file, good.replace("track-1.vststate", name)).unwrap();
            assert!(load(&file).is_err(), "'{name}' was taken");
        }
        std::fs::write(&file, &good).unwrap();
        assert_eq!(load(&file).unwrap().states, states);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-046: a folder from before format 8 still opens, settings and all, and its old files are
    /// moved aside, not deleted, once it has been saved as one file.
    #[test]
    fn an_old_folder_opens_and_is_tidied_after_saving() {
        let dir = temp("oldlayout");
        std::fs::create_dir_all(dir.join(STATE_DIR)).unwrap();
        std::fs::create_dir_all(dir.join("cache").join("peaks")).unwrap();
        std::fs::create_dir_all(dir.join("audio")).unwrap();
        let mut p = Project { name: "Old".into(), format: 7, ..Default::default() };
        p.add_track("Keys".into());
        p.tracks[0].instrument = Some(Instrument { class_id: "AB".into(), name: "Synth".into(), vendor: "V".into(), version: String::new(), state: Some("track-1.vststate".into()) });
        std::fs::write(dir.join(PROJECT_FILE), serde_json::to_string_pretty(&p).unwrap()).unwrap();
        std::fs::write(dir.join(STATE_DIR).join("track-1.vststate"), [9u8, 8, 7]).unwrap();
        std::fs::write(dir.join(JOURNAL_FILE), "").unwrap();
        std::fs::write(dir.join("audio").join("a.wav"), "x").unwrap();

        let old = load(&dir).unwrap();
        assert!(old.old_layout && old.file == dir.join(PROJECT_FILE) && old.project.format == FORMAT);
        assert_eq!(old.states.get("track-1.vststate"), Some(&vec![9u8, 8, 7]));
        assert_eq!(load(&dir.join(PROJECT_FILE)).unwrap().project.name, "Old", "the old file's own path still opens it");

        let file = save(&old.project, &dir, &old.states).unwrap();
        assert!(retire_old_layout(&dir).is_empty());
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["Old.crucible", "audio", OLD_LAYOUT_DIR], "one file, its audio, and the old files kept aside");
        assert!(dir.join(OLD_LAYOUT_DIR).join(PROJECT_FILE).is_file() && dir.join(OLD_LAYOUT_DIR).join(STATE_DIR).join("track-1.vststate").is_file());
        let new = load(&dir).unwrap();
        assert!(!new.old_layout && new.file == file && new.states == old.states && new.project == old.project);
        assert!(retire_old_layout(&dir).is_empty(), "nothing left to move the second time");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-049: audio is used where it is. A file inside the project's folder is written relative
    /// to it, so the folder moves whole; one elsewhere is written in full. Before format 9 a
    /// file was a name in the `audio` folder.
    #[test]
    fn audio_files_are_linked_relative_inside_the_folder_and_full_outside() {
        let dir = std::path::absolute(temp("linked")).unwrap();
        let outside = std::path::absolute(temp("linked-elsewhere")).unwrap().join("drums.wav");
        let inside = dir.join("takes").join("take 1.wav");
        let mut p = Project { name: "Song".into(), ..Default::default() };
        let t = p.add_track("Audio".into());
        for (n, f) in [&inside, &outside].iter().enumerate() {
            let content = Content::Audio { source: f.to_string_lossy().into_owned(), source_length: 10, frames: 480, rate: 48_000 };
            p.add_clip(Clip { id: 0, track: t, name: format!("c{n}"), start: 0, length: 10, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, mute: false, content });
        }
        p.next_effect_id = 2;
        p.tracks[0].effects.push(Effect { id: 1, kind: "ir".into(), bypass: false, params: Default::default(), file: Some(outside.to_string_lossy().into_owned()), rate: 0 });
        let file = save(&p, &dir, &States::new()).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"source\": \"takes/take 1.wav\""), "inside: relative, with /\n{text}");
        assert!(text.contains(&serde_json::to_string(&outside.to_string_lossy()).unwrap()), "outside: in full");
        assert_eq!(load(&file).unwrap().project, p, "comes back as full paths");
        assert_eq!(audio_files(&p).len(), 2, "each file once");

        // The folder moved somewhere else whole: the file inside it is found there.
        let moved = std::path::absolute(temp("linked-moved")).unwrap();
        std::fs::rename(&dir, &moved).unwrap();
        let back = load(&moved).unwrap().project;
        let Content::Audio { source, .. } = &back.clips[0].content else { panic!() };
        assert_eq!(Path::new(source), moved.join("takes").join("take 1.wav"));

        // Format 8 and before: names in the audio folder.
        let mut old = serde_json::to_value(&p).unwrap();
        old["format"] = 8.into();
        old["clips"][0]["content"]["source"] = "a.wav".into();
        std::fs::write(moved.join("Song.crucible"), old.to_string()).unwrap();
        let back = load(&moved).unwrap().project;
        let Content::Audio { source, .. } = &back.clips[0].content else { panic!() };
        assert_eq!(Path::new(source), moved.join("audio").join("a.wav"));
        let _ = std::fs::remove_dir_all(&moved);
    }

    #[test]
    fn clips_round_trip_and_format_1_still_opens() {
        let dir = temp("clips");
        let mut p = Project::default();
        let t = p.add_track("Keys".into());
        let notes = vec![Note { pitch: 60, start: 0, length: PPQ, velocity: 100 }];
        let clip = Clip { id: 0, track: t, name: "A".into(), start: 4 * PPQ, length: 8 * PPQ, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, mute: false, content: Content::Midi { notes } };
        p.check_clip(&clip).unwrap();
        p.add_clip(clip);
        save(&p, &dir, &States::new()).unwrap();
        assert_eq!(load(&dir).unwrap().project, p);

        // An audio clip may go on the same track (D-060); one on a track that is not there may not.
        let audio = Content::Audio { source: "x.wav".into(), source_length: 10, frames: 0, rate: 0 };
        let bad = Clip { id: 9, track: t, name: "x".into(), start: 0, length: 10, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, mute: false, content: audio };
        p.check_clip(&bad).unwrap();
        assert!(p.check_clip(&Clip { track: t + 1, ..bad }).unwrap_err().contains("does not exist"));

        let old_dir = temp("format1");
        std::fs::create_dir_all(&old_dir).unwrap();
        let old = r#"{"format":1,"name":"Old","sample_rate":48000,"tempo_bpm":120.0,"time_signature":[4,4],"master_gain_db":0.0,"tracks":[],"next_track_id":1}"#;
        std::fs::write(old_dir.join(PROJECT_FILE), old).unwrap();
        let p1 = load(&old_dir).unwrap().project;
        assert!(p1.clips.is_empty() && p1.next_clip_id == 1 && p1.name == "Old");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&old_dir);
    }

    /// D-050: a file from before format 10 counted 960 ticks a beat. Every tick in it is scaled
    /// up on reading, so it opens with everything where it was.
    #[test]
    fn a_format_9_file_opens_with_everything_where_it_was() {
        let dir = temp("format9");
        let mut p = Project::default();
        let (keys, gtr) = (p.add_track("Keys".into()), p.add_track("Gtr".into()));
        let notes = vec![Note { pitch: 60, start: 240, length: 960, velocity: 100 }];
        p.add_clip(Clip { id: 0, track: keys, name: "A".into(), start: 3_840, length: 7_680, offset: 480, gain_db: 0.0, fade_in: 0, fade_out: 0, mute: false, content: Content::Midi { notes } });
        let audio = Content::Audio { source: "x.wav".into(), source_length: 1_920, frames: 48_000, rate: 48_000 };
        p.add_clip(Clip { id: 0, track: gtr, name: "B".into(), start: 960, length: 1_440, offset: 120, gain_db: 0.0, fade_in: 96, fade_out: 192, mute: false, content: audio });
        p.end = 9_600;
        let mut v = serde_json::to_value(&p).unwrap();
        v["format"] = 9.into();
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Old.crucible");
        std::fs::write(&file, v.to_string()).unwrap();
        let q = load(&file).unwrap().project;
        let k = PPQ / OLD_PPQ;
        assert_eq!((q.format, q.end), (FORMAT, 9_600 * k));
        let (a, b) = (&q.clips[0], &q.clips[1]);
        assert_eq!((a.start, a.length, a.offset), (3_840 * k, 7_680 * k, 480 * k));
        let Content::Midi { notes } = &a.content else { panic!("MIDI") };
        assert_eq!((notes[0].start, notes[0].length), (240 * k, 960 * k));
        assert_eq!((b.start, b.length, b.offset, b.fade_in, b.fade_out), (960 * k, 1_440 * k, 120 * k, 96 * k, 192 * k));
        let Content::Audio { source_length, frames, .. } = &b.content else { panic!("audio") };
        assert_eq!((*source_length, *frames), (1_920 * k, 48_000), "frames are frames, not ticks");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Q35: a muted clip is one after opening too; one that is not says nothing about it, and neither did
    /// any file from before format 12.
    #[test]
    fn a_muted_clip_survives_saving() {
        let dir = temp("muted");
        let mut p = Project { name: "Song".into(), ..Default::default() };
        let track = p.add_track("Keys".into());
        let clip = |mute| Clip { id: 0, track, name: "A".into(), start: 0, length: PPQ, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, mute, content: Content::Midi { notes: Vec::new() } };
        assert!(!serde_json::to_string(&clip(false)).unwrap().contains("mute"));
        p.add_clip(clip(true));
        p.add_clip(clip(false));
        let file = save(&p, &dir, &States::new()).unwrap();
        assert_eq!(load(&file).unwrap().project, p);
        let text = std::fs::read_to_string(&file).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!((v["format"].as_u64(), v["clips"][0]["mute"].as_bool(), v["clips"][1].get("mute")), (Some(12), Some(true), None));

        v["format"] = 11.into();
        v["clips"][0].as_object_mut().unwrap().remove("mute");
        std::fs::write(&file, v.to_string()).unwrap();
        let old = load(&file).unwrap().project;
        assert!(old.clips.len() == 2 && old.clips.iter().all(|c| !c.mute) && old.format == FORMAT);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frames_at_is_the_exact_ratio_rounded_up() {
        assert_eq!(frames_at(44_100, 44_100, 48_000), 48_000);
        assert_eq!(frames_at(147, 44_100, 48_000), 160, "exact: no float error rounds it up to 161");
        assert_eq!(frames_at(148, 44_100, 48_000), 162);
        assert_eq!((frames_at(5, 0, 48_000), frames_at(5, 48_000, 48_000)), (5, 5));
    }

    #[test]
    fn refuses_what_is_no_project_a_newer_format_and_damage() {
        let dir = temp("foreign");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        assert_eq!(save(&Project::default(), &dir.join("notes.txt"), &States::new()).unwrap_err().code, Code::ProjectSaveFailed, "not a folder");
        assert_eq!(load(&dir).unwrap_err().code, Code::ProjectReadFailed, "no project in the folder");

        let file = dir.join("X.crucible");
        std::fs::write(&file, r#"{"format": 99}"#).unwrap();
        assert_eq!(load(&dir).unwrap_err().code, Code::ProjectTooNew);
        std::fs::write(&file, "{ not json").unwrap();
        assert_eq!(load(&dir).unwrap_err().code, Code::ProjectReadFailed);

        let mut bad = Project::default();
        bad.add_track("A".into());
        bad.next_track_id = 1;
        std::fs::write(&file, serde_json::to_string(&bad).unwrap()).unwrap();
        let e = load(&dir).unwrap_err();
        assert!(e.code == Code::ProjectReadFailed && e.message.contains("next_track_id"), "{e}");

        let mut damaged = serde_json::to_value(Project::default()).unwrap();
        damaged["plugin_states"] = serde_json::json!({ "track-1.vststate": "not base64!" });
        std::fs::write(&file, damaged.to_string()).unwrap();
        let e = load(&dir).unwrap_err();
        assert!(e.code == Code::ProjectReadFailed && e.message.contains("damaged"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Another computer saved the same file on a network share: told by what the file holds, not
    /// by a new time on it (a backup or a sync program does that).
    #[test]
    fn a_file_saved_by_somebody_else_is_noticed() {
        let dir = temp("stamp");
        let p = Project { name: "Song".into(), ..Default::default() };
        let file = save(&p, &dir, &States::new()).unwrap();
        let mine = load(&file).unwrap().stamp;
        assert_eq!(write(&p, &file, &States::new()).unwrap().print, mine.print, "the same project gives the same print");
        assert!(!mine.outdated(&file), "written again as it was");
        write(&Project { tempo_bpm: 90.0, ..p }, &file, &States::new()).unwrap();
        assert!(mine.outdated(&file) && !load(&file).unwrap().stamp.outdated(&file));
        std::fs::remove_file(&file).unwrap();
        assert!(!mine.outdated(&file), "one that is gone is nobody's work");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_appends_clears_and_sets_aside() {
        let dir = temp("journal");
        std::fs::create_dir_all(&dir).unwrap();
        let journal_is_for = |dir: &Path| read_journal(dir).unwrap().print;
        let mut j = Journal::open(&dir, 7).unwrap();
        j.append("track.add --name A").unwrap();
        j.append("track.gain --track #1 --db -6").unwrap();
        drop(j);
        assert_eq!((pending_journal(&dir).len(), journal_is_for(&dir)), (2, Some(7)));
        drop(Journal::open(&dir, 8).unwrap());
        assert_eq!((pending_journal(&dir).len(), journal_is_for(&dir)), (2, Some(7)), "gone on with, it still belongs to the version it began on");
        let aside = set_journal_aside(&dir, &dir).unwrap();
        assert!(aside.exists() && pending_journal(&dir).is_empty() && journal_is_for(&dir).is_none());
        Journal::open(&dir, 9).unwrap().append("x").unwrap();
        clear_journal(&dir).unwrap();
        assert_eq!((pending_journal(&dir).len(), journal_is_for(&dir)), (0, Some(9)));
        std::fs::write(dir.join(JOURNAL_FILE), "track.add --name B\n").unwrap();
        assert_eq!((pending_journal(&dir).len(), journal_is_for(&dir)), (1, None), "one from before 2026-12-23 does not say");
        drop(Journal::open(&dir, 10).unwrap());
        assert_eq!((pending_journal(&dir).len(), journal_is_for(&dir)), (1, Some(10)));
        drop(Journal::start(&dir, 11).unwrap());
        assert_eq!((pending_journal(&dir).len(), journal_is_for(&dir)), (0, Some(11)));
        clear_journal(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A power cut leaves bytes that are no text, or half a line. (Until 2026-12-28 one such byte made
    /// the whole journal count as empty, and the next save emptied it.)
    #[test]
    fn a_damaged_journal_is_read_as_far_as_it_goes() {
        let dir = temp("journal-damaged");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(JOURNAL_FILE);
        std::fs::write(&file, b"!for 000000000000002a\ntrack.add --name A\ntrack.add --name \xE4\xBD\ntrack.gain --track #1 --db -12\n").unwrap();
        let left = read_journal(&dir).unwrap();
        assert_eq!((left.print, left.changes(), left.cut), (Some(42), 3, false));
        assert_eq!((left.lines[0].as_str(), left.lines[2].as_str()), ("track.add --name A", "track.gain --track #1 --db -12"));
        // Cut off: it is not the command it looks like. What is written next gets a line of its own.
        std::fs::write(&file, "track.add --name A\ntrack.gain --track #1 --db -1").unwrap();
        assert_eq!(read_journal(&dir).unwrap().lines[1], "!cut off: track.gain --track #1 --db -1");
        Journal::open(&dir, 7).unwrap().append("track.add --name B").unwrap();
        assert_eq!(read_journal(&dir).unwrap().lines, ["track.add --name A", "!cut off: track.gain --track #1 --db -1", "track.add --name B"]);
        // Of a take only what was being written is lost.
        for (cut, left) in [("!take 0 1 5:144:60:90,9:128:6", Some("!take 0 1 5:144:60:90,")), ("!take 0 1 5:144", None), ("!take 0", None), ("!take end", Some("!take end"))] {
            std::fs::write(&file, format!("!for 2a\n!take 0 1 2:144:50:90,\n{cut}")).unwrap();
            Journal::open(&dir, 7).unwrap().append("track.add --name B").unwrap();
            let lines = std::iter::once("!take 0 1 2:144:50:90,").chain(left).chain(["track.add --name B"]).collect::<Vec<_>>();
            let now = read_journal(&dir).unwrap();
            assert_eq!((now.lines, now.print), (lines.into_iter().map(String::from).collect(), Some(42)), "{cut}");
        }
        // In use, or not to be read for another reason: an error, not an empty journal.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(read_journal(&dir).is_err() && Journal::open(&dir, 7).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(read_journal(&dir).unwrap().lines.is_empty(), "none there is an empty one");
    }

    /// The last ten versions, and the last one of each day for two weeks; each opens as what it was,
    /// with the recordings in the project's folder found.
    #[test]
    fn older_versions_are_kept_and_open() {
        let dir = std::path::absolute(temp("versions")).unwrap();
        let mut p = Project { name: "Song".into(), ..Default::default() };
        let t = p.add_track("Audio".into());
        let take = dir.join("takes").join("one.wav").to_string_lossy().into_owned();
        p.add_clip(Clip { id: 0, track: t, name: "c".into(), start: 0, length: 10, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, mute: false, content: Content::Audio { source: take, source_length: 10, frames: 480, rate: 48_000 } });
        let file = file_in(&dir, "Song");
        let side = side_dir(&file).unwrap();
        for tempo in 100..112 {
            p.tempo_bpm = f64::from(tempo);
            keep_version(&file, &side).unwrap();
            write(&p, &file, &States::new()).unwrap();
            write(&p, &file, &States::new()).unwrap(); // saved twice: one version
        }
        keep_version(&file, &side).unwrap();
        keep_version(&file, &side).unwrap();
        let kept = versions(&side);
        let tempos: Vec<f64> = kept.iter().map(|v| load(&v.file).unwrap().project.tempo_bpm).collect();
        assert_eq!(tempos, (102..112).rev().map(f64::from).collect::<Vec<_>>(), "the last ten, the newest first");
        let newest = load(&kept[0].file).unwrap();
        assert_eq!(newest.project, p, "its name and its recording's full path are the project's");
        assert_eq!(version_of(&kept[0].file), Some(file.clone()));
        assert!(version_of(&file).is_none());

        // Ten of today, then three a day over the last twenty days.
        let now = kept[0].saved / 86_400 * 86_400 + 100_000;
        for v in kept {
            std::fs::remove_file(v.file).unwrap();
        }
        let at = |unix: u64| side.join(VERSIONS_DIR).join(format!("{unix}.{EXTENSION}"));
        for n in 0..10 {
            std::fs::write(at(now + n), "today").unwrap();
        }
        for (day, hour) in (1..20).flat_map(|d| [2, 10, 20].map(|h| (d, h))) {
            std::fs::write(at(now / 86_400 * 86_400 - day * 86_400 + hour * 3600), "old").unwrap();
        }
        keep_version(&file, &side).unwrap();
        let left: Vec<u64> = versions(&side).iter().map(|v| v.saved).collect();
        assert_eq!(left.iter().filter(|s| **s >= now).count(), 10);
        let days: Vec<u64> = left.iter().filter(|s| **s < now).map(|s| (s % 86_400) / 3600).collect();
        assert!((12..=15).contains(&days.len()) && days.iter().all(|h| *h == 20), "{days:?}");
        let _ = std::fs::remove_dir_all(&side);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A share that is reached another way, a stick with another letter, a folder moved after the crash:
    /// the journal is found by the version it was made on. A copy never gets the original's.
    #[test]
    fn a_journal_is_found_under_another_path() {
        let (a, b) = (temp("path-a"), temp("path-b"));
        let p = Project { name: "Song".into(), tempo_bpm: 87.125, ..Default::default() };
        let file = save(&p, &a, &States::new()).unwrap();
        let print = load(&file).unwrap().stamp.print;
        let side = side_dir(&file).unwrap();
        Journal::start(&side, print).unwrap().append("track.add --name New").unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let other = b.join("Song.crucible");
        std::fs::copy(&file, &other).unwrap();
        assert!(under_other_paths(&other, print).is_empty(), "a copy: the original is still there");
        std::fs::remove_file(&file).unwrap();
        let found = under_other_paths(&other, print);
        assert!(found.len() == 1 && found[0].dir == side && !found[0].sure, "moved: {found:?}");
        assert!(under_other_paths(&other, print ^ 1).is_empty(), "and saved since");
        let new = side_dir(&other).unwrap();
        assert!(left_for(&found[0], &other, &new));
        bring_journal(&found[0], &new).unwrap();
        assert_eq!(read_journal(&new).unwrap().lines, ["track.add --name New"]);
        // It is in both now, and offered here once; to a song of another name not at all any more.
        assert!(!pending_journal(&side).is_empty() && !left_for(&found[0], &other, &new));
        assert!(!left_for(&found[0], &b.join("Another.crucible"), &a) && left_for(&found[0], &b.join("more/Song.crucible"), &a));
        clear_journal(&side).unwrap();
        assert!(!left_for(&under_other_paths(&other, print)[0], &other, &a), "nothing in it");
        for d in [&side, &new, &a, &b] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// A save fails at any one of its steps: the old file is whole, nothing is left beside it, and the
    /// next save works. Another program that holds the file for a moment does not make it fail.
    #[test]
    fn a_save_that_fails_leaves_the_old_file() {
        use crucible_diagnostics::files::faults;
        let dir = temp("faults");
        let old = Project { name: "Song".into(), ..Default::default() };
        let new = Project { tempo_bpm: 90.0, ..old.clone() };
        let file = save(&old, &dir, &States::new()).unwrap();
        faults::start(0, 0);
        write(&old, &file, &States::new()).unwrap();
        let steps = faults::stop();
        assert!(steps.len() >= 5, "{steps:?}");
        for (n, step) in steps.iter().enumerate() {
            for error in [112, 5, 3] {
                faults::start(n + 1, error);
                let e = write(&new, &file, &States::new()).unwrap_err();
                faults::stop();
                assert!(e.code == Code::ProjectSaveFailed && e.message.contains(&format!("os error {error}")), "{step}: {e}");
                assert_eq!(load(&file).unwrap().project, old, "{step}, error {error}");
                assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "{step} left something");
            }
        }
        write(&new, &file, &States::new()).unwrap();
        assert_eq!(load(&file).unwrap().project, new);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The least a damaged file can do is to be refused in words: never a panic, never a project that
    /// breaks the first command run on it. Every kind of file there has been, damaged in every way that a
    /// failing stick, a sync program or a hand can think of. (CRUCIBLE_CHAOS=<many> for a long run.)
    #[test]
    fn damaged_files_are_refused_or_open_whole() {
        let dir = temp("fuzz");
        std::fs::create_dir_all(&dir).unwrap();
        let mut p = Project { name: "Song".into(), end: 40 * PPQ, ..Default::default() };
        let t = p.add_track("Keys".into());
        p.tracks[0].instrument = Some(Instrument { class_id: "AB".into(), name: "Synth".into(), vendor: "V".into(), version: "1".into(), state: Some("track-1.vststate".into()) });
        (p.tracks[0].sound_in, p.tracks[0].input, p.tracks[0].input_channel) = (vec![1, 2], Some("Axiom".into()), 3);
        p.tracks[0].effects.push(Effect { id: 1, kind: "ir".into(), bypass: false, params: [("mix".to_string(), 40.0)].into(), file: Some("C:/ir/hall.wav".into()), rate: 48_000 });
        p.next_effect_id = 2;
        let notes = vec![Note { pitch: 60, start: 0, length: PPQ, velocity: 100 }; 3];
        for (n, content) in [Content::Midi { notes }, Content::Audio { source: "C:/take.wav".into(), source_length: 8 * PPQ, frames: 96_000, rate: 48_000 }].into_iter().enumerate() {
            p.add_clip(Clip { id: 0, track: t, name: format!("c{n}"), start: n as i64 * PPQ, length: 4 * PPQ, offset: PPQ, gain_db: -1.5, fade_in: n as i64 * 7, fade_out: n as i64 * 9, mute: n == 1, content });
        }
        p.validate().unwrap();
        let states: States = [("track-1.vststate".to_string(), (0..90u8).collect())].into();
        let file = save(&p, &dir, &states).unwrap();
        let whole = std::fs::read(&file).unwrap();
        // Every format there has been reads the same names, less one or another of them.
        let old = [1, 6, 7, 9, 10, 11].map(|format| {
            let mut v: serde_json::Value = serde_json::from_slice(&whole).unwrap();
            v["format"] = format.into();
            if format == 1 {
                v.as_object_mut().unwrap().retain(|k, _| k != "clips" && k != "next_clip_id");
            }
            serde_json::to_vec(&v).unwrap()
        });
        let kinds: Vec<Vec<u8>> = std::iter::once(whole).chain(old).collect();
        let many = std::env::var("CRUCIBLE_CHAOS").ok().and_then(|n| n.parse::<u64>().ok()).unwrap_or(1) * 600;
        let (mut opened, mut refused) = (0, 0);
        for seed in 1..=many {
            let mut r = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut roll = |n: usize| {
                r ^= r << 13;
                r ^= r >> 7;
                r ^= r << 17;
                ((r >> 11) % n.max(1) as u64) as usize
            };
            let mut b = kinds[roll(kinds.len())].clone();
            for _ in 0..1 + roll(3) {
                let at = roll(b.len());
                // (Mostly the last kind: a file cut to pieces is refused at once, and one in twenty that opens is little.)
                match roll(12) {
                    0 => b.truncate(at),
                    1 => b[at] = roll(256) as u8,
                    2 => drop(b.drain(at..(at + roll(60)).min(b.len()))),
                    3 => { let piece = b[at..(at + roll(200)).min(b.len())].to_vec(); drop(b.splice(at..at, piece)) }
                    _ => {
                        // A number, or a whole value, for another.
                        let Some(n) = b[at..].iter().position(u8::is_ascii_digit) else { continue };
                        let end = b[at + n..].iter().position(|c| !c.is_ascii_digit()).map_or(b.len(), |e| at + n + e);
                        let new = ["0", "-1", "9223372036854775807", "4294967295", "4294967296", "1e308", "-1e308", "1e999", "null", "\"x\"", "[]", "0.5", "65535", "{}"][roll(14)];
                        drop(b.splice(at + n..end, new.bytes()));
                    }
                }
                if b.is_empty() {
                    break;
                }
            }
            std::fs::write(&file, &b).unwrap();
            match load(&file) {
                Err(e) => {
                    refused += 1;
                    assert!(matches!(e.code, Code::ProjectReadFailed | Code::ProjectTooNew), "seed {seed}: {e}");
                }
                Ok(l) => {
                    opened += 1;
                    // What was accepted can be worked with, saved, and opened again as the same.
                    l.project.validate().unwrap_or_else(|e| panic!("seed {seed}: {e}"));
                    let mut q = l.project.clone();
                    q.add_track("More".into());
                    q.validate().unwrap_or_else(|e| panic!("seed {seed}: {e}"));
                    let again = dir.join("Again.crucible");
                    write(&l.project, &again, &l.states).unwrap();
                    let back = load(&again).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
                    assert!(back.project == Project { name: "Again".into(), ..l.project } && back.states == l.states, "seed {seed}: saved and opened, it is another project");
                }
            }
            assert_eq!(std::fs::read(&file).unwrap(), b, "seed {seed}: reading changed it");
        }
        assert!(opened > many / 20 && refused > many / 20, "{opened} opened, {refused} refused: this tests little");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
