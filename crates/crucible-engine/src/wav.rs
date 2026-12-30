//! Reading WAV and AIFF files: a walk over the header, and a reader that can start at any frame.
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
//! An AIFF (2026-12-29) is the same sound with its bytes the other way round, so it is turned as it is
//! read and everything after that is shared.
//!
//! Portability: std file I/O only. Files over 4 GB are read when they are RF64 (EBU Tech 3306) or
//! have no length in the header.

use crate::audio::{rate_fits, reason, unreadable};
use crucible_audio_io::convert::{DeviceSampleFormat as Fmt, read_interleaved};
use crucible_diagnostics::{Code, DawError};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// More chunks than any file has. In a file that was never filled every 8 zeros look like one.
const MANY: usize = 10_000;

pub(crate) struct Wav {
    f: BufReader<File>,
    path: PathBuf,
    pub rate: u32,
    pub channels: usize,
    /// The frames the file holds, and what its header promises where that is more.
    pub frames: u64,
    pub promised: Option<u64>,
    /// "WAV" or "AIFF", for the words about it.
    pub name: &'static str,
    /// How a sample is stored. `None`: 8-bit, the one format without a sign.
    fmt: Option<Fmt>,
    /// AIFF: the bytes of each sample are the other way round; 8 bits have a sign.
    swap: bool,
    signed8: bool,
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
        if size == 0 {
            return Err(unreadable(path, "there is nothing in it"));
        }
        let mut head = [0u8; 12];
        let known = f.read_exact(&mut head).is_ok() && [&b"RIFF"[..], b"RF64", b"BW64"].contains(&&head[..4]) && &head[8..] == b"WAVE";
        if &head[..4] == b"FORM" && [&b"AIFF"[..], b"AIFC"].contains(&&head[8..]) {
            return Wav::open_aiff(f, path, size);
        }
        if !known {
            return Err(unreadable(path, "not a WAV or AIFF file, whatever its name says"));
        }
        // The chunks in front of the sound: what the samples are, and in an RF64 how many bytes.
        let (mut at, mut about, mut rf64, mut odd, mut chunks) = (12u64, Vec::new(), None, false, 0);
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
            chunks += 1;
            if chunks > MANY || f.seek(SeekFrom::Start(at)).and_then(|_| f.read_exact(&mut h)).is_err() {
                return Err(unreadable(path, "damaged or cut short: there is no sound in it"));
            }
            let len = u64::from(long(&h, 4));
            match &h[..4] {
                b"data" => break len,
                b"fmt " => {
                    about = vec![0u8; len.min(40) as usize];
                    f.read_exact(&mut about).map_err(|e| unreadable(path, reason(path, e)))?;
                }
                b"ds64" if len >= 16 => {
                    let mut b = [0u8; 16];
                    f.read_exact(&mut b).map_err(|e| unreadable(path, reason(path, e)))?;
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
        let fmt = match (kind, frame.checked_div(channels).filter(|n| n * channels == frame)) {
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
        channels_fit(path, channels)?;
        let rate = rate_fits(path, f64::from(rate))?;
        let frames = says.min(there) / frame as u64;
        let promised = Some(says / frame as u64).filter(|n| *n > frames);
        // `pos` is nowhere yet: the first read goes to its place.
        Ok(Wav { f, path: path.to_path_buf(), rate, channels, frames, promised, name: "WAV", fmt, swap: false, signed8: false, start, pos: u64::MAX, bytes: Vec::new(), floats: Vec::new() })
    }

    /// AIFF and AIFF-C: chunks as in a WAV, in any order, their numbers with the high byte first.
    fn open_aiff(mut f: BufReader<File>, path: &Path, size: u64) -> Result<Wav, DawError> {
        let long = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        // Numbers never filled in, by a recorder that crashed: the length of the whole is one of them.
        let mut whole = [0u8; 4];
        let _ = f.seek(SeekFrom::Start(4)).and_then(|_| f.read_exact(&mut whole));
        let unfinished = u64::from(long(&whole)) + 8 < size;
        // What the samples are, and where the sound begins and how many bytes of it there are.
        let (mut at, mut about, mut sound, mut chunks) = (12u64, None, None, 0);
        while about.is_none() || sound.is_none() {
            let mut h = [0u8; 8];
            chunks += 1;
            if chunks > MANY || f.seek(SeekFrom::Start(at)).and_then(|_| f.read_exact(&mut h)).is_err() {
                return Err(unreadable(path, if about.is_none() && sound.is_some() { "its header does not say what the samples are" } else { "damaged or cut short: there is no sound in it" }));
            }
            let len = u64::from(long(&h[4..]));
            let mut b = [0u8; 22];
            match &h[..4] {
                b"COMM" if len >= 18 => {
                    // The four letters of the compression are in an AIFF-C only.
                    let n = if len >= 22 { 22 } else { 18 };
                    f.read_exact(&mut b[..n]).map_err(|e| unreadable(path, reason(path, e)))?;
                    about = Some((b, n == 22));
                }
                b"SSND" if f.read_exact(&mut b[..8]).is_ok() => {
                    let start = at + 16 + u64::from(long(&b));
                    let there = size.saturating_sub(start);
                    // Then the sound goes up to the file's end, as in a WAV.
                    let says = len.saturating_sub(8 + u64::from(long(&b)));
                    sound = Some((start, if says == 0 && (unfinished || len < 8) { there } else { says.min(there) }));
                }
                _ => {}
            }
            at += 8 + len + len % 2;
        }
        let (Some((b, packed)), Some((start, there))) = (about, sound) else { unreachable!() };
        let (channels, says, bits) = (usize::from(u16::from_be_bytes([b[0], b[1]])), u64::from(long(&b[2..])), u16::from_be_bytes([b[6], b[7]]));
        // The rate is an 80-bit float: sign and exponent in 2 bytes, then 64 bits without a hidden 1.
        let mantissa = (u64::from(long(&b[10..])) << 32) | u64::from(long(&b[14..]));
        let rate = (mantissa as f64 * 2f64.powi(i32::from(u16::from_be_bytes([b[8], b[9]])) - 16_383 - 63)).round();
        // A number with a sign or no number at all has an exponent far out here, and is refused with the rest.
        let rate = rate_fits(path, rate)?;
        channels_fit(path, channels)?;
        // Samples take whole bytes, with the unused bits at the bottom: 12 bits read as 16.
        let whole = |bits: u16| match bits {
            1..=8 => Some(None),
            9..=16 => Some(Some(Fmt::I16)),
            17..=24 => Some(Some(Fmt::I24Packed)),
            25..=32 => Some(Some(Fmt::I32)),
            _ => None,
        };
        let packing = if packed { &b[18..22] } else { b"NONE" };
        let fmt = match packing {
            b"NONE" | b"twos" | b"sowt" => whole(bits),
            b"in24" => whole(24),
            b"in32" => whole(32),
            b"fl32" | b"FL32" => Some(Some(Fmt::F32)),
            b"fl64" | b"FL64" => Some(Some(Fmt::F64)),
            p => {
                let p: String = p.iter().map(|c| if c.is_ascii_graphic() { char::from(*c) } else { ' ' }).collect();
                return Err(unreadable(path, format!("AIFF with '{}' compression; Crucible reads uncompressed AIFF", p.trim())));
            }
        };
        let fmt = fmt.ok_or_else(|| unreadable(path, format!("its header makes no sense: {channels} channels at {rate} Hz, {bits} bits")))?;
        let there = there / (channels * fmt.map_or(1, Fmt::bytes_per_sample)) as u64;
        let says = if says == 0 { there } else { says };
        let (frames, promised) = (says.min(there), Some(says).filter(|n| *n > there));
        Ok(Wav {
            f, path: path.to_path_buf(), rate, channels, frames, promised, name: "AIFF", fmt,
            swap: packing != b"sowt", signed8: true, start, pos: u64::MAX, bytes: Vec::new(), floats: Vec::new(),
        })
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
            return Err(unreadable(&self.path, format!("could not be read at {:.2} s: {}", from as f64 / f64::from(self.rate), reason(&self.path, e))));
        }
        self.pos = from + n as u64;
        if self.swap && sample > 1 {
            self.bytes.chunks_exact_mut(sample).for_each(<[u8]>::reverse);
        }
        if self.signed8 && sample == 1 {
            self.bytes.iter_mut().for_each(|b| *b ^= 0x80);
        }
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

fn channels_fit(path: &Path, channels: usize) -> Result<(), DawError> {
    if [1, 2, 4].contains(&channels) {
        return Ok(());
    }
    Err(unreadable(path, format!("{channels} channels; Crucible reads mono and stereo files, and 4-channel impulse responses")))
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
pub(crate) mod tests {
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

    /// A chunk of an AIFF: its length has the high byte first.
    pub(crate) fn part(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [&name[..], &(body.len() as u32).to_be_bytes(), body, &vec![0; body.len() % 2]].concat()
    }

    pub(crate) fn form(parts: &[Vec<u8>], packed: bool) -> Vec<u8> {
        let body = parts.concat();
        [&b"FORM"[..], &(body.len() as u32 + 4).to_be_bytes(), if packed { b"AIFC" } else { b"AIFF" }, &body].concat()
    }

    /// What the samples of an AIFF are. `packing`: the four letters an AIFF-C has.
    pub(crate) fn comm(channels: u16, frames: u32, bits: u16, rate: u32, packing: Option<&[u8; 4]>) -> Vec<u8> {
        let shift = u64::from(rate).leading_zeros();
        let mut b = [&channels.to_be_bytes()[..], &frames.to_be_bytes(), &bits.to_be_bytes(), &(16_383 + 63 - shift as u16).to_be_bytes(), &(u64::from(rate) << shift).to_be_bytes()].concat();
        if let Some(p) = packing {
            b.extend(p);
            b.extend(b"\0\0");
        }
        part(b"COMM", &b)
    }

    /// The sound of an AIFF, `gap` bytes into its chunk.
    pub(crate) fn ssnd(gap: u32, sound: &[u8]) -> Vec<u8> {
        part(b"SSND", &[&gap.to_be_bytes()[..], &[0; 4], &vec![0xAA; gap as usize], sound].concat())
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

    /// Every size and either byte order, against a WAV of the same samples.
    #[test]
    fn aiff_is_read_bit_for_bit() {
        let dir = temp("aiff");
        let (w, a) = (dir.join("x.wav"), dir.join("x.aif"));
        let mut seed = 0x0123_4567_89AB_CDEFu64;
        for (tag, bytes, bits, packing) in [
            (1u16, 1usize, 8u16, None), (1, 2, 16, None), (1, 3, 24, None), (1, 4, 32, None), (1, 2, 12, None), (1, 1, 5, Some(b"NONE")),
            (1, 2, 16, Some(b"NONE")), (1, 2, 16, Some(b"twos")), (1, 2, 16, Some(b"sowt")), (1, 3, 24, Some(b"sowt")), (1, 3, 24, Some(b"in24")), (1, 4, 32, Some(b"in32")),
            (3, 4, 32, Some(b"fl32")), (3, 4, 32, Some(b"FL32")), (3, 8, 64, Some(b"fl64")), (3, 8, 64, Some(b"FL64")),
        ] {
            for channels in [1usize, 2, 4] {
                let sound: Vec<u8> = (0..700 * channels * bytes).map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    (seed >> 32) as u8
                }).collect();
                let turned: Vec<u8> = match (bytes, packing) {
                    (1, _) => sound.iter().map(|b| b ^ 0x80).collect(),
                    (_, Some(b"sowt")) => sound.clone(),
                    _ => sound.chunks_exact(bytes).flat_map(|s| s.iter().rev().copied()).collect(),
                };
                std::fs::write(&w, riff(&[chunk(b"fmt ", &fmt(tag, channels as u16, bytes as u16, 8 * bytes as u16)), chunk(b"data", &sound)])).unwrap();
                std::fs::write(&a, form(&[comm(channels as u16, 700, bits, 96_000, packing), ssnd(0, &turned)], packing.is_some())).unwrap();
                let (mut w, mut a) = (Wav::open(&w).unwrap(), Wav::open(&a).unwrap_or_else(|e| panic!("{e}")));
                let what = format!("{channels} channels, {bits} bits, {packing:?}");
                assert_eq!((a.rate, a.channels, a.frames, a.promised, a.name, a.kind()), (96_000, channels, 700, None, "AIFF", w.kind()), "{what}");
                for (from, n) in [(0, 700), (650, 100), (1, 3)] {
                    let want: Vec<u32> = w.read(from, n).unwrap().iter().map(|v| v.to_bits()).collect();
                    assert!(a.read(from, n).unwrap().iter().map(|v| v.to_bits()).eq(want), "{what} from frame {from}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn aiff_chunks_in_any_order() {
        let dir = temp("aiff-order");
        let f = dir.join("x.aif");
        let sound: Vec<u8> = (0..2_000i16).flat_map(|v| (v * 9).to_be_bytes()).collect();
        let want: Vec<f32> = (0..2_000i16).map(|v| f32::from(v * 9) / 32_768.0).collect();
        let about = || comm(2, 1_000, 16, 44_100, None);
        let (name, more) = (part(b"NAME", b"odd"), part(b"MARK", &[1; 40]));
        for b in [
            form(&[about(), ssnd(0, &sound)], false),
            form(&[ssnd(0, &sound), about()], false),
            form(&[name.clone(), more.clone(), about(), name.clone(), ssnd(8, &sound), more.clone()], false),
            form(&[ssnd(3, &sound), name, more, about()], false),
        ] {
            std::fs::write(&f, b).unwrap();
            let mut w = Wav::open(&f).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!((w.rate, w.frames, w.promised), (44_100, 1_000, None));
            assert_eq!(all(&mut w), want);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_short_aiff_says_so() {
        let dir = temp("aiff-short");
        let f = dir.join("x.aif");
        let open = |b: &[u8]| {
            std::fs::write(&f, b).unwrap();
            Wav::open(&f)
        };
        let sound = vec![1u8; 4_000];
        let whole = form(&[comm(2, 1_000, 16, 44_100, None), ssnd(0, &sound)], false);
        let w = open(&whole[..whole.len() - 1_001]).unwrap();
        assert_eq!((w.frames, w.promised), (749, Some(1_000)));
        // Its numbers never filled in, by a recorder that crashed: all there is.
        let mut b = form(&[comm(2, 0, 16, 44_100, None), ssnd(0, &sound)], false);
        let at = b.windows(4).position(|w| w == b"SSND").unwrap() + 4;
        b[at..at + 4].fill(0);
        let w = open(&b).unwrap();
        assert_eq!((w.frames, w.promised), (1_000, None));
        // Another recorder writes its lengths as those of an empty file first.
        b[at..at + 4].copy_from_slice(&8u32.to_be_bytes());
        b[4..8].copy_from_slice(&46u32.to_be_bytes());
        assert_eq!(open(&b).unwrap().frames, 1_000);
        // An empty one is not one with its numbers missing: what follows is not sound.
        let empty = form(&[comm(2, 0, 16, 44_100, None), ssnd(0, &[]), part(b"MARK", &[0x55; 400])], false);
        let w = open(&empty).unwrap();
        assert_eq!((w.frames, w.promised), (0, None));
        // No rate, one below nothing, no number at all, and what Crucible does not read.
        for (head, why) in [([0u8, 0], "makes no sense"), ([0xC0, 0x0E], "makes no sense"), ([0x7F, 0xFF], "makes no sense")] {
            let mut b = whole.clone();
            b[28..30].copy_from_slice(&head);
            let e = open(&b).err().unwrap();
            assert!(e.code == Code::AudioFileUnreadable && e.to_string().contains(why), "{e}");
        }
        for (b, why) in [
            (form(&[comm(2, 1_000, 16, 44_100, Some(b"ima4")), ssnd(0, &sound)], true), "AIFF with 'ima4' compression; Crucible reads uncompressed AIFF"),
            (form(&[comm(6, 100, 16, 44_100, None), ssnd(0, &sound)], false), "6 channels"),
            (form(&[comm(2, 1_000, 16, 44_100, None)], false), "there is no sound in it"),
            (form(&[ssnd(0, &sound)], false), "does not say what the samples are"),
            (Vec::new(), "there is nothing in it"),
        ] {
            let e = open(&b).err().unwrap();
            assert!(e.code == Code::AudioFileUnreadable && e.to_string().contains(why), "{e}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Zeros read as chunks without a name, 8 bytes each: 64 MB of them took half a minute.
    #[test]
    fn an_empty_file_behind_a_good_head_is_refused_at_once() {
        let dir = temp("zeros");
        let f = dir.join("x.wav");
        for head in [&b"RIFF\0\0\0\0WAVE"[..], b"FORM\0\0\0\0AIFF"] {
            std::fs::write(&f, head).unwrap();
            File::options().write(true).open(&f).unwrap().set_len(64 << 20).unwrap();
            let t0 = std::time::Instant::now();
            let e = Wav::open(&f).err().unwrap();
            assert!(e.message.ends_with("damaged or cut short: there is no sound in it"), "{e}");
            assert!(t0.elapsed().as_secs() < 5, "{:?}", t0.elapsed());
        }
        // A little of it between the chunks has always been stepped over.
        for gap in [8, 472] {
            std::fs::write(&f, riff(&[chunk(b"fmt ", &fmt(1, 2, 2, 16)), vec![0; gap], chunk(b"data", &sixteen(&[7; 64]))])).unwrap();
            assert_eq!(Wav::open(&f).unwrap().frames, 32);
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
