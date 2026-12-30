//! What MP3 and AAC encoders put around a song: silence that every decoder gives back, about
//! 40 ms before it and 20 ms behind it, unless it is told how much there is.

use std::io::{Read, Seek, SeekFrom};

/// `lead` frames of silence come before the `valid` ones that are the song.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EncoderGaps {
    pub(super) rate: u32,
    pub(super) lead: u64,
    pub(super) valid: u64,
    /// Whether a seek tells to the frame where it went: MP3 files have no index of that kind.
    pub(super) exact_seeks: bool,
}

/// Larger than any index of a song with its cover.
const MAX_MOOV_BYTES: u64 = 32 * 1024 * 1024;

/// Counted in what Media Foundation decodes from `source`.
pub(super) fn find(source: &mut (impl Read + Seek)) -> Option<EncoderGaps> {
    let mut start = [0u8; 12];
    source.read_exact(&mut start).ok()?;
    let gaps = if &start[4..8] == b"ftyp" { mp4_gaps(source) } else { mp3_gaps(source) }?;
    let sane = gaps.lead < u64::from(gaps.rate) / 4 && gaps.valid > u64::from(gaps.rate) / 10;
    sane.then_some(gaps)
}

/// From the LAME tag, which is itself a frame that decodes to silence.
fn mp3_gaps(source: &mut (impl Read + Seek)) -> Option<EncoderGaps> {
    let mut at = 0u64;
    let mut head = [0u8; 10];
    loop {
        source.seek(SeekFrom::Start(at)).ok()?;
        source.read_exact(&mut head).ok()?;
        if &head[..3] != b"ID3" {
            break;
        }
        let size = head[6..10].iter().fold(0u64, |n, b| n << 7 | u64::from(b & 0x7f));
        at += 10 + size + if head[5] & 0x10 != 0 { 10 } else { 0 };
    }
    source.seek(SeekFrom::Start(at)).ok()?;
    let mut frame = Vec::new();
    source.take(400).read_to_end(&mut frame).ok()?;
    let h = frame.get(..4)?;
    let layer_3 = h[0] == 0xff && h[1] & 0xe6 == 0xe2;
    let version = h[1] >> 3 & 3;
    let rate = *[44_100u32, 48_000, 32_000].get(usize::from(h[2] >> 2 & 3))?;
    if !layer_3 || version == 1 {
        return None;
    }
    let mono = h[3] >> 6 == 3;
    let (rate, frame_len, side_info) = match (version, mono) {
        (3, false) => (rate, 1152u64, 32),
        (3, true) => (rate, 1152, 17),
        (v, _) => (rate / if v == 2 { 2 } else { 4 }, 576, if mono { 9 } else { 17 }),
    };
    let tag = frame.get(4 + side_info..)?;
    if !matches!(tag.get(..4)?, b"Xing" | b"Info") {
        return None;
    }
    let number = |at: usize| Some(u32::from_be_bytes(tag.get(at..at + 4)?.try_into().ok()?));
    let flags = number(4)?;
    if flags & 1 == 0 {
        return None;
    }
    let frames = u64::from(number(8)?);
    let mut lame = 12;
    for (flag, len) in [(2, 4), (4, 100), (8, 4)] {
        if flags & flag != 0 {
            lame += len;
        }
    }
    let lame = tag.get(lame..lame + 24)?;
    if !(lame.starts_with(b"LAME") || lame.starts_with(b"Lav")) {
        return None;
    }
    let delay = u64::from(lame[21]) << 4 | u64::from(lame[22] >> 4);
    let padding = u64::from(lame[22] & 15) << 8 | u64::from(lame[23]);
    Some(EncoderGaps {
        rate,
        // Media Foundation takes the delay of its own decoder away, all but one frame.
        lead: frame_len + delay + 1,
        valid: (frames * frame_len).checked_sub(delay + padding)?,
        exact_seeks: false,
    })
}

/// The boxes in `data` as `(kind, content)`.
fn boxes(data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let size = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let (kind, content) = (rest.get(4..8)?, rest.get(8..size)?);
        rest = &rest[size..];
        Some((kind, content))
    })
}

fn child<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |data, name| boxes(data).find(|(kind, _)| kind == name).map(|b| b.1))
}

fn number(data: &[u8], at: usize, len: usize) -> Option<u64> {
    Some(data.get(at..at + len)?.iter().fold(0u64, |n, &b| n << 8 | u64::from(b)))
}

/// Ticks per second and length from `mvhd` or `mdhd`, which are laid out alike up to there.
fn time_scale(header: &[u8]) -> Option<(u32, u64)> {
    let (at, len) = if *header.first()? == 1 { (20, 8) } else { (12, 4) };
    let rate = u32::try_from(number(header, at, 4)?).ok().filter(|&n| n > 0)?;
    Some((rate, number(header, at + 4, len)?))
}

fn mp4_gaps(source: &mut (impl Read + Seek)) -> Option<EncoderGaps> {
    let mut at = 0u64;
    let moov = loop {
        source.seek(SeekFrom::Start(at)).ok()?;
        let mut head = [0u8; 16];
        source.read_exact(&mut head).ok()?;
        let size = match u32::from_be_bytes(head[..4].try_into().ok()?) {
            1 => u64::from_be_bytes(head[8..].try_into().ok()?),
            n => u64::from(n),
        };
        if &head[4..8] == b"moov" {
            let len = size.checked_sub(8).filter(|&n| n <= MAX_MOOV_BYTES)?;
            source.seek(SeekFrom::Start(at + 8)).ok()?;
            let mut moov = Vec::new();
            source.take(len).read_to_end(&mut moov).ok()?;
            break moov;
        }
        at = at.checked_add(size.max(8))?;
    };
    let track = boxes(&moov).filter(|(kind, _)| *kind == b"trak").map(|b| b.1).find(|track| {
        child(track, &[b"mdia", b"hdlr"]).and_then(|h| h.get(8..12)) == Some(b"soun".as_slice())
    })?;
    let stsd = child(track, &[b"mdia", b"minf", b"stbl", b"stsd"])?;
    if stsd.get(12..16)? != b"mp4a" {
        return None;
    }
    let (rate, length_with_lead) = time_scale(child(track, &[b"mdia", b"mdhd"])?)?;
    itunes_gaps(&moov, rate).or_else(|| {
        let edits = child(track, &[b"edts", b"elst"])?;
        if number(edits, 4, 4)? != 1 {
            return None;
        }
        let len = if *edits.first()? == 1 { 8 } else { 4 };
        let (length, lead) = (number(edits, 8, len)?, number(edits, 8 + len, len)?);
        let (movie_rate, _) = time_scale(child(&moov, &[b"mvhd"])?)?;
        // Mostly in milliseconds, so up to one more of them may belong to the song.
        let length = length.checked_add(u64::from(movie_rate < rate))?;
        let valid = length.checked_mul(u64::from(rate))? / u64::from(movie_rate);
        Some(EncoderGaps {
            rate,
            lead,
            valid: valid.min(length_with_lead.checked_sub(lead)?),
            exact_seeks: true,
        })
    })
}

/// iTunes writes them as text: ` 00000000 00000840 000001CA 00000000003F31F6 …`.
fn itunes_gaps(moov: &[u8], rate: u32) -> Option<EncoderGaps> {
    const NAME: &[u8] = b"iTunSMPB";
    let at = moov.windows(NAME.len()).position(|w| w == NAME)? + NAME.len();
    // A `data` box: size, kind, type and locale before the text.
    let text = moov.get(at + 16..(at + 16 + 60).min(moov.len()))?;
    let text = String::from_utf8_lossy(text);
    let mut numbers = text.split_whitespace().skip(1).map(|n| u64::from_str_radix(n, 16));
    let lead = numbers.next()?.ok()?;
    numbers.next()?.ok()?;
    Some(EncoderGaps { rate, lead, valid: numbers.next()?.ok()?, exact_seeks: true })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn mp3(id3_bytes: usize, encoder: &[u8; 9]) -> Vec<u8> {
        let mut out = b"ID3\x03\0\0".to_vec();
        out.extend([0, (id3_bytes >> 14) as u8, (id3_bytes >> 7 & 127) as u8, (id3_bytes & 127) as u8]);
        out.resize(10 + id3_bytes, 0);
        // MPEG 1, layer III, 44.1 kHz, joint stereo.
        out.extend([0xff, 0xfb, 0x90, 0x64]);
        out.extend([0; 32]);
        out.extend(b"Info\0\0\0\x0f");
        out.extend(40u32.to_be_bytes());
        out.extend([0; 108]);
        out.extend(encoder);
        out.extend([0; 12]);
        // 576 before, 1404 behind.
        out.extend([0x24, 0x05, 0x7c]);
        out.resize(out.len() + 400, 0);
        out
    }

    fn atom(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
        [&(content.len() as u32 + 8).to_be_bytes(), kind, content].concat()
    }

    fn m4a(codec: &[u8; 4], itunes: bool, length: u32) -> Vec<u8> {
        let numbers = |list: &[u32]| list.iter().flat_map(|n| n.to_be_bytes()).collect::<Vec<u8>>();
        let mdia = [
            atom(b"mdhd", &numbers(&[0, 0, 0, 44_100, length])),
            atom(b"hdlr", &[&[0; 8], b"soun".as_slice(), &[0; 12]].concat()),
            atom(b"minf", &atom(b"stbl", &atom(b"stsd", &atom(codec, &[0; 28])[..].iter().copied()
                .fold(numbers(&[0, 1]), |mut v, b| { v.push(b); v })))),
        ]
        .concat();
        let edits = atom(b"edts", &atom(b"elst", &numbers(&[0, 1, 1_000, 1_024, 0x1_0000])));
        let mut moov = atom(b"mvhd", &numbers(&[0, 0, 0, 1_000, 1_000]));
        moov.extend(atom(b"trak", &[edits, atom(b"mdia", &mdia)].concat()));
        if itunes {
            let text = b" 00000000 00000840 000001CA 000000000000ABCD 00000000";
            let data = atom(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0], text.as_slice()].concat());
            let name = atom(b"name", b"\0\0\0\0iTunSMPB");
            moov.extend(atom(b"udta", &[name, data].concat()));
        }
        [atom(b"ftyp", b"M4A \0\0\0\0"), atom(b"mdat", &[7; 5_000]), atom(b"moov", &moov)].concat()
    }

    fn gaps_of(file: Vec<u8>) -> Option<(u32, u64, u64)> {
        find(&mut Cursor::new(file)).map(|g| (g.rate, g.lead, g.valid))
    }

    #[test]
    fn reads_what_encoders_say_about_their_padding() {
        let expected = Some((44_100, 1152 + 576 + 1, 40 * 1152 - 576 - 1404));
        assert_eq!(gaps_of(mp3(0, b"LAME3.100")), expected);
        assert_eq!(gaps_of(mp3(70_000, b"Lavc60.31")), expected);
        assert_eq!(gaps_of(mp3(0, b"\0\0\0\0\0\0\0\0\0")), None);
        assert_eq!(gaps_of(m4a(b"mp4a", false, 46_080)), Some((44_100, 1_024, 44_144)));
        assert_eq!(gaps_of(m4a(b"mp4a", false, 45_100)), Some((44_100, 1_024, 44_076)));
        assert_eq!(gaps_of(m4a(b"mp4a", true, 46_080)), Some((44_100, 0x840, 0xabcd)));
        assert_eq!(gaps_of(m4a(b"alac", false, 46_080)), None);
    }

    #[test]
    fn damaged_headers_are_no_reason_to_fail() {
        let mut seed = 1u32;
        for file in [mp3(300, b"LAME3.100"), m4a(b"mp4a", true, 46_080), m4a(b"mp4a", false, 46_080)] {
            for len in (0..file.len()).step_by(37) {
                let _ = gaps_of(file[..len].to_vec());
            }
            for _ in 0..3_000 {
                let mut damaged = file.clone();
                for _ in 0..4 {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let at = seed as usize / 7 % damaged.len();
                    damaged[at] = (seed >> 24) as u8;
                }
                let _ = gaps_of(damaged);
            }
        }
    }
}
