//! Hearing the interface's inputs through a track (D-057): a guitar or a microphone, live,
//! through the track's effects, fader and pan, in both ears.
//!
//! `track.source` chooses which input a track hears, or none (saved with the project).
//! A track with an input is heard: there is no separate switch (his word, 2026-12-05: "I
//! shouldn't have to click a headphone button ... DAW should just detect input if you select it").
//! The sound is mixed in the device's own callback, as the instruments played live are: with
//! ASIO, what comes in goes out in the same driver call. Recording it is the next step.
//!
//! Portability: none of this is OS code. The inputs come from `crucible-audio-io` (seam 1).

use crate::command::{Args, Kind, Reply, Spec, req};
use crate::{Effect, Engine};
use crucible_diagnostics::{Code, DawError};
use serde_json::json;

pub(crate) static SPECS: &[Spec<Engine>] = &[
    Spec {
        name: "track.source",
        args: &[crate::TRACK, req("input", Kind::Text, "the interface's input: 1, 2, ... (one, heard in both ears), a pair such as 1-2 (1 left, 2 right), or none")],
        help: "Choose which of the audio interface's inputs a track hears live, through its effects, fader and pan. Opens the interface's inputs.",
        effect: Effect::Edit,
        run: track_source,
    },
    Spec { name: "input.status", args: &[], help: "The interface's inputs: whether they are open, each one's level, and the tracks that hear them.", effect: Effect::Read, run: input_status },
];

/// Any track can hear an input (D-060).
fn audio_track(e: &Engine, a: &Args) -> Result<usize, DawError> {
    e.track_at(a, "track")
}

/// "1", "2", "1-2", "3 4": one input or a pair, numbered from 1.
pub(crate) fn parse_inputs(s: &str) -> Option<Vec<u16>> {
    let n: Vec<u16> = s.split(|c: char| c == '-' || c == '+' || c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let ok = !n.is_empty() && n.len() <= 2 && n.iter().all(|&c| (1..=crucible_audio_io::input::MAX_CHANNELS as u16).contains(&c));
    ok.then_some(n)
}

fn track_source(e: &mut Engine, a: &Args) -> Result<Reply, DawError> {
    let i = audio_track(e, a)?;
    let wanted = a.need_text("input")?.trim();
    let none = ["none", "off", "no", "0"].iter().any(|w| wanted.eq_ignore_ascii_case(w));
    let Some(mut inputs) = (if none { Some(Vec::new()) } else { parse_inputs(wanted) }) else {
        return Err(DawError::new(Code::BadArgument, format!("'{wanted}' is not an input: give one number (1, 2, ...), a pair (1-2) or none")));
    };
    if inputs.len() == 2 && inputs[0] == inputs[1] {
        inputs.pop();
    }
    // Chosen just now: whichever interface is there, and tried again even if it was refused before.
    e.inputs_on = None;
    e.try_again();
    let t = &mut e.project.tracks[i];
    t.sound_in = inputs;
    let text = if t.sound_in.is_empty() { format!("'{}' hears no input", t.name) } else { format!("'{}' hears {} of the interface", t.name, t.sound_in_text()) };
    Ok(Reply::new(text, json!({ "track": t.id, "sound_in": t.sound_in })))
}

fn db(x: f32) -> Option<f64> {
    (x > 0.0).then(|| 20.0 * f64::from(x).log10())
}

fn input_status(e: &mut Engine, _: &Args) -> Result<Reply, DawError> {
    crate::play::heal(e);
    let s = crate::play::input_levels(e);
    // One that this device does not have: a project from another interface, a microphone with one input.
    // Until 2026-12-28 that was silence without a word.
    let missing = |t: &crucible_project::Track| -> Option<String> {
        let most = usize::from(t.sound_in.iter().copied().max().unwrap_or(0));
        (s.channels > 0 && most > s.channels).then(|| {
            let has = if s.channels == 1 { "one input".to_string() } else { format!("{} inputs", s.channels) };
            DawError::new(Code::NoSuchInput, format!("this device has {has}, and '{}' is set to input {most}. Choose another input on the track", t.name)).to_string()
        })
    };
    let listening: Vec<_> = crate::play::input_tracks(&e.project)
        .map(|t| {
            let peak = s.tracks.iter().find(|m| m.0 == t.id).map(|m| [db(f32::from_bits(m.1)), db(f32::from_bits(m.2))]);
            json!({ "track": t.id, "name": t.name, "inputs": t.sound_inputs(), "hears": t.sound_in_text(), "peak": peak, "trouble": missing(t) })
        })
        .collect();
    let mut text = match (&s.device, listening.is_empty()) {
        (_, true) => "No track has an input".to_string(),
        (Some(d), false) => format!("Inputs: {d}"),
        (None, false) => format!("Inputs: not open{}", s.trouble.as_ref().map(|w| format!(" ({w})")).unwrap_or_default()),
    };
    for l in &listening {
        text.push_str(&format!("\n'{}' hears {}", l["name"].as_str().unwrap_or(""), l["hears"].as_str().unwrap_or("")));
        if let Some(why) = l["trouble"].as_str() {
            text.push_str(&format!(": nothing, as {why}"));
        }
    }
    if !s.names.is_empty() {
        text.push_str(&format!("\nThe driver calls its inputs: {}", s.names.join("; ")));
    }
    if s.short + s.trimmed > 0 {
        text.push_str(&format!("\nThe inputs ran short {} time(s) and were trimmed {} time(s)", s.short, s.trimmed));
    }
    Ok(Reply::new(
        text,
        json!({
            "listening": listening, "open": s.device.is_some(), "device": s.device, "channels": s.inputs.len(), "names": s.names, "trouble": s.trouble,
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
