//! How long a sound is, where its file says so. What would only be a guess is missing.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    time::Duration,
};

/// Enough for what is before the sound, and for the last page of an Ogg file, which is at most this large.
const PIECE: u64 = 64 * 1024;

/// Reads the start and the end of the file, and leaves it at its start.
pub fn length(file: &mut File) -> Option<Duration> {
    let size = file.seek(SeekFrom::End(0)).ok()?;
    let mut piece = |from| {
        file.seek(SeekFrom::Start(from)).ok()?;
        let mut bytes = Vec::new();
        Read::by_ref(file).take(PIECE).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    };
    // A tag with a picture can be before the sound.
    let start = piece(0).and_then(|start| match after_tag(&start) {
        Some(after) => piece(after),
        None => Some(start),
    });
    let end = piece(size.saturating_sub(PIECE));
    file.rewind().ok()?;
    of(&start?, &end?)
}

/// Where the sound begins after an ID3 tag, if there is one.
fn after_tag(start: &[u8]) -> Option<u64> {
    let size = start.strip_prefix(b"ID3")?.get(3..7)?;
    Some(10 + size.iter().fold(0, |size, byte| size << 7 | u64::from(byte & 0x7f)))
}

fn number(bytes: &[u8], at: usize, count: usize, is_little: bool) -> Option<u64> {
    let bytes = bytes.get(at..at.checked_add(count)?)?;
    let add = |number, byte: &u8| number << 8 | u64::from(*byte);
    Some(match is_little {
        true => bytes.iter().rev().fold(0, add),
        false => bytes.iter().fold(0, add),
    })
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    bytes.windows(what.len()).position(|it| it == what)
}

/// From the first piece of the file and the last one.
fn of(start: &[u8], end: &[u8]) -> Option<Duration> {
    let (count, rate) = match start.get(..4)? {
        b"RIFF" => wav(start)?,
        b"fLaC" => flac(start)?,
        b"OggS" => ogg(start, end)?,
        _ => mp3(start)?,
    };
    let seconds = count as f64 / rate as f64;
    Duration::try_from_secs_f64(seconds).ok().filter(|_| count > 0)
}

/// The bytes of the sound, and how many of them are one second.
fn wav(start: &[u8]) -> Option<(u64, u64)> {
    let (mut at, mut rate) = (12, None);
    loop {
        let size = number(start, at + 4, 4, true)?;
        match start.get(at..at + 4)? {
            b"fmt " => rate = number(start, at + 16, 4, true),
            // A program that writes while it records doesn't know the size yet.
            b"data" => return (size != u64::from(u32::MAX)).then_some((size, rate?)),
            _ => {}
        }
        // A part of an odd size has one more byte.
        at = at.checked_add(usize::try_from(size + size % 2).ok()?)?.checked_add(8)?;
    }
}

/// The samples, and how many of them are one second, from the block that comes first.
fn flac(start: &[u8]) -> Option<(u64, u64)> {
    let both = number(start, 18, 8, false)?;
    Some((both & 0xf_ffff_ffff, both >> 44))
}

/// The last page says how many samples there are up to its end.
fn ogg(start: &[u8], end: &[u8]) -> Option<(u64, u64)> {
    let last = end.windows(4).rposition(|it| it == b"OggS")?;
    let samples = number(end, last + 6, 8, true).filter(|it| *it != u64::MAX)?;
    if let Some(head) = find(start, b"OpusHead") {
        // Opus always counts with this rate, and leaves out what comes first.
        return Some((samples.saturating_sub(number(start, head + 10, 2, true)?), 48_000));
    }
    let head = find(start, b"\x01vorbis")?;
    Some((samples, number(start, head + 12, 4, true)?))
}

/// Only with the count of frames that most encoders write into the first one. Without it, the length of a file with
/// a changing rate could only be guessed.
fn mp3(start: &[u8]) -> Option<(u64, u64)> {
    let header = number(start, 0, 4, false)?;
    let (version, layer, rate) = (header >> 19 & 3, header >> 17 & 3, header >> 10 & 3);
    // Eleven bits say that a frame begins, and the third layer is this format.
    if header >> 21 != 0x7ff || version == 1 || layer != 1 {
        return None;
    }
    let rates = [44_100, 48_000, 32_000];
    let rate = rates.get(rate as usize)? >> [2, 0, 1, 0].get(version as usize)?;
    let samples = if version == 3 { 1152 } else { 576 };
    let first = start.get(..200.min(start.len()))?;
    let count = find(first, b"Xing").or_else(|| find(first, b"Info"));
    let frames = match count {
        Some(at) if number(start, at + 4, 4, false)? & 1 == 1 => number(start, at + 8, 4, false)?,
        _ => number(start, find(first, b"VBRI")? + 14, 4, false)?,
    };
    Some((frames.checked_mul(samples)?, rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn seconds(start: &[u8]) -> Option<f64> {
        of(start, start).map(|it| it.as_secs_f64())
    }

    fn wave(size: u32) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        bytes.extend([8000_u32, 16_000].into_iter().flat_map(u32::to_le_bytes));
        bytes.extend(b"\x02\0\x10\0LIST\x03\0\0\0abc\0data");
        bytes.extend(size.to_le_bytes());
        bytes
    }

    fn flac_of(rate: u64, samples: u64) -> Vec<u8> {
        let mut bytes = b"fLaC\0\0\0\x22\x10\0\x10\0\0\0\0\0\0\0".to_vec();
        bytes.extend((rate << 44 | 1 << 41 | 15 << 36 | samples).to_be_bytes());
        bytes
    }

    /// A page with this many samples up to its end.
    fn page(samples: u64, data: &[u8]) -> Vec<u8> {
        let mut bytes = b"OggS\0\0".to_vec();
        bytes.extend(samples.to_le_bytes());
        bytes.extend([0; 13]);
        bytes.extend(data);
        bytes
    }

    /// A frame of MPEG 1 with 44.1 kHz, with the count of frames where a mono file has it.
    fn frame(mark: &[u8], frames: u32) -> Vec<u8> {
        let mut bytes = vec![0xff, 0xfb, 0x90, 0xc0];
        bytes.extend([0; 17]);
        bytes.extend(mark);
        bytes.extend(1_u32.to_be_bytes());
        bytes.extend(frames.to_be_bytes());
        bytes
    }

    #[test]
    fn reads_the_length_from_the_header() {
        assert_eq!(seconds(&wave(32_000)), Some(2.));
        assert_eq!(seconds(&flac_of(44_100, 88_200)), Some(2.));
        let opus = page(0, b"OpusHead\x01\x01\x38\x01");
        let last = page(96_312, b"");
        assert_eq!(of(&opus, &last).map(|it| it.as_secs_f64()), Some(2.));
        let vorbis = page(0, b"\x01vorbis\0\0\0\0\x01\x44\xac\0\0");
        assert_eq!(of(&vorbis, &page(88_200, b"")).map(|it| it.as_secs_f64()), Some(2.));
        let mp3 = seconds(&frame(b"Xing", 383)).unwrap();
        assert!((10. ..10.1).contains(&mp3), "{mp3}");
        assert_eq!(seconds(&frame(b"Info", 383)), Some(mp3));
    }

    #[test]
    fn what_the_file_does_not_say_is_missing() {
        for bytes in [wave(u32::MAX), wave(0), flac_of(44_100, 0), flac_of(0, 5), frame(b"None", 3), vec![]] {
            assert_eq!(seconds(&bytes), None, "{bytes:?}");
        }
        assert_eq!(seconds(b"OggS and no more"), None);
    }

    #[test]
    fn a_tag_before_the_sound_is_skipped() {
        let path = std::env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        let mut bytes = b"ID3\x04\0\0\0\x06\x0d\x20".to_vec();
        bytes.resize(bytes.len() + 100_000, 0);
        bytes.extend(frame(b"Xing", 383));
        std::fs::write(&path, bytes).unwrap();
        let mut file = File::open(&path).unwrap();
        assert_eq!(length(&mut file).map(|it| it.as_secs()), Some(10));
        assert_eq!(file.stream_position().unwrap(), 0, "the program reads from the start");
        std::fs::remove_file(path).unwrap();
    }

    proptest! {
        #[test]
        fn no_bytes_end_the_app(
            mark in prop_oneof![Just(&b"RIFF"[..]), Just(&b"fLaC"[..]), Just(&b"OggS"[..]), Just(&b"ID3"[..]), Just(&b"\xff\xfb"[..]), Just(&b""[..])],
            rest in proptest::collection::vec(prop_oneof![any::<u8>(), Just(0), Just(0xff)], 0..300),
            word in prop_oneof![Just(&b"data"[..]), Just(&b"fmt "[..]), Just(&b"Xing"[..]), Just(&b"VBRI"[..]), Just(&b"OpusHead"[..]), Just(&b"OggS"[..])],
            at in 0..300_usize,
        ) {
            let mut bytes = [mark, &rest].concat();
            let at = at.min(bytes.len());
            bytes.splice(at..at, word.iter().copied());
            of(&bytes, &bytes);
            after_tag(&bytes);
        }
    }
}
