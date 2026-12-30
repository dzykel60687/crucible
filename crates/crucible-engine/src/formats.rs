//! The one place that knows which files Crucible takes, by their names and by their first bytes.
//!
//! What a file is, its content decides, not its name: an M4A called `.mp3` comes in. Only WAV and AIFF
//! have a say by their names, see [`on_disk`].

use crate::audio::{Info, info, unreadable};
use crucible_diagnostics::DawError;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// What the window's picker shows and a dropped folder gives. The window has its own copy, in `app/src/files.ts`.
pub const AUDIO: &[&str] = &["wav", "wave", "aif", "aiff", "aifc", "mp3", "flac", "m4a", "qta", "ogg", "oga"];
pub const MIDI: &[&str] = &["mid", "midi"];
pub const WORDS: &str = "WAV, AIFF, MP3, FLAC, M4A, OGG";

/// Whether a file's name ends in one of these.
pub(crate) fn ends_in(name: &Path, endings: &[&str]) -> bool {
    name.extension().is_some_and(|x| endings.iter().any(|k| x.eq_ignore_ascii_case(k)))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    /// WAV or AIFF: `Wav` reads it, and it can play from disk.
    Disk,
    Mp4,
    Ogg,
    Midi,
    /// MP3, FLAC, or nothing Crucible knows.
    Other,
}

/// From a file's first 12 bytes.
pub(crate) fn kind(head: &[u8]) -> Kind {
    match (head.get(..4), head.get(4..8), head.get(8..12)) {
        (Some(b"RIFF" | b"RF64" | b"BW64"), ..) | (Some(b"FORM"), _, Some(b"AIFF" | b"AIFC")) => Kind::Disk,
        (Some(b"OggS"), ..) => Kind::Ogg,
        (Some(b"MThd"), ..) => Kind::Midi,
        (_, Some(b"ftyp"), _) => Kind::Mp4,
        _ => Kind::Other,
    }
}

/// The header facts of a file `Wav` reads; `None` for one that has to be decoded.
///
/// A file named as WAV or AIFF that is neither is an error, any other goes to the decoder: an MP3 can lie
/// in a WAV's wrapper under the name `.mp3`, and the decoder steps over the wrapper. It has always played.
pub(crate) fn on_disk(path: &Path) -> Result<Option<Info>, DawError> {
    let mut head = Vec::new();
    File::open(path).and_then(|f| f.take(12).read_to_end(&mut head)).map_err(|e| unreadable(path, e))?;
    match (kind(&head), info(path)) {
        (Kind::Mp4 | Kind::Ogg | Kind::Midi, _) => Ok(None),
        (_, Ok(i)) => Ok(Some(i)),
        (Kind::Other, _) if head.starts_with(b"ID3") || head.starts_with(b"fLaC") || matches!(head[..], [0xFF, b, ..] if b >= 0xE0) => Ok(None),
        (_, Err(e)) if ends_in(path, &AUDIO[..5]) => Err(e),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::tests::{comm, form, ssnd};

    #[test]
    fn content_beats_the_name() {
        let dir = crucible_diagnostics::test_folder("formats");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ask = |name: &str, b: &[u8]| {
            let f = dir.join(name);
            std::fs::write(&f, b).unwrap();
            on_disk(&f).map(|i| i.map(|i| (i.name, i.frames)))
        };
        let aiff = form(&[comm(1, 10, 16, 48_000, None), ssnd(0, &[0; 20])], false);
        for name in ["x.aif", "x.wav", "x.mp3", "x.flac", "x"] {
            assert_eq!(ask(name, &aiff).unwrap(), Some(("AIFF", 10)), "{name}");
        }
        // Another kind of file under a WAV's name goes to the decoder; what is none at all is refused.
        for (b, kind_of) in [(&b"\0\0\0\x20ftypM4A "[..], Kind::Mp4), (b"OggS\0\x02\0\0\0\0\0\0", Kind::Ogg), (b"MThd\0\0\0\x06\0\x01\0\x02", Kind::Midi), (b"ID3\x03\0\0\0\0\0\0", Kind::Other), (b"fLaC\0\0\0\x22", Kind::Other), (b"\xFF\xFB\x90\x64", Kind::Other)] {
            assert_eq!(kind(b), kind_of);
            assert_eq!(ask("x.wav", b).unwrap(), None, "{kind_of:?}");
        }
        for name in ["x.wav", "x.WAVE", "x.aif", "x.aiff", "x.aifc"] {
            assert!(ask(name, b"hello, this is no sound").unwrap_err().to_string().contains("not a WAV or AIFF file"), "{name}");
        }
        assert_eq!(ask("x.mp3", b"hello, this is no sound").unwrap(), None, "the decoder says what it thinks of it");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// It has the list a second time: without it a dropped file is first asked about as a folder.
    #[test]
    fn the_window_knows_the_same_endings() {
        let window = include_str!("../../../app/src/files.ts");
        for kinds in [AUDIO, MIDI] {
            assert!(window.contains(&format!("= '{}'", kinds.join(" "))), "{kinds:?} are not in files.ts");
        }
    }

    /// MP3s that lie in something, or hold the marks of other kinds by chance.
    #[test]
    fn what_played_before_still_plays() {
        use crate::fuzz::{decode, hiss, mp3};
        let bare = mp3(&hiss(20_000, &mut crate::chaos::Dice(3)), true, false);
        let want = decode("x.mp3", bare.clone()).unwrap().0;
        // A tag with a cover picture of `n` bytes in it, and these letters in the picture.
        let dressed = |n: usize, letters: &[u8]| {
            let mut tag = [&b"ID3\x03\0\0"[..], &[21, 14, 7, 0].map(|k| (n >> k & 0x7F) as u8)].concat();
            tag.resize(10 + n, 0x55);
            tag[500..500 + letters.len()].copy_from_slice(letters);
            [&tag[..], &bare].concat()
        };
        let wrapped = [&b"RIFF"[..], &(bare.len() as u32 + 38).to_le_bytes(), b"WAVEfmt \x12\0\0\0\x55\0\x01\0\x80\xBB\0\0\x80\x3E\0\0\x01\0\0\0\0\0data", &(bare.len() as u32).to_le_bytes(), &bare].concat();
        let file = crucible_diagnostics::test_folder("formats-mp3").with_extension("mp3");
        std::fs::write(&file, &wrapped).unwrap();
        assert!(on_disk(&file).unwrap().is_none(), "by its name it is an MP3, so the decoder looks into the wrapper");
        let _ = std::fs::remove_file(file);
        for (what, b) in [
            ("in a WAV's wrapper", wrapped),
            ("`ftyp` in its cover", dressed(4_000, b"\0\0\0\x20ftypM4A ")),
            ("`OggS` in its cover", dressed(4_000, b"OggS\0\x02")),
            ("a cover of 1.5 MB", dressed(1_500_000, b"")),
            ("two tags", [&dressed(4_000, b"")[..4_010], &dressed(2_000, b"")].concat()),
        ] {
            let (ch, rate, kind, _) = decode("x.mp3", b).unwrap_or_else(|e| panic!("{what}: {e}"));
            assert!(rate == 48_000 && kind == "MP3" && ch == want, "{what}: {} frames of {}", ch[0].len(), want[0].len());
        }
    }
}
