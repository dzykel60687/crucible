//! Several notes at once: moved, copied, made longer or louder, removed and pasted by one command.
//!
//! Notes are named by their number in the clip, as `clip.notes` lists them, from 1. A note has no id,
//! two equal ones cannot be told apart by pitch and start, and five thousand pairs of those are a line
//! of 75 KB in the crash journal, where a selection is mostly a few ranges of numbers. They are safe to
//! replay, because no command changes the order of the notes: an edit happens in place, new notes go to
//! the end, and removing closes the gap.
//!
//! Portability: no OS-specific code.

use crate::clips::{CLIP, MAX_NOTES, beats, check, midi_notes, one_clip, plural, refuse, short, ticks};
use crate::command::{Arg, Args, Kind, Reply, Spec, opt, req};
use crate::{Effect, Engine, range};
use crucible_diagnostics::{Code, DawError};
use crucible_project::{Clip, Content, Note, PPQ};
use serde_json::json;

const NOTES: Arg = req("notes", Kind::Text, "note numbers from clip.notes (7 or 1-12,15,18-20), or all: every note heard in the clip");
/// How far a note may ring into the next bar without that bar being added to the clip for it.
const RINGS_OVER: i64 = PPQ / 8;

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "notes.move",
        args: &[
            CLIP,
            NOTES,
            opt("by", Kind::Number, "beats to move, negative moves earlier"),
            opt("pitch", Kind::Int, "semitones up, negative goes down"),
            opt("copy", Kind::Bool, "leave the notes where they are and move copies of them"),
        ],
        help: "Move notes of a MIDI clip together, or copies of them. A clip grows by whole bars for copies that start past its end.",
        effect: Effect::Edit,
        run: notes_move,
    },
    Spec {
        name: "notes.resize",
        args: &[CLIP, NOTES, req("by", Kind::Number, "beats to add to each note's length, negative makes them shorter")],
        help: "Make notes longer or shorter, all by the same amount. None gets shorter than 1/64 beat.",
        effect: Effect::Edit,
        run: notes_resize,
    },
    Spec {
        name: "notes.velocity",
        args: &[CLIP, NOTES, req("by", Kind::Int, "what to add to each velocity, -126 to 126")],
        help: "Make notes louder or softer, all by the same amount. Each stays within 1 to 127.",
        effect: Effect::Edit,
        run: notes_velocity,
    },
    Spec { name: "notes.remove", args: &[CLIP, NOTES], help: "Remove notes from a MIDI clip.", effect: Effect::Edit, run: notes_remove },
    Spec {
        name: "notes.paste",
        args: &[CLIP, req("at", Kind::Number, "beats from the clip start for the earliest note")],
        help: "Paste notes copied with edit.copy --notes. A clip grows by whole bars for notes that start past its end.",
        effect: Effect::Edit,
        run: notes_paste,
    },
];

/// Whether some of a note is heard in the clip.
pub(crate) fn heard(c: &Clip, n: &Note) -> bool {
    n.start + n.length > c.offset && n.start < c.offset + c.length
}

/// Which of the clip's notes `raw` names, one `bool` for each.
pub(crate) fn named(c: &Clip, raw: &str) -> Result<Vec<bool>, DawError> {
    let Content::Midi { notes } = &c.content else { return Err(refuse("only MIDI clips have notes")) };
    if raw.trim() == "all" {
        let on: Vec<bool> = notes.iter().map(|n| heard(c, n)).collect();
        return if on.contains(&true) { Ok(on) } else { Err(DawError::new(Code::NoteNotFound, format!("clip #{} shows no notes", c.id))) };
    }
    let mut on = vec![false; notes.len()];
    for part in raw.split(',').map(str::trim) {
        let number = |s: &str| s.trim().parse::<usize>().ok();
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let Some((a, b)) = number(a).zip(number(b)).filter(|(a, b)| a <= b) else {
            return Err(DawError::new(Code::BadArgument, format!("'{}' is not a note number or a range of them (1-12,15)", part.chars().take(40).collect::<String>())));
        };
        // Before anything is marked: 1-99999999999 costs nothing.
        if a == 0 || b > notes.len() {
            return Err(DawError::new(Code::NoteNotFound, format!("clip #{} has {}; there is no note {}", c.id, plural(notes.len(), "note"), if a == 0 { 0 } else { b })));
        }
        on[a - 1..b].fill(true);
    }
    Ok(on)
}

/// A clip and which of its notes the command means.
fn chosen(e: &Engine, a: &Args) -> Result<(usize, Vec<bool>), DawError> {
    let i = one_clip(e, a)?;
    Ok((i, named(&e.project.clips[i], a.need_text("notes")?)?))
}

/// The notes meant, to be changed in place.
fn each<'a>(notes: &'a mut [Note], on: &'a [bool]) -> impl Iterator<Item = &'a mut Note> {
    notes.iter_mut().zip(on).filter(|(_, on)| **on).map(|(n, _)| n)
}

fn counted(on: &[bool]) -> usize {
    on.iter().filter(|on| **on).count()
}

/// `1 beat`, `0.25 beats`.
fn long(t: i64) -> String {
    match short(beats(t.abs())).as_str() {
        "1" => "1 beat".into(),
        b => format!("{b} beats"),
    }
}

/// `1 beat later, 2 semitones up`.
fn way(by: i64, up: i64) -> String {
    let time = format!("{} {}", long(by), if by < 0 { "earlier" } else { "later" });
    let keys = format!("{} {}", plural(up.unsigned_abs() as usize, "semitone"), if up < 0 { "down" } else { "up" });
    match (by, up) {
        (_, 0) => time,
        (0, _) => keys,
        _ => format!("{time}, {keys}"),
    }
}

fn notes_move(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (i, on) = chosen(e, a)?;
    let (by, up) = (a.number("by").map(ticks).transpose()?, a.int("pitch"));
    if by.is_none() && up.is_none() {
        return Err(DawError::new(Code::BadArgument, "give --by, --pitch or both"));
    }
    let (by, up, copy) = (by.unwrap_or(0), up.unwrap_or(0), a.flag("copy") == Some(true));
    if copy && by == 0 && up == 0 {
        return Err(refuse("a copy needs another place or pitch"));
    }
    let (c, count) = (e.project.clips[i].clone(), counted(&on));
    let (_, notes) = midi_notes(e, i)?;
    if copy && notes.len() + count > MAX_NOTES {
        return Err(refuse(format!("a clip holds at most {MAX_NOTES} notes")));
    }
    // A group keeps its shape: one note that cannot go there keeps all of them. What is heard stays
    // heard: a note goes no further left than the clip's start, or than it lies already, and starts
    // before the clip's end. (For copies the clip may grow: `make_room`.)
    let (mut keys, mut outside) = (0, 0);
    let mut moved: Vec<Note> = each(notes, &on).map(|n| *n).collect();
    for n in &mut moved {
        let shown = heard(&c, n);
        let left = if shown { n.start.min(c.offset) } else { 0 };
        let right = if shown && !copy { c.offset + c.length } else { i64::MAX };
        n.start += by;
        outside += usize::from(!(left..right).contains(&n.start));
        match i64::from(n.pitch).checked_add(up).filter(|p| (0..128).contains(p)) {
            Some(p) => n.pitch = p as u8,
            None => keys += 1,
        }
    }
    if keys > 0 {
        return Err(refuse(format!("{keys} of the notes would go past the {} key", if up < 0 { "first" } else { "last" })));
    }
    if outside > 0 {
        return Err(refuse(format!("{outside} of the notes would start outside the clip")));
    }
    if copy {
        let first = notes.len();
        notes.extend(moved);
        return added(e, i, first, format!("Copied {} {}", plural(count, "note"), way(by, up)));
    }
    each(notes, &on).zip(moved).for_each(|(n, to)| *n = to);
    check(e, i)?;
    Ok(Reply::new(format!("Moved {} {}", plural(count, "note"), way(by, up)), json!({ "clip": e.project.clips[i].id, "count": count })))
}

fn notes_resize(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (i, on) = chosen(e, a)?;
    let by = ticks(a.need_number("by")?)?;
    let c = e.project.clips[i].clone();
    for n in each(midi_notes(e, i)?.1, &on) {
        // What is heard stays heard: one that begins before the clip's edge keeps 1/64 beat from there on.
        let before = if heard(&c, n) { (c.offset - n.start).max(0) } else { 0 };
        n.length = (n.length + by).max(n.length.min(before + PPQ / 64));
    }
    check(e, i)?;
    let count = counted(&on);
    Ok(Reply::new(format!("Made {} {} {}", plural(count, "note"), long(by), if by < 0 { "shorter" } else { "longer" }), json!({ "clip": e.project.clips[i].id, "count": count })))
}

fn notes_velocity(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (i, on) = chosen(e, a)?;
    let by = range("velocity change", a.need_int("by")? as f64, -126.0, 126.0, "")? as i64;
    let mut limited = 0;
    for n in each(midi_notes(e, i)?.1, &on) {
        let to = i64::from(n.velocity) + by;
        limited += usize::from(!(1..=127).contains(&to));
        n.velocity = to.clamp(1, 127) as u8;
    }
    let count = counted(&on);
    let held = if limited > 0 { format!(", {limited} of them at the limit") } else { String::new() };
    Ok(Reply::new(format!("Velocity of {} {by:+}{held}", plural(count, "note")), json!({ "clip": e.project.clips[i].id, "count": count, "limited": limited })))
}

/// Take these notes out of a clip.
pub(crate) fn take_out(e: &mut Engine, i: usize, on: &[bool]) -> Result<(), DawError> {
    let mut k = 0;
    midi_notes(e, i)?.1.retain(|_| {
        k += 1;
        !on[k - 1]
    });
    Ok(())
}

fn notes_remove(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let (i, on) = chosen(e, a)?;
    take_out(e, i, &on)?;
    let count = counted(&on);
    Ok(Reply::new(format!("Removed {}", plural(count, "note")), json!({ "clip": e.project.clips[i].id, "count": count })))
}

/// These notes for the clipboard: in the clip's order, their starts counted from the earliest.
pub(crate) fn copied(c: &Clip, on: &[bool]) -> Vec<Note> {
    let Content::Midi { notes } = &c.content else { return Vec::new() };
    let mut out: Vec<Note> = notes.iter().zip(on).filter(|(_, on)| **on).map(|(n, _)| *n).collect();
    let first = out.iter().map(|n| n.start).min().unwrap_or(0);
    out.iter_mut().for_each(|n| n.start -= first);
    out
}

fn notes_paste(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = one_clip(e, a)?;
    let new = e.clipboard.notes.clone();
    if new.is_empty() {
        return Err(match e.clipboard.items.len() {
            0 => DawError::new(Code::ClipboardEmpty, "the clipboard is empty"),
            n => refuse(format!("the clipboard holds {}, not notes: click the timeline, then paste", plural(n, "clip"))),
        });
    }
    let at = ticks(range("position", a.need_number("at")?, 0.0, 1.0e6, " beats")?)?;
    let (offset, notes) = midi_notes(e, i)?;
    let (first, count) = (notes.len(), new.len());
    if first + count > MAX_NOTES {
        return Err(refuse(format!("a clip holds at most {MAX_NOTES} notes")));
    }
    notes.extend(new.into_iter().map(|n| Note { start: n.start + offset + at, ..n }));
    let id = e.project.clips[i].id;
    added(e, i, first, format!("Pasted {} at beat {} of clip #{id}", plural(count, "note"), short(beats(at))))
}

/// The end of a command that put new notes at the end of the list, from number `first` + 1 on.
fn added(e: &mut Engine, i: usize, first: usize, mut said: String) -> Result<Reply, DawError> {
    let grew = make_room(e, i, first)?;
    check(e, i)?;
    let c = &e.project.clips[i];
    if grew {
        said.push_str(&format!("; the clip is now {} long", long(c.length)));
    }
    let count = if let Content::Midi { notes } = &c.content { notes.len() - first } else { 0 };
    Ok(Reply::new(said, json!({ "clip": c.id, "first": first + 1, "count": count, "length": beats(c.length) })))
}

/// If one of the notes from `first_new` on starts past the clip's end, the clip grows to the end of the
/// bar where they end; up to the next clip on the track and not over it. Whether it did.
fn make_room(e: &mut Engine, i: usize, first_new: usize) -> Result<bool, DawError> {
    let c = &e.project.clips[i];
    let Content::Midi { notes } = &c.content else { return Ok(false) };
    let (old, new) = notes.split_at(first_new);
    let last = new.iter().map(|n| n.start).max().unwrap_or(0);
    if last < c.offset + c.length {
        return Ok(false);
    }
    let song = c.start - c.offset; // from the content's ticks to the song's
    let rings = new.iter().map(|n| n.start + n.length).max().unwrap_or(0);
    let [beats_a_bar, unit] = e.project.time_signature.map(i64::from);
    let bar = (beats_a_bar * 4 * PPQ / unit).max(1);
    // By where they start, and by where they end only if that is well into a bar: a bar of chords that
    // rings a little over would add two.
    let mut to = (song + (last + 1).max(rings - RINGS_OVER) + bar - 1).div_euclid(bar) * bar;
    if let Some(next) = e.project.clips.iter().filter(|o| o.track == c.track && o.id != c.id && o.start >= c.end()).min_by_key(|o| o.start) {
        let over = new.iter().filter(|n| song + n.start >= next.start).count();
        if over > 0 {
            return Err(refuse(format!("{over} of the notes would start in the next clip, '{}'", next.name)));
        }
        to = to.min(next.start);
    }
    // Trimmed off, they would sound again unasked. (One that is heard already and rings past the end just
    // rings on, as when the edge is dragged out by hand.)
    let hidden = old.iter().filter(|n| (c.end()..to).contains(&(song + n.start))).count();
    if hidden > 0 {
        let lie = if hidden == 1 { "1 note lies".to_string() } else { format!("{hidden} notes lie") };
        return Err(refuse(format!("this clip was trimmed, and {lie} hidden where it would grow. Drag its right edge out in the timeline first")));
    }
    let c = e.project.clip_mut(i);
    c.length = to - c.start;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chaos::{ok, run};
    use crucible_project as store;

    /// A track with clip #1 from beat `start`, `length` beats long.
    fn keys(start: &str, length: &str) -> Engine {
        let mut e = Engine::new();
        ok(&mut e, &format!("track.add Keys; clip.add Keys {start} {length}"));
        e
    }

    fn all(e: &Engine, id: u32) -> Vec<Note> {
        let Content::Midi { notes } = &e.project.clips[e.project.clip_index(id).unwrap()].content else { panic!("a MIDI clip") };
        notes.clone()
    }

    /// Pitch and start in beats of the content.
    fn places(e: &Engine, id: u32) -> Vec<(u8, f64)> {
        all(e, id).iter().map(|n| (n.pitch, beats(n.start))).collect()
    }

    fn code(e: &mut Engine, line: &str) -> (Code, String) {
        let was = e.project.clone();
        let err = run(e, line).expect_err(line);
        assert_eq!(e.project, was, "{line} was refused and changed something");
        (err.code, err.message)
    }

    #[test]
    fn notes_are_named_by_number() {
        let mut e = keys("0", "8");
        for k in 0..20 {
            ok(&mut e, &format!("note.add #1 {} {} 0.25", 40 + k, f64::from(k) * 0.25));
        }
        let c = e.project.clips[0].clone();
        let of = |raw: &str| named(&c, raw).map(|on| on.iter().enumerate().filter(|(_, on)| **on).map(|(k, _)| k + 1).collect::<Vec<_>>());
        assert_eq!(of("7").unwrap(), [7]);
        assert_eq!(of("1-3,15,18-20").unwrap(), [1, 2, 3, 15, 18, 19, 20]);
        assert_eq!(of("20, 1 ,2-2").unwrap(), [1, 2, 20], "any order, blanks between them");
        assert_eq!(of("3,3,1-4").unwrap(), [1, 2, 3, 4], "twice counts once");
        assert_eq!(of("all").unwrap().len(), 20);
        for (raw, wants) in [("21", "there is no note 21"), ("0", "there is no note 0"), ("5-400", "clip #1 has 20 notes; there is no note 400"), ("0-3", "there is no note 0")] {
            let err = of(raw).unwrap_err();
            assert!(err.code == Code::NoteNotFound && err.message.contains(wants), "{raw}: {err}");
        }
        for raw in ["", "x", "3-1", "1-", "-1", "1,,2", "1-2-3", "1,all", "1.5", "99999999999999999999999"] {
            assert_eq!(of(raw).unwrap_err().code, Code::BadArgument, "{raw}");
        }
        let t0 = std::time::Instant::now();
        assert_eq!(of("1-99999999999").unwrap_err().code, Code::NoteNotFound);
        assert!(t0.elapsed().as_millis() < 50, "refused before anything is done");
        // Their numbers are what the list says, and what a new note's answer says.
        let list = ok(&mut e, "clip.notes #1");
        assert!(list.text.contains("\n      7  pitch  46 "), "{}", list.text);
        assert_eq!((&list.data[6]["note"], &list.data[6]["pitch"]), (&json!(7), &json!(46)));
        assert_eq!(ok(&mut e, "note.add #1 90 0 1").data["note"], 21);
        // Those that are refused for another reason than the number.
        assert_eq!(code(&mut e, "notes.move #1 1").0, Code::BadArgument, "neither --by nor --pitch");
        assert_eq!(code(&mut e, "notes.velocity #1 1 127").0, Code::ValueOutOfRange);
        assert_eq!(code(&mut e, "notes.move #9 1 --by 1").0, Code::ClipNotFound);
    }

    /// Three bars, trimmed to the middle one: notes 1 and 5 lie outside, the tails of 2 and 4 cross the edges.
    fn trimmed() -> Engine {
        let mut e = keys("0", "12");
        ok(&mut e, "note.add #1 60 1 1; note.add #1 61 3 2; note.add #1 62 5 1; note.add #1 63 7 2; note.add #1 64 9 1");
        ok(&mut e, "clip.trim #1 --start 4 --end 8");
        e
    }

    #[test]
    fn all_is_what_is_heard() {
        for line in ["notes.move #1 all --by 0.5", "notes.move #1 all --pitch 3", "notes.resize #1 all 1", "notes.resize #1 all -5", "notes.velocity #1 all 100", "notes.remove #1 all", "clip.quantize #1 --notes all", "edit.cut #1 --notes all"] {
            let mut e = trimmed();
            let was = all(&e, 1);
            ok(&mut e, line);
            let now = all(&e, 1);
            assert_eq!((now[0], *now.last().unwrap()), (was[0], was[4]), "{line}: what is not heard stays as it was, bit for bit");
        }
        let mut e = trimmed();
        ok(&mut e, "notes.remove #1 all");
        assert_eq!(places(&e, 1), [(60, 1.0), (64, 9.0)]);
        assert_eq!(code(&mut e, "notes.remove #1 all"), (Code::NoteNotFound, "clip #1 shows no notes".into()));
    }

    #[test]
    fn a_group_moves_as_one_or_not_at_all() {
        let mut e = keys("4", "4");
        ok(&mut e, "note.add #1 60 0.5 0.5; note.add #1 64 1.02 0.5; note.add #1 67 3 2");
        assert_eq!(ok(&mut e, "notes.move #1 all --by 0.75 --pitch 2").text, "Moved 3 notes 0.75 beats later, 2 semitones up");
        assert_eq!(places(&e, 1), [(62, 1.25), (66, 1.77), (69, 3.75)], "the shape is kept, on the grid or not");
        assert_eq!(ok(&mut e, "notes.move #1 1,3 --by -1").data, json!({ "clip": 1, "count": 2 }));
        ok(&mut e, "undo; undo");
        assert_eq!(places(&e, 1), [(60, 0.5), (64, 1.02), (67, 3.0)]);
        // The clip's start and end, the first key and the last: exactly there, and not one step further.
        ok(&mut e, "notes.move #1 all --by -0.5 --pitch -60; undo; notes.move #1 all --by 0.9999999 --pitch 60; undo");
        assert_eq!(code(&mut e, "notes.move #1 all --by -0.50000011"), (Code::ClipEditRefused, "1 of the notes would start outside the clip".into()));
        assert_eq!(code(&mut e, "notes.move #1 all --by 1").0, Code::ClipEditRefused);
        assert_eq!(code(&mut e, "notes.move #1 all --pitch -61").1, "1 of the notes would go past the first key");
        assert_eq!(code(&mut e, "notes.move #1 all --pitch 61").1, "1 of the notes would go past the last key");
        assert_eq!(code(&mut e, "notes.move #1 all --pitch 9223372036854775807").1, "3 of the notes would go past the last key");
        // Moved by nothing: nothing to undo.
        let steps = e.undo.len();
        ok(&mut e, "notes.move #1 all --by 0");
        assert_eq!(e.undo.len(), steps);

        // A note whose tail alone is heard: up and down, right into the clip, and never further left.
        let mut e = trimmed();
        assert_eq!(code(&mut e, "notes.move #1 2 --by -0.25").0, Code::ClipEditRefused);
        ok(&mut e, "notes.move #1 2 --pitch 1; notes.move #1 2 --by 2");
        assert_eq!(all(&e, 1)[1].start, 5 * PPQ);
        ok(&mut e, "notes.move #1 2 --by -1");
        assert_eq!(code(&mut e, "notes.move #1 2 --by -0.25").0, Code::ClipEditRefused, "now it starts at the edge, and that is as far as it goes");
        // One that is not heard may go anywhere but before the content's start.
        ok(&mut e, "notes.move #1 1 --by -1; notes.move #1 1 --by 20");
        assert_eq!(code(&mut e, "notes.move #1 5 --by -9.5").0, Code::ClipEditRefused);

        // Only MIDI clips have notes.
        let mut e = Engine::new();
        ok(&mut e, "project.demo");
        assert_eq!(code(&mut e, "notes.remove #1 all"), (Code::ClipEditRefused, "only MIDI clips have notes".into()));
    }

    #[test]
    fn a_copy_goes_to_the_end_of_the_list() {
        let mut e = keys("0", "8");
        ok(&mut e, "note.add #1 60 0 1 --velocity 80; note.add #1 64 1 0.5; note.add #1 67 2 1");
        let was = all(&e, 1);
        let r = ok(&mut e, "notes.move #1 3,1 --by 4 --pitch 12 --copy on");
        assert_eq!((r.text.as_str(), &r.data), ("Copied 2 notes 4 beats later, 12 semitones up", &json!({ "clip": 1, "first": 4, "count": 2, "length": 8.0 })));
        let now = all(&e, 1);
        assert_eq!(now[..3], was[..], "the originals are as they were");
        assert_eq!(now[3..], [Note { pitch: 72, start: 4 * PPQ, ..was[0] }, Note { pitch: 79, start: 6 * PPQ, ..was[2] }], "in the order of their originals");
        ok(&mut e, "undo");
        assert_eq!(all(&e, 1), was);
        assert_eq!(code(&mut e, "notes.move #1 1 --by 0 --pitch 0 --copy on"), (Code::ClipEditRefused, "a copy needs another place or pitch".into()));
        assert_eq!(code(&mut e, "notes.move #1 1 --by -1 --copy on").0, Code::ClipEditRefused, "before the clip's start");
        // A clip holds so many, and no more.
        let Content::Midi { notes } = &mut e.project.clip_mut(0).content else { panic!() };
        notes.resize(MAX_NOTES - 1, was[0]);
        assert_eq!(code(&mut e, "notes.move #1 1,2 --by 1 --copy on").1, "a clip holds at most 100000 notes");
        ok(&mut e, "edit.copy #1 --notes 1,2");
        assert_eq!(code(&mut e, "notes.paste #1 1").1, "a clip holds at most 100000 notes");
        ok(&mut e, "notes.move #1 1 --by 1 --copy on");
    }

    #[test]
    fn the_clip_grows_for_new_notes_by_whole_bars() {
        // The time signature, where the clip starts, how long it is, and how long it is after a copy of
        // its first note (at its start) is put on the beat after its end.
        for (time, start, length, at, grown) in [("4 4", "0", "4", 4.0, 8.0), ("3 4", "3", "3", 3.0, 6.0), ("7 8", "0", "3.5", 3.5, 7.0), ("4 4", "1.5", "4", 4.0, 6.5), ("4 4", "0", "4", 9.0, 12.0)] {
            let mut e = keys(start, length);
            ok(&mut e, &format!("project.signature {time}; note.add #1 60 0 0.5"));
            let was = e.project.clone();
            let r = ok(&mut e, &format!("notes.move #1 1 --by {at} --copy on"));
            assert_eq!(r.data["length"], grown, "{time}, from {start}: {}", r.text);
            assert!(r.text.ends_with(&format!("; the clip is now {} beats long", short(grown))), "{}", r.text);
            ok(&mut e, "undo");
            assert_eq!(e.project, was, "one step takes the note and the length back");
        }
        // A bar of chords that rings a little over is a bar, and so is its copy.
        let mut e = keys("0", "4");
        ok(&mut e, "note.add #1 60 0 4.05; note.add #1 64 2 2.05");
        assert_eq!(ok(&mut e, "notes.move #1 all --by 4 --copy on").data["length"], 8.0, "one bar more, not two");
        ok(&mut e, "undo; clip.add Keys 8 4; note.add #2 40 0 1");
        assert_eq!(ok(&mut e, "notes.move #1 all --by 4 --copy on").data["length"], 8.0, "and before the next clip there is room for it");
        // (The first two still ring past the end that was; they are heard, so they are not in the way.)
        // A little is an eighth of a beat, and not more.
        for (rings, grown) in [("4.125", 8.0), ("4.1251", 12.0)] {
            let mut e = keys("0", "4");
            ok(&mut e, &format!("note.add #1 60 0 {rings}"));
            assert_eq!(ok(&mut e, "notes.move #1 1 --by 4 --copy on").data["length"], grown, "{rings} beats");
        }
        // On the next clip's place no note may start.
        ok(&mut e, "clip.rename #2 'Chords B'");
        assert_eq!(code(&mut e, "notes.move #1 3,4 --by 2.5 --copy on"), (Code::ClipEditRefused, "1 of the notes would start in the next clip, 'Chords B'".into()));
        // It grows up to it, and what rings on is cut there.
        ok(&mut e, "clip.move #2 --to 11; notes.move #1 3 --by 6 --copy on");
        assert_eq!(e.project.clips[0].end(), 11 * PPQ);
        // One that lies over this clip already does not count, nor does another track's.
        ok(&mut e, "undo; clip.move #2 --to 6; track.add Other; clip.add Other 8 4; notes.move #1 3 --by 6 --copy on");
        assert_eq!(e.project.clips[0].end(), 16 * PPQ, "from beat 10 to 14.05");

        // What was trimmed off does not come back unasked.
        let mut e = trimmed();
        assert_eq!(code(&mut e, "notes.move #1 3 --by 4 --copy on").1, "this clip was trimmed, and 1 note lies hidden where it would grow. Drag its right edge out in the timeline first");
        ok(&mut e, "notes.remove #1 5; notes.move #1 3 --by 4 --copy on");
        assert_eq!((e.project.clips[0].start, e.project.clips[0].end()), (4 * PPQ, 12 * PPQ), "a note that is heard and rings past the end is not in the way");
        // Into the clip there is always room, whatever lies hidden.
        let mut e = trimmed();
        assert_eq!(ok(&mut e, "notes.move #1 3 --by 2.9 --copy on").data["length"], 4.0);
    }

    #[test]
    fn quantize_can_take_some_notes_only() {
        let mut e = keys("0.5", "4");
        ok(&mut e, "note.add #1 60 0.6 2; note.add #1 64 0.6 1; note.add #1 60 2.1 1");
        assert_eq!(ok(&mut e, "clip.quantize #1 --grid 1 --notes 1").data["moved"], 1);
        assert_eq!(places(&e, 1), [(60, 0.5), (64, 0.6), (60, 2.1)], "on the song's grid, and only the one asked for");
        assert_eq!(all(&e, 1)[0].length, PPQ * 16 / 10, "it ends where the next of its pitch begins, asked for or not");
        ok(&mut e, "clip.quantize #1 --grid 1");
        assert_eq!(places(&e, 1), [(60, 0.5), (64, 0.5), (60, 2.5)], "without it the whole clip, as before");
        assert_eq!(code(&mut e, "clip.quantize #1 --notes 4").0, Code::NoteNotFound);
    }

    #[test]
    fn velocity_and_length_stay_in_their_limits() {
        let mut e = keys("0", "4");
        ok(&mut e, "note.add #1 60 0 1 --velocity 100; note.add #1 61 1 0.5 --velocity 120; note.add #1 62 2 0.25 --velocity 5; clip.take Keys 8 1 60:0:1:9 --ppq 9600000");
        let r = ok(&mut e, "notes.velocity #1 1-3 7");
        assert_eq!((r.text.as_str(), &r.data), ("Velocity of 3 notes +7", &json!({ "clip": 1, "count": 3, "limited": 0 })));
        assert_eq!(ok(&mut e, "notes.velocity #1 all 10").text, "Velocity of 3 notes +10, 1 of them at the limit");
        assert_eq!(all(&e, 1).iter().map(|n| n.velocity).collect::<Vec<_>>(), [117, 127, 22]);
        ok(&mut e, "notes.velocity #1 all -126");
        assert_eq!(all(&e, 1).iter().map(|n| n.velocity).collect::<Vec<_>>(), [1, 1, 1]);
        assert_eq!(ok(&mut e, "notes.resize #1 all -0.3").text, "Made 3 notes 0.3 beats shorter");
        assert_eq!(all(&e, 1).iter().map(|n| n.length).collect::<Vec<_>>(), [PPQ * 7 / 10, PPQ / 5, PPQ / 64], "none shorter than 1/64 beat");
        // One that was shorter already is not made longer by it.
        ok(&mut e, "notes.resize #2 all -1");
        assert_eq!(all(&e, 2)[0].length, 1);
        assert_eq!(ok(&mut e, "notes.resize #2 all 1").text, "Made 1 note 1 beat longer");
        // What is heard stays heard: of one that begins before the clip's edge, 1/64 beat from there on.
        let mut e = trimmed();
        ok(&mut e, "notes.resize #1 all -5; notes.resize #1 all -5");
        assert_eq!(all(&e, 1)[1], Note { pitch: 61, start: 3 * PPQ, length: PPQ + PPQ / 64, velocity: 100 });
        assert_eq!(ok(&mut e, "notes.velocity #1 all 1").data["count"], 3, "all three are still there");
        // One that lies outside is nobody's business but the console's.
        ok(&mut e, "notes.resize #1 1 -5");
        assert_eq!(all(&e, 1)[0].length, PPQ / 64);
    }

    #[test]
    fn equal_notes_can_be_told_apart() {
        let mut e = keys("0", "4");
        ok(&mut e, "note.add #1 60 1 1; note.add #1 60 1 1; notes.move #1 2 --by 1");
        assert_eq!(places(&e, 1), [(60, 1.0), (60, 2.0)]);
        ok(&mut e, "undo; notes.remove #1 1");
        assert_eq!(places(&e, 1), [(60, 1.0)]);
    }

    #[test]
    fn notes_are_copied_cut_and_pasted_between_clips() {
        let mut e = keys("0", "8");
        ok(&mut e, "note.add #1 60 2.02 1 --velocity 70; note.add #1 64 1.52 0.5; note.add #1 67 5 0.5; clip.add Keys 16 4; clip.trim #2 --start 17");
        assert_eq!(ok(&mut e, "edit.copy #1 --notes 1-2").text, "Copied 2 notes");
        let r = ok(&mut e, "notes.paste #2 0.5");
        assert_eq!((r.text.as_str(), &r.data), ("Pasted 2 notes at beat 0.5 of clip #2", &json!({ "clip": 2, "first": 1, "count": 2, "length": 3.0 })));
        let got = all(&e, 2);
        assert_eq!(got.iter().map(|n| (n.pitch, n.start, n.velocity)).collect::<Vec<_>>(), [(60, PPQ * 2, 70), (64, PPQ * 3 / 2, 100)], "the earliest at the place asked for, in the clip's order");
        // Pasted past the end, the clip grows; cut, they are gone and can be pasted.
        assert_eq!(ok(&mut e, "notes.paste #2 4").text, "Pasted 2 notes at beat 4 of clip #2; the clip is now 7 beats long");
        assert_eq!(ok(&mut e, "edit.cut #1 --notes 2,3").data, json!({ "clip": 1, "count": 2 }));
        assert_eq!(places(&e, 1), [(60, 2.02)]);
        ok(&mut e, "notes.paste #1 0");
        assert_eq!(places(&e, 1), [(60, 2.02), (64, 0.0), (67, 3.48)]);
        ok(&mut e, "undo; undo");
        assert_eq!(places(&e, 1).len(), 3, "the cut taken back");
        assert_eq!(code(&mut e, "notes.paste #1 -1").0, Code::ValueOutOfRange);
        assert_eq!(code(&mut e, "edit.copy #1,#2 --notes 1"), (Code::BadArgument, "notes are copied out of one clip".into()));
        assert_eq!(code(&mut e, "edit.cut #1 --notes 9").0, Code::NoteNotFound);
    }

    #[test]
    fn clips_and_notes_do_not_mix_in_the_clipboard() {
        let mut e = keys("0", "4");
        ok(&mut e, "note.add #1 60 0 1");
        assert_eq!(code(&mut e, "notes.paste #1 0").0, Code::ClipboardEmpty);
        ok(&mut e, "edit.copy #1");
        assert_eq!(code(&mut e, "notes.paste #1 0"), (Code::ClipEditRefused, "the clipboard holds 1 clip, not notes: click the timeline, then paste".into()));
        ok(&mut e, "edit.copy #1 --notes 1");
        assert_eq!(code(&mut e, "edit.paste Keys 8"), (Code::ClipEditRefused, "the clipboard holds 1 note, not clips: open a MIDI clip in the piano roll, then paste".into()));
        ok(&mut e, "edit.cut #1; edit.paste Keys 8");
        assert_eq!(e.project.clips[0].start, 8 * PPQ);
        // Into another project, by beats, as clips.
        ok(&mut e, "edit.copy #2 --notes 1; project.new Other --discard; project.tempo 77; track.add Keys; clip.add Keys 0 4; notes.paste #1 1");
        assert_eq!(places(&e, 1), [(60, 1.0)]);
    }

    /// As `clipboard_paste_survives_a_crash` for clips: also of notes copied before the last save, when the
    /// journal began afresh and does not know them.
    #[test]
    fn pasted_notes_survive_a_crash() {
        for saved_between in [false, true] {
            let dir = crucible_diagnostics::test_folder(&format!("notes-crash-{saved_between}"));
            let _ = std::fs::remove_dir_all(&dir);
            let mut e = keys("0", "4");
            ok(&mut e, &format!("note.add #1 60 0.1 1; note.add #1 64 1 1; project.save \"{}\"", dir.display()));
            ok(&mut e, "edit.copy #1 --notes 1-2");
            if saved_between {
                ok(&mut e, "note.add #1 30 3 1; project.save");
            }
            ok(&mut e, "notes.paste #1 5; notes.move #1 all --pitch 3; notes.velocity #1 2 -9; notes.move #1 1 --by 0.5 --copy on; notes.remove #1 1");
            let expected = e.project.clone();
            drop(e); // "crash"
            let mut again = Engine::new();
            ok(&mut again, &format!("project.open \"{}\"", dir.display()));
            assert_eq!(again.project, expected, "saved between copy and paste: {saved_between}");
            again.close();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_change_to_five_thousand_notes_is_a_short_line() {
        let dir = crucible_diagnostics::test_folder("notes-journal");
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = keys("0", "2000");
        let Content::Midi { notes } = &mut e.project.clip_mut(0).content else { panic!() };
        notes.extend((0..5_000).map(|k| Note { pitch: 30 + (k % 60) as u8, start: k * PPQ / 4, length: PPQ / 4, velocity: 100 }));
        ok(&mut e, &format!("project.save \"{}\"; track.gain Keys -1", dir.display()));
        let journal = crate::side_of(e.file().unwrap()).join(store::JOURNAL_FILE);
        let size = || std::fs::metadata(&journal).unwrap().len();
        for line in ["notes.move #1 all --by 1", "notes.move #1 1-4999 --pitch 3", "notes.velocity #1 all 5", "notes.resize #1 all -0.05", "clip.quantize #1 --grid 1 --notes 2-5000", "notes.remove #1 1-4000"] {
            let was = size();
            ok(&mut e, line);
            let grew = size() - was;
            assert!((1..200).contains(&grew), "{line}: {grew} bytes");
        }
        e.close();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
