//! The pages of an OGG, gone through once before symphonia 0.6.1 reads it.
//!
//! An OGG is pages: a head with a number, a time and a checksum, and up to 64 KB of packets. symphonia looks for the
//! last page in the last 64 KB of the file only, refuses a file whose first page of sound is damaged, and plays what
//! follows a lost page too early. So it gets the good pages alone, and is told nothing of the rest: what is missing,
//! and where, is found here.

use std::collections::{BTreeSet, VecDeque};

/// The good pages of the first recording in a file.
pub(crate) struct Pages {
    /// The pages themselves, one behind the other.
    pub good: Vec<u8>,
    /// Another recording follows.
    pub joined: bool,
    heads: Vec<Head>,
    torn: Vec<Torn>,
}

#[derive(Clone, Copy)]
struct Head {
    stream: u32,
    number: u32,
    /// 1: it goes on with a packet begun before it; 2: the stream's first page; 4: its last.
    flags: u8,
    /// The time at its end; -1 if no packet ends in it.
    end: i64,
    /// Where it lies in the file, and how long it is.
    at: usize,
    bytes: usize,
}

/// A piece of the file that is no good page.
struct Torn {
    from: usize,
    to: usize,
    /// The stream, number and end it names, if it was a page.
    said: Option<(u32, u32, i64)>,
}

/// What is missing of one stream.
#[derive(Default)]
pub(crate) struct Lost {
    /// Where: the time at the end of the last good page before each hole, and that at the end of the next one.
    pub holes: VecDeque<(i64, i64)>,
    /// Pages are there, but damaged. (Only missing, they may never have been there: a recording of a radio station
    /// begins with any number.)
    pub damaged: bool,
    /// The time at the end of the last good page, and at its start where that is known. It matters only for the
    /// stream's last page behind a hole, which ends sooner than its packets do.
    pub end: i64,
    pub last: Option<i64>,
    /// How many bytes are damaged in front of all sound, and how many of its sound are good.
    front: usize,
    sound: usize,
}

/// For every value of a byte, what it does to the checksum.
const SUMS: [u32; 256] = {
    let (mut all, mut k) = ([0; 256], 0);
    while k < 256 {
        let (mut c, mut bit) = ((k as u32) << 24, 0);
        while bit < 8 {
            c = if c >> 31 == 1 { c << 1 ^ 0x04C1_1DB7 } else { c << 1 };
            bit += 1;
        }
        all[k] = c;
        k += 1;
    }
    all
};

fn sum(b: &[u8], so_far: u32) -> u32 {
    b.iter().fold(so_far, |c, v| c << 8 ^ SUMS[(c >> 24) as usize ^ usize::from(*v)])
}

/// The head of a page that may begin at `at`.
fn head(b: &[u8], at: usize) -> Option<Head> {
    let p = &b[at..];
    let long = |at: usize| Some(u32::from_le_bytes(*p.get(at..)?.first_chunk()?));
    let n = 27 + usize::from(*p.get(26)?);
    let bytes = n + p.get(27..n)?.iter().map(|v| usize::from(*v)).sum::<usize>();
    let end = i64::from(long(6)?) | i64::from(long(10)?.cast_signed()) << 32;
    (p[4] == 0 && p[5] < 8).then_some(Head { stream: long(14)?, number: long(18)?, flags: p[5], end, at, bytes })
}

/// Go through the whole file. An error is in words for the person.
pub(crate) fn pages(mut b: Vec<u8>) -> Result<Pages, &'static str> {
    const DAMAGED: &str = "it is damaged";
    let (mut heads, mut torn, mut joined) = (Vec::<Head>::new(), Vec::<Torn>::new(), false);
    // Bytes kept, the end of the last good page, where to look next, and bytes summed up for nothing.
    let (mut kept, mut from, mut at, mut vain) = (0, 0, 0, 0);
    // The torn piece that begins at `from`: what it says of itself. And whether there was sound.
    let (mut said, mut sound) = (None, false);
    while let Some(next) = b[at..].windows(4).position(|w| w == b"OggS") {
        at += next;
        let Some(h) = head(&b, at) else {
            at += 1;
            continue;
        };
        let whole = b.get(at..at + h.bytes);
        let good = whole.is_some_and(|p| Some(&sum(&p[26..], sum(&[0; 4], sum(&p[..22], 0))).to_le_bytes()) == p[22..].first_chunk());
        // The first pages of all streams of a recording come together, in front; or at least before any sound.
        if good && h.flags & 2 != 0 && sound {
            joined = true;
            break;
        }
        if at > from {
            torn.try_reserve(1).map_err(|_| crate::audio::NO_ROOM)?;
            torn.push(Torn { from, to: at, said });
        }
        from = at;
        if !good {
            // Not the letters alone: they may stand in the sound, or the page be damaged or half written.
            vain += whole.map_or(0, <[u8]>::len);
            if vain > 64 * b.len() {
                return Err(DAMAGED); // made to take hours
            }
            said = Some((h.stream, h.number, h.end));
            at += 1;
            continue;
        }
        said = None;
        sound |= h.end > 0;
        heads.try_reserve(1).map_err(|_| crate::audio::NO_ROOM)?;
        heads.push(h);
        b.copy_within(at..at + h.bytes, kept);
        kept += h.bytes;
        at += h.bytes;
        from = at;
    }
    if heads.first().is_none_or(|h| h.flags & 2 == 0) {
        return Err(DAMAGED);
    }
    b.truncate(kept);
    Ok(Pages { good: b, joined, heads, torn })
}

impl Pages {
    pub(crate) fn lost(&self, stream: u32) -> Lost {
        let known: BTreeSet<u32> = self.heads.iter().map(|h| h.stream).collect();
        let (mut l, mut before, mut torn) = (Lost::default(), None::<u32>, self.torn.iter().peekable());
        for h in self.heads.iter().filter(|h| h.stream == stream) {
            // What is damaged between its last good page and this one, unless it says that it is another stream's.
            let (mut bytes, mut start) = (0, None);
            while let Some(t) = torn.next_if(|t| t.from < h.at) {
                match t.said {
                    Some((s, ..)) if s != stream && known.contains(&s) => continue,
                    Some((s, n, end)) if s == stream && Some(n) == h.number.checked_sub(1) => start = Some(end),
                    _ => {}
                }
                bytes += t.to - t.from;
            }
            l.last = None;
            // In front of the sound only damaged pages count, see above.
            if before.is_some_and(|n| h.number > n && h.number - n > 1) && (bytes > 0 || l.end != 0) {
                l.holes.push_back((l.end, i64::MAX));
                l.damaged |= bytes > 0;
                l.front += if l.end == 0 { bytes } else { 0 };
                // The damaged page in front of it still says where it ends, and no packet reaches over from it.
                l.last = start.filter(|t| h.flags & 5 == 4 && (l.end..=h.end).contains(t));
            }
            before = Some(h.number);
            if h.end == 0 && l.end == 0 {
                // Still the stream's own head: a picture of the cover can take many pages. No sound is lost there.
                l.holes.clear();
                l.front = 0;
            }
            if h.end > 0 {
                l.sound += h.bytes;
            }
            if h.end != -1 {
                l.end = h.end;
                for hole in l.holes.iter_mut().rev().take_while(|hole| hole.1 == i64::MAX) {
                    hole.1 = h.end;
                }
            }
        }
        l
    }
}

impl Lost {
    /// Whether the stream began at 0, though its first good sound is at `first`: what is damaged in front of that must
    /// be long enough for it. A recording that begins late can have a piece of a page in front as well, and got hours
    /// of silence for it.
    pub(crate) fn began_at_0(&mut self, first: i64) -> bool {
        let is = self.front > 0 && i128::from(first) * self.sound as i128 <= 8 * self.front as i128 * i128::from((self.end - first).max(1));
        if self.front > 0 && !is {
            self.holes.pop_front();
        }
        is
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page with nothing to hear in it.
    fn page(stream: u8, number: u8, flags: u8, end: i64, bytes: u8) -> Vec<u8> {
        let mut p = [&b"OggS\0"[..], &[flags], &end.to_le_bytes(), &[stream, 0, 0, 0, number, 0, 0, 0], &[0; 4], &[1, bytes], &vec![7; usize::from(bytes)]].concat();
        let s = sum(&p, 0);
        p[22..26].copy_from_slice(&s.to_le_bytes());
        p
    }

    fn torn(mut p: Vec<u8>) -> Vec<u8> {
        *p.last_mut().unwrap() ^= 1;
        p
    }

    /// The head of a stream can take many pages, for a picture of the cover. One of them damaged is no lost sound, also
    /// if the recording begins at five minutes.
    #[test]
    fn a_damaged_page_of_the_cover_is_no_hole_in_the_sound() {
        let five = 300 * 48_000;
        let b = [page(1, 0, 2, 0, 30), page(1, 1, 0, -1, 200), torn(page(1, 2, 1, -1, 200)), page(1, 3, 1, 0, 200), page(1, 4, 0, five, 200), page(1, 5, 4, five + 9_600, 200)].concat();
        let mut l = pages(b).unwrap().lost(1);
        assert!(l.holes.is_empty() && l.damaged && !l.began_at_0(five - 9_600), "{:?}", l.holes);
    }

    /// Damaged pages of two streams side by side: each is missing where it was, and says it for its own stream only.
    #[test]
    fn each_stream_has_its_own_holes() {
        let both = |n: u8, flags: u8, end: i64| [page(1, n, flags, end, 100), page(2, n, flags, end, 100)];
        let mut all: Vec<Vec<u8>> = [both(0, 2, 0), both(1, 0, 100), both(2, 0, 200), both(3, 0, 300), both(4, 4, 390)].concat();
        for hit in [4, 6, 5] {
            all[hit] = torn(std::mem::take(&mut all[hit]));
        }
        let p = pages(all.concat()).unwrap();
        let (one, two) = (p.lost(1), p.lost(2));
        assert_eq!((one.holes, one.last, one.damaged), ([(100, 390)].into(), Some(300), true));
        assert_eq!((two.holes, two.last, two.damaged), ([(100, 300)].into(), None, true));
    }
}
