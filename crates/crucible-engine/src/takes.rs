//! Several takes over each other on one track: mute some of them, or keep one (Q35).
//!
//! Portability: no OS-specific code.

use super::clips::{CLIPS, clip_indices, clip_json, cut_marked, faded_cut, plural, refuse};
use super::{Engine, ON_OFF};
use crate::Effect;
use crate::command::{Args, Kind, Reply, Spec, opt};
use crucible_diagnostics::DawError;
use crucible_project::{Clip, Content, PPQ, Project};
use serde_json::json;
use std::collections::HashSet;

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "clip.mute",
        args: &[CLIPS, opt("state", Kind::Choice(ON_OFF), "on (default) or off")],
        help: "Mute or unmute clips. A muted clip stays where it is; neither playback nor an export has it.",
        effect: Effect::Edit,
        run: clip_mute,
    },
    Spec {
        name: "clip.keep",
        args: &[CLIPS],
        help: "Keep only these clips where they lie: what other clips of the same kind (audio or MIDI) on the same track have between a clip's start and its end is deleted. The audio files are not touched.",
        effect: Effect::Edit,
        run: clip_keep,
    },
];

/// "clip #4", or "3 clips".
fn named(e: &Engine, idx: &[usize]) -> String {
    if let [i] = idx { format!("clip #{}", e.project.clips[*i].id) } else { plural(idx.len(), "clip") }
}

fn clip_mute(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let idx = clip_indices(e, a.need_text("clips")?)?;
    let mute = a.text("state") != Some("off");
    for &i in &idx {
        // (One that is so already is not a changed one, for the window and for Undo.)
        if e.project.clips[i].mute != mute {
            e.project.clip_mut(i).mute = mute;
        }
    }
    let text = format!("{} {}", if mute { "Muted" } else { "Unmuted" }, named(e, &idx));
    Ok(Reply::new(text, json!({ "clips": idx.iter().map(|&i| clip_json(&e.project.clips[i])).collect::<Vec<_>>() })))
}

/// 30 ms, in ticks.
fn least(p: &Project) -> i64 {
    (0.03 * p.tempo_bpm / 60.0 * PPQ as f64) as i64
}

/// A rest of a clip that nobody would keep: under 30 ms, or MIDI in which no note is seen. (A trim or a
/// cut leaves notes hidden beyond an edge: they do not count.)
fn is_crumb(p: &Project, c: &Clip) -> bool {
    let shown = |notes: &[crucible_project::Note]| notes.iter().any(|n| n.start < c.offset + c.length && n.start + n.length > c.offset);
    c.length < least(p) || matches!(&c.content, Content::Midi { notes } if !shown(notes))
}

/// Takes of each other are clips of one kind: a guide recording under a MIDI take is none (D-060).
fn clip_keep(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let idx = clip_indices(e, a.need_text("clips")?)?;
    let kept: Vec<u32> = idx.iter().map(|&i| e.project.clips[i].id).collect();
    let keep: HashSet<u32> = kept.iter().copied().collect();
    let spans: Vec<(u32, i64, i64, bool)> = idx.iter().map(|&i| &e.project.clips[i]).map(|c| (c.track, c.start, c.end(), c.is_audio())).collect();
    let others = |c: &Clip, &(track, s, t, audio): &(u32, i64, i64, bool)| c.track == track && c.start < t && c.end() > s && c.is_audio() == audio && !keep.contains(&c.id);
    let near: Vec<u32> = e.project.clips.iter().filter(|c| spans.iter().any(|x| others(c, x))).map(|c| c.id).collect();
    if near.is_empty() {
        let these = if idx.len() == 1 { format!("of its kind shares time with {} on its track", named(e, &idx)) } else { "of their kind shares time with these clips on their tracks".to_string() };
        return Err(refuse(format!("no other clip {these}")));
    }
    let (mut made, mut fades) = (Vec::new(), "");
    for x @ &(track, s, t, audio) in &spans {
        // Those there now: a piece that the span before left over is cut by this one. (A fade that goes with
        // its crumb is not cut: takes seldom end at the same moment.)
        for (at, before) in [(s, true), (t, false)] {
            let left = |c: &Clip| if before { s - c.start } else { c.end() - t };
            let on = (0..e.project.clips.len()).filter(|&i| Some(&e.project.clips[i]).is_some_and(|c| others(c, x) && left(c) >= least(&e.project)));
            if fades.is_empty() {
                fades = faded_cut(e, on, &[at]);
            }
        }
        let (new, inside) = cut_marked(e, &[track], s, t, &|c| c.is_audio() != audio || keep.contains(&c.id));
        e.project.clips.retain(|c| !inside.contains(&c.id));
        made.extend(new);
    }
    let crumbs: Vec<u32> = near.iter().chain(&made).copied().filter(|id| e.project.clip_index(*id).is_some_and(|i| is_crumb(&e.project, &e.project.clips[i]))).collect();
    e.project.clips.retain(|c| !crumbs.contains(&c.id));
    let mut unmuted = Vec::new();
    for &id in &kept {
        if let Some(i) = e.project.clip_index(id).filter(|&i| e.project.clips[i].mute) {
            e.project.clip_mut(i).mute = false;
            unmuted.push(id);
        }
    }
    let (pieces, _): (Vec<u32>, _) = made.into_iter().partition(|id| e.project.clip_index(*id).is_some());
    let removed: Vec<u32> = near.iter().copied().filter(|id| e.project.clip_index(*id).is_none()).collect();
    let what = if let [id] = kept[..] { format!("clip #{id}") } else { plural(kept.len(), "clip") };
    Ok(Reply::new(
        format!("Kept only {what} there: {} {} cut or removed{fades}", plural(near.len(), "other clip"), if near.len() == 1 { "was" } else { "were" }),
        json!({ "kept": kept, "removed": removed, "pieces": pieces, "unmuted": unmuted, "fade_cut": !fades.is_empty() }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{self, Part};
    use crate::chaos::{Dice, Place, ok, run, runs};
    use crate::keeping::crash;
    use crucible_diagnostics::Code;
    use crucible_project::Note;

    const BEAT: i64 = PPQ;

    /// What the song is as a file.
    fn heard(e: &mut Engine, at: &Place) -> Vec<f32> {
        ok(e, &format!("project.export {} --bits 32f --end 8 --replace", at.q("mix.wav")));
        hound::WavReader::open(at.0.join("mix.wav")).unwrap().samples::<f32>().map(Result::unwrap).collect()
    }

    fn loud(x: &[f32]) -> f32 {
        x.iter().fold(0.0, |m, v| m.max(v.abs()))
    }

    /// Start, end and offset of every clip but `kept`, in the song's order, in beats.
    fn rest(e: &Engine, kept: &[u32]) -> Vec<(f64, f64, f64)> {
        let beats = |t: i64| t as f64 / BEAT as f64;
        let mut v: Vec<_> = e.project().clips.iter().filter(|c| !kept.contains(&c.id)).map(|c| (beats(c.start), beats(c.end()), beats(c.offset))).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v
    }

    fn clip(e: &Engine, id: u32) -> &Clip {
        &e.project().clips[e.project().clip_index(id).expect("the clip is there")]
    }

    /// A track with an instrument, at 120 BPM.
    fn keys() -> Engine {
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; track.add One; instrument.set One \"{}\"", crate::rack::test_synth()));
        e
    }

    #[test]
    fn a_muted_clip_is_not_heard() {
        let at = Place::new("mute-heard");
        let mut e = keys();
        ok(&mut e, &format!("clip.place One 0 {}; clip.add One 1 2; note.add 2 69 0 2", at.wav("a.wav")));
        let both = heard(&mut e, &at);
        for id in [1, 2] {
            ok(&mut e, &format!("clip.remove {id}"));
            let without = heard(&mut e, &at);
            ok(&mut e, &format!("undo; clip.mute {id}"));
            assert!(heard(&mut e, &at) == without, "clip {id} muted is clip {id} removed");
            assert!(without != both && loud(&without) > 0.05);
            ok(&mut e, &format!("clip.mute {id} --state off"));
            assert!(heard(&mut e, &at) == both, "and unmuted it is there again");
        }
        e.close();
    }

    /// A key struck again in a clip over the first ends the first one's note there. Not when it is muted.
    #[test]
    fn a_muted_take_gives_the_other_its_notes_back() {
        let at = Place::new("mute-notes");
        let mut e = keys();
        ok(&mut e, "clip.add One 0 4; note.add 1 69 0 4");
        let alone = heard(&mut e, &at);
        ok(&mut e, "clip.add One 1 1; note.add 2 69 0 1");
        // Beat 3 is 1.5 s in.
        let late = |x: &[f32]| loud(&x[2 * 72_000..2 * 73_000]);
        assert_eq!(late(&heard(&mut e, &at)), 0.0, "the short note ended the long one");
        ok(&mut e, "clip.mute 2");
        assert!(late(&alone) > 0.05 && heard(&mut e, &at) == alone);
        e.close();
    }

    #[test]
    fn muting_several_is_one_undo_step() {
        let mut e = Engine::new();
        ok(&mut e, "project.new; track.add One; clip.add One 0 4; clip.add One 0 4; clip.add One 0 4");
        let muted = |e: &Engine| e.project().clips.iter().map(|c| c.mute).collect::<Vec<_>>();
        assert_eq!(ok(&mut e, "clip.mute 1").text, "Muted clip #1");
        assert_eq!(ok(&mut e, "clip.mute 1,2,3").text, "Muted 3 clips");
        assert_eq!(muted(&e), [true; 3]);
        // What is so already makes no step.
        let steps = e.undo.len();
        let r = ok(&mut e, "clip.mute 2,3 --state on");
        assert_eq!((r.text.as_str(), e.undo.len(), r.data["clips"][1]["mute"].as_bool()), ("Muted 2 clips", steps, Some(true)));
        ok(&mut e, "undo");
        assert_eq!(muted(&e), [true, false, false], "one step for all of them");
        assert!(ok(&mut e, "clip.list").text.contains("midi, muted"));
        assert_eq!(ok(&mut e, "clip.mute 1 --state off").text, "Unmuted clip #1");
        assert_eq!(run(&mut e, "clip.mute 1,9").unwrap_err().code, Code::ClipNotFound);
    }

    #[test]
    fn copies_and_halves_of_a_muted_clip_are_muted() {
        for (line, clips, muted) in [
            ("clip.split 1 2", 2, 2),
            ("range.split 1 1 2", 3, 3),
            ("clip.copy 1 --to 8", 2, 2),
            ("edit.cut 1; edit.paste One 8", 1, 1),
            ("clip.trim 1 --start 1", 1, 1),
            ("clip.move 1 --by 3", 1, 1),
            ("clip.take One 0 4 60:0:960:100", 2, 1),
        ] {
            let mut e = Engine::new();
            ok(&mut e, "project.new; track.add One; clip.add One 0 4; note.add 1 60 0 4; clip.mute 1");
            ok(&mut e, line);
            let c = &e.project().clips;
            assert_eq!((c.len(), c.iter().filter(|c| c.mute).count()), (clips, muted), "{line}");
        }
    }

    /// One clip is kept from beat 4 to 8, and another one lies from `from` to `to`.
    #[test]
    fn keep_only_this_one() {
        let at = Place::new("keep-one");
        let wav = at.wav("a.wav"); // 8 beats of it at 480 BPM
        type Row = (f64, f64, &'static [(f64, f64, f64)], &'static [u32], &'static [u32]);
        let table: [Row; 6] = [
            (5.0, 7.0, &[], &[2], &[]),
            (4.0, 8.0, &[], &[2], &[]),
            (2.0, 6.0, &[(2.0, 4.0, 0.0)], &[], &[]),
            (6.0, 10.0, &[(8.0, 10.0, 2.0)], &[2], &[3]),
            (3.0, 9.0, &[(3.0, 4.0, 0.0), (8.0, 9.0, 5.0)], &[], &[4]),
            (7.0, 11.0, &[(8.0, 11.0, 1.0)], &[2], &[3]),
        ];
        for (audio, muted) in [(true, false), (false, false), (true, true), (false, true)] {
            let lay = |e: &mut Engine, id: u32, from: f64, to: f64| {
                if audio {
                    ok(e, &format!("clip.place One {from} {wav}; clip.trim {id} --end {to}; clip.fade {id} --in 0.25 --out 0.25"));
                } else {
                    ok(e, &format!("clip.add One {from} {}; note.add {id} 60 0 {}", to - from, to - from));
                }
            };
            for (from, to, left, removed, pieces) in &table {
                let what = format!("{from} to {to}, audio: {audio}, muted: {muted}");
                let mut e = Engine::new();
                ok(&mut e, "project.new; project.tempo 480; track.add One");
                lay(&mut e, 1, 4.0, 8.0);
                lay(&mut e, 2, *from, *to);
                if muted {
                    ok(&mut e, "clip.mute 2");
                }
                let kept = clip(&e, 1).clone();
                let r = ok(&mut e, "clip.keep 1");
                assert_eq!(*clip(&e, 1), kept, "{what}: the kept one changed");
                assert_eq!(rest(&e, &[1]), *left, "{what}");
                assert_eq!(r.data, json!({ "kept": [1], "removed": removed, "pieces": pieces, "unmuted": [], "fade_cut": false }), "{what}");
                assert_eq!(r.text, "Kept only clip #1 there: 1 other clip was cut or removed", "{what}");
                let fades: Vec<(i64, i64)> = e.project().clips.iter().filter(|c| c.id != 1).map(|c| (c.fade_in, c.fade_out)).collect();
                let quarter = if audio { BEAT / 4 } else { 0 };
                let want: Vec<_> = left.iter().map(|(a, b, _)| (if a == from { quarter } else { 0 }, if b == to { quarter } else { 0 })).collect();
                assert_eq!(fades, want, "{what}: a fade stays with the end it belongs to");
                assert!(e.project().clips.iter().filter(|c| c.id != 1).all(|c| c.mute == muted), "{what}: what is left is as it was");
                e.close();
            }
        }
        // A fade that the cut goes through.
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; project.tempo 480; track.add One; clip.place One 4 {wav}; clip.place One 2 {wav}; clip.trim 2 --end 6; clip.fade 2 --out 3"));
        let r = ok(&mut e, "clip.keep 1");
        assert!(r.text.contains("fade was cut") && r.data["fade_cut"] == true, "{}", r.text);
        e.close();
    }

    /// Two takes never end at the same moment, and a fade at the older one's end is then cut. Nothing is said
    /// of it if nothing is left of that end.
    #[test]
    fn a_fade_that_goes_with_its_crumb_is_not_told() {
        let at = Place::new("keep-fade");
        let wav = at.wav("a.wav");
        // At 480 BPM 30 ms are 0.24 beats.
        for (from, to, told) in [(0.9, 5.1, false), (0.9, 6.0, false), (0.9, 5.3, true), (0.7, 5.1, true), (1.0, 5.1, false), (1.0, 5.3, true)] {
            let mut e = Engine::new();
            ok(&mut e, &format!("project.new; project.tempo 480; track.add One; clip.place One 1 {wav}; clip.trim 1 --end 5; clip.place One {from} {wav}; clip.trim 2 --end {to}; clip.fade 2 --in 0.5 --out 0.5"));
            let r = ok(&mut e, "clip.keep 1");
            assert_eq!((r.text.contains("fade was cut"), r.data["fade_cut"].as_bool()), (told, Some(told)), "{from} to {to}: {}", r.text);
            e.close();
        }
    }

    /// Any clips, and any of them kept: of the others all is left that lies under no kept one of their kind on
    /// their track, with the notes that sound there, and nothing else. (Worked out here from the clips as
    /// they were, not by cutting one after the other.)
    #[test]
    fn what_no_kept_clip_covers_is_left() {
        // A clip's notes between two places in the song, as they sound: pitch, start, end, velocity.
        let seen = |c: &Clip, s: i64, t: i64| -> Vec<(u8, i64, i64, u8)> {
            let Content::Midi { notes } = &c.content else { return Vec::new() };
            let at = c.start - c.offset;
            let mut v: Vec<_> = notes.iter().map(|n| (n.pitch, (at + n.start).max(s).max(c.start), (at + n.start + n.length).min(t).min(c.end()), n.velocity)).filter(|n| n.1 < n.2).collect();
            v.sort_unstable();
            v
        };
        let mut cuts = 0;
        for seed in runs(6) {
            let mut d = Dice(seed * 7_919 + 3);
            for turn in 0..60 {
                let mut e = Engine::new();
                let tempo = *d.of(&[20.0, 120.0, 240.0, 999.0]);
                ok(&mut e, &format!("project.new; project.tempo {tempo}; track.add One; track.add Two"));
                let least = (0.03 * tempo / 60.0 * BEAT as f64) as i64;
                // On the grid, and a little beside it: slivers just under and just over 30 ms.
                let place = |d: &mut Dice, n: usize| d.roll(n) as i64 * BEAT / 4 + [0, 0, 0, least - 1, least, least + 1][d.roll(6)];
                for id in 0..2 + d.roll(7) as u32 {
                    let (start, length, offset) = (place(&mut d, 32), BEAT / 4 + place(&mut d, 24), d.roll(3) as i64 * BEAT);
                    let content = if d.percent(40) {
                        Content::Audio { source: "none.wav".into(), source_length: offset + length, frames: 0, rate: 0 }
                    } else {
                        Content::Midi { notes: (0..d.roll(6)).map(|_| Note { pitch: 60 + d.roll(4) as u8, start: place(&mut d, 28), length: 1 + place(&mut d, 12), velocity: 1 + d.roll(127) as u8 }).collect() }
                    };
                    let fade = if matches!(content, Content::Audio { .. }) { [0, BEAT / 8][d.roll(2)] } else { 0 };
                    let track = 1 + d.roll(2) as u32;
                    e.project.add_clip(Clip { id: 0, track, name: format!("C{id}"), start, length, offset, gain_db: 0.0, fade_in: fade, fade_out: fade, mute: d.percent(30), content });
                    e.project.check_clip(&e.project.clips[id as usize]).unwrap();
                }
                let before = e.project().clone();
                let keep: Vec<u32> = (0..1 + d.roll(3)).map(|_| before.clips[d.roll(before.clips.len())].id).collect();
                let covers = |k: &Clip, c: &Clip| k.track == c.track && k.is_audio() == c.is_audio() && k.start < c.end() && k.end() > c.start;
                let kept: Vec<&Clip> = before.clips.iter().map(|c| &**c).filter(|c| keep.contains(&c.id)).collect();
                let line = format!("clip.keep {}", keep.iter().map(|k| format!("#{k}")).collect::<Vec<_>>().join(","));
                let what = format!("seed {seed}, turn {turn}: {line}");
                let mut want = Vec::new();
                let mut any = false;
                for c in before.clips.iter().filter(|c| !keep.contains(&c.id)) {
                    let mut over: Vec<(i64, i64)> = kept.iter().filter(|k| covers(k, c)).map(|k| (k.start, k.end())).collect();
                    any |= !over.is_empty();
                    over.sort_unstable();
                    let (mut at, untouched) = (c.start, over.is_empty());
                    over.push((c.end(), c.end()));
                    for (s, t) in over {
                        if s > at && (untouched || (s - at >= least && (c.is_audio() || !seen(c, at, s).is_empty()))) {
                            let fades = (if at == c.start { c.fade_in } else { 0 }, if s == c.end() { c.fade_out } else { 0 });
                            want.push((c.name.clone(), at, s, c.offset + at - c.start, c.mute, fades, seen(c, at, s)));
                        }
                        at = at.max(t);
                    }
                }
                let r = run(&mut e, &line);
                assert_eq!(r.is_ok(), any, "{what}");
                let got: Vec<&Clip> = e.project().clips.iter().map(|c| &**c).collect();
                if !any {
                    assert_eq!(*e.project(), before, "{what}");
                    continue;
                }
                cuts += 1;
                for k in &kept {
                    assert_eq!(*clip(&e, k.id), Clip { mute: false, ..(*k).clone() }, "{what}: a kept one");
                }
                let mut have: Vec<_> = got.iter().filter(|c| !keep.contains(&c.id)).map(|c| (c.name.clone(), c.start, c.end(), c.offset, c.mute, (c.fade_in, c.fade_out), seen(c, c.start, c.end()))).collect();
                have.sort();
                want.sort();
                // (A fade longer than what is left of its clip fills it.)
                for w in &mut want {
                    w.5.0 = w.5.0.min(w.2 - w.1);
                    w.5.1 = w.5.1.min(w.2 - w.1);
                }
                assert_eq!(have, want, "{what}");
                e.project().validate().unwrap();
                let there = |id: &serde_json::Value| e.project().clips.iter().any(|c| u64::from(c.id) == id.as_u64().unwrap());
                let data = r.unwrap().data;
                assert!(data["pieces"].as_array().unwrap().iter().all(there) && !data["removed"].as_array().unwrap().iter().any(there), "{what}: {data}");
                ok(&mut e, "undo");
                assert_eq!(*e.project(), before, "{what}: undone");
            }
        }
        assert!(cuts > 60, "only {cuts} of them had anything to cut");
    }

    #[test]
    fn keep_only_these() {
        let at = Place::new("keep-these");
        let wav = at.wav("a.wav"); // 2 beats
        let mut e = Engine::new();
        ok(&mut e, "project.new; track.add One; track.add Two");
        // 1 and 2 lie over each other and are kept; 3 lies under both; 4 is on the other track.
        ok(&mut e, "clip.add One 0 4; clip.add One 2 4; clip.add One 1 8; clip.add Two 0 8; note.add 3 60 0 8; note.add 4 60 0 8");
        let r = ok(&mut e, "clip.keep 1,2");
        assert_eq!(r.text, "Kept only 2 clips there: 1 other clip was cut or removed");
        assert_eq!(rest(&e, &[1, 2, 4]), [(6.0, 9.0, 5.0)]);
        assert_eq!((clip(&e, 1).length, clip(&e, 2).start, clip(&e, 4).length), (4 * BEAT, 2 * BEAT, 8 * BEAT));
        // The two tracks at once: each kept clip clears its own.
        ok(&mut e, "undo; clip.add Two 1 2; note.add 5 60 0 2");
        let r = ok(&mut e, "clip.keep 1,5");
        assert_eq!(r.text, "Kept only 2 clips there: 3 other clips were cut or removed");
        assert_eq!(rest(&e, &[1, 5]), [(0.0, 1.0, 0.0), (3.0, 8.0, 3.0), (4.0, 9.0, 3.0)]);
        // Audio and MIDI on one track are not takes of each other, also where one of each is kept side by side:
        // the audio over the kept MIDI clip stays, and so does the MIDI over the kept audio.
        ok(&mut e, &format!("project.new --discard; track.add One; clip.place One 0 {wav}; clip.add One 2 2; clip.place One 2 {wav}; clip.add One 0 2; note.add 4 60 0 2")).text.clear();
        let refused = run(&mut e, "clip.keep 1,2").unwrap_err();
        assert_eq!((refused.code, refused.message.as_str()), (Code::ClipEditRefused, "no other clip of their kind shares time with these clips on their tracks"));
        ok(&mut e, &format!("clip.place One 1 {wav}"));
        let r = ok(&mut e, "clip.keep 1,2");
        assert_eq!((rest(&e, &[1, 2]), r.data["removed"].clone()), (vec![(0.0, 2.0, 0.0), (2.0, 3.0, 1.0), (2.0, 4.0, 0.0)], json!([5])));
        e.close();
    }

    /// Two takes never begin and end at the same moment, so slivers stick out: 30 ms is the line.
    #[test]
    fn keep_leaves_no_crumbs() {
        for tempo in [20.0, 120.0, 999.0] {
            let beats = |ms: f64| ms / 60_000.0 * tempo;
            for (ms, left) in [(29.0, 0), (31.0, 2)] {
                let mut e = Engine::new();
                ok(&mut e, &format!("project.new; project.tempo {tempo}; track.add One; clip.add One 100 4; clip.add One {} {}", 100.0 - beats(ms), 4.0 + 2.0 * beats(ms)));
                ok(&mut e, "note.add 2 60 0 200");
                let r = ok(&mut e, "clip.keep 1");
                assert_eq!(e.project().clips.len(), 1 + left, "{ms} ms at {tempo} BPM");
                assert_eq!((r.data["removed"].as_array().unwrap().len(), r.data["pieces"].as_array().unwrap().len()), if left == 0 { (1, 0) } else { (0, 1) });
            }
        }
        // MIDI without a note to see: none there, or hidden before the edge by an earlier trim.
        for (line, left) in [("note.add 2 60 0 1", vec![(2.0, 4.0, 0.0)]), ("note.add 2 60 0 1; note.add 2 62 7 1", vec![(2.0, 4.0, 0.0), (8.0, 10.0, 6.0)]), ("note.add 2 60 0 1; clip.trim 2 --start 3.5", vec![]), ("note.add 2 60 3 1", vec![])] {
            let mut e = Engine::new();
            ok(&mut e, "project.new; track.add One; clip.add One 4 4; clip.add One 2 8");
            ok(&mut e, line);
            ok(&mut e, "clip.keep 1");
            assert_eq!(rest(&e, &[1]), left, "{line}");
        }
    }

    #[test]
    fn keep_unmutes_what_it_keeps() {
        let mut e = Engine::new();
        ok(&mut e, "project.new; track.add One; clip.add One 0 4; clip.add One 0 4; clip.add One 1 1; clip.mute 1,2");
        let r = ok(&mut e, "clip.keep 1,3");
        assert_eq!(r.data["unmuted"], json!([1]));
        assert!(e.project().clips.len() == 2 && e.project().clips.iter().all(|c| !c.mute));
    }

    #[test]
    fn keep_is_one_undo_step_and_survives_a_crash() {
        let at = Place::new("keep-crash");
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; track.add One; clip.place One 0.5 {}; clip.place One 0 {}; clip.mute 1; project.save {}", at.wav("a.wav"), at.wav("b.wav"), at.q("Song")));
        let before = e.project().clone();
        ok(&mut e, "clip.keep 1");
        let kept = e.project().clone();
        assert!(kept != before);
        ok(&mut e, "undo");
        assert_eq!(*e.project(), before);
        ok(&mut e, "redo; clip.mute 1");
        let last = e.project().clone();
        assert!(last != kept);
        crash(e);
        let mut e = Engine::new();
        ok(&mut e, &format!("project.open {}", at.q("Song")));
        assert_eq!(*e.project(), last);
        ok(&mut e, "undo");
        assert_eq!(*e.project(), kept);
        ok(&mut e, "undo");
        assert_eq!(*e.project(), before);
        ok(&mut e, "project.new --discard");
        e.close();
    }

    #[test]
    fn keep_refuses_when_there_is_nothing_to_remove() {
        let mut e = Engine::new();
        // Before it, after it, and none over it.
        ok(&mut e, "project.new; track.add One; clip.add One 4 4; clip.add One 0 4; clip.add One 8 4; clip.mute 1");
        let (was, steps) = (e.project().clone(), e.undo.len());
        let err = run(&mut e, "clip.keep 1").unwrap_err();
        assert_eq!((err.code, err.message.as_str()), (Code::ClipEditRefused, "no other clip of its kind shares time with clip #1 on its track"));
        assert_eq!(run(&mut e, "clip.keep 1,9").unwrap_err().code, Code::ClipNotFound);
        assert_eq!((e.project(), e.undo.len()), (&was, steps));
    }

    /// Where the song ends (and playback stops) is a place on the timeline, and the clip is still there.
    #[test]
    fn muting_the_last_clip_leaves_the_songs_end() {
        let at = Place::new("mute-end");
        let mut e = Engine::new();
        let wav = at.wav("a.wav");
        ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {wav}; clip.place One 4 {wav}"));
        let end = |e: &Engine| audio::song_end(e.project(), &audio::mixer_for(e.project(), 4_096, None, &e.sources, Part::All, Some(&e.rack), None).unwrap());
        let long = |e: &mut Engine| {
            ok(e, &format!("project.export {} --replace", at.q("mix.wav")));
            hound::WavReader::open(at.0.join("mix.wav")).unwrap().duration()
        };
        let was = (end(&e), long(&mut e));
        ok(&mut e, "clip.mute 2");
        assert_eq!(end(&e), was.0);
        assert!(long(&mut e) < was.1);
        e.close();
    }

    #[test]
    fn a_muted_clip_with_a_missing_file_does_not_stop_an_export() {
        let at = Place::new("mute-missing");
        let mut e = Engine::new();
        ok(&mut e, &format!("project.new; track.add One; clip.place One 0 {}; clip.place One 0 {}", at.wav("a.wav"), at.wav("b.wav")));
        std::fs::remove_file(at.0.join("b.wav")).unwrap();
        let export = format!("project.export {} --replace", at.q("mix.wav"));
        assert!(run(&mut e, &export).is_err());
        ok(&mut e, "clip.mute 2");
        let r = ok(&mut e, &export);
        assert!(r.text.contains("One (muted clips)"), "{}", r.text);
        e.close();
    }

    #[test]
    fn a_new_take_gets_a_name_of_its_own() {
        let mut e = Engine::new();
        ok(&mut e, "project.new; track.add One; track.add Two");
        let take = |e: &mut Engine, track: &str| ok(e, &format!("clip.take {track} 0 4 60:0:960:100")).data["name"].as_str().unwrap().to_string();
        assert_eq!([take(&mut e, "One"), take(&mut e, "One")], ["Take 1", "Take 2"]);
        ok(&mut e, "clip.keep 2");
        assert_eq!(take(&mut e, "One"), "Take 3", "a second Take 2 beside the first helps nobody");
        assert_eq!(take(&mut e, "Two"), "Take 1");
        ok(&mut e, "clip.remove 3");
        assert_eq!(take(&mut e, "One"), "Take 3");
    }
}
