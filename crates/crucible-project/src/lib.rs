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
//! cache and the plugins' settings as loose files. Losing them loses nothing that was saved.
//!
//! Before format 8 a project was a folder holding `project.json`, `journal.log`, `plugin-state/`
//! and `cache/`. Such a folder still opens; its first save writes the one file and moves the old
//! files into [`OLD_LAYOUT_DIR`] there.
//!
//! Rules this file keeps:
//! - **Plain data.** `Project` is a struct of values. No behaviour beyond small helpers; the
//!   engine's commands are the only code that changes it.
//! - **Atomic save.** Write a temporary file, flush it to disk, rename it over the old one. A
//!   crash mid-save leaves the previous save intact.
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

use crucible_diagnostics::{Code, DawError};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::Write;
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
pub const FORMAT: u32 = 10;
/// A project file's extension.
pub const EXTENSION: &str = "crucible";
/// Folder for plugin settings as loose files, one per instrument: in the working folder
/// ([`side_dir`]) since format 8, in the project folder before.
pub const STATE_DIR: &str = "plugin-state";
/// The project file of the layout before format 8.
pub const PROJECT_FILE: &str = "project.json";
pub const JOURNAL_FILE: &str = "journal.log";
/// Where the first save in the new layout moves an old layout's files, inside the project folder.
pub const OLD_LAYOUT_DIR: &str = "before one-file projects";
const STATES_KEY: &str = "plugin_states";
const SIDE_NOTE: &str = "which project.txt";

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
    pub content: Content,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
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
pub struct Track {
    pub id: u32,
    pub name: String,
    pub kind: TrackKind,
    pub gain_db: f64,
    /// -1.0 is full left, 0.0 centre, 1.0 full right.
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
    /// Insert effects, processed in order before the track's gain and pan.
    #[serde(default)]
    pub effects: Vec<Effect>,
    /// The plugin that makes an instrument track's sound (D-044). `None`: none chosen yet.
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
    /// Which of the audio interface's inputs an audio track hears live and will record (D-057),
    /// numbered from 1: one (a guitar or a microphone, heard in the middle) or two (left and right).
    /// Empty: none, the track plays its clips only. Older builds ignore it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sound_in: Vec<u16>,
}

fn is_zero(v: &u8) -> bool {
    *v == 0
}

impl Track {
    /// The inputs an audio track hears (D-057), numbered from 1, as (left, right): the same one twice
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

/// A plugin on an instrument track. The class id is the plugin's identity on every machine; the
/// name, vendor and version are kept so a machine that lacks the plugin can say what is missing.
/// Never a path: each machine finds the plugin through its own scan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instrument {
    pub class_id: String,
    pub name: String,
    pub vendor: String,
    #[serde(default)]
    pub version: String,
    /// The plugin's settings as of the last save: a file name in the project's `plugin-state`
    /// folder. The plugin's own format; Crucible never looks inside.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackKind {
    Audio,
    Instrument,
}

impl TrackKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TrackKind::Audio => "audio",
            TrackKind::Instrument => "instrument",
        }
    }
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
    pub fn add_track(&mut self, name: String, kind: TrackKind) -> u32 {
        let id = self.next_track_id;
        self.next_track_id += 1;
        self.tracks.push(Track { id, name, kind, gain_db: 0.0, pan: 0.0, mute: false, solo: false, effects: Vec::new(), instrument: None, input: None, input_channel: 0, sound_in: Vec::new() });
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
        let Some(t) = self.track_index(c.track).map(|i| &self.tracks[i]) else {
            return Err(format!("clip #{} is on track #{}, which does not exist", c.id, c.track));
        };
        if c.is_audio() != (t.kind == TrackKind::Audio) {
            let what = if c.is_audio() { "an audio clip" } else { "a MIDI clip" };
            return Err(format!("{what} cannot go on the {} track '{}'", t.kind.as_str(), t.name));
        }
        if c.start < 0 {
            return Err(format!("clip #{} would start before bar 1", c.id));
        }
        if c.length <= 0 {
            return Err(format!("clip #{} would have no length", c.id));
        }
        if c.offset < 0 {
            return Err(format!("clip #{} would start before its content begins", c.id));
        }
        if !c.gain_db.is_finite() {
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
                .find(|n| n.pitch > 127 || !(1..=127).contains(&n.velocity) || n.length <= 0 || n.start < 0)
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
        if !self.master_gain_db.is_finite() {
            return Err("master gain is not a number".into());
        }
        let mut ids = std::collections::HashSet::new();
        for t in &self.tracks {
            if !ids.insert(t.id) {
                return Err(format!("track id {} is used twice", t.id));
            }
            if t.id >= self.next_track_id {
                return Err(format!("track id {} is not below next_track_id {}", t.id, self.next_track_id));
            }
            if !t.gain_db.is_finite() || !(-1.0..=1.0).contains(&t.pan) {
                return Err(format!("track {} has an invalid gain or pan", t.id));
            }
            if t.instrument.is_some() && t.kind != TrackKind::Instrument {
                return Err(format!("track {} is an audio track but has an instrument", t.id));
            }
            if t.input_channel > 16 {
                return Err(format!("track {} listens to MIDI channel {}, which does not exist", t.id, t.input_channel));
            }
            if let Some(f) = t.instrument.as_ref().and_then(|i| i.state.as_ref())
                && (f.is_empty() || f.contains(['/', '\\', ':']) || f.starts_with('.'))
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
}

/// Plugin settings by name (`track-3.vststate`): each plugin's own bytes, never looked into.
pub type States = std::collections::BTreeMap<String, Vec<u8>>;

fn is_project_file(p: &Path) -> bool {
    p.extension().is_some_and(|x| x.eq_ignore_ascii_case(EXTENSION))
}

/// The project files (`*.crucible`) in a folder.
fn project_files(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file() && is_project_file(p)).collect();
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

/// The folder a project file is in: its audio lives in `audio` there.
pub fn project_folder(path: &Path) -> PathBuf {
    if path.is_dir() { path.to_path_buf() } else { path.parent().map(Path::to_path_buf).unwrap_or_default() }
}

/// Where a project's file goes in a folder: `<name>.crucible`.
pub fn file_in(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{name}.{EXTENSION}"))
}

/// A number naming a path, the same for `C:\A` and `c:/a`: FNV-1a, written out, so it never
/// changes between versions of Rust or of Crucible. Names working folders and cache files.
pub fn path_key(path: &Path) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in path.to_string_lossy().to_lowercase().replace('\\', "/").bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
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
/// waveform cache and its plugins' settings as loose files. `<per-user folder>/projects/<key>`,
/// where the key is made from the project file's full path, so a copy of a project made in the
/// file manager never shares it. `None` on a system with no per-user folder.
pub fn side_dir(file: &Path) -> Option<PathBuf> {
    let full = std::path::absolute(file).unwrap_or_else(|_| file.to_path_buf());
    let dir = crucible_diagnostics::data_dir()?.join("projects").join(format!("{:016x}", path_key(&full)));
    // A note for people, and for telling which project a folder belongs to. Best effort.
    if std::fs::create_dir_all(&dir).is_ok() && !dir.join(SIDE_NOTE).exists() {
        let _ = std::fs::write(dir.join(SIDE_NOTE), format!("Crucible's working files for {}\n", full.display()));
    }
    Some(dir)
}

pub fn load(path: &Path) -> Result<Loaded, DawError> {
    let file = find(path)?;
    let fail = |why: String| DawError::new(Code::ProjectReadFailed, format!("{}: {why}", file.display()));
    let text = std::fs::read_to_string(&file).map_err(|e| fail(e.to_string()))?;
    let mut value: serde_json::Value = serde_json::from_str(&text).map_err(|e| fail(format!("not valid JSON ({e})")))?;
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
            let bytes = text.as_str().and_then(base64::decode).ok_or_else(|| fail(format!("the plugin settings '{name}' are damaged")))?;
            states.insert(name, bytes);
        }
    }
    let mut project: Project = serde_json::from_value(value).map_err(|e| fail(e.to_string()))?;
    project.validate().map_err(fail)?;
    // Ticks 10,000 times finer from format 10 (D-050): the same places, in the new unit.
    if format < 10 {
        project.scale_ticks(PPQ / OLD_PPQ).ok_or_else(|| fail("a position or length is too large".into()))?;
    }
    // Audio files to full paths (D-049). Before format 9 they were names in the `audio` folder.
    let folder = project_folder(&file);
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
    } else if let Some(stem) = file.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.trim().is_empty()) {
        // The file is the project: renaming it in the file manager renames the project.
        project.name = stem;
    }
    Ok(Loaded { project, file, states, old_layout })
}

/// Save atomically as `<name>.crucible` in `folder`, creating it if needed. Refuses a non-empty
/// folder that is not already a Crucible project, so a typo cannot scatter files into an
/// unrelated folder. Returns the file written.
pub fn save(project: &Project, folder: &Path, states: &States) -> Result<PathBuf, DawError> {
    check_target(folder)?;
    let file = file_in(folder, &project.name);
    write(project, &file, states)?;
    Ok(file)
}

/// Whether a project may be saved into `folder`: one that does not exist yet, an empty one, or
/// one that holds a Crucible project (of either layout).
pub fn check_target(folder: &Path) -> Result<(), DawError> {
    let fail = |why: String| DawError::new(Code::ProjectSaveFailed, format!("{}: {why}", folder.display()));
    if folder.exists() {
        if !folder.is_dir() {
            return Err(fail("exists and is not a folder".into()));
        }
        let is_project = folder.join(PROJECT_FILE).exists() || !project_files(folder).is_empty();
        let empty = std::fs::read_dir(folder).map_err(|e| fail(e.to_string()))?.next().is_none();
        if !is_project && !empty {
            return Err(fail("the folder already holds other files and is not a Crucible project".into()));
        }
    }
    Ok(())
}

/// Write the project file atomically, creating its folder if needed: the model as readable JSON,
/// then the plugins' settings as base64 under `plugin_states`. [`check_target`] first.
pub fn write(project: &Project, file: &Path, states: &States) -> Result<(), DawError> {
    let fail = |why: String| DawError::new(Code::ProjectSaveFailed, format!("{}: {why}", file.display()));
    let folder = project_folder(file);
    std::fs::create_dir_all(&folder).map_err(|e| fail(format!("creating the folder: {e}")))?;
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
    let json = serde_json::to_string_pretty(&value).map_err(|e| fail(e.to_string()))?;
    let tmp = folder.join(format!("{}.tmp", file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    let write = || -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        Ok(())
    };
    write().map_err(|e| fail(format!("writing {}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, file).map_err(|e| fail(format!("replacing the project file: {e}")))?;
    Ok(())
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
/// functions is the project's working folder ([`side_dir`]).
pub struct Journal {
    file: File,
}

impl Journal {
    pub fn open(folder: &Path) -> Result<Journal, DawError> {
        let path = folder.join(JOURNAL_FILE);
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map(|file| Journal { file })
            .map_err(|e| DawError::new(Code::ProjectSaveFailed, format!("opening {}: {e}", path.display())))
    }

    /// An empty journal, after a save. The file is emptied in place, never deleted and made again:
    /// on a network share a deleted file stays "delete pending" while any handle holds it, and
    /// making it again is refused with Access is denied (os error 5). 0.0.4 did that, and every
    /// save after the first on a share failed (Dzyan, 2026-11-28).
    pub fn start(folder: &Path) -> Result<Journal, DawError> {
        let path = folder.join(JOURNAL_FILE);
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .map(|file| Journal { file })
            .map_err(|e| DawError::new(Code::JournalOff, format!("starting {}: {e}", path.display())))
    }

    pub fn append(&mut self, command: &str) -> Result<(), DawError> {
        self.file
            .write_all(format!("{command}\n").as_bytes())
            .map_err(|e| DawError::new(Code::JournalOff, format!("writing the journal: {e}")))
    }
}

/// Commands left in the journal by a session that did not save. Empty if there are none.
pub fn pending_journal(folder: &Path) -> Vec<String> {
    std::fs::read_to_string(folder.join(JOURNAL_FILE))
        .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

/// Empty a journal, in place (see [`Journal::start`]). A folder with no journal is left alone.
pub fn clear_journal(folder: &Path) -> Result<(), DawError> {
    let path = folder.join(JOURNAL_FILE);
    match OpenOptions::new().write(true).truncate(true).open(&path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(DawError::new(Code::JournalOff, format!("clearing {}: {e}", path.display()))),
    }
}

/// Move the journal aside instead of replaying it. Never deletes it.
pub fn set_journal_aside(folder: &Path) -> Result<PathBuf, DawError> {
    let from = folder.join(JOURNAL_FILE);
    for n in 1..1000 {
        let to = folder.join(format!("journal-set-aside-{n}.log"));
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
        let d = std::env::temp_dir().join(format!("crucible-project-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = temp("roundtrip");
        let mut p = Project { name: "Song".into(), ..Default::default() };
        p.add_track("Piano".into(), TrackKind::Instrument);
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
        p.add_track("Keys".into(), TrackKind::Instrument);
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

    /// D-046: a folder from before format 8 still opens, settings and all, and its old files are
    /// moved aside, not deleted, once it has been saved as one file.
    #[test]
    fn an_old_folder_opens_and_is_tidied_after_saving() {
        let dir = temp("oldlayout");
        std::fs::create_dir_all(dir.join(STATE_DIR)).unwrap();
        std::fs::create_dir_all(dir.join("cache").join("peaks")).unwrap();
        std::fs::create_dir_all(dir.join("audio")).unwrap();
        let mut p = Project { name: "Old".into(), format: 7, ..Default::default() };
        p.add_track("Keys".into(), TrackKind::Instrument);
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
        let t = p.add_track("Audio".into(), TrackKind::Audio);
        for (n, f) in [&inside, &outside].iter().enumerate() {
            let content = Content::Audio { source: f.to_string_lossy().into_owned(), source_length: 10, frames: 480, rate: 48_000 };
            p.add_clip(Clip { id: 0, track: t, name: format!("c{n}"), start: 0, length: 10, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, content });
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
        let t = p.add_track("Keys".into(), TrackKind::Instrument);
        let notes = vec![Note { pitch: 60, start: 0, length: PPQ, velocity: 100 }];
        let clip = Clip { id: 0, track: t, name: "A".into(), start: 4 * PPQ, length: 8 * PPQ, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, content: Content::Midi { notes } };
        p.check_clip(&clip).unwrap();
        p.add_clip(clip);
        save(&p, &dir, &States::new()).unwrap();
        assert_eq!(load(&dir).unwrap().project, p);

        // An audio clip may not go on an instrument track.
        let audio = Content::Audio { source: "x.wav".into(), source_length: 10, frames: 0, rate: 0 };
        let bad = Clip { id: 9, track: t, name: "x".into(), start: 0, length: 10, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, content: audio };
        assert!(p.check_clip(&bad).unwrap_err().contains("audio clip"));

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
        let (keys, gtr) = (p.add_track("Keys".into(), TrackKind::Instrument), p.add_track("Gtr".into(), TrackKind::Audio));
        let notes = vec![Note { pitch: 60, start: 240, length: 960, velocity: 100 }];
        p.add_clip(Clip { id: 0, track: keys, name: "A".into(), start: 3_840, length: 7_680, offset: 480, gain_db: 0.0, fade_in: 0, fade_out: 0, content: Content::Midi { notes } });
        let audio = Content::Audio { source: "x.wav".into(), source_length: 1_920, frames: 48_000, rate: 48_000 };
        p.add_clip(Clip { id: 0, track: gtr, name: "B".into(), start: 960, length: 1_440, offset: 120, gain_db: 0.0, fade_in: 96, fade_out: 192, content: audio });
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

    #[test]
    fn frames_at_is_the_exact_ratio_rounded_up() {
        assert_eq!(frames_at(44_100, 44_100, 48_000), 48_000);
        assert_eq!(frames_at(147, 44_100, 48_000), 160, "exact: no float error rounds it up to 161");
        assert_eq!(frames_at(148, 44_100, 48_000), 162);
        assert_eq!((frames_at(5, 0, 48_000), frames_at(5, 48_000, 48_000)), (5, 5));
    }

    #[test]
    fn refuses_foreign_folder_newer_format_and_damage() {
        let dir = temp("foreign");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        assert_eq!(save(&Project::default(), &dir, &States::new()).unwrap_err().code, Code::ProjectSaveFailed);
        assert_eq!(load(&dir).unwrap_err().code, Code::ProjectReadFailed, "no project in the folder");

        let file = dir.join("X.crucible");
        std::fs::write(&file, r#"{"format": 99}"#).unwrap();
        assert_eq!(load(&dir).unwrap_err().code, Code::ProjectTooNew);
        std::fs::write(&file, "{ not json").unwrap();
        assert_eq!(load(&dir).unwrap_err().code, Code::ProjectReadFailed);

        let mut bad = Project::default();
        bad.add_track("A".into(), TrackKind::Audio);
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

    #[test]
    fn journal_appends_clears_and_sets_aside() {
        let dir = temp("journal");
        std::fs::create_dir_all(&dir).unwrap();
        let mut j = Journal::open(&dir).unwrap();
        j.append("track.add --name A").unwrap();
        j.append("track.gain --track #1 --db -6").unwrap();
        drop(j);
        assert_eq!(pending_journal(&dir).len(), 2);
        let aside = set_journal_aside(&dir).unwrap();
        assert!(aside.exists() && pending_journal(&dir).is_empty());
        Journal::open(&dir).unwrap().append("x").unwrap();
        clear_journal(&dir).unwrap();
        assert!(pending_journal(&dir).is_empty());
        clear_journal(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
