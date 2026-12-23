//! Reading WAV files: a walk over the header, and a reader that can start at any frame.
//!
//! Crucible's own since 2026-12-22; `hound` still writes the exports. Files people really have were
//! beyond it: one cut short (a recorder that crashed, a full disk) failed at its end and stopped
//! playback; one with an odd-sized chunk before the sound was not recognised; 24-bit samples in
//! 32-bit containers were read from the wrong place after a jump, which is noise; and a header that
//! lied about its length had memory reserved for the lie. Here the file itself decides how much
//! sound there is, never the header alone.
//!
//! Integers are divided by the same power of two exports multiply by, so 16 and 24-bit samples come
//! back exactly when written out again at the same depth.
//!
//! Portability: std file I/O only. Files over 4 GB are read when they are RF64 (EBU Tech 3306) or
//! have no length in the header.

use crate::audio::unreadable;
use crucible_audio_io::convert::{DeviceSampleFormat as Fmt, read_interleaved};
use crucible_diagnostics::{Code, DawError};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub(crate) struct Wav {
    f: BufReader<File>,
    path: PathBuf,
    pub rate: u32,
    pub channels: usize,
    /// The frames the file holds, and what its header promises where that is more.
    pub frames: u64,
    pub promised: Option<u64>,
    /// How a sample is stored. `None`: 8-bit, the one format without a sign.
    fmt: Option<Fmt>,
    /// Where the sound begins, in bytes, and the frame read next.
    start: u64,
    pos: u64,
    bytes: Vec<u8>,
    floats: Vec<f32>,
}

impl Wav {
    pub(crate) fn open(path: &Path) -> Result<Wav, DawError> {
        if !path.is_file() {
            return Err(DawError::new(Code::AudioMissing, path.display().to_string()));
        }
        let mut f = BufReader::new(File::open(path).map_err(|e| unreadable(path, e))?);
        let size = f.get_ref().metadata().map_err(|e| unreadable(path, e))?.len();
        let word = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
        let long = |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        let mut head = [0u8; 12];
        let known = f.read_exact(&mut head).is_ok() && [&b"RIFF"[..], b"RF64", b"BW64"].contains(&&head[..4]) && &head[8..] == b"WAVE";
        if !known {
            return Err(unreadable(path, "not a WAV file, whatever its name says"));
        }
        // The chunks in front of the sound: what the samples are, and in an RF64 how many bytes.
        let (mut at, mut about, mut rf64, mut odd) = (12u64, Vec::new(), None, false);
        let len = loop {
            let mut h = [0u8; 8];
            // A chunk of odd size is followed by a byte that is not counted. Some programs leave it
            // out: then the next chunk's name begins where that byte should be.
            if odd {
                let mut b = [0u8; 5];
                let _ = f.seek(SeekFrom::Start(at)).and_then(|_| f.read_exact(&mut b));
                let name = |b: &[u8]| b.iter().all(|c| (b' '..=b'~').contains(c));
                let usual = [b"data", b"fmt ", b"fact", b"LIST", b"PEAK", b"bext", b"cue ", b"smpl"].iter().any(|n| b[..4] == n[..]);
                at += u64::from(!(usual || name(&b[..4]) && !name(&b[1..])));
            }
            if f.seek(SeekFrom::Start(at)).and_then(|_| f.read_exact(&mut h)).is_err() {
                return Err(unreadable(path, "damaged or cut short: there is no sound in it"));
            }
            let len = u64::from(long(&h, 4));
            match &h[..4] {
                b"data" => break len,
                b"fmt " => {
                    about = vec![0u8; len.min(40) as usize];
                    f.read_exact(&mut about).map_err(|e| unreadable(path, e))?;
                }
                b"ds64" if len >= 16 => {
                    let mut b = [0u8; 16];
                    f.read_exact(&mut b).map_err(|e| unreadable(path, e))?;
                    rf64 = Some(u64::from(long(&b, 8)) | u64::from(long(&b, 12)) << 32);
                }
                _ => {}
            }
            at += 8 + len;
            odd = len % 2 == 1;
        };
        if about.len() < 16 {
            return Err(unreadable(path, "its header does not say what the samples are"));
        }
        let (channels, rate, frame, bits) = (usize::from(word(&about, 2)), long(&about, 4), usize::from(word(&about, 12)), word(&about, 14));
        // The newer header says the kind further on, and how many of the bits count.
        let (kind, bits) = match word(&about, 0) {
            0xFFFE if about.len() >= 40 => (word(&about, 24), if word(&about, 18) == 0 { bits } else { word(&about, 18) }),
            kind => (kind, bits),
        };
        // How long: what the header says, or everything up to the file's end when the header does not
        // know: written as a stream, or by a recorder that never came back to fill the length in.
        let start = at + 8;
        let there = size.saturating_sub(start);
        let rf64 = rf64.filter(|n| *n > 0);
        let unknown = (len == u64::from(u32::MAX) && rf64.is_none()) || (len == 0 && u64::from(long(&head, 4)) + 8 < size);
        let says = if unknown { there } else { rf64.filter(|_| len == u64::from(u32::MAX)).unwrap_or(len) };
        let fmt = match (kind, frame.checked_div(channels).filter(|n| n * channels == frame && rate > 0)) {
            (1, Some(1)) => None,
            (1, Some(2)) => Some(Fmt::I16),
            (1, Some(3)) => Some(Fmt::I24Packed),
            (1, Some(4)) if bits == 24 => Some(where_24_bits_are(&mut f, start, says.min(there))),
            (1, Some(4)) => Some(Fmt::I32),
            (3, Some(4)) => Some(Fmt::F32),
            (3, Some(8)) => Some(Fmt::F64),
            (1 | 3, _) => return Err(unreadable(path, format!("its header makes no sense: {channels} channels at {rate} Hz, {bits} bits, {frame} bytes a frame"))),
            _ => return Err(unreadable(path, format!("its sound is packed in a way Crucible does not read (WAV format {kind})"))),
        };
        if ![1, 2, 4].contains(&channels) {
            return Err(unreadable(path, format!("{channels} channels; Crucible reads mono and stereo files, and 4-channel impulse responses")));
        }
        let frames = says.min(there) / frame as u64;
        let promised = Some(says / frame as u64).filter(|n| *n > frames);
        // `pos` is nowhere yet: the first read goes to its place.
        Ok(Wav { f, path: path.to_path_buf(), rate, channels, frames, promised, fmt, start, pos: u64::MAX, bytes: Vec::new(), floats: Vec::new() })
    }

    /// The sample format in words.
    pub(crate) fn kind(&self) -> &'static str {
        match self.fmt {
            None => "8-bit",
            Some(Fmt::I16) => "16-bit",
            Some(Fmt::I24In32 | Fmt::I24Low | Fmt::I24Packed) => "24-bit",
            Some(Fmt::I32) => "32-bit",
            Some(Fmt::F32) => "32-bit float",
            Some(Fmt::F64) => "64-bit float",
        }
    }

    /// Up to `n` frames from frame `from` on, every channel, interleaved. Fewer at the end.
    pub(crate) fn read(&mut self, from: u64, n: usize) -> Result<&[f32], DawError> {
        let n = n.min(usize::try_from(self.frames.saturating_sub(from)).unwrap_or(usize::MAX));
        let sample = self.fmt.map_or(1, Fmt::bytes_per_sample);
        let frame = sample * self.channels;
        let at = self.start + from * frame as u64;
        self.bytes.resize(n * frame, 0);
        self.floats.resize(n * self.channels, 0.0);
        if n == 0 {
            return Ok(&[]);
        }
        let got = if from == self.pos { Ok(0) } else { self.f.seek(SeekFrom::Start(at)) }.and_then(|_| self.f.read_exact(&mut self.bytes));
        if let Err(e) = got {
            self.pos = u64::MAX;
            return Err(unreadable(&self.path, format!("could not be read at {:.2} s: {e}", from as f64 / f64::from(self.rate))));
        }
        self.pos = from + n as u64;
        match self.fmt {
            Some(fmt) => read_interleaved(&self.bytes, fmt, &mut self.floats),
            None => self.floats.iter_mut().zip(&self.bytes).for_each(|(o, b)| *o = (f32::from(*b) - 128.0) / 128.0),
        }
        Ok(&self.floats)
    }

    /// Frames from `from` on into `l` and `r`; a mono file fills both. Past the end, silence.
    pub(crate) fn read_stereo(&mut self, from: u64, l: &mut [f32], r: &mut [f32]) -> Result<(), DawError> {
        let ch = self.channels;
        let x = self.read(from, l.len())?;
        let n = x.len() / ch;
        for (j, frame) in x.chunks_exact(ch).enumerate() {
            (l[j], r[j]) = (frame[0], frame[(ch - 1).min(1)]);
        }
        l[n..].fill(0.0);
        r[n..].fill(0.0);
        Ok(())
    }
}

/// 24 bits in 32: at the top by Microsoft's definition, at the bottom from ALSA's recorder. The
/// sound itself tells: at the top, the lowest byte of every sample is 0. In doubt (silence) the top,
/// which can only be too quiet, never too loud. `bytes`: how much sound there is; what follows it is
/// something else, and read as sound it said the bottom.
fn where_24_bits_are(f: &mut BufReader<File>, start: u64, bytes: u64) -> Fmt {
    let mut b = Vec::new();
    let _ = f.seek(SeekFrom::Start(start)).and_then(|_| f.take(bytes.min(4 * 48_000)).read_to_end(&mut b));
    if b.as_chunks::<4>().0.iter().any(|s| s[0] != 0) { Fmt::I24Low } else { Fmt::I24In32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = crucible_diagnostics::test_folder(&format!("wav-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn chunk(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut c = name.to_vec();
        c.extend((body.len() as u32).to_le_bytes());
        c.extend(body);
        c.extend(vec![0; body.len() % 2]);
        c
    }

    fn fmt(tag: u16, channels: u16, bytes: u16, bits: u16) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(tag.to_le_bytes());
        b.extend(channels.to_le_bytes());
        b.extend(48_000u32.to_le_bytes());
        b.extend((48_000 * u32::from(channels * bytes)).to_le_bytes());
        b.extend((channels * bytes).to_le_bytes());
        b.extend(bits.to_le_bytes());
        b
    }

    /// A file of these chunks, with a right length in front.
    fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = chunks.concat();
        [&b"RIFF"[..], &(body.len() as u32 + 4).to_le_bytes(), b"WAVE", &body].concat()
    }

    fn sixteen(x: &[i16]) -> Vec<u8> {
        x.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn all(w: &mut Wav) -> Vec<f32> {
        w.read(0, usize::MAX / 64).unwrap().to_vec()
    }

    /// Every format `hound` writes comes back as `hound` reads it, from the start and from the middle.
    #[test]
    fn every_format_reads_as_it_was_written_from_any_place() {
        let dir = temp("formats");
        let mut seed = 0x1234_5678_9ABC_DEFFu64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for (channels, bits, float) in [(1u16, 8u16, false), (2, 8, false), (1, 16, false), (2, 16, false), (4, 16, false), (1, 24, false), (2, 24, false), (2, 32, false), (1, 32, true), (2, 32, true)] {
            let path = dir.join(format!("{channels}-{bits}-{float}.wav"));
            let spec = hound::WavSpec { channels, sample_rate: 44_100, bits_per_sample: bits, sample_format: if float { hound::SampleFormat::Float } else { hound::SampleFormat::Int } };
            let mut w = hound::WavWriter::create(&path, spec).unwrap();
            for _ in 0..5_000 * u32::from(channels) {
                if float { w.write_sample((next() >> 40) as f32 / 8_388_608.0 - 1.0).unwrap() } else { w.write_sample((next() as i32) >> (32 - bits)).unwrap() }
            }
            w.finalize().unwrap();
            let mut r = hound::WavReader::open(&path).unwrap();
            let want: Vec<f32> = if float { r.samples::<f32>().map(Result::unwrap).collect() } else { r.samples::<i32>().map(|v| v.unwrap() as f32 / (1u64 << (bits - 1)) as f32).collect() };
            let mut w = Wav::open(&path).unwrap();
            assert_eq!((w.rate, w.channels, w.frames, w.promised), (44_100, usize::from(channels), 5_000, None));
            assert_eq!(w.kind(), if float { "32-bit float".to_string() } else { format!("{bits}-bit") });
            assert_eq!(all(&mut w), want, "{channels} channels, {bits} bits");
            let ch = usize::from(channels);
            for from in [4_000usize, 1, 4_999, 0, 700] {
                assert_eq!(w.read(from as u64, 300).unwrap(), &want[from * ch..((from + 300) * ch).min(want.len())], "{bits} bits from frame {from}");
            }
            assert!(w.read(5_000, 10).unwrap().is_empty() && w.read(u64::MAX / 1_000, 10).unwrap().is_empty(), "past the end there is nothing");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The files other programs leave behind when something went wrong, or that write them their way.
    #[test]
    fn damaged_and_unusual_files_play_what_they_hold() {
        let dir = temp("odd");
        let f = dir.join("x.wav");
        let x: Vec<i16> = (0..2_000).map(|v| v * 7 - 6_000).collect();
        let want: Vec<f32> = x.iter().map(|v| f32::from(*v) / 32_768.0).collect();
        let plain = riff(&[chunk(b"fmt ", &fmt(1, 2, 2, 16)), chunk(b"data", &sixteen(&x))]);
        let read = |bytes: &[u8]| {
            std::fs::write(&f, bytes).unwrap();
            let mut w = Wav::open(&f).unwrap_or_else(|e| panic!("{e}"));
            let x = all(&mut w);
            (w.frames, w.promised, x)
        };
        assert_eq!(read(&plain), (1_000, None, want.clone()));

        // Cut short in the middle of a frame.
        let (frames, promised, got) = read(&plain[..plain.len() - 1_001]);
        assert_eq!((frames, promised), (749, Some(1_000)));
        assert_eq!(got, want[..1_498]);

        // Lengths never filled in: all ones (a stream), or 0 (a recorder that crashed).
        for len in [u32::MAX, 0] {
            let mut b = plain.clone();
            b[4..8].copy_from_slice(&len.to_le_bytes());
            b[40..44].copy_from_slice(&len.to_le_bytes());
            assert_eq!(read(&b), (1_000, None, want.clone()), "length {len:#x}");
        }

        // A chunk of odd size before the sound, and one after it, which is not sound.
        let b = riff(&[chunk(b"LIST", b"seven b"), chunk(b"fmt ", &fmt(1, 2, 2, 16)), chunk(b"data", &sixteen(&x)), chunk(b"LIST", &[9; 400])]);
        assert_eq!(read(&b), (1_000, None, want.clone()));

        // The same without the byte that belongs after an odd chunk, which some programs leave out.
        let short = |name: &[u8; 4], body: &[u8]| [&name[..], &(body.len() as u32).to_le_bytes(), body].concat();
        for b in [
            riff(&[short(b"LIST", b"seven b"), chunk(b"fmt ", &fmt(1, 2, 2, 16)), chunk(b"data", &sixteen(&x))]),
            riff(&[chunk(b"fmt ", &fmt(1, 2, 2, 16)), short(b"LIST", b"seven b"), chunk(b"data", &sixteen(&x))]),
            riff(&[chunk(b"fmt ", &fmt(1, 2, 2, 16)), short(b"LIST", b"seven b"), chunk(b"iXML", &[7; 129]), chunk(b"data", &sixteen(&x))]),
        ] {
            assert_eq!(read(&b), (1_000, None, want.clone()));
        }

        // Over 4 GB the length stands in a chunk of its own; what follows the sound is not sound.
        let mut long = vec![0u8; 28];
        long[8..16].copy_from_slice(&4_000u64.to_le_bytes());
        let mut b = riff(&[chunk(b"ds64", &long), chunk(b"fmt ", &fmt(1, 2, 2, 16)), chunk(b"data", &sixteen(&x)), chunk(b"LIST", &[9; 400])]);
        b[..4].copy_from_slice(b"RF64");
        let at = b.windows(4).position(|w| w == b"data").unwrap() + 4;
        b[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(read(&b), (1_000, None, want.clone()));
        // Never filled in there either: then the sound goes to the file's end.
        let mut b = riff(&[chunk(b"ds64", &[0; 28]), chunk(b"fmt ", &fmt(1, 2, 2, 16)), chunk(b"data", &sixteen(&x))]);
        b[..4].copy_from_slice(b"RF64");
        let at = b.windows(4).position(|w| w == b"data").unwrap() + 4;
        b[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(read(&b), (1_000, None, want.clone()));

        // 24 bits in 32, at the top and at the bottom, and from the middle: `hound` seeks wrongly there.
        let ints: Vec<i32> = (0..2_000).map(|v| v * 4_001 - 4_000_000).collect();
        let want: Vec<f32> = ints.iter().map(|v| *v as f32 / 8_388_608.0).collect();
        for shift in [8, 0] {
            let data: Vec<u8> = ints.iter().flat_map(|v| (v << shift).to_le_bytes()).collect();
            // The chunk after so short a sound was taken for sound, and the top for the bottom: noise.
            std::fs::write(&f, riff(&[chunk(b"fmt ", &fmt(1, 2, 4, 24)), chunk(b"data", &data), chunk(b"LIST", &[9; 400])])).unwrap();
            let mut w = Wav::open(&f).unwrap();
            assert_eq!(w.kind(), "24-bit");
            assert_eq!(w.read(500, 100).unwrap(), &want[1_000..1_200], "shifted by {shift}");
            assert_eq!(all(&mut w), want, "shifted by {shift}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Whatever the bytes are, the answer is sound or a reason: never a crash, never memory for a lie.
    #[test]
    fn nonsense_is_refused_not_believed() {
        let dir = temp("nonsense");
        let f = dir.join("x.wav");
        let good = riff(&[chunk(b"fmt ", &fmt(1, 2, 2, 16)), chunk(b"data", &sixteen(&[1; 64]))]);
        for bytes in [&b""[..], b"RIFF", b"hello, this is a text file named .wav", &good[..20], &good[..40], b"RIFF\xFF\xFF\xFF\xFFWAVE"] {
            std::fs::write(&f, bytes).unwrap();
            assert!(Wav::open(&f).is_err_and(|e| e.code == Code::AudioFileUnreadable), "{} bytes", bytes.len());
        }
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..800 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let mut b = good.clone();
            for k in 0..1 + seed % 4 {
                let at = (seed >> (8 + k * 8)) as usize % 44;
                b[at] = (seed >> (40 + k * 4)) as u8;
            }
            std::fs::write(&f, &b).unwrap();
            if let Ok(mut w) = Wav::open(&f) {
                assert!(w.frames <= b.len() as u64);
                let _ = w.read(0, usize::MAX / 64);
                let _ = w.read(3, 5);
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
