//! Clip, note and clipboard commands. Every mouse edit in the timeline and piano roll ends up
//! as one of these, so undo, the crash journal and the CLI work for them without extra code.
//!
//! Positions in arguments are beats (quarter notes) from the song start, or from the clip start
//! for notes; inside the model they are whole ticks (`PPQ` per beat). A command that touches
//! several clips (`#3,#5`) is one undo step.
//!
//! Portability: no OS-specific code.

use super::{Engine, clean_name, db, notes, range};
use crate::command::{Args, Kind, Reply, Spec, opt, req};
use crate::Effect;
use crucible_diagnostics::{Code, DawError};
use crucible_project::{self as store, Clip, Content, Note, PPQ, Project};
use serde_json::json;

pub(crate) const MAX_NOTES: usize = 100_000;
pub(super) const CLIPS: crate::command::Arg = req("clips", Kind::Text, "clip id (#4) or several (#4,#7)");
pub(crate) const CLIP: crate::command::Arg = req("clip", Kind::Text, "clip id, e.g. #4");
const TRACK: crate::command::Arg = req("track", Kind::Track, "name, position (1, 2, ...) or id (#3)");
const SOME_NOTES: crate::command::Arg = opt("notes", Kind::Text, "only these notes of that one clip (numbers from clip.notes: 1-12,15), or all that are heard in it");
const MARK_TRACKS: crate::command::Arg = req("tracks", Kind::Text, "track ids, e.g. #1 or #1,#3");
const MARK_START: crate::command::Arg = req("start", Kind::Number, "where the marked part starts, in beats");
const MARK_END: crate::command::Arg = req("end", Kind::Number, "where it ends, in beats");

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "clip.add",
        args: &[
            TRACK,
            req("start", Kind::Number, "position in beats from the song start (0 = bar 1)"),
            req("length", Kind::Number, "length in beats"),
            opt("name", Kind::Text, "clip name"),
        ],
        help: "Add an empty MIDI clip. Any track takes one; the track's instrument plays it.",
        effect: Effect::Edit,
        run: clip_add,
    },
    Spec { name: "clip.remove", args: &[CLIPS], help: "Remove clips.", effect: Effect::Edit, run: clip_remove },
    Spec {
        name: "clip.move",
        args: &[
            CLIPS,
            opt("by", Kind::Number, "beats to move, negative moves earlier"),
            opt("to", Kind::Number, "move so the earliest clip starts at this beat"),
            opt("tracks", Kind::Int, "tracks to move down (negative: up)"),
        ],
        help: "Move clips in time and/or to other tracks, keeping their spacing.",
        effect: Effect::Edit,
        run: clip_move,
    },
    Spec {
        name: "clip.copy",
        args: &[
            CLIPS,
            opt("by", Kind::Number, "beats from the originals (default: right after them)"),
            opt("to", Kind::Number, "place the earliest copy at this beat"),
            opt("tracks", Kind::Int, "tracks down (negative: up)"),
        ],
        help: "Duplicate clips. With no position the copies go right after the originals.",
        effect: Effect::Edit,
        run: clip_copy,
    },
    Spec {
        name: "clip.trim",
        args: &[CLIP, opt("start", Kind::Number, "new left edge, in beats"), opt("end", Kind::Number, "new right edge, in beats")],
        help: "Move a clip's left or right edge. The content stays where it is in time.",
        effect: Effect::Edit,
        run: clip_trim,
    },
    Spec {
        name: "clip.split",
        args: &[CLIPS, req("at", Kind::Number, "position in beats from the song start")],
        help: "Split clips at a position. Clips that do not cross it are left alone.",
        effect: Effect::Edit,
        run: clip_split,
    },
    Spec {
        name: "clip.fade",
        args: &[CLIPS, opt("in", Kind::Number, "fade-in length in beats (0 removes it)"), opt("out", Kind::Number, "fade-out length in beats (0 removes it)")],
        help: "Fade audio clips in from their left edge and out to their right edge. Fades are shortened to fit the clip.",
        effect: Effect::Edit,
        run: clip_fade,
    },
    Spec {
        name: "range.split",
        args: &[MARK_TRACKS, MARK_START, MARK_END],
        help: "Cut the clips on these tracks at both ends of the marked part, so it becomes its own clips.",
        effect: Effect::Edit,
        run: range_split,
    },
    Spec {
        name: "range.delete",
        args: &[MARK_TRACKS, MARK_START, MARK_END],
        help: "Remove the marked part of the clips on these tracks, leaving a gap.",
        effect: Effect::Edit,
        run: range_delete,
    },
    Spec {
        name: "range.fade",
        args: &[MARK_TRACKS, MARK_START, MARK_END, req("side", Kind::Choice(&["in", "out"]), "in: clips starting inside it fade in to its end; out: clips ending inside it fade out from its start")],
        help: "Fade audio clips in or out over the marked part.",
        effect: Effect::Edit,
        run: range_fade,
    },
    Spec {
        name: "clip.take",
        args: &[
            TRACK,
            req("start", Kind::Number, "where the clip starts, in beats from the song start"),
            req("length", Kind::Number, "its length in beats"),
            req("notes", Kind::Text, "the notes as pitch:start:length:velocity in ticks from the clip's start, separated by commas"),
            opt("ppq", Kind::Int, "ticks per beat the notes are counted in (Stop writes it); without it 960, as in a crash journal from before format 10"),
            opt("name", Kind::Text, "clip name (default: Take and a number)"),
            opt("join", Kind::Bool, "make it part of the undo step before it (Stop: the same take on another track)"),
        ],
        help: "Put a recorded take on a track as one MIDI clip. Stop writes this after Record (D-047); one undo step, however many tracks heard it.",
        effect: Effect::Edit,
        run: clip_take,
    },
    Spec { name: "clip.rename", args: &[CLIP, req("name", Kind::Text, "new name")], help: "Rename a clip.", effect: Effect::Edit, run: clip_rename },
    Spec {
        name: "clip.gain",
        args: &[CLIP, req("db", Kind::Number, "gain in dB, -144 to +24")],
        help: "Set a clip's gain.",
        effect: Effect::Edit,
        run: clip_gain,
    },
    Spec {
        name: "clip.quantize",
        args: &[CLIP, opt("grid", Kind::Number, "grid in beats (default 0.25 = sixteenths)"), SOME_NOTES],
        help: "Snap a MIDI clip's note starts to the grid, all of them or only some. Notes outside the clip's edges are left alone, and none is moved out of it.",
        effect: Effect::Edit,
        run: clip_quantize,
    },
    Spec {
        name: "clip.list",
        args: &[opt("track", Kind::Track, "only this track")],
        help: "List clips with id, track, position and length.",
        effect: Effect::Read,
        run: clip_list,
    },
    Spec { name: "clip.notes", args: &[CLIP], help: "List a MIDI clip's notes, numbered as the notes.* commands name them.", effect: Effect::Read, run: clip_notes },
    Spec {
        name: "note.add",
        args: &[
            CLIP,
            req("pitch", Kind::Int, "MIDI note number, 60 = middle C"),
            req("start", Kind::Number, "beats from the clip start"),
            req("length", Kind::Number, "length in beats"),
            opt("velocity", Kind::Int, "1 to 127 (default 100)"),
        ],
        help: "Add a note to a MIDI clip.",
        effect: Effect::Edit,
        run: note_add,
    },
    Spec {
        name: "note.remove",
        args: &[CLIP, req("pitch", Kind::Int, "the note's pitch"), req("start", Kind::Number, "the note's start, beats from the clip start")],
        help: "Remove a note, found by pitch and start.",
        effect: Effect::Edit,
        run: note_remove,
    },
    Spec {
        name: "note.edit",
        args: &[
            CLIP,
            req("pitch", Kind::Int, "the note's pitch"),
            req("start", Kind::Number, "the note's start, beats from the clip start"),
            opt("to-pitch", Kind::Int, "new pitch"),
            opt("to-start", Kind::Number, "new start, beats from the clip start"),
            opt("length", Kind::Number, "new length in beats"),
            opt("velocity", Kind::Int, "new velocity, 1 to 127"),
        ],
        help: "Move, resize or change the velocity of a note.",
        effect: Effect::Edit,
        run: note_edit,
    },
    Spec {
        name: "edit.copy",
        args: &[CLIPS, SOME_NOTES],
        help: "Copy clips, or notes of one MIDI clip, to Crucible's clipboard.",
        effect: Effect::Clipboard,
        run: edit_copy,
    },
    Spec { name: "edit.cut", args: &[CLIPS, SOME_NOTES], help: "Copy clips, or notes of one MIDI clip, to the clipboard and remove them.", effect: Effect::Edit, run: edit_cut },
    Spec {
        name: "edit.paste",
        args: &[
            TRACK,
            req("at", Kind::Number, "beats from the song start for the earliest clip"),
            opt("convert", Kind::Bool, "convert audio copied in a project at another sample rate while it plays (without this such a paste is refused; the files are never changed)"),
        ],
        help: "Paste the clips in the clipboard. They keep their spacing in time and across tracks, and audio keeps its length whatever the tempo is now.",
        effect: Effect::Edit,
        run: edit_paste,
    },
    Spec {
        name: "project.demo",
        args: &[],
        help: "Fill an empty project with a short demo song (tracks, clips, notes).",
        effect: Effect::Edit,
        run: project_demo,
    },
];

/// What `edit.copy` keeps: each clip with its start relative to the earliest one and its track
/// relative to the topmost one.
#[derive(Clone, Default)]
pub(crate) struct Clipboard {
    pub(super) items: Vec<(i64, i64, Clip)>,
    /// Or notes, their starts counted from the earliest one. One of the two is empty.
    pub(crate) notes: Vec<Note>,
    /// The project's tempo and rate then: an audio clip is so many beats long at that tempo.
    tempo: f64,
    rate: u32,
    /// The journal (`Engine::journal_no`) that holds the copy.
    pub(crate) journal: u64,
}

// ---------------------------------------------------------------- helpers

pub(crate) fn ticks(beats: f64) -> Result<i64, DawError> {
    range("position", beats, -1.0e6, 1.0e6, " beats")?;
    Ok((beats * PPQ as f64).round() as i64)
}

pub(crate) fn beats(t: i64) -> f64 {
    t as f64 / PPQ as f64
}

pub(crate) fn refuse(msg: impl Into<String>) -> DawError {
    DawError::new(Code::ClipEditRefused, msg)
}

/// Indices of the clips named by `#4,#7` (or `4,7`). Order kept, duplicates dropped.
pub(super) fn clip_indices(e: &Engine, raw: &str) -> Result<Vec<usize>, DawError> {
    let mut out = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let id: u32 = part.trim_start_matches('#').parse().map_err(|_| DawError::new(Code::ClipNotFound, format!("'{part}' is not a clip id")))?;
        let i = e.project.clip_index(id).ok_or_else(|| DawError::new(Code::ClipNotFound, format!("no clip has id #{id}")))?;
        if !out.contains(&i) {
            out.push(i);
        }
    }
    if out.is_empty() {
        return Err(DawError::new(Code::ClipNotFound, "no clip ids given"));
    }
    Ok(out)
}

pub(crate) fn one_clip(e: &Engine, a: &Args) -> Result<usize, DawError> {
    match clip_indices(e, a.need_text("clip")?)?.as_slice() {
        [i] => Ok(*i),
        _ => Err(DawError::new(Code::BadArgument, "this command takes one clip")),
    }
}

pub(crate) fn check(e: &Engine, i: usize) -> Result<(), DawError> {
    e.project.check_clip(&e.project.clips[i]).map_err(refuse)
}

fn track_id(e: &Engine, a: &Args) -> Result<u32, DawError> {
    let i = e.track_at(a, "track")?;
    Ok(e.project.tracks[i].id)
}

/// Track id `n` tracks below (or above, if negative) the track holding clip `i`.
fn shifted_track(e: &Engine, track: u32, n: i64) -> Result<u32, DawError> {
    let from = e.project.track_index(track).unwrap_or(0) as i64;
    let to = from.saturating_add(n);
    e.project.tracks.get(usize::try_from(to).unwrap_or(usize::MAX)).map(|t| t.id).ok_or_else(|| refuse(format!("there is no track {} places from track {}", n, from + 1)))
}

pub(super) fn clip_json(c: &Clip) -> serde_json::Value {
    let (kind, extra) = match &c.content {
        Content::Audio { source, .. } => ("audio", json!({ "source": source })),
        Content::Midi { notes } => ("midi", json!({ "notes": notes.len() })),
    };
    json!({ "id": c.id, "track": c.track, "name": c.name, "kind": kind, "start": beats(c.start), "length": beats(c.length),
            "offset": beats(c.offset), "gain_db": c.gain_db, "fade_in": beats(c.fade_in), "fade_out": beats(c.fade_out), "mute": c.mute, "content": extra })
}

/// A beat count for people: at most three decimals, no trailing zeros (31.921, not 31.920833333333334).
pub(crate) fn short(b: f64) -> String {
    let t = format!("{b:.3}");
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub(crate) fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// The delta (ticks) a move or copy applies, from `--by` or `--to`.
fn delta(e: &Engine, a: &Args, idx: &[usize], default: i64) -> Result<i64, DawError> {
    let earliest = idx.iter().map(|&i| e.project.clips[i].start).min().unwrap_or(0);
    match (a.number("by"), a.number("to")) {
        (Some(_), Some(_)) => Err(DawError::new(Code::BadArgument, "give --by or --to, not both")),
        (Some(b), None) => ticks(b),
        (None, Some(t)) => Ok(ticks(t)? - earliest),
        (None, None) => Ok(default),
    }
}

/// An audio clip where the tempo is another one: it stays on its beat and keeps its real length,
/// so its window into the file (offset, length, fades) and the file's own length become other
/// numbers of ticks. They go through whole frames (D-050): what the mixer plays of the file now
/// (`audio::mixer_for`) is what it plays afterwards, however often the tempo changes. `old` and `new`
/// are frames per tick, both at the project's `rate`; `start` is where the clip goes.
pub(crate) fn retime(c: &mut Clip, old: f64, new: f64, rate: u32, start: i64) {
    use store::frame_of;
    let first = frame_of(c.start, old);
    let (from, len) = (first - frame_of(c.start - c.offset, old), frame_of(c.end(), old) - first);
    // A frame is many ticks: the one nearest to where a frame lies on its own, with which the mixer
    // comes to that very frame counting from `start`. (It is that one or one beside it.)
    let first = frame_of(start, new);
    let tick = |frames: i64, right: &dyn Fn(i64) -> bool| {
        let near = (frames as f64 / new).round() as i64;
        [0, 1, -1, 2, -2, 3, -3].into_iter().map(|d| near + d).find(|&t| right(t)).unwrap_or(near)
    };
    if let Content::Audio { source_length, frames, rate: file_rate, .. } = &mut c.content {
        // The file's length as it plays, at the project's rate (converted if it is at another).
        let all = store::frames_at(*frames, *file_rate, rate) as i64;
        let from = from.min(all - 1);
        let len = len.min(all - from);
        c.offset = tick(from, &|t| t >= 0 && first - frame_of(start - t, new) == from).max(0);
        c.length = tick(len, &|t| t > 0 && frame_of(start + t, new) - first == len).max(1);
        // (A tick more where the window's end took one.)
        *source_length = ((all as f64 / new).ceil() as i64).max(c.offset + c.length);
    }
    c.start = start;
    let fade = |t: i64| (frame_of(t, old) as f64 / new).round() as i64;
    (c.fade_in, c.fade_out) = (fade(c.fade_in), fade(c.fade_out));
    c.fit_fades();
}

// ---------------------------------------------------------------- clip commands

fn clip_add(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let track = track_id(e, a)?;
    let (start, length) = (ticks(a.need_number("start")?)?, ticks(a.need_number("length")?)?);
    let n = e.project.clips.iter().filter(|c| c.track == track).count() + 1;
    let name = match a.text("name") {
        Some(n) => clean_name(n)?,
        None => format!("MIDI {n}"),
    };
    // Any track takes a MIDI clip (D-060); its instrument, once it has one, plays it.
    let content = Content::Midi { notes: Vec::new() };
    let clip = Clip { id: e.project.next_clip_id, track, name, start, length, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, mute: false, content };
    e.project.check_clip(&clip).map_err(refuse)?;
    let id = e.project.add_clip(clip);
    let c = &e.project.clips[e.project.clips.len() - 1];
    Ok(Reply::new(format!("Added clip #{id} '{}' at beat {}", c.name, beats(c.start)), clip_json(c)))
}

fn clip_remove(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let idx = clip_indices(e, a.need_text("clips")?)?;
    let ids: Vec<u32> = idx.iter().map(|&i| e.project.clips[i].id).collect();
    let gone: std::collections::HashSet<u32> = ids.iter().copied().collect();
    e.project.clips.retain(|c| !gone.contains(&c.id));
    Ok(Reply::new(format!("Removed {}", plural(ids.len(), "clip")), json!({ "removed": ids })))
}

fn clip_move(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let idx = clip_indices(e, a.need_text("clips")?)?;
    let d = delta(e, a, &idx, 0)?;
    let n = a.int("tracks").unwrap_or(0);
    for &i in &idx {
        let to_track = if n != 0 { shifted_track(e, e.project.clips[i].track, n)? } else { e.project.clips[i].track };
        let c = e.project.clip_mut(i);
        c.start += d;
        c.track = to_track;
    }
    for &i in &idx {
        check(e, i)?;
    }
    Ok(Reply::new(
        format!("Moved {} by {:+} beats{}", plural(idx.len(), "clip"), beats(d), if n != 0 { format!(", {n:+} tracks") } else { String::new() }),
        json!({ "moved": idx.iter().map(|&i| e.project.clips[i].id).collect::<Vec<_>>() }),
    ))
}

fn clip_copy(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let idx = clip_indices(e, a.need_text("clips")?)?;
    let first = idx.iter().map(|&i| e.project.clips[i].start).min().unwrap_or(0);
    let last = idx.iter().map(|&i| e.project.clips[i].end()).max().unwrap_or(0);
    let d = delta(e, a, &idx, last - first)?;
    let n = a.int("tracks").unwrap_or(0);
    let mut new_ids = Vec::new();
    for &i in &idx {
        let mut c = Clip::clone(&e.project.clips[i]);
        c.start += d;
        if n != 0 {
            c.track = shifted_track(e, c.track, n)?;
        }
        e.project.check_clip(&c).map_err(refuse)?;
        new_ids.push(e.project.add_clip(c));
    }
    Ok(Reply::new(format!("Copied {} (new: {})", plural(idx.len(), "clip"), ids_text(&new_ids)), json!({ "created": new_ids })))
}

fn ids_text(ids: &[u32]) -> String {
    ids.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(",")
}

fn clip_trim(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = one_clip(e, a)?;
    if a.number("start").is_none() && a.number("end").is_none() {
        return Err(DawError::new(Code::BadArgument, "give --start, --end or both"));
    }
    if let Some(s) = a.number("start") {
        let s = ticks(s)?;
        let c = e.project.clip_mut(i);
        let d = s - c.start;
        c.start = s;
        c.offset += d;
        c.length -= d;
    }
    if let Some(end) = a.number("end") {
        let end = ticks(end)?;
        let c = e.project.clip_mut(i);
        c.length = end - c.start;
    }
    e.project.clip_mut(i).fit_fades();
    check(e, i)?;
    let c = &e.project.clips[i];
    Ok(Reply::new(format!("Clip #{} now {} to {} beats", c.id, beats(c.start), beats(c.end())), clip_json(c)))
}

/// What to add to the answer when a cut goes through a fade. Each part has only what is left of it, so
/// the fade is steeper than it was: said, as it is heard, and `fade_cut` in the answer's data for the
/// window. (A clip has no way to begin inside one.)
pub(super) fn faded_cut(e: &Engine, clips: impl IntoIterator<Item = usize>, at: &[i64]) -> &'static str {
    let through = |c: &Clip, t: i64| t > c.start && t < c.end() && (t < c.start + c.fade_in || t > c.end() - c.fade_out);
    if clips.into_iter().any(|i| at.iter().any(|t| through(&e.project.clips[i], *t))) { ". A fade was cut: it now ends, or begins, at the cut" } else { "" }
}

/// The clips on these tracks.
fn clips_on(e: &Engine, tracks: &[u32]) -> Vec<usize> {
    (0..e.project.clips.len()).filter(|&i| tracks.contains(&e.project.clips[i].track)).collect()
}

/// Split clip `i` at timeline tick `at`, if it crosses it: the left part stays clip `i`, the
/// right part is a new clip, whose id is returned. The left keeps the fade in, the right the fade
/// out; nothing is faded at the cut.
fn split_one(e: &mut Engine, i: usize, at: i64) -> Option<u32> {
    let c = &e.project.clips[i];
    if at <= c.start || at >= c.end() {
        return None;
    }
    let c = Clip::clone(c);
    let cut = at - c.start;
    let mut right = c.clone();
    right.start = at;
    right.offset = c.offset + cut;
    right.length = c.length - cut;
    right.fade_in = 0;
    right.fit_fades();
    let left = e.project.clip_mut(i);
    left.length = cut;
    left.fade_out = 0;
    left.fit_fades();
    // MIDI: each side keeps what lies in it of every note. (Until 2026-12-28 the rest of a note that
    // the cut went through was lost, so a held chord was silent from there on.)
    if let Content::Midi { notes } = &c.content {
        let at = c.offset + cut;
        let left_notes: Vec<Note> = notes.iter().filter(|n| n.start < at).map(|n| Note { length: n.length.min(at - n.start), ..*n }).collect();
        let right_notes = notes.iter().filter(|n| n.start + n.length > at).map(|n| Note { start: n.start.max(at), length: n.length.min(n.start + n.length - at), ..*n }).collect();
        e.project.clip_mut(i).content = Content::Midi { notes: left_notes };
        right.content = Content::Midi { notes: right_notes };
    }
    Some(e.project.add_clip(right))
}

fn clip_split(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let idx = clip_indices(e, a.need_text("clips")?)?;
    let at = ticks(a.need_number("at")?)?;
    let fades = faded_cut(e, idx.iter().copied(), &[at]);
    let created: Vec<u32> = idx.into_iter().filter_map(|i| split_one(e, i, at)).collect();
    if created.is_empty() {
        return Err(refuse(format!("no given clip crosses beat {}", beats(at))));
    }
    Ok(Reply::new(format!("Split {} at beat {}{fades}", plural(created.len(), "clip"), beats(at)), json!({ "created": created, "fade_cut": !fades.is_empty() })))
}

fn clip_fade(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let idx = clip_indices(e, a.need_text("clips")?)?;
    let (fin, fout) = (a.number("in"), a.number("out"));
    if fin.is_none() && fout.is_none() {
        return Err(DawError::new(Code::BadArgument, "give --in, --out or both, in beats (0 removes a fade)"));
    }
    let fin = fin.map(|b| range("fade in", b, 0.0, 1.0e6, " beats")).transpose()?.map(ticks).transpose()?;
    let fout = fout.map(|b| range("fade out", b, 0.0, 1.0e6, " beats")).transpose()?.map(ticks).transpose()?;
    if let Some(&i) = idx.iter().find(|&&i| !e.project.clips[i].is_audio()) {
        return Err(refuse(format!("clip #{} is a MIDI clip: fades are for audio clips", e.project.clips[i].id)));
    }
    for &i in &idx {
        let c = e.project.clip_mut(i);
        // The fade being set wins; the other one gives way if both would not fit.
        if let Some(t) = fout {
            c.fade_out = t.min(c.length);
            c.fade_in = c.fade_in.min(c.length - c.fade_out);
        }
        if let Some(t) = fin {
            c.fade_in = t.min(c.length);
            c.fade_out = c.fade_out.min(c.length - c.fade_in);
        }
    }
    let one = &e.project.clips[idx[0]];
    let text = if idx.len() == 1 {
        format!("Clip #{} fades: in {} beats, out {} beats", one.id, short(beats(one.fade_in)), short(beats(one.fade_out)))
    } else {
        format!("Set the fades of {}", plural(idx.len(), "clip"))
    };
    Ok(Reply::new(text, json!({ "clips": idx.iter().map(|&i| clip_json(&e.project.clips[i])).collect::<Vec<_>>() })))
}

// ---------------------------------------------------------------- marked parts (ranges)
//
// A marked part is a stretch of time on some tracks: `#1,#3 <start> <end>`, in beats. Each
// command is one undo step, however many clips it cuts.

/// Track ids named by `#1,#3` (ids, as clips are named). Order kept, duplicates dropped.
fn track_ids(e: &Engine, raw: &str) -> Result<Vec<u32>, DawError> {
    let mut out = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let id: u32 = part.trim_start_matches('#').parse().map_err(|_| DawError::new(Code::TrackNotFound, format!("'{part}' is not a track id")))?;
        if e.project.track_index(id).is_none() {
            return Err(DawError::new(Code::TrackNotFound, format!("no track has id #{id}")));
        }
        if !out.contains(&id) {
            out.push(id);
        }
    }
    if out.is_empty() {
        return Err(DawError::new(Code::TrackNotFound, "no track ids given"));
    }
    Ok(out)
}

/// The marked part's tracks and its start and end in ticks.
fn marked(e: &Engine, a: &Args) -> Result<(Vec<u32>, i64, i64), DawError> {
    let tracks = track_ids(e, a.need_text("tracks")?)?;
    let (s, t) = (ticks(a.need_number("start")?)?.max(0), ticks(a.need_number("end")?)?);
    if t <= s {
        return Err(DawError::new(Code::BadArgument, "the end of the marked part must come after its start"));
    }
    Ok((tracks, s, t))
}

/// Cut every clip on `tracks` at `s` and `t`, but for those that `spare` names. Returns the clips made
/// and the ids of the clips now wholly inside the marked part.
pub(super) fn cut_marked(e: &mut Engine, tracks: &[u32], s: i64, t: i64, spare: &dyn Fn(&Clip) -> bool) -> (Vec<u32>, Vec<u32>) {
    let mut made = Vec::new();
    for at in [s, t] {
        // Clips added by the first cut sit at the end of the list; they are cut by the second.
        for i in 0..e.project.clips.len() {
            if tracks.contains(&e.project.clips[i].track)
                && !spare(&e.project.clips[i])
                && let Some(id) = split_one(e, i, at)
            {
                made.push(id);
            }
        }
    }
    let inside = e.project.clips.iter().filter(|c| tracks.contains(&c.track) && c.start >= s && c.end() <= t && !spare(c)).map(|c| c.id).collect();
    (made, inside)
}

fn range_split(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (tracks, s, t) = marked(e, a)?;
    let fades = faded_cut(e, clips_on(e, &tracks), &[s, t]);
    let (made, inside) = cut_marked(e, &tracks, s, t, &|_| false);
    if inside.is_empty() {
        return Err(refuse("there is no clip in the marked part"));
    }
    Ok(Reply::new(
        format!("Cut the marked part, beats {} to {}, into its own {}{fades}", short(beats(s)), short(beats(t)), if inside.len() == 1 { "clip".to_string() } else { plural(inside.len(), "clip") }),
        json!({ "created": made, "inside": inside, "fade_cut": !fades.is_empty() }),
    ))
}

fn range_delete(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (tracks, s, t) = marked(e, a)?;
    let fades = faded_cut(e, clips_on(e, &tracks), &[s, t]);
    let (_, inside) = cut_marked(e, &tracks, s, t, &|_| false);
    if inside.is_empty() {
        return Err(refuse("there is no clip in the marked part"));
    }
    e.project.clips.retain(|c| !inside.contains(&c.id));
    Ok(Reply::new(format!("Deleted beats {} to {} on {}{fades}", short(beats(s)), short(beats(t)), plural(tracks.len(), "track")), json!({ "removed": inside, "fade_cut": !fades.is_empty() })))
}

fn range_fade(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (tracks, s, t) = marked(e, a)?;
    let fade_in = a.need_text("side")? == "in";
    let mut faded = Vec::new();
    for i in 0..e.project.clips.len() {
        let c = &e.project.clips[i];
        if !tracks.contains(&c.track) || !c.is_audio() {
            continue;
        }
        // In: the clip starts inside the marked part and fades in to its end. Out: the clip ends
        // inside it and fades out from its start.
        let (hit, len) = if fade_in { (s <= c.start && c.start < t, t.min(c.end()) - c.start) } else { (s < c.end() && c.end() <= t, c.end() - s.max(c.start)) };
        if !hit {
            continue;
        }
        let c = e.project.clip_mut(i);
        if fade_in {
            c.fade_in = len.min(c.length);
            c.fade_out = c.fade_out.min(c.length - c.fade_in);
        } else {
            c.fade_out = len.min(c.length);
            c.fade_in = c.fade_in.min(c.length - c.fade_out);
        }
        faded.push(c.id);
    }
    if faded.is_empty() {
        let edge = if fade_in { "start" } else { "end" };
        return Err(refuse(format!("no audio clip's {edge} is inside the marked part: mark from before a clip's {edge} to fade it")));
    }
    Ok(Reply::new(format!("Faded {} {}", if fade_in { "in" } else { "out" }, plural(faded.len(), "clip")), json!({ "faded": faded })))
}

fn clip_take(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let track = track_id(e, a)?;
    let (start, length) = (ticks(a.need_number("start")?)?, ticks(a.need_number("length")?)?);
    let bad = |what: &str| DawError::new(Code::BadArgument, format!("'{what}' is not a note: each is pitch:start:length:velocity in whole numbers"));
    // The notes' own ticks per beat. A take journaled before format 10 says none and was in 960ths.
    let ppq = a.int("ppq").unwrap_or(store::OLD_PPQ);
    if !(1..=PPQ).contains(&ppq) {
        return Err(DawError::new(Code::ValueOutOfRange, format!("--ppq {ppq} must be 1 to {PPQ}")));
    }
    let scaled = |t: i64| (i128::from(t) * i128::from(PPQ) / i128::from(ppq)).try_into().map_err(|_| refuse("a note lies too far out"));
    let mut notes = Vec::new();
    for part in a.need_text("notes")?.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let n: Vec<i64> = part.split(':').map(|x| x.trim().parse().map_err(|_| bad(part))).collect::<Result<_, _>>()?;
        let [pitch, at, len, velocity] = n[..] else { return Err(bad(part)) };
        if !(0..=127).contains(&pitch) || !(1..=127).contains(&velocity) || at < 0 || len <= 0 {
            return Err(bad(part));
        }
        notes.push(Note { pitch: pitch as u8, start: scaled(at)?, length: scaled(len)?.max(1), velocity: velocity as u8 });
    }
    if notes.len() > MAX_NOTES {
        return Err(refuse(format!("a take of {} notes is more than a clip holds ({MAX_NOTES})", notes.len())));
    }
    let name = match a.text("name") {
        Some(n) => clean_name(n)?,
        // A name of its own: with Take 1 gone and Take 2 kept, the next one is no second Take 2.
        None => {
            let others: Vec<&str> = e.project.clips.iter().filter(|c| c.track == track).map(|c| c.name.as_str()).collect();
            (others.len() + 1..).map(|n| format!("Take {n}")).find(|n| !others.contains(&n.as_str())).unwrap_or_default()
        }
    };
    let count = notes.len();
    let clip = Clip { id: e.project.next_clip_id, track, name, start, length, offset: 0, gain_db: 0.0, fade_in: 0, fade_out: 0, mute: false, content: Content::Midi { notes } };
    e.project.check_clip(&clip).map_err(refuse)?;
    let id = e.project.add_clip(clip);
    let c = &e.project.clips[e.project.clips.len() - 1];
    Ok(Reply::new(format!("Recorded clip #{id} '{}': {} at beat {}", c.name, plural(count, "note"), short(beats(c.start))), clip_json(c)))
}

fn clip_rename(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = one_clip(e, a)?;
    e.project.clip_mut(i).name = clean_name(a.need_text("name")?)?;
    let c = &e.project.clips[i];
    Ok(Reply::new(format!("Clip #{} renamed to '{}'", c.id, c.name), clip_json(c)))
}

fn clip_gain(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = one_clip(e, a)?;
    e.project.clip_mut(i).gain_db = range("gain", a.need_number("db")?, -144.0, 24.0, " dB")?;
    let c = &e.project.clips[i];
    Ok(Reply::new(format!("Clip #{} gain {}", c.id, db(c.gain_db)), clip_json(c)))
}

fn clip_quantize(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = one_clip(e, a)?;
    let grid = ticks(range("grid", a.number("grid").unwrap_or(0.25), 1.0 / 64.0, 16.0, " beats")?)?.max(1);
    let only = a.text("notes").map(|raw| notes::named(&e.project.clips[i], raw)).transpose()?;
    let wanted = |k: usize| only.as_ref().is_none_or(|on| on[k]);
    let c = e.project.clip_mut(i);
    let origin = c.start - c.offset; // timeline tick of content tick 0
    // The first and last grid lines inside the clip: a note snapped to its end would neither be
    // seen nor heard (until 2026-12-22 the last notes of a take went that way).
    let (first, last) = ((c.start + grid - 1).div_euclid(grid) * grid, (c.end() - 1).div_euclid(grid) * grid);
    let (from, to) = (c.start, c.end());
    let Content::Midi { notes } = &mut c.content else {
        return Err(refuse("only MIDI clips can be quantized"));
    };
    let mut moved = 0;
    let shown = |n: &Note| first <= last && (from..to).contains(&(origin + n.start));
    for (_, n) in notes.iter_mut().enumerate().filter(|(k, n)| shown(n) && wanted(*k)) {
        let snapped = (((origin + n.start) as f64 / grid as f64).round() as i64) * grid;
        let new = snapped.clamp(first, last) - origin;
        if new != n.start {
            n.start = new;
            moved += 1;
        }
    }
    // A note that runs into the next one of its pitch ends there, as it sounds (`rack::events`): the
    // piano roll shows what is heard. (Also into one that was not asked for and stays.)
    let mut presses: Vec<(u8, i64)> = notes.iter().map(|n| (n.pitch, n.start)).collect();
    presses.sort_unstable();
    for (_, n) in notes.iter_mut().enumerate().filter(|(k, n)| shown(n) && wanted(*k)) {
        let next = presses.get(presses.partition_point(|p| *p <= (n.pitch, n.start))).filter(|p| p.0 == n.pitch);
        n.length = next.map_or(n.length, |p| n.length.min(p.1 - n.start));
    }
    let id = c.id;
    Ok(Reply::new(format!("Quantized clip #{id}: {} moved", plural(moved, "note")), json!({ "moved": moved })))
}

fn clip_list(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let only = if a.text("track").is_some() { Some(track_id(e, a)?) } else { None };
    let list: Vec<&Clip> = e.project.clips.iter().map(|c| &**c).filter(|c| only.is_none_or(|t| c.track == t)).collect();
    if list.is_empty() {
        return Ok(Reply::new("No clips.", json!([])));
    }
    let mut text = format!("{:>5}  {:<20} {:<16} {:>9} {:>9}  kind\n", "id", "name", "track", "start", "length");
    for c in &list {
        let track = e.project.track_index(c.track).map(|i| e.project.tracks[i].name.as_str()).unwrap_or("?");
        let name: String = c.name.chars().take(20).collect();
        let track: String = track.chars().take(16).collect();
        text.push_str(&format!("{:>5}  {name:<20} {track:<16} {:>9} {:>9}  {}{}\n", format!("#{}", c.id), short(beats(c.start)), short(beats(c.length)), if c.is_audio() { "audio" } else { "midi" }, if c.mute { ", muted" } else { "" }));
    }
    Ok(Reply::new(text.trim_end().to_string(), json!(list.iter().map(|c| clip_json(c)).collect::<Vec<_>>())))
}

/// Notes as the user sees them: start in beats from the clip start, and the number that `notes.*` take.
fn clip_notes(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = one_clip(e, a)?;
    let c = &e.project.clips[i];
    let Content::Midi { notes } = &c.content else { return Err(refuse("only MIDI clips have notes")) };
    let mut text = format!("Clip #{} '{}': {}\n", c.id, c.name, plural(notes.len(), "note"));
    let mut data = Vec::new();
    for (k, n) in notes.iter().enumerate() {
        let s = beats(n.start - c.offset);
        text.push_str(&format!("  {:>5}  pitch {:>3}  start {:>8}  length {:>6}  velocity {:>3}\n", k + 1, n.pitch, s, beats(n.length), n.velocity));
        data.push(json!({ "note": k + 1, "pitch": n.pitch, "start": s, "length": beats(n.length), "velocity": n.velocity }));
    }
    Ok(Reply::new(text.trim_end().to_string(), json!(data)))
}

// ---------------------------------------------------------------- notes

pub(crate) fn midi_notes(e: &mut Engine, i: usize) -> Result<(i64, &mut Vec<Note>), DawError> {
    let c = e.project.clip_mut(i);
    let offset = c.offset;
    match &mut c.content {
        Content::Midi { notes } => Ok((offset, notes)),
        Content::Audio { .. } => Err(refuse("only MIDI clips have notes")),
    }
}

fn pitch(v: i64) -> Result<u8, DawError> {
    Ok(range("pitch", v as f64, 0.0, 127.0, "")? as u8)
}

fn velocity(v: i64) -> Result<u8, DawError> {
    Ok(range("velocity", v as f64, 1.0, 127.0, "")? as u8)
}

fn find_note(notes: &[Note], p: u8, start: i64) -> Result<usize, DawError> {
    notes
        .iter()
        .position(|n| n.pitch == p && n.start == start)
        .ok_or_else(|| DawError::new(Code::NoteNotFound, format!("no note with pitch {p} starts at that position")))
}

fn note_add(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = one_clip(e, a)?;
    let p = pitch(a.need_int("pitch")?)?;
    let v = velocity(a.int("velocity").unwrap_or(100))?;
    let (start, length) = (ticks(a.need_number("start")?)?, ticks(a.need_number("length")?)?);
    let (offset, notes) = midi_notes(e, i)?;
    if notes.len() >= MAX_NOTES {
        return Err(refuse(format!("a clip holds at most {MAX_NOTES} notes")));
    }
    notes.push(Note { pitch: p, start: start + offset, length, velocity: v });
    let number = notes.len();
    check(e, i)?;
    Ok(Reply::new(format!("Added note {p} at beat {} of clip #{}", beats(start), e.project.clips[i].id), json!({ "note": number, "pitch": p, "start": beats(start) })))
}

fn note_remove(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = one_clip(e, a)?;
    let p = pitch(a.need_int("pitch")?)?;
    let start = ticks(a.need_number("start")?)?;
    let (offset, notes) = midi_notes(e, i)?;
    let k = find_note(notes, p, start + offset)?;
    notes.remove(k);
    Ok(Reply::new(format!("Removed note {p} at beat {}", beats(start)), json!({ "pitch": p, "start": beats(start) })))
}

fn note_edit(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = one_clip(e, a)?;
    let p = pitch(a.need_int("pitch")?)?;
    let start = ticks(a.need_number("start")?)?;
    let to_pitch = a.int("to-pitch").map(pitch).transpose()?;
    let to_start = a.number("to-start").map(ticks).transpose()?;
    let length = a.number("length").map(ticks).transpose()?;
    let vel = a.int("velocity").map(velocity).transpose()?;
    let (offset, notes) = midi_notes(e, i)?;
    let k = find_note(notes, p, start + offset)?;
    let n = &mut notes[k];
    if let Some(v) = to_pitch {
        n.pitch = v;
    }
    if let Some(v) = to_start {
        n.start = v + offset;
    }
    if let Some(v) = length {
        n.length = v;
    }
    if let Some(v) = vel {
        n.velocity = v;
    }
    let n = *n;
    check(e, i)?;
    Ok(Reply::new(
        format!("Note now pitch {} at beat {}, length {}, velocity {}", n.pitch, beats(n.start - offset), beats(n.length), n.velocity),
        json!({ "pitch": n.pitch, "start": beats(n.start - offset), "length": beats(n.length), "velocity": n.velocity }),
    ))
}

// ---------------------------------------------------------------- clipboard
//
// The clipboard lives in the engine, not the project, so the CLI and the window share it.
// `edit.copy` is journaled (Effect::Clipboard) so that crash recovery can replay a later paste.

fn fill_clipboard(e: &mut Engine, idx: &[usize]) {
    let first = idx.iter().map(|&i| e.project.clips[i].start).min().unwrap_or(0);
    let top = idx.iter().filter_map(|&i| e.project.track_index(e.project.clips[i].track)).min().unwrap_or(0) as i64;
    let items = idx
        .iter()
        .map(|&i| {
            let c = &e.project.clips[i];
            (c.start - first, e.project.track_index(c.track).unwrap_or(0) as i64 - top, Clip::clone(c))
        })
        .collect();
    e.clipboard = Clipboard { items, notes: Vec::new(), tempo: e.project.tempo_bpm, rate: e.project.sample_rate, journal: e.journal_no };
}

/// With `--notes`: these notes of one clip go to the clipboard. The clip, and which they are.
fn fill_with_notes(e: &mut Engine, idx: &[usize], a: &Args) -> Result<Option<(usize, Vec<bool>, usize)>, DawError> {
    let Some(raw) = a.text("notes") else { return Ok(None) };
    let [i] = *idx else { return Err(DawError::new(Code::BadArgument, "notes are copied out of one clip")) };
    let on = notes::named(&e.project.clips[i], raw)?;
    let notes = notes::copied(&e.project.clips[i], &on);
    let count = notes.len();
    e.clipboard = Clipboard { notes, journal: e.journal_no, ..Default::default() };
    Ok(Some((i, on, count)))
}

fn edit_copy(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let idx = clip_indices(e, a.need_text("clips")?)?;
    if let Some((_, _, count)) = fill_with_notes(e, &idx, a)? {
        return Ok(Reply::new(format!("Copied {}", plural(count, "note")), json!({ "clipboard": count })));
    }
    fill_clipboard(e, &idx);
    Ok(Reply::new(format!("Copied {}", plural(idx.len(), "clip")), json!({ "clipboard": idx.len() })))
}

fn edit_cut(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let idx = clip_indices(e, a.need_text("clips")?)?;
    if let Some((i, on, count)) = fill_with_notes(e, &idx, a)? {
        notes::take_out(e, i, &on)?;
        return Ok(Reply::new(format!("Cut {}", plural(count, "note")), json!({ "clip": e.project.clips[i].id, "count": count })));
    }
    fill_clipboard(e, &idx);
    let ids: Vec<u32> = idx.iter().map(|&i| e.project.clips[i].id).collect();
    let gone: std::collections::HashSet<u32> = ids.iter().copied().collect();
    e.project.clips.retain(|c| !gone.contains(&c.id));
    Ok(Reply::new(format!("Cut {}", plural(ids.len(), "clip")), json!({ "removed": ids })))
}

fn edit_paste(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    if !e.clipboard.notes.is_empty() {
        return Err(refuse(format!("the clipboard holds {}, not clips: open a MIDI clip in the piano roll, then paste", plural(e.clipboard.notes.len(), "note"))));
    }
    if e.clipboard.items.is_empty() {
        return Err(DawError::new(Code::ClipboardEmpty, "the clipboard is empty"));
    }
    let base_track = e.track_at(a, "track")? as i64;
    let at = ticks(a.need_number("at")?)?;
    let Clipboard { items, tempo, rate: copied_at, .. } = e.clipboard.clone();
    let (new, rate) = (e.project.frames_per_tick(), e.project.sample_rate);
    let old = Project { tempo_bpm: tempo, sample_rate: rate, ..Default::default() }.frames_per_tick();
    // Copied at another rate (another project, or this one before its rate changed): a file that
    // is not at this project's rate needs the same yes as an import. No silent resampling.
    if copied_at != rate
        && a.flag("convert") != Some(true)
        && let Some((source, file_rate, frames)) = items.iter().find_map(|(_, _, c)| match &c.content {
            Content::Audio { source, rate: r, frames, .. } if c.has_audio_file() && *r != rate => Some((source, *r, *frames)),
            _ => None,
        })
    {
        return Err(crate::audio::rate_refused(source, file_rate, rate, frames as f64 / f64::from(file_rate)));
    }
    let mut created = Vec::new();
    for (dt, dtrack, clip) in items {
        let ti = usize::try_from(base_track + dtrack).ok().filter(|&t| t < e.project.tracks.len());
        let Some(ti) = ti else { return Err(refuse("the pasted clips would run past the last track")) };
        let mut c = Clip { track: e.project.tracks[ti].id, ..clip };
        if c.has_audio_file() && (old != new || copied_at != rate) {
            retime(&mut c, old, new, rate, at + dt);
        }
        c.start = at + dt;
        e.project.check_clip(&c).map_err(refuse)?;
        created.push(e.project.add_clip(c));
    }
    Ok(Reply::new(format!("Pasted {} ({})", plural(created.len(), "clip"), ids_text(&created)), json!({ "created": created })))
}

// ---------------------------------------------------------------- demo song

/// A short song so the window has something to show. Deterministic, so tests and screenshots
/// match. One undo step.
fn project_demo(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    if !e.project.tracks.is_empty() {
        return Err(refuse("project.demo needs an empty project; run project.new first"));
    }
    let p = &mut e.project;
    p.name = "Demo song".into();
    p.tempo_bpm = 96.0;
    let b = |beats: i64| beats * PPQ;
    let mut seed: u64 = 7;
    let mut rnd = move || {
        seed = seed * 16807 % 2_147_483_647;
        seed as f64 / 2_147_483_647.0
    };
    let add_track = |p: &mut crucible_project::Project, name: &str, gain: f64, pan: f64| {
        let id = p.add_track(name.into());
        let t = p.tracks.last_mut().expect("just added");
        t.gain_db = gain;
        t.pan = pan;
        id
    };
    let drums = add_track(p, "Drums", 0.0, 0.0);
    let bass = add_track(p, "Bass", 0.0, 0.0);
    let keys = add_track(p, "Keys", 0.0, -0.2);
    let pad = add_track(p, "Pad", -4.5, 0.0);
    let vox = add_track(p, "Vox", -2.0, 0.0);

    // Audio clips show 2 beats into their source with 2 spare beats at the end, so both edges trim.
    let audio = |track: u32, name: &str, start: i64, len: i64| Clip {
        id: 0,
        track,
        name: name.into(),
        start: b(start),
        length: b(len),
        offset: b(2),
        gain_db: 0.0,
        fade_in: 0,
        fade_out: 0,
        mute: false,
        content: Content::Audio { source: format!("{name}.wav"), source_length: b(len + 4), frames: 0, rate: 0 },
    };
    let midi = |track: u32, name: &str, start: i64, len: i64, notes: Vec<Note>| Clip {
        id: 0,
        track,
        name: name.into(),
        start: b(start),
        length: b(len),
        offset: 0,
        gain_db: 0.0,
        fade_in: 0,
        fade_out: 0,
        mute: false,
        content: Content::Midi { notes },
    };
    let chords = |bars: i64, rnd: &mut dyn FnMut() -> f64, long_only: bool| -> Vec<Note> {
        let prog = [[57u8, 60, 64], [53, 57, 60], [48, 52, 55], [55, 59, 62]];
        let mut v = Vec::new();
        for bar in 0..bars {
            let ch = prog[(bar % 4) as usize];
            for p in ch {
                v.push(Note { pitch: p, start: b(bar * 4), length: b(4) - PPQ / 4, velocity: 80 + (rnd() * 20.0) as u8 });
            }
            if !long_only {
                for k in 0..4 {
                    v.push(Note { pitch: ch[k % 3] + 12, start: b(bar * 4 + k as i64) + PPQ / 2, length: PPQ * 45 / 100, velocity: 60 + (rnd() * 40.0) as u8 });
                }
            }
        }
        v
    };
    let bassline = |beats: i64, rnd: &mut dyn FnMut() -> f64| -> Vec<Note> {
        let roots = [45u8, 41, 36, 43];
        let mut v = Vec::new();
        for half in 0..beats * 2 {
            if rnd() < 0.18 {
                continue;
            }
            let up = if rnd() < 0.2 { 12 } else { 0 };
            v.push(Note { pitch: roots[((half / 8) % 4) as usize] + up, start: half * PPQ / 2, length: PPQ * 4 / 10, velocity: 70 + (rnd() * 40.0) as u8 });
        }
        v
    };
    let clips = vec![
        audio(drums, "Drums verse", 0, 32),
        audio(drums, "Drums chorus", 32, 32),
        midi(bass, "Bass line", 8, 24, bassline(24, &mut rnd)),
        midi(bass, "Bass chorus", 32, 32, bassline(32, &mut rnd)),
        midi(keys, "Keyscape chords", 0, 32, chords(8, &mut rnd, false)),
        midi(keys, "Chords B", 40, 24, chords(6, &mut rnd, false)),
        midi(pad, "Omnisphere pad", 16, 48, chords(12, &mut rnd, true)),
        audio(vox, "Vox take 3", 16, 16),
        audio(vox, "Vox take 5", 36, 24),
    ];
    for c in clips {
        p.check_clip(&c).map_err(refuse)?;
        p.add_clip(c);
    }
    Ok(Reply::new(format!("Demo song: {} tracks, {} clips", p.tracks.len(), p.clips.len()), json!({ "tracks": p.tracks.len(), "clips": p.clips.len() })))
}
