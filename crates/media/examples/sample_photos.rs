//! Writes made-up photos with dates and places, to develop against:
//!   cargo run -p imago-media --example sample_photos -- dev-photos

use std::path::PathBuf;

use anyhow::Context;
use image::codecs::jpeg::JpegEncoder;
use image::{ImageEncoder, Rgb, RgbImage};

/// The same numbers each time.
struct Dice(u32);

impl Dice {
    fn roll(&mut self, from: u32, to: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        from + (self.0 >> 8) % (to - from)
    }
}

/// Exif with a camera, a date and a place, as big-endian TIFF.
fn exif(date: &str, latitude: u32, longitude: u32) -> Vec<u8> {
    fn directory(at: u32, entries: &[(u16, u16, u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = u16::try_from(entries.len()).unwrap().to_be_bytes().to_vec();
        let mut data: Vec<u8> = Vec::new();
        let after = at + 2 + 12 * u32::try_from(entries.len()).unwrap() + 4;
        for (tag, kind, count, value) in entries {
            out.extend(tag.to_be_bytes());
            out.extend(kind.to_be_bytes());
            out.extend(count.to_be_bytes());
            if value.len() <= 4 {
                out.extend(value);
                out.extend(vec![0; 4 - value.len()]);
            } else {
                out.extend((after + u32::try_from(data.len()).unwrap()).to_be_bytes());
                data.extend(value);
            }
        }
        out.extend([0; 4]);
        out.extend(data);
        out
    }
    let text = |t: &str| (2, u32::try_from(t.len() + 1).unwrap(), [t.as_bytes(), &[0]].concat());
    let degrees = |d: u32| (5, 3, [d, 1, 30, 1, 0, 1].iter().flat_map(|n| n.to_be_bytes()).collect());
    let entry = |tag: u16, (kind, count, value): (u16, u32, Vec<u8>)| (tag, kind, count, value);
    let long = |n: u32| (4, 1, n.to_be_bytes().to_vec());

    let first = |photo: u32, gps: u32| {
        let entries = [
            entry(0x010f, text("Example")),
            entry(0x0110, text("Model 1")),
            entry(0x8769, long(photo)),
            entry(0x8825, long(gps)),
        ];
        directory(8, &entries)
    };
    let photo = 8 + u32::try_from(first(0, 0).len()).unwrap();
    let details = directory(photo, &[entry(0x9003, text(date)), entry(0x9011, text("+01:00"))]);
    let gps = photo + u32::try_from(details.len()).unwrap();
    let place =
        [entry(1, text("N")), entry(2, degrees(latitude)), entry(3, text("E")), entry(4, degrees(longitude))];
    [b"MM\0*\0\0\0\x08".to_vec(), first(photo, gps), details, directory(gps, &place)].concat()
}

#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "colours from 0 to 255")]
fn mix(a: [u8; 3], b: [u8; 3], part: f32) -> Rgb<u8> {
    Rgb(std::array::from_fn(|i| (f32::from(a[i]) * (1.0 - part) + f32::from(b[i]) * part) as u8))
}

/// Hills under a sky.
#[expect(clippy::cast_precision_loss, reason = "sizes of pictures are small")]
fn picture(dice: &mut Dice) -> RgbImage {
    let (width, height) = [(1600, 1200), (1200, 1600), (1600, 900), (1400, 1400)][dice.roll(0, 4) as usize];
    let mut color = |from, to| -> [u8; 3] { std::array::from_fn(|_| dice.roll(from, to) as u8) };
    let (sky, dusk, far, near) = (color(90, 250), color(140, 255), color(40, 130), color(10, 70));
    let (sun_x, sun_y) = (dice.roll(200, width - 200) as f32, dice.roll(150, height / 2) as f32);
    let (radius, phase) = (dice.roll(60, 160) as f32, dice.roll(0, 600) as f32 / 100.0);
    let (width_f, height_f) = (width as f32, height as f32);
    RgbImage::from_fn(width, height, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let hill = |waves: f32, at: f32| height_f * (at + 0.08 * (x / width_f * waves + phase).sin());
        if y > hill(7.0, 0.8) {
            mix(near, [0; 3], (y / height_f - 0.7).clamp(0.0, 1.0))
        } else if y > hill(4.0, 0.62) {
            mix(far, near, y / height_f)
        } else if (x - sun_x).hypot(y - sun_y) < radius {
            Rgb([255, 244, 214])
        } else {
            mix(sky, dusk, y / height_f)
        }
    })
}

fn main() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::args().nth(1).context("which directory?")?);
    std::fs::create_dir_all(&dir)?;
    let mut dice = Dice(7);
    let mut number = 0;
    for (month, count) in [("2026:12", 14), ("2026:11", 9), ("2026:08", 22), ("2025:12", 8), ("2024:12", 5)] {
        for _ in 0..count {
            number += 1;
            let day = if month.ends_with("12") && dice.roll(0, 3) == 0 { 24 } else { dice.roll(1, 28) };
            let date = format!("{month}:{day:02} {:02}:{:02}:00", dice.roll(7, 21), dice.roll(0, 60));
            let picture = picture(&mut dice);
            let mut bytes = Vec::new();
            let mut encoder = JpegEncoder::new_with_quality(&mut bytes, 85);
            encoder.set_exif_metadata(exif(&date, dice.roll(36, 60), dice.roll(1, 25)))?;
            encoder.write_image(
                &picture,
                picture.width(),
                picture.height(),
                image::ExtendedColorType::Rgb8,
            )?;
            std::fs::write(dir.join(format!("IMG_{number:04}.jpg")), bytes)?;
        }
    }
    println!("{number} photos in {}", dir.display());
    Ok(())
}
