//! Photos: Exif, decoding, and the smaller pictures made from them.

use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::Path;

use anyhow::Context;
use exif::{Exif, Field, In, Tag, Value};
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader, RgbImage, imageops::FilterType};
use imago_protocol::time::{Civil, parse_offset};

use crate::{Format, Info, PREVIEW, Previews, THUMB, Taken, check_size};

pub fn inspect(path: &Path, info: &mut Info) {
    if let Some((width, height)) = size(path, info.format) {
        (info.width, info.height) = (width, height);
    }
    let Some(exif) = read_exif(path) else { return };
    // HEIC says how to turn it in its container, and the size is already right.
    if info.format != Format::Heic && turned(&exif) {
        (info.width, info.height) = (info.height, info.width);
    }
    apply(&exif, info);
}

fn read_exif(path: &Path) -> Option<Exif> {
    let mut reader = exif::Reader::new();
    reader.continue_on_error(true);
    let read = reader.read_from_container(&mut BufReader::new(File::open(path).ok()?));
    // One damaged field does not make the others wrong.
    read.or_else(|e| e.distill_partial_result(|_| {})).ok()
}

fn size(path: &Path, format: Format) -> Option<(u32, u32)> {
    match format {
        Format::Heic => {
            let metadata = heif_oxide::read_metadata(&std::fs::read(path).ok()?).ok()?;
            Some((metadata.width, metadata.height))
        }
        Format::Raw | Format::Avif => None,
        _ => ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok(),
    }
}

fn orientation(exif: &Exif) -> u8 {
    let value = exif.get_field(Tag::Orientation, In::PRIMARY).and_then(|f| f.value.get_uint(0));
    value.and_then(|v| u8::try_from(v).ok()).filter(|v| (1..=8).contains(v)).unwrap_or(1)
}

fn turned(exif: &Exif) -> bool {
    orientation(exif) >= 5
}

fn text(field: &Field) -> Option<String> {
    let Value::Ascii(parts) = &field.value else { return None };
    let text = String::from_utf8_lossy(parts.first()?);
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0').to_owned();
    (!text.is_empty()).then_some(text)
}

fn number(field: &Field) -> Option<f64> {
    let n = match &field.value {
        Value::Rational(v) => v.first()?.to_f64(),
        Value::SRational(v) => v.first()?.to_f64(),
        Value::Float(v) => f64::from(*v.first()?),
        Value::Double(v) => *v.first()?,
        other => f64::from(other.get_uint(0)?),
    };
    (n.is_finite() && n > 0.0).then_some(n)
}

/// Degrees, minutes and seconds, with the letter of the hemisphere.
fn angle(exif: &Exif, value: Tag, hemisphere: Tag) -> Option<f64> {
    let Value::Rational(parts) = &exif.get_field(value, In::PRIMARY)?.value else { return None };
    let part = |n: usize| parts.get(n).map_or(0.0, exif::Rational::to_f64);
    let angle = part(0) + part(1) / 60.0 + part(2) / 3600.0;
    let sign = match text(exif.get_field(hemisphere, In::PRIMARY)?)?.as_str() {
        "S" | "W" => -1.0,
        _ => 1.0,
    };
    angle.is_finite().then_some(sign * angle)
}

fn taken(exif: &Exif) -> Option<Taken> {
    let pairs = [
        (Tag::DateTimeOriginal, Tag::OffsetTimeOriginal, Tag::SubSecTimeOriginal),
        (Tag::DateTimeDigitized, Tag::OffsetTimeDigitized, Tag::SubSecTimeDigitized),
        (Tag::DateTime, Tag::OffsetTime, Tag::SubSecTime),
    ];
    let get = |tag| exif.get_field(tag, In::PRIMARY).and_then(text);
    pairs.into_iter().find_map(|(time, offset, fraction)| {
        let local_ms = parse_time(&get(time)?)?;
        let ms = get(fraction).filter(|f| f.bytes().all(|b| b.is_ascii_digit())).unwrap_or_default();
        let ms: i64 = format!("{:0<3}", ms.chars().take(3).collect::<String>()).parse().unwrap_or(0);
        Some(Taken { local_ms: local_ms + ms, offset_ms: get(offset).and_then(|o| parse_offset(&o)) })
    })
}

/// `2024:07:01 12:30:59`. Some programs write dashes, or a `T`.
fn parse_time(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).collect();
    let n = |i: usize| parts.get(i)?.parse::<u32>().ok();
    Some(Civil::new(i64::from(n(0)?), n(1)?, n(2)?, n(3)?, n(4)?, n(5).unwrap_or(0))?.to_ms())
}

fn apply(exif: &Exif, info: &mut Info) {
    let get = |tag| exif.get_field(tag, In::PRIMARY);
    info.taken = taken(exif);
    if let (Some(latitude), Some(longitude)) = (
        angle(exif, Tag::GPSLatitude, Tag::GPSLatitudeRef),
        angle(exif, Tag::GPSLongitude, Tag::GPSLongitudeRef),
    ) {
        info.set_position(latitude, longitude);
    }
    let camera = &mut info.camera;
    camera.make = get(Tag::Make).and_then(text);
    camera.model = get(Tag::Model).and_then(text);
    camera.lens = get(Tag::LensModel).and_then(text);
    camera.f_number = get(Tag::FNumber).and_then(number);
    camera.iso = get(Tag::PhotographicSensitivity).and_then(|f| f.value.get_uint(0));
    camera.focal_length = get(Tag::FocalLength).and_then(number);
    camera.exposure = get(Tag::ExposureTime).and_then(number).map(exposure);
    info.description = get(Tag::ImageDescription).and_then(text).unwrap_or_default();
    // Microsoft's rating, which everyone else uses too.
    let rating = get(Tag(exif::Context::Tiff, 0x4746)).and_then(|f| f.value.get_uint(0));
    info.rating = rating.and_then(|r| u8::try_from(r).ok()).filter(|r| (1..=5).contains(r));
}

fn exposure(seconds: f64) -> String {
    if seconds < 0.3 {
        format!("1/{:.0}", 1.0 / seconds)
    } else {
        format!("{}", (seconds * 10.0).round() / 10.0)
    }
}

/// The picture the right way up, and its colour profile if it is not sRGB.
pub fn decode(path: &Path, format: Format) -> anyhow::Result<(DynamicImage, Option<Vec<u8>>)> {
    match format {
        Format::Heic => {
            let mut limits = heif_oxide::Limits::default();
            limits.max_pixels = usize::try_from(crate::MAX_PIXELS)?;
            let picture = heif_oxide::decode_bytes_with(&std::fs::read(path)?, &limits)?;
            let (width, height) = (picture.width, picture.height);
            let pixels = image::RgbaImage::from_raw(width, height, picture.to_rgba8());
            // It has turned the picture and converted it to sRGB.
            return Ok((pixels.context("the decoder returned too few pixels")?.into(), None));
        }
        Format::Raw => anyhow::bail!("previews of raw files are not supported yet"),
        Format::Avif => anyhow::bail!("previews of AVIF files are not supported yet"),
        _ => {}
    }
    let mut reader = ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(crate::MAX_PIXELS * 4);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    check_size(width, height)?;
    let is_color = decoder.color_type().has_color();
    let icc = decoder.icc_profile().ok().flatten();
    let mut picture = DynamicImage::from_decoder(decoder)?;
    if let Some(o) = read_exif(path).and_then(|e| Orientation::from_exif(orientation(&e))) {
        picture.apply_orientation(o);
    }
    // A profile for grey or CMYK would be wrong for the RGB that is written.
    Ok((picture, icc.filter(|p| is_color && p.get(16..20) == Some(b"RGB "))))
}

/// Without transparency, which JPEG does not have: on white.
fn flatten(picture: &DynamicImage) -> RgbImage {
    if !picture.color().has_alpha() {
        return picture.to_rgb8();
    }
    let rgba = picture.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over = |c: u8| {
            let mixed = (u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a))) / 255;
            u8::try_from(mixed).unwrap_or(255)
        };
        image::Rgb([over(r), over(g), over(b)])
    })
}

fn shrink(picture: &DynamicImage, width: u32, height: u32) -> DynamicImage {
    if picture.width() <= width && picture.height() <= height {
        picture.clone()
    } else if picture.width() >= width * 3 {
        // As good as a filter when many pixels become one, and much faster.
        picture.thumbnail(width, height)
    } else {
        picture.resize(width, height, FilterType::Triangle)
    }
}

pub fn previews(picture: DynamicImage, icc: Option<Vec<u8>>) -> anyhow::Result<Previews> {
    let (width, height) = (picture.width(), picture.height());
    check_size(width, height)?;
    let preview = DynamicImage::from(flatten(&shrink(&picture, PREVIEW, PREVIEW)));
    drop(picture);

    // Bounded by the short side, so that panoramas are not a line; but not without limit.
    let (long, short) = (preview.width().max(preview.height()), preview.width().min(preview.height()));
    let side = (u64::from(long) * u64::from(THUMB) / u64::from(short.max(1))).min(u64::from(THUMB) * 4);
    let side = u32::try_from(side)?;
    let thumb = shrink(&preview, side, side);

    let average = thumb.resize_exact(1, 1, FilterType::Triangle).to_rgb8().get_pixel(0, 0).0;
    let [r, g, b] = average;
    Ok(Previews {
        preview: jpeg(&preview.to_rgb8(), 84, icc.as_deref())?,
        thumb: jpeg(&thumb.to_rgb8(), 78, icc.as_deref())?,
        color: format!("{r:02x}{g:02x}{b:02x}"),
        width,
        height,
    })
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "clamped"
)]
pub fn crop(picture: &DynamicImage, [x, y, width, height]: [f32; 4]) -> anyhow::Result<Vec<u8>> {
    let (w, h) = (picture.width() as f32, picture.height() as f32);
    // Some hair and chin as well.
    let side = ((width * w).max(height * h) * 1.5).clamp(16.0, w.min(h).max(16.0));
    let left = ((x + width / 2.0) * w - side / 2.0).clamp(0.0, (w - side).max(0.0));
    let top = ((y + height / 2.0) * h - side / 2.0).clamp(0.0, (h - side).max(0.0));
    let face = picture.crop_imm(left as u32, top as u32, side as u32, side as u32);
    jpeg(&face.resize(256, 256, FilterType::Triangle).to_rgb8(), 82, None)
}

fn jpeg(picture: &RgbImage, quality: u8, icc: Option<&[u8]>) -> anyhow::Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    if let Some(icc) = icc {
        let _ = encoder.set_icc_profile(icc.to_vec());
    }
    encoder.write_image(picture, picture.width(), picture.height(), image::ExtendedColorType::Rgb8)?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use exif::experimental::Writer;

    /// A JPEG that is dark on the left, with these fields in its Exif.
    fn jpeg_with(fields: &[Field], width: u32, height: u32) -> tempfile::NamedTempFile {
        let picture = RgbImage::from_fn(width, height, |x, _| {
            image::Rgb(if x < width / 2 { [0; 3] } else { [200; 3] })
        });
        let plain = jpeg(&picture, 90, None).unwrap();
        let mut writer = Writer::new();
        fields.iter().for_each(|f| writer.push_field(f));
        let mut exif = Cursor::new(Vec::new());
        writer.write(&mut exif, false).unwrap();
        let mut segment = b"Exif\0\0".to_vec();
        segment.extend(exif.into_inner());
        let mut out = plain[..2].to_vec();
        out.extend([0xff, 0xe1]);
        out.extend(u16::try_from(segment.len() + 2).unwrap().to_be_bytes());
        out.extend(segment);
        out.extend(&plain[2..]);
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), out).unwrap();
        file
    }

    fn field(tag: Tag, value: Value) -> Field {
        Field { tag, ifd_num: In::PRIMARY, value }
    }

    fn ascii(tag: Tag, text: &str) -> Field {
        field(tag, Value::Ascii(vec![text.as_bytes().to_vec()]))
    }

    fn rational(tag: Tag, parts: &[(u32, u32)]) -> Field {
        field(tag, Value::Rational(parts.iter().map(|&(num, denom)| exif::Rational { num, denom }).collect()))
    }

    #[test]
    fn reads_exif() {
        let file = jpeg_with(
            &[
                ascii(Tag::Make, "Google"),
                ascii(Tag::Model, "Pixel 9 \0"),
                field(Tag::Orientation, Value::Short(vec![6])),
                ascii(Tag::DateTimeOriginal, "2024:07:01 12:00:00"),
                ascii(Tag::OffsetTimeOriginal, "+02:00"),
                ascii(Tag::SubSecTimeOriginal, "25"),
                rational(Tag::ExposureTime, &[(4, 1000)]),
                rational(Tag::FNumber, &[(18, 10)]),
                rational(Tag::GPSLatitude, &[(33, 1), (52, 1), (0, 1)]),
                ascii(Tag::GPSLatitudeRef, "S"),
                rational(Tag::GPSLongitude, &[(151, 1), (12, 1), (36, 1)]),
                ascii(Tag::GPSLongitudeRef, "E"),
            ],
            80,
            40,
        );
        let info = crate::inspect(file.path(), "a.jpg").unwrap().unwrap();
        assert_eq!((info.width, info.height), (40, 80));
        let taken = info.taken.unwrap();
        assert_eq!(taken.local_ms, Civil::new(2024, 7, 1, 12, 0, 0).unwrap().to_ms() + 250);
        assert_eq!(taken.offset_ms, Some(7_200_000));
        assert_eq!(info.camera.model.as_deref(), Some("Pixel 9"));
        assert_eq!(info.camera.exposure.as_deref(), Some("1/250"));
        assert!((info.latitude.unwrap() + 33.8667).abs() < 0.001);
        assert!((info.longitude.unwrap() - 151.21).abs() < 0.001);
    }

    #[test]
    fn turns_the_picture() {
        let file = jpeg_with(&[field(Tag::Orientation, Value::Short(vec![6]))], 80, 40);
        let previews = crate::render(file.path(), "a.jpg").unwrap();
        assert_eq!((previews.width, previews.height), (40, 80));
        // The left has become the top.
        let picture = image::load_from_memory(&previews.preview).unwrap().to_rgb8();
        assert!(picture.get_pixel(20, 5).0[0] < 40 && picture.get_pixel(20, 75).0[0] > 160);
    }

    #[test]
    fn dates_that_are_not() {
        assert_eq!(parse_time("0000:00:00 00:00:00"), None);
        assert_eq!(parse_time("    :  :     :  :  "), None);
        assert!(parse_time("2024-07-01T12:30").is_some());
    }

    #[test]
    fn sizes() {
        let wide = DynamicImage::from(RgbImage::from_pixel(6000, 1000, image::Rgb([10, 20, 30])));
        let previews = previews(wide, None).unwrap();
        let of = |bytes: &[u8]| image::load_from_memory(bytes).unwrap();
        assert_eq!(of(&previews.preview).width(), PREVIEW);
        assert_eq!(of(&previews.thumb).width(), THUMB * 4);
        assert_eq!((previews.width, previews.height, previews.color.as_str()), (6000, 1000, "0a141e"));
    }

    #[test]
    fn transparency_is_white() {
        let clear = DynamicImage::from(image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 0])));
        assert_eq!(previews(clear, None).unwrap().color, "ffffff");
    }

    #[test]
    fn heic() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files/red.heic");
        let info = crate::inspect(&path, "red.heic").unwrap().unwrap();
        assert_eq!((info.format, info.width, info.height), (Format::Heic, 64, 64));
        let color = crate::render(&path, "red.heic").unwrap().color;
        let red = u8::from_str_radix(&color[..2], 16).unwrap();
        let green = u8::from_str_radix(&color[2..4], 16).unwrap();
        assert!(red > 200 && green < 60, "{color}");
    }

    #[test]
    fn damaged_files_are_errors_and_not_panics() {
        let good = std::fs::read(jpeg_with(&[ascii(Tag::Make, "x")], 80, 40).path()).unwrap();
        let heic = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files/red.heic")).unwrap();
        let file = tempfile::NamedTempFile::new().unwrap();
        for original in [good, heic] {
            for cut in (12..original.len()).step_by(original.len() / 40 + 1) {
                std::fs::write(file.path(), &original[..cut]).unwrap();
                let _ = crate::inspect(file.path(), "x");
                let _ = crate::render(file.path(), "x");
            }
        }
    }
}
