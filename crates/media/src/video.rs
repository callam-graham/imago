//! Videos: a description, and the first picture as a poster.

use std::fs::File;
use std::path::Path;

use anyhow::{Context, bail, ensure};
use image::{DynamicImage, RgbImage};
use imago_protocol::time::parse_rfc3339;
use rust_h265::PixelData;

use crate::mp4::{self, Track};
use crate::{Info, Taken, check_size, rotate};

pub fn inspect(path: &Path, info: &mut Info) {
    let Ok(movie) = File::open(path).map_err(Into::into).and_then(|mut f| mp4::read(&mut f)) else { return };
    info.duration_ms = movie.duration_ms;
    if let Some(track) = &movie.video {
        (info.width, info.height) = (track.width, track.height);
        if track.rotation % 180 == 90 {
            (info.width, info.height) = (track.height, track.width);
        }
    }
    // This clock is in UTC. Apple also says what the time was there.
    info.taken = movie.created.map(|s| Taken { local_ms: s * 1000, offset_ms: Some(0) });
    for (name, value) in &movie.tags {
        match name.as_str() {
            "com.apple.quicktime.creationdate" => {
                if let Some((instant, local)) = parse_rfc3339(value) {
                    info.taken = Some(Taken { local_ms: local, offset_ms: Some(local - instant) });
                }
            }
            "com.apple.quicktime.location.ISO6709" | "xyz" => {
                if let Some((latitude, longitude)) = iso6709(value) {
                    info.set_position(latitude, longitude);
                }
            }
            "com.apple.quicktime.make" | "com.android.manufacturer" => info.camera.make = Some(value.clone()),
            "com.apple.quicktime.model" | "com.android.model" => info.camera.model = Some(value.clone()),
            _ => {}
        }
    }
}

/// `+37.4220-122.0840/`, in degrees.
fn iso6709(text: &str) -> Option<(f64, f64)> {
    let second = text.get(1..)?.find(['+', '-'])? + 1;
    let rest = &text[second..];
    let end = rest.get(1..)?.find(['+', '-', '/', 'C']).map_or(rest.len(), |n| n + 1);
    Some((text[..second].parse().ok()?, rest[..end].parse().ok()?))
}

pub fn poster(path: &Path) -> anyhow::Result<DynamicImage> {
    let mut file = File::open(path)?;
    let track = mp4::read(&mut file)?.video.context("there is no video in it")?;
    check_size(track.width, track.height)?;
    let (at, size) = track.key.context("its first picture cannot be found")?;
    let sample = mp4::sample(&mut file, at, size)?;
    let picture = match &track.codec {
        b"avc1" | b"avc3" => h264(&track, &sample)?,
        b"hvc1" | b"hev1" => h265(&track, &sample)?,
        other => bail!("previews of {} video are not supported yet", String::from_utf8_lossy(other)),
    };
    Ok(rotate(picture.into(), track.rotation))
}

/// Parts of `data`, each with its length in front in `width` bytes.
fn prefixed(mut data: &[u8], width: usize) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let length = data.get(..width)?.iter().fold(0usize, |n, b| n << 8 | usize::from(*b));
        let part = data.get(width..width.checked_add(length)?)?;
        data = &data[width + length..];
        Some(part)
    })
}

fn h264(track: &Track, sample: &[u8]) -> anyhow::Result<RgbImage> {
    let config = &track.config;
    let width = usize::from(config.get(4).context("the decoder's settings are missing")? & 3) + 1;
    let mut stream = Vec::new();
    let mut push = |nal: &[u8]| {
        stream.extend([0, 0, 0, 1]);
        stream.extend(nal);
    };
    // Sets of parameters: a count and that many of one kind, then of the other.
    let mut rest = config.get(5..).unwrap_or_default();
    for mask in [0x1f, 0xff] {
        let count = usize::from(rest.first().copied().unwrap_or(0) & mask);
        rest = rest.get(1..).unwrap_or_default();
        for set in prefixed(rest, 2).take(count) {
            push(set);
            rest = &rest[set.len() + 2..];
        }
    }
    prefixed(sample, width).for_each(&mut push);

    let mut decoder = rusty_h264_decoder::Decoder::new();
    let frame = decoder.decode(&stream).map_err(|e| anyhow::anyhow!("H.264: {e:?}"))?;
    let frame = frame.or_else(|| decoder.flush()).context("H.264: there was no picture")?;
    Planes {
        width: frame.width,
        height: frame.height,
        depth: 8,
        chroma: 1,
        y: Samples::U8(&frame.y),
        u: Samples::U8(&frame.u),
        v: Samples::U8(&frame.v),
    }
    .to_rgb(track.color)
}

fn h265(track: &Track, sample: &[u8]) -> anyhow::Result<RgbImage> {
    let config = &track.config;
    let width = config.get(21).context("the decoder's settings are missing")? & 3;
    let mut decoder = rust_h265::Decoder::new();
    let mut decode = |data: &[u8], width: u8| -> anyhow::Result<Option<rust_h265::Frame>> {
        for nal in rust_h265::parse_hvcc(data, width) {
            if let Some(frame) = decoder.decode_nal(&nal).map_err(|e| anyhow::anyhow!("H.265: {e:?}"))? {
                return Ok(Some(frame));
            }
        }
        Ok(None)
    };
    // Arrays of sets of parameters, each with a type and a count in front.
    let mut rest = config.get(23..).unwrap_or_default();
    for _ in 0..config.get(22).copied().unwrap_or(0) {
        let Some(&[_, high, low]) = rest.first_chunk::<3>() else { break };
        rest = &rest[3..];
        for set in prefixed(rest, 2).take(usize::from(u16::from_be_bytes([high, low]))) {
            // The same, with its length in two bytes.
            decode(&rest[..set.len() + 2], 2)?;
            rest = &rest[set.len() + 2..];
        }
    }
    let frame = decode(sample, width + 1)?;
    let frame = frame.or_else(|| decoder.flush()).context("H.265: there was no picture")?;
    Planes {
        width: frame.width as usize,
        height: frame.height as usize,
        depth: frame.bit_depth,
        chroma: frame.chroma_format_idc,
        y: (&frame.y).into(),
        u: (&frame.u).into(),
        v: (&frame.v).into(),
    }
    .to_rgb(track.color)
}

#[derive(Clone, Copy)]
enum Samples<'a> {
    U8(&'a [u8]),
    U16(&'a [u16]),
}

impl<'a> From<&'a PixelData> for Samples<'a> {
    fn from(data: &'a PixelData) -> Self {
        match data {
            PixelData::U8(v) => Self::U8(v),
            PixelData::U16(v) => Self::U16(v),
        }
    }
}

impl Samples<'_> {
    fn len(self) -> usize {
        match self {
            Self::U8(v) => v.len(),
            Self::U16(v) => v.len(),
        }
    }

    /// From 0 to 255, whatever the depth.
    fn get(self, at: usize, depth: u8) -> f32 {
        match self {
            Self::U8(v) => f32::from(v[at]),
            Self::U16(v) => f32::from(v[at]) / f32::from(1u16 << depth.saturating_sub(8).min(8)),
        }
    }
}

struct Planes<'a> {
    width: usize,
    height: usize,
    depth: u8,
    /// `chroma_format_idc`: 0 none, 1 a quarter, 2 half, 3 all.
    chroma: u32,
    y: Samples<'a>,
    u: Samples<'a>,
    v: Samples<'a>,
}

impl Planes<'_> {
    fn to_rgb(&self, color: Option<(u16, bool)>) -> anyhow::Result<RgbImage> {
        let (width, height) = (u32::try_from(self.width)?, u32::try_from(self.height)?);
        check_size(width, height)?;
        let (across, down) = match self.chroma {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let stride = self.width.div_ceil(across);
        let chroma = if self.chroma == 0 { 0 } else { stride * self.height.div_ceil(down) };
        ensure!(
            self.y.len() >= self.width * self.height && self.u.len() >= chroma && self.v.len() >= chroma,
            "the decoder returned too few samples"
        );
        let (matrix, full) = color.unwrap_or((2, false));
        // The shares of red and blue in the brightness.
        let (kr, kb) = match matrix {
            1 => (0.2126, 0.0722),
            9 | 10 => (0.2627, 0.0593),
            5 | 6 => (0.299, 0.114),
            // Unsaid: what players take it for.
            _ if self.height >= 720 || self.width >= 1280 => (0.2126, 0.0722),
            _ => (0.299, 0.114),
        };
        let (black, y_scale, c_scale) =
            if full { (0.0, 1.0, 1.0) } else { (16.0, 255.0 / 219.0, 255.0 / 224.0) };
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to a byte")]
        let byte = |v: f32| (v + 0.5).clamp(0.0, 255.0) as u8;
        Ok(RgbImage::from_fn(width, height, |x, y| {
            let (x, y) = (x as usize, y as usize);
            let luma = (self.y.get(y * self.width + x, self.depth) - black) * y_scale;
            if self.chroma == 0 {
                return image::Rgb([byte(luma); 3]);
            }
            let at = y / down * stride + x / across;
            let cb = (self.u.get(at, self.depth) - 128.0) * c_scale;
            let cr = (self.v.get(at, self.depth) - 128.0) * c_scale;
            let red = luma + 2.0 * (1.0 - kr) * cr;
            let blue = luma + 2.0 * (1.0 - kb) * cb;
            let green = (luma - kr * red - kb * blue) / (1.0 - kr - kb);
            image::Rgb([byte(red), byte(green), byte(blue)])
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::tests::file;
    use rusty_h264_encoder::{Encoder, EncoderConfig};

    /// Splits a stream at its start codes.
    fn annex_b(stream: &[u8]) -> Vec<&[u8]> {
        let mut starts: Vec<usize> =
            (0..stream.len().saturating_sub(2)).filter(|&i| stream[i..i + 3] == [0, 0, 1]).collect();
        starts.push(stream.len());
        let part = |w: &[usize]| {
            let nal = &stream[w[0] + 3..w[1]];
            let zeros =
                if w[1] == stream.len() { 0 } else { nal.iter().rev().take_while(|b| **b == 0).count() };
            &nal[..nal.len() - zeros]
        };
        starts.windows(2).map(part).collect()
    }

    fn with_length(nal: &[u8], width: usize) -> Vec<u8> {
        let mut out = u32::try_from(nal.len()).unwrap().to_be_bytes()[4 - width..].to_vec();
        out.extend(nal);
        out
    }

    fn written(bytes: &[u8]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        file
    }

    /// Bright on top, dark below.
    fn h264_file(turned: bool) -> Vec<u8> {
        let mut frame = rusty_h264_common::YuvFrame::black(64, 32);
        frame.y[..64 * 16].fill(200);
        let mut encoder = Encoder::new(EncoderConfig::new(64, 32)).unwrap();
        let mut stream = encoder.encode(&frame);
        stream.extend(encoder.flush());
        let nals = annex_b(&stream);
        let kind = |k: u8| nals.iter().copied().find(|n| n[0] & 31 == k).unwrap();
        let (sps, pps) = (kind(7), kind(8));
        let config =
            [&[1, sps[1], sps[2], sps[3], 0xff, 0xe1][..], &with_length(sps, 2), &[1], &with_length(pps, 2)];
        let picture: Vec<u8> =
            nals.iter().filter(|n| n[0] & 31 == 5).flat_map(|n| with_length(n, 4)).collect();
        file(b"avc1", &config.concat(), &picture, (64, 32), turned)
    }

    #[test]
    fn h264_poster_and_description() {
        let file = written(&h264_file(true));
        let info = crate::inspect(file.path(), "a.mp4").unwrap().unwrap();
        assert_eq!((info.width, info.height, info.duration_ms), (32, 64, Some(2500)));
        assert_eq!(info.taken.unwrap().local_ms, 1_700_000_000_000);
        assert_eq!((info.latitude, info.longitude), (Some(-33.8667), Some(151.21)));
        // Turned clockwise, the top is on the right.
        let picture = poster(file.path()).unwrap().to_rgb8();
        assert_eq!(picture.dimensions(), (32, 64));
        assert!(picture.get_pixel(28, 30).0[0] > 190 && picture.get_pixel(3, 30).0[0] < 40);
    }

    #[test]
    fn h265_poster() {
        let stream =
            std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files/red.h265")).unwrap();
        let mut config = vec![0; 23];
        (config[21], config[22]) = (3, 3);
        let nals = annex_b(&stream);
        let kind = |n: &[u8]| n[0] >> 1 & 63;
        for parameters in 32..=34 {
            let nal = nals.iter().find(|n| kind(n) == parameters).unwrap();
            config.extend([parameters, 0, 1]);
            config.extend(with_length(nal, 2));
        }
        let picture: Vec<u8> = nals.iter().filter(|n| kind(n) < 32).flat_map(|n| with_length(n, 4)).collect();
        let file = written(&file(b"hvc1", &config, &picture, (64, 64), false));
        let [r, g, b] = poster(file.path()).unwrap().to_rgb8().get_pixel(32, 32).0;
        assert!(r > 200 && g < 60 && b < 60, "{r} {g} {b}");
    }

    #[test]
    fn damaged_videos_are_errors_and_not_panics() {
        let good = h264_file(false);
        let index = good.windows(4).position(|w| w == b"moov").unwrap();
        for cut in (8..good.len()).step_by(7) {
            // Later cuts may only cost what the file says about itself.
            let poster = poster(written(&good[..cut]).path());
            assert!(poster.is_err() || cut > index, "{cut} of {}", good.len());
        }
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0xff;
            let file = written(&bad);
            let _ = crate::inspect(file.path(), "a.mp4");
            let _ = crate::render(file.path(), "a.mp4");
        }
    }

    #[test]
    fn positions() {
        assert_eq!(iso6709("+37.4220-122.0840/"), Some((37.422, -122.084)));
        assert_eq!(iso6709("-33.8+151.2+010.5/"), Some((-33.8, 151.2)));
        assert_eq!(iso6709("+48.8577+002.295CRSWGS_84/"), Some((48.8577, 2.295)));
        assert_eq!(iso6709(""), None);
        assert_eq!(iso6709("+1"), None);
    }
}
