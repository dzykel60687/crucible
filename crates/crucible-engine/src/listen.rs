//! Hearing the interface's inputs through a track (D-057): a guitar or a microphone, live,
//! through the track's effects, fader and pan, in both ears.
//!
//! `track.source` chooses which input an audio track hears (saved with the project);
//! `track.listen` switches hearing it on or off (this session only, like the keyboard button).
//! The sound is mixed in the device's own callback, as the instruments played live are: with
//! ASIO, what comes in goes out in the same driver call. Recording it is the next step.
//!
//! Portability: none of this is OS code. The inputs come from `crucible-audio-io` (seam 1).

use crate::command::{Args, Kind, Reply, Spec, opt, req};
use crate::{Effect, Engine};
use crucible_diagnostics::{Code, DawError};
use crucible_project::TrackKind;
use serde_json::json;

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "track.listen",
        args: &[crate::TRACK, opt("state", Kind::Choice(crate::ON_OFF), "on or off (default: on)")],
        help: "Hear an audio track's input live (a guitar, a microphone), through its effects, fader and pan. Opens the interface's inputs.",
        effect: Effect::System,
        run: track_listen,
    },
    Spec {
        name: "track.source",
        args: &[crate::TRACK, req("input", Kind::Text, "the interface's input: 1, 2, ... (one, heard in the middle) or a pair such as 1-2 (left and right)")],
        help: "Choose which of the audio interface's inputs an audio track hears.",
        effect: Effect::Edit,
        run: track_source,
    },
    Spec { name: "input.status", args: &[], help: "The interface's inputs: whether they are open, each one's level, and the tracks that listen.", effect: Effect::Read, run: input_status },
];

fn audio_track(e: &Engine, a: &Args) -> Result<usize, DawError> {
    let i = e.track_at(a, "track")?;
    let t = &e.project.tracks[i];
    if t.kind != TrackKind::Audio {
        return Err(DawError::new(Code::BadArgument, format!("'{}' is an instrument track; an input is heard on an audio track (track.add --kind audio)", t.name)));
    }
    Ok(i)
}

fn track_listen(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = audio_track(e, a)?;
    let (id, name, from) = (e.project.tracks[i].id, e.project.tracks[i].name.clone(), e.project.tracks[i].sound_in_text());
    let on = a.text("state") != Some("off");
    e.rack.listen.retain(|t| *t != id);
    if on {
        e.rack.listen.push(id);
    }
    crate::play::live_update(e);
    let mut text = if on { format!("'{name}' hears {from} of the interface") } else { format!("'{name}' no longer hears its input") };
    if on && let Some(why) = crate::play::input_trouble(e) {
        text.push_str(&format!("\nNot heard yet: {why}"));
    }
    Ok(Reply::new(text, json!({ "listen": e.rack.listen })))
}

/// "1", "2", "1-2", "3 4": one input or a pair, numbered from 1.
fn parse_inputs(s: &str) -> Option<Vec<u16>> {
    let n: Vec<u16> = s.split(|c: char| c == '-' || c == '+' || c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let ok = !n.is_empty() && n.len() <= 2 && n.iter().all(|&c| (1..=crucible_audio_io::input::MAX_CHANNELS as u16).contains(&c));
    ok.then_some(n)
}

fn track_source(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = audio_track(e, a)?;
    let wanted = a.need_text("input")?;
    let Some(mut inputs) = parse_inputs(wanted) else {
        return Err(DawError::new(Code::BadArgument, format!("'{wanted}' is not an input: give one number (1, 2, ...) or a pair (1-2)")));
    };
    if inputs.len() == 2 && inputs[0] == inputs[1] {
        inputs.pop();
    }
    let t = &mut e.project.tracks[i];
    // Input 1 alone is how a track starts: stored as nothing, so the project file stays as it was.
    t.sound_in = if inputs == [1] { Vec::new() } else { inputs };
    Ok(Reply::new(format!("'{}' hears {} of the interface", t.name, t.sound_in_text()), json!({ "track": t.id, "sound_in": t.sound_inputs() })))
}

fn db(x: f32) -> Option<f64> {
    (x > 0.0).then(|| 20.0 * f64::from(x).log10())
}

fn input_status(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    let s = crate::play::input_levels(e);
    let listening: Vec<_> = e
        .project
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Audio && e.rack.listen.contains(&t.id))
        .map(|t| {
            let peak = s.tracks.iter().find(|m| m.0 == t.id).map(|m| [db(f32::from_bits(m.1)), db(f32::from_bits(m.2))]);
            json!({ "track": t.id, "name": t.name, "inputs": t.sound_inputs(), "hears": t.sound_in_text(), "peak": peak })
        })
        .collect();
    let mut text = match (&s.device, listening.is_empty()) {
        (_, true) => "No track listens to its input".to_string(),
        (Some(d), false) => format!("Inputs: {d}"),
        (None, false) => format!("Inputs: not open{}", s.trouble.as_ref().map(|w| format!(" ({w})")).unwrap_or_default()),
    };
    for l in &listening {
        text.push_str(&format!("\n'{}' hears {}", l["name"].as_str().unwrap_or(""), l["hears"].as_str().unwrap_or("")));
    }
    if s.short + s.trimmed > 0 {
        text.push_str(&format!("\nThe inputs ran short {} time(s) and were trimmed {} time(s)", s.short, s.trimmed));
    }
    Ok(Reply::new(
        text,
        json!({
            "listening": listening, "open": s.device.is_some(), "device": s.device, "trouble": s.trouble,
            "levels": s.inputs.iter().map(|p| db(*p)).collect::<Vec<_>>(), "short": s.short, "trimmed": s.trimmed,
            "lost": s.lost, "master": s.master.map(|p| [db(f32::from_bits(p[0])), db(f32::from_bits(p[1]))]), "playing": e.player.is_some(),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::parse_inputs;

    #[test]
    fn inputs_are_one_number_or_a_pair() {
        assert_eq!(parse_inputs("1"), Some(vec![1]));
        assert_eq!(parse_inputs("1-2"), Some(vec![1, 2]));
        assert_eq!(parse_inputs(" 3 4 "), Some(vec![3, 4]));
        assert_eq!(parse_inputs("2+1"), Some(vec![2, 1]));
        for bad in ["0", "", "1-2-3", "x", "65", "1.5"] {
            assert_eq!(parse_inputs(bad), None, "{bad}");
        }
    }
}
