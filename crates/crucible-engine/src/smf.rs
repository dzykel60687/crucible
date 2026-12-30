//! MIDI files: read into parts, and put into the song as one clip for each part.
//!
//! The notes stay on their beats whatever the tempo. A key's end, the pedal and all-notes-off become notes
//! as they do when a take is recorded (`record::notes`). Everything else a file holds (volume, program,
//! pitch bend) is left out and counted: Crucible has no lanes for it.
//!
//! No crate: the format is small, and the odd files people have need more care than any parser gives them.
//! Nothing here indexes: every read may find that the file is over.
//!
//! Portability: std file I/O only.

use crate::audio::file_arg;
use crate::clips::{MAX_NOTES, beats, ticks};
use crate::command::{Args, Effect, Kind, Reply, Spec, opt, req};
use crate::{Engine, JOIN, MAX_TRACKS, rack, record, set_tempo};
use crucible_diagnostics::{self as diag, Code, DawError};
use crucible_plugin_host::Midi;
use crucible_project::{Clip, Content, Note, PPQ};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

/// 5 million messages. A bigger one is no MIDI file, and is not read to find that out.
const MAX_BYTES: u64 = 16 << 20;
/// Notes from one file: all of them go to the window as text, in one answer.
const MOST_NOTES: usize = 200_000;
/// A note further out than this lies outside any song (`Project::check_clip`), and adding to it would run over.
const FAR: i64 = 1 << 53;
/// Messages copied for a pedal on a track of its own. More of them are no pedal.
const MOST_PEDAL: usize = 1 << 22;
/// The header counts them in 16 bits.
const MOST_TRACKS: usize = 65_535;

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "midi.import",
        args: &[req("file", Kind::Text, "path to a MIDI file (.mid)")],
        help: "Read a MIDI file and say what is in it. Nothing changes; midi.place puts it into the song.",
        effect: Effect::File,
        run: midi_import,
    },
    Spec {
        name: "midi.place",
        args: &[
            req("file", Kind::Text, "path to a MIDI file (.mid)"),
            opt("at", Kind::Number, "where its beginning goes, in beats from the song start (default 0)"),
            opt("track", Kind::Track, "a track for a file with a single part, used if it is free there; otherwise every part gets a new track"),
            opt("tempo", Kind::Bool, "take the file's tempo and time signature (default: only while the song has no clips and is at 120 BPM and 4/4)"),
            JOIN,
        ],
        help: "Put a MIDI file into the song: a track and a clip for every part that has notes. Notes stay on their beats.",
        effect: Effect::Edit,
        run: midi_place,
    },
];

// ---------------------------------------------------------------- the file

pub(crate) struct Song {
    pub parts: Vec<Part>,
    pub time: Time,
    /// In force at the first note; and how often they change after it. `None`: the file has none.
    pub tempo: Option<f64>,
    pub tempo_changes: usize,
    pub signature: Option<[u8; 2]>,
    pub signature_changes: usize,
    /// Messages that are neither notes nor the pedal, and the pitch bends among them.
    pub left_out: usize,
    pub bends: usize,
    /// Keys that never come up.
    pub unended: usize,
    pub damaged: Option<String>,
}

/// What becomes one clip.
pub(crate) struct Part {
    pub name: Option<String>,
    /// If all its notes are on one, 0 to 15.
    pub channel: Option<u8>,
    /// Notes, pedal and all-notes-off, in the file's own ticks from its beginning.
    pub events: Vec<(u64, Midi)>,
    pub notes: usize,
    pub end: u64,
}

pub(crate) enum Time {
    PerBeat(u16),
    /// The clock of film (SMPTE): the file knows seconds and no beats.
    PerSecond(f64),
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(a)
    }
    fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }
    fn short(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(*self.take(2)?.first_chunk()?))
    }
    fn long(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(*self.take(4)?.first_chunk()?))
    }
    /// 7 bits a byte, at most 4 of them.
    fn number(&mut self) -> Option<u32> {
        let mut v = 0;
        for _ in 0..4 {
            let b = self.byte()?;
            v = v << 7 | u32::from(b & 0x7F);
            if b < 0x80 {
                return Some(v);
            }
        }
        None
    }
}

fn struck(m: &Midi) -> bool {
    m.status & 0xF0 == 0x90 && m.b > 0
}

/// One track of the file, and what it says about the whole song.
#[derive(Default)]
struct Track {
    name: Option<String>,
    events: Vec<(u64, Midi)>,
    end: u64,
    tempos: Vec<(u64, u32)>,
    signatures: Vec<(u64, [u8; 2])>,
    left_out: usize,
    bends: usize,
    /// Which of a studio's cables it plays through; each has 16 channels of its own.
    port: u8,
}

impl Track {
    /// Take the next event. `Some(false)`: the track says it ends here. `None`: this makes no sense.
    fn read(&mut self, c: &mut Cursor, running: &mut u8) -> Option<bool> {
        self.end += u64::from(c.number()?);
        let (at, mut status) = (self.end, *c.0.first()?);
        if status < 0x80 {
            // The status of the event before goes on. Kept across texts and the like: not by the book, but
            // some files need it.
            status = *running;
        } else {
            c.byte();
        }
        match status {
            0x80..=0xEF => {
                *running = status;
                let a = c.byte()?;
                let b = if matches!(status & 0xF0, 0xC0 | 0xD0) { 0 } else { c.byte()? };
                if (a | b) & 0x80 != 0 {
                    return None;
                }
                match status & 0xF0 {
                    0x80 | 0x90 => self.events.push((at, Midi { offset: 0, status, a, b })),
                    0xB0 if a == rack::PEDAL || a == rack::ALL_OFF => self.events.push((at, Midi { offset: 0, status, a, b })),
                    kind => {
                        self.left_out += 1;
                        self.bends += usize::from(kind == 0xE0);
                    }
                }
            }
            0xFF => {
                let kind = c.byte()?;
                let n = c.number()?;
                let b = c.take(n as usize)?;
                match (kind, b) {
                    (0x2F, _) => return Some(false),
                    (0x03, _) if self.name.is_none() => self.name = text(b),
                    (0x21, [port, ..]) => self.port = *port,
                    (0x51, [a, b, c, ..]) if [*a, *b, *c] != [0; 3] => self.tempos.push((at, u32::from_be_bytes([0, *a, *b, *c]))),
                    (0x58, [n, unit @ ..=7, ..]) if *n > 0 => self.signatures.push((at, [*n, 1 << unit])),
                    _ => {}
                }
            }
            0xF0 | 0xF7 => {
                let n = c.number()?;
                c.take(n as usize)?;
            }
            _ => return None,
        }
        Some(true)
    }

    fn unended(&self) -> usize {
        let mut down = [[false; 128]; 16];
        for (_, m) in &self.events {
            let keys = &mut down[usize::from(m.status & 15)];
            match m.status & 0xF0 {
                0xB0 if m.a == rack::ALL_OFF => *keys = [false; 128],
                0xB0 => {}
                _ => keys[usize::from(m.a & 127)] = struck(m),
            }
        }
        down.iter().flatten().filter(|d| **d).count()
    }
}

/// A name from the file, if there is one that can be used.
fn text(b: &[u8]) -> Option<String> {
    let all = std::str::from_utf8(b).map_or_else(|_| b.iter().map(|c| char::from(*c)).collect(), String::from);
    let n: String = all.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(100).collect();
    let n = n.trim_end().to_string();
    (!n.is_empty()).then_some(n)
}

/// What holds at tick `first`, and how often it changes afterwards. `usual`: where nothing was said by then.
fn in_force<T: PartialEq + Copy>(mut all: Vec<(u64, T)>, first: u64, usual: T) -> (Option<T>, usize) {
    all.sort_by_key(|e| e.0);
    let (before, after) = all.split_at(all.partition_point(|e| e.0 <= first));
    let start = before.last().map_or(usual, |e| e.1);
    let (_, changes) = after.iter().fold((start, 0), |(now, n), (_, v)| (*v, n + usize::from(*v != now)));
    ((!all.is_empty()).then_some(start), changes)
}

/// Any bytes, to a song with notes in it or the reason why not, in words for the person.
pub(crate) fn parse(b: &[u8]) -> Result<Song, String> {
    let mut c = Cursor(b);
    if c.take(4) != Some(b"MThd") {
        return Err(if b.is_empty() { "there is nothing in it" } else { "it is not a MIDI file, whatever its name says" }.into());
    }
    let mut head = c.long().and_then(|n| c.take(n as usize)).map(Cursor).ok_or("it is damaged")?;
    let (Some(kind), Some(says), Some(division)) = (head.short(), head.short(), head.short()) else { return Err("it is damaged".into()) };
    let time = match division.to_be_bytes() {
        [0, 0] => return Err("it is damaged".into()),
        [0..=0x7F, _] => Time::PerBeat(division),
        [frames, n] if n > 0 => Time::PerSecond(f64::from(n) * match frames.cast_signed() {
            -24 => 24.0,
            -25 => 25.0,
            -29 => 30_000.0 / 1_001.0,
            -30 => 30.0,
            _ => return Err("it is damaged".into()),
        }),
        _ => return Err("it is damaged".into()),
    };
    // Every track there is, however many the header counts.
    let (mut tracks, mut damaged) = (Vec::new(), None);
    while let (Some(name), Some(len)) = (c.take(4), c.long()) {
        let (cut, rest) = (c.0.len() < len as usize, c.0);
        let mut inside = Cursor(c.take((len as usize).min(c.0.len())).unwrap_or_default());
        if name != b"MTrk" {
            continue;
        }
        if tracks.len() == MOST_TRACKS {
            return Err("it has more tracks than a MIDI file can have".into());
        }
        let long = inside.0.len();
        let (mut t, mut running) = (Track::default(), 0);
        let whole = loop {
            if inside.0.is_empty() {
                break !cut;
            }
            match t.read(&mut inside, &mut running) {
                Some(true) => {}
                Some(false) => {
                    // Its length is wrong if the next track begins right here, and stepping over it lost that one.
                    let behind = &rest[long - inside.0.len()..];
                    if behind.starts_with(b"MTrk") {
                        c = Cursor(behind);
                    }
                    break true;
                }
                None => break false,
            }
        };
        tracks.push(t);
        if !whole && damaged.is_none() {
            let n = tracks.len();
            damaged = Some(if cut { format!("it breaks off in track {n}") } else { format!("track {n} makes no sense from one point on, and only what is before it came in") });
        }
    }
    // A file cut off between two tracks looks whole.
    if tracks.len() < usize::from(says) && damaged.is_none() {
        damaged = Some(format!("it says it has {}, but only {} could be read", many(says.into(), "track"), tracks.len()));
    }
    let first = tracks.iter().filter_map(|t| t.events.iter().find(|(_, m)| struck(m))).map(|e| e.0).min().ok_or("there are no notes in it")?;
    let all = |of: fn(&Track) -> usize| tracks.iter().map(of).sum::<usize>();
    let (left_out, bends, unended) = (all(|t| t.left_out), all(|t| t.bends), all(Track::unended));
    let (tempo, tempo_changes) = in_force(tracks.iter().flat_map(|t| t.tempos.iter().copied()).collect(), first, 500_000);
    let (signature, signature_changes) = in_force(tracks.iter().flat_map(|t| t.signatures.iter().copied()).collect(), first, [4, 4]);
    if kind == 1 {
        share_pedals(&mut tracks);
    }
    let mut parts = Vec::new();
    for t in tracks {
        let part = |events: Vec<(u64, Midi)>| {
            let notes = events.iter().filter(|(_, m)| struck(m)).count();
            let mut on = events.iter().filter(|(_, m)| struck(m)).map(|(_, m)| m.status & 15);
            let channel = on.next().filter(|c| on.all(|o| o == *c));
            Part { name: t.name.clone(), channel, notes, events, end: t.end }
        };
        if kind == 0 {
            // All of the song in one track: a part for each channel.
            let used = t.events.iter().filter(|(_, m)| struck(m)).fold(0u16, |all, (_, m)| all | 1 << (m.status & 15));
            parts.extend((0..16).filter(|ch| used >> ch & 1 == 1).map(|ch| part(t.events.iter().filter(|(_, m)| m.status & 15 == ch).copied().collect())));
        } else {
            parts.push(part(t.events));
        }
    }
    parts.retain(|p| p.notes > 0);
    // The one name in such a file is the song's.
    if kind == 0 && parts.len() > 1 {
        parts.iter_mut().for_each(|p| p.name = None);
    }
    if let Some(p) = parts.iter().find(|p| p.notes > MAX_NOTES) {
        return Err(format!("one part has {} notes; a clip holds at most {}", grouped(p.notes), grouped(MAX_NOTES)));
    }
    let notes = parts.iter().map(|p| p.notes).sum();
    if notes > MOST_NOTES {
        return Err(format!("it has {} notes; Crucible takes {} from one file", grouped(notes), grouped(MOST_NOTES)));
    }
    Ok(Song { parts, time, tempo: tempo.map(|n| (6e10 / f64::from(n)).round() / 1000.0), tempo_changes, signature, signature_changes, left_out, bends, unended, damaged })
}

/// The pedal holds the notes of its channel, whichever track they are on, and some programs give it a track of
/// its own. One among notes stays with them: other programs write every track on channel 1.
fn share_pedals(tracks: &mut [Track]) {
    let noted: Vec<bool> = tracks.iter().map(|t| t.events.iter().any(|(_, m)| struck(m))).collect();
    let mut pedals = Vec::new();
    for (k, t) in tracks.iter().enumerate().filter(|(k, _)| !noted[*k]) {
        pedals.extend(t.events.iter().filter(|(_, m)| m.status & 0xF0 == 0xB0 && m.a == rack::PEDAL).map(|e| (k, t.port, *e)));
    }
    if pedals.is_empty() || pedals.len().saturating_mul(tracks.len()) > MOST_PEDAL {
        return;
    }
    for (k, t) in tracks.iter_mut().enumerate().filter(|(k, _)| noted[*k]) {
        let used = t.events.iter().filter(|(_, m)| struck(m)).fold(0u16, |all, (_, m)| all | 1 << (m.status & 15));
        let ours: Vec<_> = pedals.iter().filter(|(_, port, (_, m))| *port == t.port && used >> (m.status & 15) & 1 == 1).collect();
        // At one tick the tracks play in their order.
        let (before, after) = ours.split_at(ours.partition_point(|p| p.0 < k));
        let own = std::mem::take(&mut t.events);
        t.events = before.iter().map(|p| p.2).chain(own).chain(after.iter().map(|p| p.2)).collect();
        t.events.sort_by_key(|e| e.0);
    }
}

/// 1,234,567.
fn grouped(n: usize) -> String {
    let mut s = n.to_string();
    for at in (1..s.len().div_ceil(3)).map(|k| s.len() - 3 * k).collect::<Vec<_>>() {
        s.insert(at, ',');
    }
    s
}

fn many(n: usize, one: &str) -> String {
    format!("{} {one}{}", grouped(n), if n == 1 { "" } else { "s" })
}

// ---------------------------------------------------------------- its notes

/// A part's notes in ticks of the song, by start. `None`: one of them lies too far out.
fn notes(p: &Part, time: &Time, bpm: f64) -> Option<Vec<Note>> {
    // From the time since the beginning, never added up, so nothing drifts.
    let tick = |t: u64| match time {
        Time::PerBeat(d) => i64::try_from((i128::from(t) * i128::from(PPQ) * 2 + i128::from(*d)) / (2 * i128::from(*d))).ok(),
        Time::PerSecond(rate) => Some((t as f64 / rate * bpm / 60.0 * PPQ as f64).round() as i64),
    }
    .filter(|t| *t < FAR);
    let end = tick(p.end)?.max(1);
    let mut channels = vec![Vec::new(); 16];
    for (at, m) in &p.events {
        channels[usize::from(m.status & 15)].push((tick(*at)?, *m));
    }
    let mut all = Vec::new();
    for mut events in channels.into_iter().filter(|c| !c.is_empty()) {
        drop_old_ends(&mut events);
        let mut of = record::notes(&events, end).notes;
        // A start and an end at one tick make a note nobody sees, hears or can grab.
        let mut next = [i64::MAX; 128];
        for n in of.iter_mut().rev() {
            let after = &mut next[usize::from(n.pitch & 127)];
            if n.length == 1 {
                n.length = (PPQ / 16).min(*after - n.start).max(1);
            }
            *after = (*after).min(n.start);
        }
        all.append(&mut of);
    }
    // One key on two channels: the earlier note ends where the later one begins, and of two that begin
    // together the longer one stays.
    all.sort_by_key(|n| (n.pitch, n.start, -n.length));
    all.dedup_by_key(|n| (n.pitch, n.start));
    for k in 1..all.len() {
        let (pitch, start) = (all[k].pitch, all[k].start);
        let before = &mut all[k - 1];
        if before.pitch == pitch {
            before.length = before.length.min(start - before.start);
        }
    }
    all.sort_by_key(|n| (n.start, n.pitch));
    Some(all)
}

/// Where a key is struck again right at the old note's end, some programs write the new start in front of
/// that end. The end belongs to the old note, which ends anyway: left in, it would end the new one at once.
/// It goes only if the new note has another one, or that would last to the end of its track.
fn drop_old_ends(events: &mut Vec<(i64, Midi)>) {
    let mut keys = vec![Vec::new(); 128];
    for (k, (_, m)) in events.iter().enumerate().filter(|(_, (_, m))| m.status & 0xE0 == 0x80) {
        keys[usize::from(m.a & 127)].push(k);
    }
    let mut old = Vec::new();
    for key in keys {
        let (mut down, mut skip) = (false, usize::MAX);
        for (n, &k) in key.iter().enumerate() {
            if k == skip {
                continue;
            }
            let on = struck(&events[k].1);
            if on && down
                && let [end, another, ..] = key[n + 1..]
                && events[end].0 == events[k].0
                && !struck(&events[end].1)
                && !struck(&events[another].1)
            {
                skip = end;
                old.push(end);
            }
            down = on;
        }
    }
    old.sort_unstable();
    let mut k = 0;
    events.retain(|_| {
        k += 1;
        old.binary_search(&(k - 1)).is_err()
    });
}

// ---------------------------------------------------------------- the commands

fn unread(path: &Path, why: &str) -> DawError {
    DawError::new(Code::MidiFileUnreadable, format!("{}: {why}", path.display()))
}

/// The song in the file at `path`. Read beside the engine by `audio::Ahead`.
pub(crate) fn read(path: &Path) -> Result<Song, DawError> {
    if !path.is_file() {
        return Err(unread(path, if path.is_dir() { "that is a folder" } else { "no such file" }));
    }
    let size = std::fs::metadata(path).map_err(|e| unread(path, &e.to_string()))?.len();
    if size > MAX_BYTES {
        return Err(unread(path, &format!("it is {} MB; a MIDI file of more than 16 MB is not read", size.div_ceil(1 << 20))));
    }
    let song = parse(&std::fs::read(path).map_err(|e| unread(path, &e.to_string()))?).map_err(|why| unread(path, &why))?;
    if let Some(wrong) = &song.damaged {
        diag::warn(Code::AudioDamaged, format!("{}: {wrong}", path.display()));
    }
    Ok(song)
}

/// A name for every part: its own, else the file's with a number.
fn names(path: &Path, song: &Song) -> Vec<String> {
    let stem: String = path.file_stem().and_then(|s| text(s.to_string_lossy().as_bytes())).unwrap_or_else(|| "MIDI".into()).chars().take(95).collect();
    let one = |(k, p): (usize, &Part)| match &p.name {
        Some(n) => n.clone(),
        None if p.channel == Some(9) => "Drums".into(),
        None if song.parts.len() == 1 => stem.clone(),
        None => format!("{stem} {}", k + 1),
    };
    song.parts.iter().enumerate().map(one).collect()
}

/// What of the file the song does not get, a line each.
fn told(s: &Song) -> String {
    let mut lines = String::new();
    if s.tempo_changes > 0 {
        lines += &format!("\nIts tempo changes {}; the song keeps one tempo.", if s.tempo_changes == 1 { "once".into() } else { many(s.tempo_changes, "time") });
    }
    if s.signature_changes > 0 {
        lines += "\nIts time signature changes; the song keeps one.";
    }
    if s.left_out > 0 {
        lines += &format!("\nLeft out: {} not notes (pitch bend, volume, program and the like).", if s.left_out == 1 { "1 message that is".into() } else { format!("{} that are", many(s.left_out, "message")) });
    }
    if s.unended > 0 {
        lines += &format!("\n{} had no end and last{} to the end of {} track.", many(s.unended, "note"), if s.unended == 1 { "s" } else { "" }, if s.unended == 1 { "its" } else { "their" });
    }
    if let Some(wrong) = &s.damaged {
        lines += &format!("\n{}: the file is damaged or incomplete: {wrong}", Code::AudioDamaged.id());
    }
    lines
}

fn midi_import(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let path = file_arg(e, a.need_text("file")?);
    // What an import before this one read may have changed on the disk since.
    let song = match e.sources.take_midi(&path) {
        Some((s, true)) => s,
        _ => Arc::new(read(&path)?),
    };
    e.sources.hold_midi(&path, song.clone(), false);
    let names = names(&path, &song);
    let notes: usize = song.parts.iter().map(|p| p.notes).sum();
    let mut text = format!("{}: {}, {}", path.display(), many(names.len(), "part"), many(notes, "note"));
    if let Some(t) = song.tempo {
        text += &format!(", {t} BPM");
    }
    if let Some([n, d]) = song.signature {
        text += &format!(", {n}/{d}");
    }
    for (name, p) in names.iter().zip(&song.parts) {
        text += &format!("\n  {name}: {}{}", many(p.notes, "note"), p.channel.map_or(String::new(), |c| format!(", channel {}", c + 1)));
    }
    let parts: Vec<_> = names.iter().zip(&song.parts).map(|(name, p)| json!({ "name": name, "channel": p.channel.map(|c| c + 1), "notes": p.notes })).collect();
    Ok(Reply::new(
        text + &told(&song),
        json!({ "source": path, "name": path.file_name().map(|n| n.to_string_lossy()), "parts": parts, "notes": notes,
                "tempo": song.tempo, "tempo_changes": song.tempo_changes, "signature": song.signature, "signature_changes": song.signature_changes,
                "left_out": song.left_out, "bends": song.bends, "unended": song.unended, "damaged": song.damaged }),
    ))
}

fn midi_place(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let path = file_arg(e, a.need_text("file")?);
    let at = ticks(a.number("at").unwrap_or(0.0))?;
    if at < 0 {
        return Err(DawError::new(Code::ValueOutOfRange, "the song starts at beat 0; --at cannot be before it"));
    }
    let wanted = a.text("track").is_some().then(|| e.track_at(a, "track")).transpose()?;
    // What was read is placed, also if the file has changed or gone since; and it is let go, so the next
    // time the file is read afresh.
    let song = match e.sources.take_midi(&path) {
        Some((s, _)) => s,
        None => Arc::new(read(&path)?),
    };
    // A take is timed by the song's clock.
    let untouched = e.project.clips.is_empty() && e.project.tempo_bpm == 120.0 && e.project.time_signature == [4, 4];
    let take = a.flag("tempo").unwrap_or(untouched) && e.take.is_none();
    let tempo = song.tempo.filter(|t| take && (20.0..=999.0).contains(t));
    if let Some(bpm) = tempo {
        set_tempo(e, bpm);
    }
    let signature = song.signature.filter(|[n, d]| take && (1..=32).contains(n) && *d <= 32);
    if let Some(s) = signature {
        e.project.time_signature = s;
    }
    // Every clip ends at a bar line of the song.
    let [n, unit] = e.project.time_signature.map(i64::from);
    let bar = n * 4 * PPQ / unit;
    let mut clips = Vec::new();
    for (p, name) in song.parts.iter().zip(names(&path, &song)) {
        let notes = notes(p, &song.time, e.project.tempo_bpm).ok_or_else(|| unread(&path, "it is damaged"))?;
        let last = notes.iter().map(|n| n.start + n.length).max().unwrap_or(1);
        let length = (at + last + bar - 1) / bar * bar - at;
        clips.push(Clip { id: 0, track: 0, name, start: at, length, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, mute: false, content: Content::Midi { notes } });
    }
    let free = |e: &Engine, i: usize, c: &Clip| e.project.clips.iter().all(|o| o.track != e.project.tracks[i].id || o.end() <= c.start || o.start >= c.end());
    let onto = wanted.filter(|i| clips.len() == 1 && free(e, *i, &clips[0]));
    let room = MAX_TRACKS.saturating_sub(e.project.tracks.len());
    if onto.is_none() && clips.len() > room {
        return Err(unread(&path, &format!("it has {}, and the song has room for {}", many(clips.len(), "part"), many(room, "more track"))));
    }
    let (mut created, mut tracks, mut total) = (Vec::new(), Vec::new(), 0);
    for mut c in clips {
        c.track = match onto {
            Some(i) => e.project.tracks[i].id,
            None => {
                tracks.push(e.project.add_track(c.name.clone()));
                tracks[tracks.len() - 1]
            }
        };
        if let Content::Midi { notes } = &c.content {
            total += notes.len();
        }
        e.project.check_clip(&c).map_err(|m| unread(&path, &m))?;
        created.push(e.project.add_clip(c));
    }
    let silent = onto.map_or(tracks.len(), |i| usize::from(e.project.tracks[i].instrument.is_none()));
    let place = match onto {
        Some(i) => format!("on '{}'", e.project.tracks[i].name),
        None => format!("on {}", many(tracks.len(), "new track")),
    };
    let mut text = format!("Placed {} {place} at beat {}", many(total, "note"), beats(at));
    match (tempo, signature) {
        (Some(t), Some([n, d])) => text += &format!("; tempo {t} BPM and {n}/{d} taken from the file"),
        (Some(t), None) => text += &format!("; tempo {t} BPM taken from the file"),
        (None, Some([n, d])) => text += &format!("; {n}/{d} taken from the file"),
        (None, None) => {}
    }
    if let Some(t) = song.tempo.filter(|t| tempo.is_none() && *t != e.project.tempo_bpm) {
        text += &format!("\nThe file is at {t} BPM; this song stays at {} BPM.", e.project.tempo_bpm);
    }
    if let Some([n, d]) = song.signature.filter(|s| signature.is_none() && *s != e.project.time_signature) {
        text += &format!("\nThe file is in {n}/{d}; this song stays in {}/{}.", e.project.time_signature[0], e.project.time_signature[1]);
    }
    Ok(Reply::new(
        text + &told(&song),
        json!({ "created": created, "tracks": tracks, "notes": total,
                "tempo": { "file": song.tempo, "taken": tempo.is_some(), "changes": song.tempo_changes },
                "signature": { "file": song.signature, "taken": signature.is_some(), "changes": song.signature_changes },
                "left_out": song.left_out, "bends": song.bends, "unended": song.unended, "silent": silent }),
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::chaos::{Place, ok, run};
    use crate::keeping::crash;

    /// A track, from the ticks since the event before and the event's own bytes. `End of track` is added.
    pub(crate) fn track(events: &[(u32, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (wait, event) in events.iter().chain(&[(0, &[0xFF, 0x2F, 0][..])]) {
            let sevens = (1..4).filter(|n| wait >> (7 * n) != 0).max().unwrap_or(0);
            body.extend((0..=sevens).rev().map(|n| (wait >> (7 * n)) as u8 & 0x7F | if n > 0 { 0x80 } else { 0 }));
            body.extend(*event);
        }
        [&b"MTrk"[..], &(body.len() as u32).to_be_bytes(), &body].concat()
    }

    pub(crate) fn file(kind: u16, division: u16, tracks: &[Vec<u8>]) -> Vec<u8> {
        [&b"MThd\0\0\0\x06"[..], &kind.to_be_bytes(), &(tracks.len() as u16).to_be_bytes(), &division.to_be_bytes(), &tracks.concat()].concat()
    }

    fn named(name: &[u8]) -> Vec<u8> {
        [&[0xFF, 3, name.len() as u8], name].concat()
    }

    /// 97 BPM and 3/4, as a conductor track has them.
    const CLOCK: [(u32, &[u8]); 2] = [(0, &[0xFF, 0x51, 3, 0x09, 0x70, 0x3D]), (0, &[0xFF, 0x58, 4, 3, 2, 24, 8])];

    /// Every part's notes at 120 BPM: pitch, start and length in 1/480 of a beat.
    fn sung(b: &[u8]) -> Vec<Vec<(u8, i64, i64)>> {
        let s = parse(b).unwrap();
        let of = |p| notes(p, &s.time, 120.0).unwrap().iter().map(|n| (n.pitch, n.start * 480 / PPQ, n.length * 480 / PPQ)).collect();
        s.parts.iter().map(of).collect()
    }

    fn one(events: &[(u32, &[u8])]) -> Vec<(u8, i64, i64)> {
        sung(&file(1, 480, &[track(events)])).remove(0)
    }

    fn put(at: &Place, name: &str, b: &[u8]) -> String {
        std::fs::write(at.0.join(name), b).unwrap();
        at.q(name)
    }

    #[test]
    fn only_a_tempo_and_no_notes_is_refused() {
        assert_eq!(parse(&file(1, 480, &[track(&CLOCK)])).err().unwrap(), "there are no notes in it");
        assert_eq!(parse(&file(1, 480, &[])).err().unwrap(), "there are no notes in it");
    }

    #[test]
    fn a_track_without_notes_makes_no_part() {
        let s = parse(&file(1, 480, &[track(&[(0, &named(b"Remarks"))]), track(&[(0, &[0x90, 60, 100]), (480, &[0x80, 60, 0])])])).unwrap();
        assert_eq!((s.parts.len(), s.parts[0].notes, s.unended), (1, 1, 0));
    }

    #[test]
    fn a_note_with_no_end_lasts_to_the_end_of_its_track() {
        let b = file(1, 480, &[track(&[(0, &[0x90, 60, 100]), (480, &[0x90, 62, 100]), (480, &[0x80, 62, 0]), (960, &[0xB0, 7, 100])])]);
        assert_eq!(sung(&b), [[(60, 0, 1920), (62, 480, 480)]]);
        let s = parse(&b).unwrap();
        assert_eq!((s.unended, s.left_out, s.bends), (1, 1, 0));
    }

    #[test]
    fn a_note_that_ends_where_it_starts_can_be_seen() {
        // 1/16 of a beat is 30 of 480 ticks; but never into the next note of its key.
        assert_eq!(one(&[(0, &[0x90, 60, 100]), (0, &[0x80, 60, 0]), (480, &[0x90, 60, 100]), (0, &[0x80, 60, 0]), (12, &[0x90, 60, 100]), (480, &[0x80, 60, 0])]), [(60, 0, 30), (60, 480, 12), (60, 492, 480)]);
    }

    #[test]
    fn a_key_struck_again_as_it_ends_makes_two_whole_notes() {
        let (on, off): (&[u8], &[u8]) = (&[0x90, 60, 100], &[0x80, 60, 0]);
        let whole = [(60, 0, 480), (60, 480, 480)];
        assert_eq!(one(&[(0, on), (480, off), (0, on), (480, off)]), whole);
        assert_eq!(one(&[(0, on), (480, on), (0, off), (480, off)]), whole, "the new start stands before the old end");
        // The second has no end of its own: it ends where it begins, and does not hang to the end of its track.
        assert_eq!(one(&[(0, on), (480, on), (0, off), (960, &[0xB0, 7, 1])]), [(60, 0, 480), (60, 480, 30)]);
        assert_eq!(one(&[(0, on), (480, on), (0, off), (480, on), (480, off)]), [(60, 0, 480), (60, 480, 30), (60, 960, 480)]);
    }

    #[test]
    fn the_pedal_holds_notes_to_the_end() {
        assert_eq!(one(&[(0, &[0xB0, 64, 127]), (0, &[0x90, 60, 100]), (480, &[0x80, 60, 0]), (480, &[0xB0, 7, 1])]), [(60, 0, 960)]);
        assert_eq!(one(&[(0, &[0xB0, 64, 127]), (0, &[0x90, 60, 100]), (480, &[0x80, 60, 0]), (480, &[0xB0, 64, 0])]), [(60, 0, 960)]);
        // The pedal of one channel is not that of another.
        assert_eq!(one(&[(0, &[0xB1, 64, 127]), (0, &[0x90, 60, 100]), (480, &[0x80, 60, 0]), (480, &[0xB1, 64, 0])]), [(60, 0, 480)]);
    }

    /// Some programs write the pedal on a track of its own. It holds the notes of its channel, wherever they are.
    #[test]
    fn a_pedal_on_a_track_of_its_own_holds_its_channel() {
        let note = |on: u8, off: u8| track(&[(0, &[on, 60, 100]), (480, &[off, 60, 0]), (1_440, &[0xB0, 7, 1])]);
        let pedal = |status: u8| track(&[(240, &[status, 64, 127]), (720, &[status, 64, 0])]);
        for (tracks, lengths) in [
            ([note(0x90, 0x80), pedal(0xB0), note(0x91, 0x81)], [960, 480]),
            ([pedal(0xB0), note(0x90, 0x80), note(0x90, 0x80)], [960, 960]),
        ] {
            assert_eq!(sung(&file(1, 480, &tracks)).iter().map(|p| p[0].2).collect::<Vec<_>>(), lengths);
        }
        // Several songs in one file have nothing to do with each other; nor has the same channel of another port.
        assert_eq!(sung(&file(2, 480, &[note(0x90, 0x80), pedal(0xB0)])), [[(60, 0, 480)]]);
        let port = track(&[(0, &[0xFF, 0x21, 1, 1]), (240, &[0xB0, 64, 127])]);
        assert_eq!(sung(&file(1, 480, &[note(0x90, 0x80), port])), [[(60, 0, 480)]]);
        // The pedal of a track with notes stays with them: programs write every track on channel 1.
        let both = track(&[(0, &[0xB0, 64, 127]), (0, &[0x90, 40, 100]), (480, &[0x80, 40, 0]), (480, &[0xB0, 64, 0])]);
        assert_eq!(sung(&file(1, 480, &[both, note(0x90, 0x80)])), [[(40, 0, 960)], [(60, 0, 480)]]);
    }

    #[test]
    fn notes_keep_their_beats_without_drift() {
        for division in [96, 480, 960, 32_767] {
            // 5,000 notes a third of a beat apart, or as near as the file can say it.
            let third = u32::from(division) / 3;
            let events: Vec<(u32, &[u8])> = (0..5_000).flat_map(|_| [(0, &[0x90, 60, 100][..]), (third, &[0x80, 60, 0][..])]).collect();
            let s = parse(&file(1, division, &[track(&events)])).unwrap();
            let last = *notes(&s.parts[0], &s.time, 120.0).unwrap().last().unwrap();
            let true_place = f64::from(third) * 4_999.0 / f64::from(division) * PPQ as f64;
            assert!((last.start as f64 - true_place).abs() <= 0.51, "{division}: {} for {true_place}", last.start);
        }
    }

    #[test]
    fn film_time_is_right_in_seconds() {
        for (code, rate) in [(-24i8, 24.0), (-25, 25.0), (-29, 30_000.0 / 1_001.0), (-30, 30.0)] {
            // 40 ticks a frame; the note starts after 100 frames.
            let s = parse(&file(1, u16::from_be_bytes([code.cast_unsigned(), 40]), &[track(&[(4_000, &[0x90, 60, 100]), (4_000, &[0x80, 60, 0])])])).unwrap();
            let n = notes(&s.parts[0], &s.time, 97.0).unwrap()[0];
            let seconds = beats(n.start) * 60.0 / 97.0;
            assert!((seconds - 100.0 / rate).abs() < 1e-6, "{code}: {seconds}");
        }
        assert_eq!(parse(&file(1, 0xE050, &[track(&[(0, &[0x90, 60, 100])])])).err().unwrap(), "it is damaged");
    }

    #[test]
    fn one_part_per_channel_or_track() {
        let notes: Vec<(u32, &[u8])> = vec![(0, &[0x90, 60, 100]), (0, &[0x91, 48, 100]), (480, &[0x80, 60, 0]), (0, &[0x81, 48, 0]), (0, &[0x99, 36, 100]), (10, &[0x89, 36, 0])];
        let all = track(&[&[(0, &named(b"The song")[..])], &notes[..]].concat());
        let s = parse(&file(0, 480, std::slice::from_ref(&all))).unwrap();
        assert_eq!(names(Path::new("x/Tune.mid"), &s), ["Tune 1", "Tune 2", "Drums"], "the one name is the song's");
        assert_eq!(s.parts.iter().map(|p| p.channel).collect::<Vec<_>>(), [Some(0), Some(1), Some(9)]);
        for kind in [1, 2] {
            let s = parse(&file(kind, 480, &[all.clone(), track(&notes)])).unwrap();
            assert_eq!(names(Path::new("x/Tune.mid"), &s), ["The song", "Tune 2"]);
            assert_eq!((s.parts[0].channel, s.parts[0].notes), (None, 3));
        }
        // One key on two channels: the later one ends the earlier; of two at once the longer stays.
        assert_eq!(one(&[(0, &[0x90, 60, 100]), (240, &[0x91, 60, 100]), (240, &[0x80, 60, 0]), (240, &[0x81, 60, 0])]), [(60, 0, 240), (60, 240, 480)]);
        assert_eq!(one(&[(0, &[0x90, 60, 100]), (0, &[0x91, 60, 100]), (240, &[0x80, 60, 0]), (240, &[0x81, 60, 0])]), [(60, 0, 480)]);
        // More or fewer tracks than the header says, and pieces of other kinds between them.
        let mut b = [&file(1, 480, &[])[..], b"XFIH\0\0\0\x02hi", &all].concat();
        assert_eq!(parse(&b).unwrap().parts.len(), 1);
        // The last track cut off: what is there comes in, and it is said.
        b.truncate(b.len() - 9);
        assert!(parse(&b).unwrap().damaged.is_some_and(|w| w == "it breaks off in track 1"));
    }

    /// A file cut off between its tracks looks whole, but for the number in its header.
    #[test]
    fn missing_tracks_are_told() {
        let part = |n: &[u8]| track(&[(0, &named(n)), (0, &[0x90, 60, 100]), (480, &[0x80, 60, 0])]);
        let three = [part(b"Piano"), part(b"Bass"), part(b"Drums")];
        let (whole, first) = (file(1, 480, &three), 14 + three[0].len());
        assert_eq!((parse(&whole).unwrap().parts.len(), parse(&whole).unwrap().damaged), (3, None));
        for cut in [first, first + 6] {
            let s = parse(&whole[..cut]).unwrap();
            assert_eq!((s.parts.len(), s.damaged.as_deref()), (1, Some("it says it has 3 tracks, but only 1 could be read")), "cut at {cut}");
        }
        // The more exact words win.
        assert_eq!(parse(&whole[..first + 20]).unwrap().damaged.as_deref(), Some("it breaks off in track 2"));
        // A length that is wrong: too large, the others are found behind the end of the track; too small, they are not.
        for more in [5, 1_000_000] {
            let mut b = whole.clone();
            b[18..22].copy_from_slice(&(three[0].len() as u32 - 8 + more).to_be_bytes());
            let s = parse(&b).unwrap();
            assert_eq!((s.parts.len(), s.damaged), (3, None), "{more} too large");
        }
        let mut b = whole.clone();
        b[18..22].copy_from_slice(&(three[0].len() as u32 - 13).to_be_bytes());
        assert!(parse(&b).unwrap().damaged.is_some());
        // A number too low says nothing: every track there is came in.
        let mut b = whole.clone();
        b[11] = 1;
        let s = parse(&b).unwrap();
        assert_eq!((s.parts.len(), s.damaged), (3, None));
    }

    /// The header counts tracks in 16 bits. Each empty one of a file that keeps its channels in one track cost as
    /// much as 16 parts, together gigabytes.
    #[test]
    fn a_heap_of_empty_tracks_costs_nothing() {
        let note = track(&[(0, &[0x90, 60, 100]), (480, &[0x80, 60, 0])]);
        let with = |n: usize| [&file(0, 480, &[])[..], &note, &b"MTrk\0\0\0\0".repeat(n)].concat();
        let s = parse(&with(65_534)).unwrap();
        assert_eq!((s.parts.len(), s.parts[0].notes, s.damaged), (1, 1, None));
        assert_eq!(parse(&with(65_535)).err().unwrap(), "it has more tracks than a MIDI file can have");
    }

    #[test]
    fn names_from_the_file() {
        let name = |n: &[u8]| names(Path::new("Tune.mid"), &parse(&file(1, 480, &[track(&[(0, &named(n)), (0, &[0x90, 60, 100])])])).unwrap()).remove(0);
        assert_eq!(name("Flügel".as_bytes()), "Flügel");
        assert_eq!(name(b"Fl\xFCgel"), "Flügel", "Latin-1, as old programs write it");
        assert_eq!(name(b" Lead\0\r\n"), "Lead");
        assert_eq!(name(b"\0 "), "Tune");
        assert_eq!(name(&[b'x'; 120]).len(), 100);
    }

    #[test]
    fn odd_streams_are_read() {
        // The status goes on across a text and a sysex; a press with no velocity is an end.
        let b = file(1, 480, &[track(&[(0, &[0x90, 60, 100]), (480, &[60, 0]), (0, &[0xFF, 1, 2, b'h', b'i']), (0, &[62, 90]), (0, &[0xF0, 2, 1, 0xF7]), (480, &[62, 0]), (0, &[0xE0, 0, 64]), (0, &[0xC0, 5])])]);
        assert_eq!(sung(&b), [[(60, 0, 480), (62, 480, 480)]]);
        let s = parse(&b).unwrap();
        assert_eq!((s.left_out, s.bends, s.damaged), (2, 1, None));
        // From a byte that makes no sense on, the track is left; the next one is read.
        let bad = track(&[(0, &[0x90, 60, 100]), (480, &[0x80, 60, 0]), (0, &[0xF5, 1]), (0, &[0x90, 70, 100])]);
        let s = parse(&file(1, 480, &[bad, track(&[(0, &[0x90, 60, 100])])])).unwrap();
        assert_eq!((s.parts.len(), s.parts[0].notes), (2, 1));
        assert!(s.damaged.is_some_and(|w| w.starts_with("track 1 makes no sense")));
        for (b, why) in [(&b""[..], "there is nothing in it"), (b"RIFF....WAVE", "it is not a MIDI file, whatever its name says"), (b"MThd\0\0", "it is damaged"), (&file(1, 0, &[]), "it is damaged")] {
            assert_eq!(parse(b).err().unwrap(), why);
        }
    }

    #[test]
    fn too_many_notes_are_refused() {
        let hits = |n: usize| track(&vec![(1, &[0x90, 60, 100][..]); n]);
        assert_eq!(parse(&file(1, 480, &[hits(100_001)])).err().unwrap(), "one part has 100,001 notes; a clip holds at most 100,000");
        assert_eq!(parse(&file(1, 480, &[hits(100_000), hits(100_000), hits(1)])).err().unwrap(), "it has 200,001 notes; Crucible takes 200,000 from one file");
        assert_eq!((grouped(7), grouped(999), grouped(1_000), grouped(1_234_567)), ("7".into(), "999".into(), "1,000".into(), "1,234,567".into()));
        // A big one is not even read.
        let at = Place::new("midi-big");
        std::fs::File::create(at.0.join("big.mid")).unwrap().set_len(90 << 20).unwrap();
        let mut e = Engine::new();
        let err = run(&mut e, &format!("midi.import {}", at.q("big.mid"))).unwrap_err();
        assert!(err.code == Code::MidiFileUnreadable && err.message.ends_with("it is 90 MB; a MIDI file of more than 16 MB is not read"), "{err}");
        assert!(run(&mut e, &format!("midi.place {}", at.q("none.mid"))).unwrap_err().message.ends_with("no such file"));
    }

    /// Two parts at 97 BPM in 3/4, the first note a bar in.
    fn waltz() -> Vec<u8> {
        file(1, 480, &[
            track(&[(0, CLOCK[0].1), (0, CLOCK[1].1), (9_600, &[0xFF, 0x51, 3, 0x07, 0xA1, 0x20])]),
            track(&[(0, &named(b"Lead")), (1_440, &[0x90, 60, 100]), (480, &[0x80, 60, 0]), (0, &[0xE0, 0, 64])]),
            track(&[(0, &named(b"Bass")), (1_440, &[0x91, 36, 100]), (1_920, &[0x81, 36, 0])]),
        ])
    }

    #[test]
    fn midi_takes_the_tempo_of_an_untouched_song_only() {
        let at = Place::new("midi-tempo");
        let f = put(&at, "Waltz.mid", &waltz());
        let mut e = Engine::new();
        let read = ok(&mut e, &format!("project.new; midi.import {f}"));
        assert_eq!((read.data["tempo"].as_f64(), &read.data["signature"], read.data["tempo_changes"].as_u64()), (Some(97.0), &json!([3, 4]), Some(1)));
        assert!(e.project().tracks.is_empty() && !e.is_dirty(), "reading changes nothing");
        let r = ok(&mut e, &format!("midi.place {f}"));
        assert_eq!((e.project().tempo_bpm, e.project().time_signature), (97.0, [3, 4]));
        assert_eq!(r.data["tempo"], json!({ "file": 97.0, "taken": true, "changes": 1 }));
        assert_eq!((r.data["notes"].as_u64(), r.data["silent"].as_u64(), r.data["bends"].as_u64()), (Some(2), Some(2), Some(1)));
        assert_eq!(e.project().tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Lead", "Bass"]);
        assert_eq!(e.project().clips.iter().map(|c| (c.name.as_str(), c.start)).collect::<Vec<_>>(), [("Lead", 0), ("Bass", 0)]);
        ok(&mut e, "undo");
        assert_eq!((e.project().tempo_bpm, e.project().tracks.len()), (120.0, 0), "one undo takes the tempo back too");
        // A tempo set by hand stays, and so does that of a song with something in it.
        for before in ["project.tempo 90", "track.add A; clip.add A 0 4", "project.signature 6 8"] {
            ok(&mut e, &format!("project.new --discard; {before}"));
            let (tempo, signature) = (e.project().tempo_bpm, e.project().time_signature);
            let r = ok(&mut e, &format!("midi.place {f}"));
            assert_eq!((e.project().tempo_bpm, e.project().time_signature), (tempo, signature));
            assert!(r.text.contains(&format!("The file is at 97 BPM; this song stays at {tempo} BPM.")), "{}", r.text);
            assert!(r.text.contains(&format!("The file is in 3/4; this song stays in {}/{}.", signature[0], signature[1])), "{}", r.text);
            ok(&mut e, &format!("midi.place {f} --tempo on"));
            assert_eq!((e.project().tempo_bpm, e.project().time_signature), (97.0, [3, 4]));
        }
        ok(&mut e, &format!("project.new --discard; midi.place {f} --tempo off"));
        assert_eq!(e.project().tempo_bpm, 120.0);
        // Slower and faster than a song can be: 12 and 1,500 BPM.
        for n in [5_000_000u32, 40_000] {
            let b = file(1, 480, &[track(&[(0, &[&[0xFF, 0x51, 3], &n.to_be_bytes()[1..]].concat()), (0, &[0x90, 60, 100])])]);
            let f = put(&at, "odd.mid", &b);
            let r = ok(&mut e, &format!("project.new --discard; midi.place {f}"));
            assert_eq!(e.project().tempo_bpm, 120.0);
            assert!(r.text.contains(" this song stays at 120 BPM."), "{}", r.text);
        }
    }

    #[test]
    fn a_single_part_goes_where_there_is_room() {
        let at = Place::new("midi-track");
        let part = |n: &[u8]| track(&[(0, &named(n)), (0, &[0x90, 60, 100]), (480, &[0x80, 60, 0])]);
        let (single, two) = (put(&at, "one.mid", &file(1, 480, &[part(b"Lead")])), put(&at, "two.mid", &file(1, 480, &[part(b"A"), part(b"B")])));
        let mut e = Engine::new();
        let r = ok(&mut e, &format!("project.new; track.add Keys; midi.place {single} --track Keys --at 4"));
        assert_eq!((e.project().tracks.len(), e.project().clips[0].start, &r.data["tracks"], r.data["silent"].as_u64()), (1, 4 * PPQ, &json!([]), Some(1)));
        // Its bar is taken now, by a clip that covers a part of it.
        ok(&mut e, &format!("midi.place {single} --track Keys --at 6"));
        assert_eq!((e.project().tracks.len(), e.project().tracks[1].name.as_str()), (2, "Lead"));
        ok(&mut e, &format!("midi.place {single} --track Keys --at 8"));
        ok(&mut e, &format!("midi.place {two} --track Keys --at 100"));
        assert_eq!(e.project().tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Keys", "Lead", "A", "B"]);
        assert_eq!(run(&mut e, &format!("midi.place {single} --at -1")).unwrap_err().code, Code::ValueOutOfRange);
    }

    #[test]
    fn a_refused_midi_file_changes_nothing() {
        let at = Place::new("midi-refused");
        let part = track(&[(0, &[0x90, 60, 100])]);
        let f = put(&at, "three.mid", &file(1, 480, &[part.clone(), part.clone(), track(&CLOCK), part]));
        let mut e = Engine::new();
        ok(&mut e, "project.new");
        for _ in 0..511 {
            ok(&mut e, "track.add X");
        }
        let before = e.project().clone();
        let err = run(&mut e, &format!("midi.place {f} --tempo on")).unwrap_err();
        assert!(err.code == Code::MidiFileUnreadable && err.message.ends_with("it has 3 parts, and the song has room for 1 more track"), "{err}");
        assert!(*e.project() == before, "neither a track nor the tempo");
        let wav = at.wav("sound.wav");
        let err = run(&mut e, &format!("midi.place {wav}")).unwrap_err();
        assert!(err.code == Code::MidiFileUnreadable && err.message.ends_with("it is not a MIDI file, whatever its name says"), "{err}");
        assert!(run(&mut e, &format!("audio.import {f}")).unwrap_err().message.ends_with("it is a MIDI file; midi.import reads it"));
        // By another name the window takes it for sound, and its person has no commands.
        let karaoke = put(&at, "Song.kar", &waltz());
        assert!(run(&mut e, &format!("audio.import {karaoke}")).unwrap_err().message.ends_with("it is a MIDI file; give it a name that ends in .mid"));
    }

    #[test]
    fn midi_comes_back_without_its_file() {
        let at = Place::new("midi-crash");
        let f = put(&at, "Waltz.mid", &waltz());
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; project.save {}; midi.import {f}", at.q("Song")));
        // What was read is placed, whatever became of the file since.
        std::fs::remove_file(at.0.join("Waltz.mid")).unwrap();
        ok(&mut e, &format!("midi.place {f}"));
        let whole = e.project().clone();
        assert_eq!(whole.clips.len(), 2);
        assert!(run(&mut e, &format!("midi.place {f}")).unwrap_err().message.ends_with("no such file"), "and then it is let go");
        crash(e);
        let mut e = Engine::new();
        ok(&mut e, &format!("project.open {}", at.q("Song")));
        assert!(*e.project() == whole);
        ok(&mut e, "undo");
        assert_eq!((e.project().clips.len(), e.project().tempo_bpm), (0, 120.0));
        // Several files dropped together, sound among them, are one step.
        let (f, wav) = (put(&at, "Waltz.mid", &waltz()), at.wav("b.wav"));
        let before = e.project().clone();
        ok(&mut e, &format!("midi.place {f}; midi.place {f} --join on; track.add b --join on; clip.place b 0 {wav} --join on"));
        assert_eq!(e.project().clips.len(), 5);
        ok(&mut e, "undo");
        assert!(*e.project() == before);
    }

    #[test]
    fn clips_of_a_midi_file_end_at_bar_lines() {
        let at = Place::new("midi-bars");
        let long = |ticks: u32| file(1, 480, &[track(&[(0, &[0x90, 60, 100]), (ticks, &[0x80, 60, 0])])]);
        let mut e = Engine::new();
        // Signature, where the file goes, how long its note is, and where the clip ends: in beats.
        for (signature, start, note, end) in [("4 4", 0, 480, 4), ("4 4", 0, 1_920, 4), ("4 4", 0, 1_921, 8), ("4 4", 2, 480, 4), ("4 4", 2, 1_440, 8), ("3 4", 0, 1_920, 6), ("6 8", 3, 1_440, 6)] {
            let f = put(&at, "n.mid", &long(note));
            ok(&mut e, &format!("project.new --discard; project.signature {signature}; midi.place {f} --at {start} --tempo off"));
            let c = &e.project().clips[0];
            assert_eq!((c.start, c.end()), (start * PPQ, end * PPQ), "{signature} {start} {note}");
        }
    }

    #[test]
    fn no_midi_tempo_during_a_take() {
        let at = Place::new("midi-take");
        let f = put(&at, "Waltz.mid", &waltz());
        let mut e = Engine::new();
        ok(&mut e, "project.new");
        e.take = Some(record::Take::new(0, Vec::new()));
        assert_eq!(run(&mut e, &format!("midi.place {f} --tempo on")).unwrap_err().code, Code::WhileRecording);
        let r = ok(&mut e, &format!("midi.place {f}"));
        assert_eq!((e.project().tempo_bpm, e.project().clips.len(), &r.data["tempo"]["taken"]), (120.0, 2, &json!(false)));
        e.take = None;
    }

    /// Exported again from the other program: every midi.import reads the file as it is now.
    #[test]
    fn a_midi_file_changed_since_is_read_again() {
        let at = Place::new("midi-again");
        let hits = |n: usize| file(1, 480, &[track(&vec![(1, &[0x90, 60, 100][..]); n])]);
        let f = put(&at, "a.mid", &hits(1));
        let mut e = Engine::new();
        for n in [1, 7, 3] {
            put(&at, "a.mid", &hits(n));
            assert_eq!(ok(&mut e, &format!("midi.import {f}")).data["notes"], n);
        }
        assert_eq!(ok(&mut e, &format!("midi.place {f}")).data["notes"], 3);
        // One that cannot be read any more is not placed as it was.
        ok(&mut e, &format!("midi.import {f}"));
        std::fs::remove_file(at.0.join("a.mid")).unwrap();
        for c in ["import", "place"] {
            assert!(run(&mut e, &format!("midi.{c} {f}")).unwrap_err().message.ends_with("no such file"), "{c}");
        }
    }

    /// The window has it read by somebody without an engine, as with sound.
    #[test]
    fn a_midi_file_is_read_beside_the_engine() {
        let at = Place::new("midi-ahead");
        let f = put(&at, "Waltz.mid", &waltz());
        let mut e = Engine::new();
        ok(&mut e, "project.new");
        let line = crate::command::split_statements(&format!("midi.import {f}")).unwrap().remove(0);
        let ahead = e.ahead(&line).expect("there is something to read");
        ok(&mut e, "track.add More");
        ahead.read().unwrap();
        std::fs::remove_file(at.0.join("Waltz.mid")).unwrap();
        let r = e.execute(&line).unwrap();
        assert_eq!(r.data["parts"], json!([{ "name": "Lead", "channel": 1, "notes": 1 }, { "name": "Bass", "channel": 2, "notes": 1 }]));
        assert_eq!(e.ahead(&line).unwrap().read().unwrap_err().code, Code::MidiFileUnreadable);
    }
}
