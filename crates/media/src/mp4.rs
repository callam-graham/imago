//! As much of MP4 and QuickTime (ISO/IEC 14496-12) as it takes to describe a
//! video and to find its first picture.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use anyhow::{Context, ensure};

/// The index of a long video is a few megabytes.
const MAX_MOOV: u64 = 64 << 20;
const MAX_SAMPLE: u64 = 64 << 20;
/// From 1904, where QuickTime's clock starts, to 1970.
const EPOCH_1904: i64 = 2_082_844_800;

#[derive(Debug, Default, PartialEq)]
pub struct Movie {
    pub duration_ms: Option<u64>,
    /// Seconds since 1970, in UTC.
    pub created: Option<i64>,
    /// Apple's `key = value` metadata, and `©` entries of the user data.
    pub tags: Vec<(String, String)>,
    pub video: Option<Track>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Track {
    pub codec: [u8; 4],
    pub width: u32,
    pub height: u32,
    /// Clockwise, in degrees.
    pub rotation: u32,
    /// The contents of `avcC` or `hvcC`.
    pub config: Vec<u8>,
    /// Matrix coefficients, and whether the full range is used.
    pub color: Option<(u16, bool)>,
    /// Where the first sync sample is.
    pub key: Option<(u64, u32)>,
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

/// The boxes in `data`. Ends at the first that does not fit.
fn boxes(mut data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let name: [u8; 4] = data.get(4..8)?.try_into().ok()?;
        let (header, size) = match u32_at(data, 0)? {
            0 => (8, data.len()),
            1 => (16, usize::try_from(u64_at(data, 8)?).ok()?),
            n => (8, n as usize),
        };
        let body = data.get(header..size)?;
        data = &data[size..];
        Some((name, body))
    })
}

fn find<'a>(data: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data).find(|(n, _)| n == name).map(|(_, body)| body)
}

fn find_path<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |data, name| find(data, name))
}

pub fn read(file: &mut File) -> anyhow::Result<Movie> {
    let length = file.metadata()?.len();
    let mut at = 0;
    while at + 8 <= length {
        let mut header = [0; 16];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut header[..8])?;
        let mut size = u64::from(u32_at(&header, 0).unwrap_or(0));
        let mut start = 8;
        if size == 1 {
            file.read_exact(&mut header[8..])?;
            size = u64_at(&header, 8).unwrap_or(0);
            start = 16;
        } else if size == 0 {
            size = length - at;
        }
        ensure!(size >= start, "a box is smaller than its header");
        if &header[4..8] == b"moov" {
            ensure!(size - start <= MAX_MOOV, "the index is too large");
            let mut moov = Vec::new();
            file.take(size - start).read_to_end(&mut moov)?;
            return Ok(movie(&moov));
        }
        at = at.checked_add(size).context("a box ends nowhere")?;
    }
    anyhow::bail!("there is no index; was the file cut short?")
}

pub fn sample(file: &mut File, at: u64, size: u32) -> anyhow::Result<Vec<u8>> {
    ensure!(u64::from(size) <= MAX_SAMPLE, "a picture is too large");
    file.seek(SeekFrom::Start(at))?;
    let mut data = Vec::new();
    file.take(u64::from(size)).read_to_end(&mut data)?;
    ensure!(data.len() == size as usize, "the file was cut short");
    Ok(data)
}

fn movie(moov: &[u8]) -> Movie {
    let mut movie = Movie::default();
    if let Some(mvhd) = find(moov, b"mvhd") {
        let long = mvhd.first() == Some(&1);
        let (created, scale, duration) = if long {
            (u64_at(mvhd, 4), u32_at(mvhd, 20), u64_at(mvhd, 24))
        } else {
            (u32_at(mvhd, 4).map(u64::from), u32_at(mvhd, 12), u32_at(mvhd, 16).map(u64::from))
        };
        movie.created = created
            .and_then(|c| i64::try_from(c).ok())
            // Unset, or set by a camera that counts from 1970 or never set its clock.
            .filter(|c| *c > EPOCH_1904)
            .map(|c| c - EPOCH_1904);
        if let (Some(scale @ 1..), Some(duration)) = (scale, duration) {
            let ms = u128::from(duration) * 1000 / u128::from(scale);
            movie.duration_ms =
                u64::try_from(ms).ok().filter(|ms| *ms > 0 && duration != u64::from(u32::MAX));
        }
    }
    movie.tags = tags(moov);
    movie.video = boxes(moov).filter(|(n, _)| n == b"trak").find_map(|(_, trak)| track(trak));
    movie
}

fn tags(moov: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim_matches('\0').to_owned();
    if let Some(udta) = find(moov, b"udta") {
        for (name, body) in boxes(udta).filter(|(n, _)| n[0] == 0xa9) {
            // A length, a language, and the text.
            if let Some(value) = u16_at(body, 0).and_then(|n| body.get(4..4 + usize::from(n))) {
                out.push((text(&name[1..]), text(value)));
            }
        }
    }
    // QuickTime's `meta` has no version field in front, and MP4's does.
    let metas = [find(moov, b"meta"), find_path(moov, &[b"udta", b"meta"])];
    for meta in metas.into_iter().flatten() {
        for meta in [Some(meta), meta.get(4..)].into_iter().flatten() {
            let (Some(keys), Some(ilst)) = (find(meta, b"keys"), find(meta, b"ilst")) else { continue };
            let names: Vec<String> =
                boxes(keys.get(8..).unwrap_or_default()).map(|(_, name)| text(name)).collect();
            for (index, item) in boxes(ilst) {
                let name = (u32::from_be_bytes(index) as usize).checked_sub(1).and_then(|n| names.get(n));
                let value = find(item, b"data").and_then(|d| d.get(8..));
                if let (Some(name), Some(value)) = (name, value) {
                    out.push((name.clone(), text(value)));
                }
            }
            break;
        }
    }
    out
}

fn track(trak: &[u8]) -> Option<Track> {
    let mdia = find(trak, b"mdia")?;
    if find(mdia, b"hdlr")?.get(8..12)? != b"vide" {
        return None;
    }
    let mut track = Track::default();
    if let Some(tkhd) = find(trak, b"tkhd") {
        let matrix = if tkhd.first() == Some(&1) { 52 } else { 40 };
        let at = |n: usize| u32_at(tkhd, matrix + 4 * n).map(u32::cast_signed);
        track.rotation = match (at(0).map(i32::signum), at(1).map(i32::signum)) {
            (Some(0), Some(1)) => 90,
            (Some(-1), Some(0)) => 180,
            (Some(0), Some(-1)) => 270,
            _ => 0,
        };
    }
    let stbl = find_path(mdia, &[b"minf", b"stbl"])?;
    // One description is enough; the first sample uses it.
    let (codec, entry) = boxes(find(stbl, b"stsd")?.get(8..)?).next()?;
    track.codec = codec;
    track.width = u32::from(u16_at(entry, 24)?);
    track.height = u32::from(u16_at(entry, 26)?);
    let extensions = entry.get(78..).unwrap_or_default();
    track.config =
        find(extensions, b"avcC").or_else(|| find(extensions, b"hvcC")).unwrap_or_default().to_vec();
    track.color = find(extensions, b"colr")
        .filter(|c| c.starts_with(b"nclx") || c.starts_with(b"nclc"))
        .and_then(|c| Some((u16_at(c, 8)?, c.starts_with(b"nclx") && c.get(10)? & 0x80 != 0)));
    track.key = key_sample(stbl);
    Some(track)
}

/// The place and size of the first sample that can be decoded on its own.
fn key_sample(stbl: &[u8]) -> Option<(u64, u32)> {
    // Without a table, every sample is one.
    let number = find(stbl, b"stss").map_or(Some(1), |stss| u32_at(stss, 8))?.checked_sub(1)?;

    let stsz = find(stbl, b"stsz")?;
    let fixed = u32_at(stsz, 4)?;
    let size = |n: u32| if fixed > 0 { Some(fixed) } else { u32_at(stsz, 12 + 4 * n as usize) };

    // Which chunk the sample is in: runs of chunks with the same number of samples.
    let stsc = find(stbl, b"stsc")?;
    let runs = u32_at(stsc, 4)?;
    let (mut chunk, mut first) = (0, 0u32);
    for n in 0..runs as usize {
        let start = u32_at(stsc, 8 + 12 * n)?.checked_sub(1)?;
        let samples = u32_at(stsc, 12 + 12 * n)?;
        let end = if n + 1 < runs as usize { u32_at(stsc, 20 + 12 * n)?.checked_sub(1)? } else { u32::MAX };
        let (chunks, wanted) = (end.checked_sub(start)?, number.checked_sub(first)?);
        let skipped = wanted.checked_div(samples)?;
        if skipped < chunks {
            chunk = start.checked_add(skipped)?;
            first += skipped * samples;
            break;
        }
        first = first.checked_add(chunks.checked_mul(samples)?)?;
    }
    let chunk = chunk as usize;
    let mut at = match find(stbl, b"stco") {
        Some(stco) => u64::from(u32_at(stco, 8 + 4 * chunk)?),
        None => u64_at(find(stbl, b"co64")?, 8 + 8 * chunk)?,
    };
    for n in first..number {
        at = at.checked_add(u64::from(size(n)?))?;
    }
    Some((at, size(number)?))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn atom(name: &[u8], parts: &[&[u8]]) -> Vec<u8> {
        let body = parts.concat();
        let mut out = u32::try_from(body.len() + 8).unwrap().to_be_bytes().to_vec();
        out.extend(name);
        out.extend(body);
        out
    }

    fn words(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_be_bytes()).collect()
    }

    /// A video of one picture, with a sample in front of it that is not a key frame.
    pub fn file(codec: &[u8; 4], config: &[u8], picture: &[u8], (w, h): (u16, u16), turned: bool) -> Vec<u8> {
        let ftyp = atom(b"ftyp", &[b"isom\0\0\0\0"]);
        let before = b"skipped";
        let mdat = atom(b"mdat", &[before, picture]);
        let data = u32::try_from(ftyp.len() + 8).unwrap();
        let one = 0x1_0000u32;
        let matrix = if turned { [0, one, 0, one.wrapping_neg(), 0, 0] } else { [one, 0, 0, 0, one, 0] };
        let tkhd = atom(b"tkhd", &[&[0; 40], &words(&matrix), &[0; 20]]);
        let mut entry = vec![0; 78];
        entry[24..26].copy_from_slice(&w.to_be_bytes());
        entry[26..28].copy_from_slice(&h.to_be_bytes());
        let config = atom(if codec == b"avc1" { b"avcC" } else { b"hvcC" }, &[config]);
        let sizes = [0, 0, 2, 7, u32::try_from(picture.len()).unwrap()];
        let stbl = atom(
            b"stbl",
            &[
                &atom(b"stsd", &[&words(&[0, 1]), &atom(codec, &[&entry, &config])]),
                &atom(b"stss", &[&words(&[0, 1, 2])]),
                &atom(b"stsz", &[&words(&sizes)]),
                &atom(b"stsc", &[&words(&[0, 1, 1, 2, 1])]),
                &atom(b"stco", &[&words(&[0, 1, data])]),
            ],
        );
        let hdlr = atom(b"hdlr", &[&[0; 8], b"vide", &[0; 12]]);
        let mdia = atom(b"mdia", &[&hdlr, &atom(b"minf", &[&stbl])]);
        let seconds = u32::try_from(1_700_000_000 + EPOCH_1904).unwrap();
        let mvhd = atom(b"mvhd", &[&words(&[0, seconds, seconds, 600, 1500]), &[0; 80]]);
        let key = b"com.apple.quicktime.location.ISO6709";
        let meta = atom(
            b"meta",
            &[
                &atom(b"keys", &[&words(&[0, 1]), &atom(b"mdta", &[key])]),
                &atom(
                    b"ilst",
                    &[&atom(&[0, 0, 0, 1], &[&atom(b"data", &[&[0; 8], b"-33.8667+151.2100+010/"])])],
                ),
            ],
        );
        let moov = atom(b"moov", &[&mvhd, &atom(b"trak", &[&tkhd, &mdia]), &meta]);
        [ftyp, mdat, moov].concat()
    }

    fn table(name: &[u8; 4], values: &[u32]) -> Vec<u8> {
        atom(name, &[&words(values)])
    }

    #[test]
    fn finds_a_sample_across_chunks() {
        // Chunks of 2, 2, then 3 samples; the key frame is the sixth, second in the third chunk.
        let stbl = [
            table(b"stss", &[0, 1, 6]),
            table(b"stsz", &[0, 0, 7, 1, 2, 3, 4, 5, 6, 7]),
            table(b"stsc", &[0, 2, 1, 2, 1, 3, 3, 1]),
            table(b"stco", &[0, 3, 100, 200, 300]),
        ]
        .concat();
        assert_eq!(key_sample(&stbl), Some((305, 6)));
    }

    #[test]
    fn nonsense_tables() {
        for stsc in [&[0, 1, 0, 0, 0][..], &[0, 9, 1, 0, 1], &[0, 2, 5, 1, 1, 2, 1, 1]] {
            let stbl = [
                table(b"stss", &[0, 1, u32::MAX]),
                table(b"stsz", &[0, 0, 1, 1]),
                table(b"stsc", stsc),
                table(b"stco", &[0, 1, 1]),
            ]
            .concat();
            assert_eq!(key_sample(&stbl), None);
        }
    }
}
