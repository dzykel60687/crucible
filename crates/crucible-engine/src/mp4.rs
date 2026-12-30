//! What symphonia 0.6.1 does not say about an M4A: where its sound really begins and ends, whether it is
//! copy-protected, and whether its AAC is the kind whose upper half would be missing (HE-AAC).
//!
//! An M4A is boxes in boxes: a size, four letters, and what is in it. Nothing is read whole, every size is
//! checked against the box around it, and what makes no sense is as if it were not there.

use crate::audio::room;
use std::io::{Read, Seek, SeekFrom};
use symphonia::core::io::MediaSource;

/// One sound track of the file.
pub(crate) struct Facts {
    /// Its number, by which symphonia knows it too.
    pub track: u32,
    pub protected: bool,
    pub he_aac: bool,
    /// What the encoder put in front, and how long the sound is, in frames (iTunes' own note).
    gapless: Option<(u64, u64)>,
    /// The parts of the track that are to be heard, one after the other.
    edits: Vec<Edit>,
    /// Ticks per second: of an edit's length, and of its place in the track.
    scales: (u32, u32),
}

/// A stretch of the track, or of silence (`from`: `None`); a length of 0 goes to the end.
struct Edit {
    from: Option<u64>,
    len: u64,
}

const CUT: &str = "it was cut off: the part that says where the sound is (at the end of the file) is missing. Copy it again from where it came from";
/// More boxes in one than any file has.
const MANY: usize = 10_000;

/// Where the inside of a box begins and ends.
type Span = (u64, u64);
type Io<T> = std::io::Result<T>;

fn long(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*b.get(at..)?.first_chunk()?))
}

fn huge(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(*b.get(at..)?.first_chunk()?))
}

/// The box that begins at `at`, inside one that ends at `to`.
fn next(f: &mut (impl Read + Seek), at: u64, to: u64) -> Io<Option<([u8; 4], Span)>> {
    let mut h = [0u8; 16];
    if to.saturating_sub(at) < 8 {
        return Ok(None);
    }
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut h[..8])?;
    let (len, head) = match long(&h, 0).unwrap_or(0) {
        0 => (to - at, 8),
        1 if to - at >= 16 => {
            f.read_exact(&mut h[8..])?;
            (huge(&h, 8).unwrap_or(0), 16)
        }
        n => (u64::from(n), 8),
    };
    Ok((len >= head && len <= to - at).then(|| ([h[4], h[5], h[6], h[7]], (at + head, at + len))))
}

fn all(f: &mut (impl Read + Seek), (mut at, to): Span) -> Io<Vec<([u8; 4], Span)>> {
    let mut out = Vec::new();
    while let Some(b) = next(f, at, to)?.filter(|_| out.len() < MANY) {
        at = b.1.1;
        out.push(b);
    }
    Ok(out)
}

/// The first box of this name, inside the first of the name before it, and so on.
fn find(f: &mut (impl Read + Seek), within: Span, path: &[&[u8; 4]]) -> Io<Option<Span>> {
    let mut at = within;
    'path: for name in path {
        for _ in 0..MANY {
            let Some((n, inside)) = next(f, at.0, at.1)? else { return Ok(None) };
            if n == **name {
                at = inside;
                continue 'path;
            }
            at.0 = inside.1;
        }
        return Ok(None);
    }
    Ok(Some(at))
}

/// At most `most` bytes from the front of a box; none if it is not there.
fn front(f: &mut (impl Read + Seek), of: Option<Span>, most: u64) -> Io<Vec<u8>> {
    let mut b = Vec::new();
    if let Some((from, to)) = of {
        f.seek(SeekFrom::Start(from))?;
        f.take(most.min(to - from)).read_to_end(&mut b)?;
    }
    Ok(b)
}

/// The sound tracks of the M4A that begins where `f` stands. The inner error is in words for the person.
pub(crate) fn facts(f: &mut (impl Read + Seek)) -> Io<Result<Vec<Facts>, &'static str>> {
    Ok(match tracks(f)? {
        None => Err(CUT),
        Some(found) if found.is_empty() => Err("there is no sound in it"),
        Some(found) => Ok(found),
    })
}

/// `None`: the file has no index.
fn tracks(f: &mut (impl Read + Seek)) -> Io<Option<Vec<Facts>>> {
    let start = f.stream_position()?;
    let end = f.seek(SeekFrom::End(0))?;
    let Some(moov) = find(f, (start, end), &[b"moov"])? else { return Ok(None) };
    // Boxes with a version have it in front of their numbers; from version 1 on those take 8 bytes.
    let scale = |b: &[u8]| long(b, if b.first() == Some(&1) { 20 } else { 12 }).unwrap_or(0);
    let at = find(f, moov, &[b"mvhd"])?;
    let movie = scale(&front(f, at, 32)?);
    let mut found = Vec::new();
    for (name, trak) in all(f, moov)? {
        if name != *b"trak" {
            continue;
        }
        let at = find(f, trak, &[b"mdia", b"hdlr"])?;
        if front(f, at, 12)?.get(8..12) != Some(b"soun") {
            continue;
        }
        let at = find(f, trak, &[b"tkhd"])?;
        let track = scale(&front(f, at, 32)?);
        let at = find(f, trak, &[b"mdia", b"mdhd"])?;
        let media = scale(&front(f, at, 32)?);
        // How it is packed: a box named after it, with numbers in front of the boxes inside it.
        let (mut protected, mut he_aac) = (false, false);
        let stsd = find(f, trak, &[b"mdia", b"minf", b"stbl", b"stsd"])?;
        if let Some((name, entry)) = stsd.map(|(from, to)| next(f, from + 8, to)).transpose()?.flatten() {
            let numbers = match front(f, Some(entry), 10)?[..] {
                [.., 0, 1] => 44,
                [.., 0, 2] => 64,
                _ => 28,
            };
            let inside = (entry.0 + numbers, entry.1);
            protected = matches!(&name, b"drms" | b"enca") || find(f, inside, &[b"sinf"])?.is_some();
            let esds = match find(f, inside, &[b"esds"])? {
                None => find(f, inside, &[b"wave", b"esds"])?,
                there => there,
            };
            he_aac = is_he_aac(&front(f, esds, 512)?).unwrap_or(false);
        }
        let elst = find(f, trak, &[b"edts", b"elst"])?;
        found.push(Facts { track, protected, he_aac, gapless: None, edits: edits(&front(f, elst, 1 << 16)?), scales: (movie, media) });
    }
    // The note is about the file: with two sound tracks nobody knows which one is meant.
    if let [only] = &mut found[..] {
        only.gapless = gapless(f, moov)?;
    }
    Ok(Some(found))
}

/// A file that breaks off inside its sound, with its index in front, as a download that never finished.
/// symphonia asks how long the file is and steps over a box that goes on after that, and so over all of the
/// sound. Told the end the box names, it reads what is there.
pub(crate) struct CutOff {
    file: Box<dyn MediaSource>,
    end: u64,
}

/// `file` as it is, or as a [`CutOff`].
pub(crate) fn to_its_end(mut file: Box<dyn MediaSource>, start: u64) -> Io<Box<dyn MediaSource>> {
    let end = file.seek(SeekFrom::End(0))?;
    let mut at = start;
    for _ in 0..MANY {
        if end.saturating_sub(at) < 8 {
            break;
        }
        let Some((name, (_, to))) = next(&mut file, at, u64::MAX)? else { break };
        if to > end {
            // A box of size 0 goes to the end, wherever that is.
            return Ok(if name == *b"mdat" && to < u64::MAX { Box::new(CutOff { file, end: to }) } else { file });
        }
        at = to;
    }
    Ok(file)
}

impl Read for CutOff {
    fn read(&mut self, b: &mut [u8]) -> Io<usize> {
        self.file.read(b)
    }
}

impl Seek for CutOff {
    fn seek(&mut self, to: SeekFrom) -> Io<u64> {
        self.file.seek(match to {
            SeekFrom::End(n) => SeekFrom::Start(self.end.saturating_add_signed(n)),
            to => to,
        })
    }
}

impl MediaSource for CutOff {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.end)
    }
}

fn edits(b: &[u8]) -> Vec<Edit> {
    let (Some(new), Some(n)) = (b.first().map(|v| *v == 1), long(b, 4)) else { return Vec::new() };
    let one = if new { 20 } else { 12 };
    (0..(n as usize).min(MANY))
        .map_while(|k| {
            let e = b.get(8 + k * one..8 + (k + 1) * one)?;
            // A place of -1 is silence.
            let (len, from) = if new { (huge(e, 0)?, huge(e, 8)?.cast_signed()) } else { (u64::from(long(e, 0)?), i64::from(long(e, 4)?.cast_signed())) };
            Some(Edit { from: u64::try_from(from).ok(), len })
        })
        .collect()
}

/// iTunes' note of what was added, as text: a 0, what is in front, what is behind, and the length, in hex.
fn gapless(f: &mut (impl Read + Seek), moov: Span) -> Io<Option<(u64, u64)>> {
    let Some(mut meta) = find(f, moov, &[b"udta", b"meta"])? else { return Ok(None) };
    // In a QuickTime file this one has no version in front.
    if front(f, Some(meta), 4)? == [0; 4] {
        meta.0 += 4;
    }
    let Some(list) = find(f, meta, &[b"ilst"])? else { return Ok(None) };
    for (name, note) in all(f, list)? {
        if name != *b"----" {
            continue;
        }
        let at = find(f, note, &[b"name"])?;
        if front(f, at, 64)?.get(4..) != Some(b"iTunSMPB") {
            continue;
        }
        let at = find(f, note, &[b"data"])?;
        let text = String::from_utf8_lossy(front(f, at, 256)?.get(8..).unwrap_or_default()).into_owned();
        let n: Vec<u64> = text.split_whitespace().take(4).map_while(|w| u64::from_str_radix(w, 16).ok()).collect();
        return Ok(match n[..] {
            [_, lead, _, len] if len > 0 => Some((lead, len)),
            _ => None,
        });
    }
    Ok(None)
}

/// What an `esds` box says of its AAC. `None`: it ends too soon or is something else.
fn is_he_aac(b: &[u8]) -> Option<bool> {
    let mut b = b.get(4..)?;
    // Descriptors in one another: a kind, a length in 7 bits a byte, and what is in it.
    let mut enter = |kind: u8, skip: &dyn Fn(&[u8]) -> Option<usize>| -> Option<&[u8]> {
        let (first, mut rest) = b.split_first()?;
        if *first != kind {
            return None;
        }
        for _ in 0..4 {
            let (n, after) = rest.split_first()?;
            rest = after;
            if n & 0x80 == 0 {
                break;
            }
        }
        b = rest.get(skip(rest)?..)?;
        Some(rest)
    };
    enter(3, &|b| {
        let flags = *b.get(2)?;
        let url = if flags & 0x40 != 0 { 1 + usize::from(*b.get(3 + if flags & 0x80 != 0 { 2 } else { 0 })?) } else { 0 };
        Some(3 + if flags & 0x80 != 0 { 2 } else { 0 } + url + if flags & 0x20 != 0 { 2 } else { 0 })
    })?;
    enter(4, &|_| Some(13))?;
    let config = enter(5, &|_| Some(0))?;
    let mut at = 0;
    let mut bits = |n: usize| -> Option<u32> {
        let v = (at..at + n).try_fold(0, |v, i| Some(v << 1 | u32::from(config.get(i / 8)? >> (7 - i % 8) & 1)))?;
        at += n;
        Some(v)
    };
    let kind = match bits(5)? {
        31 => 32 + bits(6)?,
        n => n,
    };
    if kind != 2 {
        return Some(matches!(kind, 5 | 29));
    }
    // Plain AAC, which may be followed by a mark that says there is more to it.
    if bits(4)? == 15 {
        bits(24)?;
    }
    bits(4)?;
    bits(1)?;
    if bits(1)? == 1 {
        bits(14)?;
    }
    bits(1)?;
    Some(bits(11)? == 0x2B7 && bits(5)? == 5 && bits(1)? == 1)
}

impl Facts {
    /// Take off what the encoder put in front and behind, or keep the parts the edit list names. An AAC
    /// encoder's 44 ms of silence would put every loop late. A file that says nothing stays as it is: the
    /// encoder in Windows says nothing, and its sound is in its right place. Returns what could not be believed.
    pub(crate) fn trim(&self, ch: &mut [Vec<f32>], rate: u32) -> Result<Option<String>, &'static str> {
        let has = ch.first().map_or(0, |c| c.len() as u64);
        let mut keep = |parts: &[(Option<u64>, u64)]| {
            for c in ch.iter_mut() {
                if let [(Some(from), len)] = *parts {
                    c.truncate((from + len) as usize);
                    c.drain(..from as usize);
                    continue;
                }
                let mut whole = Vec::new();
                room(&mut whole, parts.iter().map(|p| p.1 as usize).sum())?;
                for &(from, len) in parts {
                    match from {
                        Some(from) => whole.extend_from_slice(&c[from as usize..(from + len) as usize]),
                        None => whole.resize(whole.len() + len as usize, 0.0),
                    }
                }
                *c = whole;
            }
            Ok(None)
        };
        if let Some((lead, len)) = self.gapless.filter(|(lead, _)| *lead < has) {
            return keep(&[(Some(lead), len.min(has - lead))]);
        }
        if self.edits.is_empty() || self.scales.0 == 0 || self.scales.1 == 0 {
            return Ok(None);
        }
        let frames = |n: u64, scale: u32| u64::try_from((u128::from(n) * u128::from(rate) * 2 + u128::from(scale)) / (2 * u128::from(scale))).unwrap_or(u64::MAX);
        let minute = 60 * u64::from(rate);
        let mut parts = Vec::new();
        for (k, e) in self.edits.iter().enumerate() {
            let len = if e.len == 0 { u64::MAX } else { frames(e.len, self.scales.0) };
            parts.push(match e.from {
                Some(from) => {
                    let from = frames(from, self.scales.1).min(has);
                    (Some(from), len.min(has - from))
                }
                None if e.len == 0 => (None, 0),
                None => (None, if k == 0 { len.min(minute) } else { len }),
            });
        }
        parts.retain(|p| p.1 > 0);
        let sum = parts.iter().fold(0u64, |sum, p| sum.saturating_add(p.1));
        if sum > 2 * has + minute || !parts.iter().any(|p| p.0.is_some()) {
            return Ok(Some(format!("its edit list names {sum} frames of {has}, so it is left aside")));
        }
        keep(&parts)
    }
}

/// Whether an AAC packet ends in a fill element that holds SBR, the upper half of HE-AAC. Read from the
/// back: end mark 111, before it a fill element (id 110) whose length fits exactly.
///
/// The usual way to mark HE-AAC in an M4A is one symphonia does not look at: the file would come in at half
/// its rate, without its treble and without a word. By chance it is also true of about 1 plain packet in 90.
pub(crate) fn carries_sbr(p: &[u8]) -> bool {
    let bit = |i: usize| usize::from(p[i / 8] >> (7 - i % 8) & 1);
    let num = |at: usize, n: usize| (at..at + n).fold(0, |v, i| v << 1 | bit(i));
    let Some(last) = (0..p.len() * 8).rev().take(16).find(|&i| bit(i) == 1) else { return false };
    let Some(mut end) = (last + 1).checked_sub(3) else { return false };
    if num(end, 3) != 7 {
        return false;
    }
    // Plain filling may follow it.
    for _ in 0..3 {
        let mut before = None;
        for bytes in 1..=269usize {
            let head = if bytes < 15 { 7 } else { 15 };
            let Some(at) = end.checked_sub(bytes * 8 + head) else { break };
            let fits = num(at, 3) == 6 && if bytes < 15 { num(at + 3, 4) == bytes } else { num(at + 3, 4) == 15 && num(at + 7, 8) + 14 == bytes };
            if fits {
                match num(at + head, 4) {
                    13 | 14 => return true,
                    0 if before.is_none() => before = Some(at),
                    _ => {}
                }
            }
        }
        match before {
            Some(at) => end = at,
            None => return false,
        }
    }
    false
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::audio::{Whole, decode};
    use std::path::Path;

    /// A stream of bits, first bit first.
    #[derive(Default)]
    struct Bits(Vec<u8>, usize);

    impl Bits {
        fn put(&mut self, v: u32, n: usize) -> &mut Bits {
            for k in (0..n).rev() {
                if self.1.is_multiple_of(8) {
                    self.0.push(0);
                }
                if v >> k & 1 == 1 {
                    *self.0.last_mut().unwrap() |= 0x80 >> (self.1 % 8);
                }
                self.1 += 1;
            }
            self
        }
    }

    fn boxed(name: &[u8; 4], body: &[&[u8]]) -> Vec<u8> {
        let body = body.concat();
        [&(body.len() as u32 + 8).to_be_bytes()[..], name, &body].concat()
    }

    fn longs(n: &[u32]) -> Vec<u8> {
        n.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// The box that says how a track is packed. `about`: what is in it behind the usual numbers.
    fn entry(name: &[u8; 4], channels: u16, rate: u32, about: &[u8]) -> Vec<u8> {
        boxed(name, &[&[0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0], &channels.to_be_bytes(), &[0, 16, 0, 0, 0, 0], &longs(&[rate << 16]), about])
    }

    pub(crate) struct Track {
        id: u32,
        entry: Vec<u8>,
        packets: Vec<Vec<u8>>,
        /// Frames in a packet, and in the last one.
        each: (u32, u32),
        pub scale: u32,
        pub edits: Vec<(u64, i64)>,
    }

    /// ALAC can hold its samples as they are, so what comes out is known to the bit. `scale` is the clock.
    pub(crate) fn alac(channels: u16, rate: u32, samples: &[i16]) -> Track {
        let ch = usize::from(channels);
        let packets = samples.chunks(4_096 * ch).map(|block| {
            let mut b = Bits::default();
            // One channel or two, its own length, not packed.
            b.put(u32::from(channels) - 1, 3).put(0, 16).put(1, 1).put(0, 2).put(1, 1).put((block.len() / ch) as u32, 32);
            for s in block {
                b.put(u32::from(s.cast_unsigned()), 16);
            }
            b.put(7, 3);
            b.0
        }).collect();
        let cookie = [&longs(&[4_096])[..], &[0, 16, 40, 10, 14, channels as u8, 0, 255], &longs(&[0, 0, rate])].concat();
        let rest = samples.len() / ch % 4_096;
        Track { id: 1, entry: entry(b"alac", channels, rate, &boxed(b"alac", &[&[0; 4], &cookie])), packets, each: (4_096, if rest == 0 { 4_096 } else { rest as u32 }), scale: rate, edits: Vec::new() }
    }

    /// Silent AAC, one channel, 48 kHz. `kind`: how its header names it; `filling`: what the packets end in.
    fn aac(kind: &[(u32, usize)], filling: Option<u32>, n: usize) -> Track {
        let mut c = Bits::default();
        for (v, n) in kind {
            c.put(*v, *n);
        }
        let esds = [&[0, 0, 0, 0, 3, 23 + c.0.len() as u8, 0, 1, 0, 4, 15 + c.0.len() as u8, 0x40, 0x15][..], &[0; 11], &[5, c.0.len() as u8], &c.0, &[6, 1, 2]].concat();
        let mut b = Bits::default();
        b.put(0, 7).put(100, 8).put(0, 11).put(0, 3);
        if let Some(kind) = filling {
            b.put(6, 3).put(5, 4).put(kind, 4).put(0x0AAA_AAAA, 32).put(0, 4);
        }
        b.put(7, 3);
        Track { id: 1, entry: entry(b"mp4a", 1, 48_000, &boxed(b"esds", &[&esds])), packets: vec![b.0; n], each: (1_024, 1_024), scale: 48_000, edits: Vec::new() }
    }

    const LC: &[(u32, usize)] = &[(2, 5), (3, 4), (1, 4), (0, 3)];

    /// `movie`: the clock an edit's length is told in. `front`: the index comes before the sound.
    pub(crate) fn m4a(tracks: &[Track], movie: u32, note: Option<&str>, front: bool) -> Vec<u8> {
        let sound: Vec<u8> = tracks.iter().flat_map(|t| t.packets.concat()).collect();
        let index = |mut at: u32| {
            let traks: Vec<u8> = tracks.iter().flat_map(|t| {
                let n = t.packets.len() as u32;
                // A file in pieces has none here.
                let some = |numbers: &[u32]| if n == 0 { longs(&[0, 0]) } else { longs(numbers) };
                let long = n.saturating_sub(1) * t.each.0 + t.each.1;
                let sizes: Vec<u32> = t.packets.iter().map(|p| p.len() as u32).collect();
                let table = [
                    boxed(b"stsd", &[&longs(&[0, 1]), &t.entry]),
                    boxed(b"stts", &[&some(&[0, 2, n.saturating_sub(1), t.each.0, 1, t.each.1])]),
                    boxed(b"stsc", &[&some(&[0, 1, 1, n, 1])]),
                    boxed(b"stsz", &[&longs(&[0, 0, n]), &longs(&sizes)]),
                    boxed(b"stco", &[&some(&[0, 1, at])]),
                ];
                at += sizes.iter().sum::<u32>();
                let files = boxed(b"dinf", &[&boxed(b"dref", &[&longs(&[0, 1]), &boxed(b"url ", &[&longs(&[1])])])]);
                let media = [
                    boxed(b"mdhd", &[&longs(&[0, 0, 0, t.scale, long, 0])]),
                    boxed(b"hdlr", &[&longs(&[0, 0]), b"soun", &[0; 13]]),
                    boxed(b"minf", &[&boxed(b"smhd", &[&[0; 8]]), &files, &boxed(b"stbl", &[&table.concat()])]),
                ];
                // Every second test of it with the longer numbers of version 1.
                let edits: Vec<u8> = t.edits.iter().flat_map(|(len, from)| {
                    let numbers = if t.id.is_multiple_of(2) { [len.to_be_bytes(), from.to_be_bytes()].concat() } else { longs(&[*len as u32, *from as i32 as u32]) };
                    [&numbers[..], &[0, 1, 0, 0]].concat()
                }).collect();
                let edits = boxed(b"edts", &[&boxed(b"elst", &[&longs(&[u32::from(t.id.is_multiple_of(2)) << 24, t.edits.len() as u32]), &edits])]);
                boxed(b"trak", &[&boxed(b"tkhd", &[&longs(&[7, 0, 0, t.id, 0, long]), &[0; 60]]), if t.edits.is_empty() { &[] } else { &edits }, &boxed(b"mdia", &[&media.concat()])])
            }).collect();
            let note = note.map_or(Vec::new(), |text| {
                let one = [boxed(b"mean", &[&[0; 4], b"com.apple.iTunes"]), boxed(b"name", &[&[0; 4], b"iTunSMPB"]), boxed(b"data", &[&longs(&[1, 0]), text.as_bytes()])];
                boxed(b"udta", &[&boxed(b"meta", &[&[0; 4], &boxed(b"hdlr", &[&longs(&[0, 0]), b"mdir", &[0; 13]]), &boxed(b"ilst", &[&boxed(b"----", &[&one.concat()])])])])
            });
            boxed(b"moov", &[&boxed(b"mvhd", &[&longs(&[0, 0, 0, movie, 0, 0x1_0000]), &[0; 76]]), &traks, &note])
        };
        let (kind, sound) = (boxed(b"ftyp", &[b"M4A ", &[0; 4], b"M4A mp42isom"]), boxed(b"mdat", &[&sound]));
        let ahead = kind.len() as u32 + 8;
        if front { [&kind[..], &index(ahead + index(0).len() as u32), &sound].concat() } else { [&kind[..], &sound, &index(ahead)].concat() }
    }

    fn read(b: Vec<u8>) -> Result<Whole, String> {
        decode(Path::new("x.m4a"), Box::new(std::io::Cursor::new(b))).map_err(|e| e.message)
    }

    /// 12,288 frames, no two alike near each other.
    fn sound() -> Vec<i16> {
        (0..12_288).map(|i| (i * 5 - 30_000) as i16).collect()
    }

    fn floats(x: &[i16]) -> Vec<f32> {
        x.iter().map(|v| f32::from(*v) / 32_768.0).collect()
    }

    /// Each packet that cannot be read asks for a new decoder until one could be read: with a download that is empty
    /// behind its index that took half a minute.
    #[test]
    fn a_body_of_nothing_is_refused_soon() {
        let mut t = aac(LC, None, 1);
        t.packets = vec![vec![0x20]; 200_000];
        let (b, t0) = (m4a(&[t], 1_000, None, true), std::time::Instant::now());
        assert!(read(b).unwrap_err().ends_with("it is damaged"));
        assert!(t0.elapsed().as_secs() < 8, "{:?}", t0.elapsed());
    }

    #[test]
    fn plain_samples_in_an_m4a_are_not_called_damaged() {
        let t = Track { id: 1, entry: entry(b"sowt", 2, 48_000, &[]), packets: vec![vec![1; 4]; 4_800], each: (1, 1), scale: 48_000, edits: Vec::new() };
        let e = read(m4a(&[t], 1_000, None, true)).unwrap_err();
        assert!(e.contains("its sound is of a kind Crucible does not read") && !e.contains("damaged"), "{e}");
    }

    #[test]
    fn the_start_is_where_it_should_be() {
        let x = sound();
        let out = |edits: &[(u64, i64)], movie: u32, note: Option<&str>| {
            let mut both = Vec::new();
            for id in [1, 2] {
                let mut t = alac(1, 48_000, &x);
                (t.id, t.edits) = (id, edits.to_vec());
                let (ch, rate, kind, wrong) = read(m4a(&[t], movie, note, id == 1)).unwrap();
                assert_eq!((ch.len(), rate, &kind[..], wrong), (1, 48_000, "ALAC 16-bit", None));
                both.push(ch.into_iter().next().unwrap());
            }
            assert!(both[0] == both[1], "either version of the list says the same");
            both.swap_remove(0)
        };
        let note = " 00000000 00000840 000001C0 0000000000002328 00000000 00000000";
        assert!(out(&[], 1_000, None) == floats(&x), "nothing is said, so nothing is done");
        assert!(out(&[], 1_000, Some(note)) == floats(&x[2_112..11_112]), "iTunes' note");
        assert!(out(&[(9_000, 1_000)], 48_000, None) == floats(&x[1_000..10_000]), "an edit list");
        assert!(out(&[(9_000, 1_000)], 48_000, Some(note)) == floats(&x[2_112..11_112]), "both: the note is the exact one");
        assert!(out(&[(9_000, 1_000)], 48_000, Some(" 0 0 0 0")) == floats(&x[1_000..10_000]), "a note without a length says nothing");
        assert!(out(&[(100, 2_112)], 1_000, None) == floats(&x[2_112..6_912]), "a length in thousandths");
        assert!(out(&[(0, 2_112)], 1_000, None) == floats(&x[2_112..]), "no length: to the end");
        assert!(out(&[(99_000, 2_112)], 1_000, None) == floats(&x[2_112..]), "never past what there is");
        assert!(out(&[(1_000, 8_000), (500, 100)], 48_000, None) == [floats(&x[8_000..9_000]), floats(&x[100..600])].concat(), "parts are joined in their order");
        assert!(out(&[(4_800, -1), (1_000, 0)], 48_000, None) == [vec![0.0; 4_800], floats(&x[..1_000])].concat(), "silence in front");
        assert!(out(&[(600_000, -1), (1_000, 0)], 1_000, None).len() == 60 * 48_000 + x.len(), "but a minute at most");
        assert!(out(&[(99_000, 0); 1_000], 1_000, None) == floats(&x), "a list of nonsense");
        assert!(out(&[(1_000, 99_999)], 48_000, None) == floats(&x), "a part that is not there");
        // Stereo, and a clock that is not the rate.
        let two: Vec<i16> = x.iter().flat_map(|v| [*v, -v.max(&-32_767)]).collect();
        let mut t = alac(2, 44_100, &two);
        (t.edits, t.scale, t.each) = (vec![(100, 100)], 1_000, (93, 93));
        let (ch, rate, _, wrong) = read(m4a(&[t], 1_000, None, true)).unwrap();
        assert!(rate == 44_100 && wrong.is_none() && ch[0] == floats(&x[4_410..8_820]) && ch[1].iter().zip(&ch[0]).all(|(r, l)| *r == -l), "{} frames, {wrong:?}", ch[0].len());
    }

    #[test]
    fn he_aac_is_refused() {
        // By its header, in the two ways there are; and by its packets, which is how most say it.
        let marked = [LC, &[(0x2B7, 11), (5, 5), (1, 1)]].concat();
        for (what, t) in [("kind 5", aac(&[(5, 5), (6, 4), (1, 4), (3, 4), (2, 5), (0, 3)], None, 40)), ("kind 29", aac(&[(29, 5), (6, 4), (1, 4), (3, 4), (2, 5), (0, 3)], None, 40)), ("marked", aac(&marked, None, 40)), ("packets", aac(LC, Some(13), 40)), ("checked packets", aac(LC, Some(14), 5))] {
            let e = read(m4a(&[t], 48_000, None, true)).unwrap_err();
            assert!(e.contains("it is HE-AAC, a low-bitrate kind of AAC"), "{what}: {e}");
        }
    }

    #[test]
    fn plain_aac_is_not_taken_for_he_aac() {
        let unmarked = [LC, &[(0x2B7, 11), (5, 5), (0, 1)]].concat();
        for (what, t) in [("bare", aac(LC, None, 40)), ("filled", aac(LC, Some(0), 40)), ("marked as none", aac(&unmarked, None, 40))] {
            let (ch, rate, kind, wrong) = read(m4a(&[t], 48_000, None, true)).unwrap_or_else(|e| panic!("{what}: {e}"));
            assert!((ch.len(), ch[0].len(), rate, &kind[..], &wrong) == (1, 40 * 1_024, 48_000, "AAC", &None) && ch[0].iter().all(|v| *v == 0.0), "{what}: {} frames, {wrong:?}", ch[0].len());
        }
        let real = read(include_bytes!("testdata/tone.m4a").to_vec()).unwrap();
        assert_eq!((real.1, &real.2[..], real.3), (48_000, "AAC", None));
    }

    #[test]
    fn protected_is_refused() {
        let locked = |name: &[u8; 4], inside: &[u8]| Track { entry: entry(name, 1, 48_000, inside), ..alac(1, 48_000, &sound()) };
        for t in [locked(b"drms", &[]), locked(b"enca", &[]), locked(b"mp4a", &boxed(b"sinf", &[&[0; 8]]))] {
            let e = read(m4a(&[t], 48_000, None, true)).unwrap_err();
            assert!(e.ends_with("it is copy-protected, as songs bought from the iTunes Store before 2009 are"), "{e}");
        }
        // Beside one Crucible does not know, the other track comes in, with its own start.
        let x = sound();
        let (mut odd, mut good) = (locked(b"spex", &[]), alac(1, 48_000, &x));
        (odd.id, odd.edits, good.id, good.edits) = (3, vec![(500, 7)], 5, vec![(9_000, 1_000)]);
        let (ch, ..) = read(m4a(&[odd, good], 48_000, Some(" 0 840 0 10"), true)).unwrap();
        assert!(ch[0] == floats(&x[1_000..10_000]), "{} frames", ch[0].len());
        let e = read(m4a(&[locked(b"spex", &[])], 48_000, None, true)).unwrap_err();
        assert!(e.ends_with("its sound is of a kind Crucible does not read"), "{e}");
    }

    #[test]
    fn index_in_front_behind_or_missing() {
        let x = sound();
        let whole = |front| m4a(&[alac(1, 48_000, &x)], 48_000, None, front);
        for front in [true, false] {
            assert!(read(whole(front)).unwrap().0[0] == floats(&x), "in front: {front}");
        }
        let (front, behind) = (whole(true), whole(false));
        for cut in [&behind[..behind.len() - 30], &behind[..behind.len() / 2], &behind[..24], &front[..200]] {
            let e = read(cut.to_vec()).unwrap_err();
            assert!(e.ends_with(CUT), "{} bytes: {e}", cut.len());
        }
        // Its sound cut off: what there is comes in, and it is said.
        let (ch, _, _, wrong) = read(front[..front.len() - 9_000].to_vec()).unwrap();
        assert!(ch[0] == floats(&x[..4_096]) && wrong.as_ref().is_some_and(|w| w.contains("only 0.09 s could be read")), "{} frames, {wrong:?}", ch[0].len());
        // No sound track, and nothing at all.
        let e = read(m4a(&[], 48_000, None, true)).unwrap_err();
        assert!(e.ends_with("there is no sound in it"), "{e}");
        assert!(read(Vec::new()).unwrap_err().ends_with("there is nothing in it"));
        // In pieces, each with an index of its own, as recorders write that may lose their power.
        let t = alac(1, 48_000, &x);
        let mut b = m4a(&[Track { packets: Vec::new(), each: (0, 0), ..alac(1, 48_000, &x) }], 48_000, None, true);
        b.truncate(b.len() - 8);
        let at = b.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let more = boxed(b"mvex", &[&boxed(b"trex", &[&longs(&[0, 1, 1, 4_096, 0, 0])])]);
        let long = (b.len() - at + more.len()) as u32;
        b[at..at + 4].copy_from_slice(&long.to_be_bytes());
        b.extend(more);
        for (k, p) in t.packets.iter().enumerate() {
            let piece = |at: u32| {
                let run = boxed(b"trun", &[&longs(&[0x201, 1, at, p.len() as u32])]);
                boxed(b"moof", &[&boxed(b"mfhd", &[&longs(&[0, k as u32 + 1])]), &boxed(b"traf", &[&boxed(b"tfhd", &[&longs(&[0x2_0000, 1])]), &boxed(b"tfdt", &[&longs(&[0, k as u32 * 4_096])]), &run])])
            };
            b.extend(piece(piece(0).len() as u32 + 8));
            b.extend(boxed(b"mdat", &[p]));
        }
        let (ch, _, _, wrong) = read(b).unwrap();
        assert!(ch[0] == floats(&x) && wrong.is_none(), "{} frames, {wrong:?}", ch[0].len());
    }
}
