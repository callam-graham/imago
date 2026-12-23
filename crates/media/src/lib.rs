//! Reads photos and videos: what they are, when and where they were taken, and
//! the pictures that stand for them in a browser. All of it in Rust, and none
//! of it trusts the file.

mod mp4;
mod photo;
mod video;

use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::Context;
use image::DynamicImage;
use imago_protocol::{AssetKind, Camera};

/// The long side of a preview, for the whole screen.
const PREVIEW: u32 = 2048;
/// The short side of a thumbnail, for the grid.
const THUMB: u32 = 360;
/// Pixels in a picture, at most: a 200 megapixel phone's, and some more.
const MAX_PIXELS: u64 = 250_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    Gif,
    Webp,
    Tiff,
    Bmp,
    Heic,
    Avif,
    /// A camera's own format. Kept, but not decoded yet.
    Raw,
    Mp4,
    Quicktime,
    Matroska,
    Webm,
    Avi,
}

impl Format {
    pub fn kind(self) -> AssetKind {
        match self {
            Self::Mp4 | Self::Quicktime | Self::Matroska | Self::Webm | Self::Avi => AssetKind::Video,
            _ => AssetKind::Photo,
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Tiff => "image/tiff",
            Self::Bmp => "image/bmp",
            Self::Heic => "image/heic",
            Self::Avif => "image/avif",
            Self::Raw => "image/x-raw",
            Self::Mp4 => "video/mp4",
            Self::Quicktime => "video/quicktime",
            Self::Matroska => "video/x-matroska",
            Self::Webm => "video/webm",
            Self::Avi => "video/x-msvideo",
        }
    }

    /// From the first bytes; the name only tells raw files from TIFFs.
    pub fn detect(head: &[u8], name: &str) -> Option<Self> {
        let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        let raw = ["arw", "cr2", "cr3", "dng", "nef", "nrw", "orf", "pef", "raf", "raw", "rw2", "srw"]
            .contains(&extension.as_str());
        let starts = |magic: &[u8]| head.starts_with(magic);
        Some(match head {
            _ if starts(b"\xff\xd8\xff") => Self::Jpeg,
            _ if starts(b"\x89PNG\r\n\x1a\n") => Self::Png,
            _ if starts(b"GIF8") => Self::Gif,
            _ if starts(b"RIFF") && head.get(8..12) == Some(b"WEBP") => Self::Webp,
            _ if starts(b"RIFF") && head.get(8..11) == Some(b"AVI") => Self::Avi,
            _ if starts(b"II*\0") || starts(b"MM\0*") => {
                if raw {
                    Self::Raw
                } else {
                    Self::Tiff
                }
            }
            _ if raw && [&b"IIRO"[..], b"IIRS", b"MMOR", b"IIU\0", b"FUJIFILM"].iter().any(|m| starts(m)) => {
                Self::Raw
            }
            _ if starts(b"BM") && head.get(6..10) == Some(&[0; 4]) => Self::Bmp,
            _ if starts(b"\x1a\x45\xdf\xa3") => {
                if head.windows(4).any(|w| w == b"webm") {
                    Self::Webm
                } else {
                    Self::Matroska
                }
            }
            _ if head.get(4..8) == Some(b"ftyp") => match head.get(8..12)? {
                b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" => Self::Heic,
                b"avif" | b"avis" => Self::Avif,
                // Says only that it is a HEIF; the compatible brands say of what.
                b"mif1" | b"msf1" if head.windows(4).any(|w| w == b"avif") => Self::Avif,
                b"mif1" | b"msf1" => Self::Heic,
                b"crx " => Self::Raw,
                b"qt  " => Self::Quicktime,
                b"M4A " | b"M4B " | b"M4P " => return None,
                _ => Self::Mp4,
            },
            // Old QuickTime files have no ftyp.
            _ if [&b"moov"[..], b"mdat", b"wide", b"free"].iter().any(|t| head.get(4..8) == Some(t))
                && extension == "mov" =>
            {
                Self::Quicktime
            }
            _ => return None,
        })
    }
}

/// When it was taken, and what the clock there said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taken {
    pub local_ms: i64,
    /// How far that clock was ahead of UTC, if the file says so.
    pub offset_ms: Option<i64>,
}

/// What a file says about itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub format: Format,
    /// The right way up; 0 if unknown.
    pub width: u32,
    pub height: u32,
    pub duration_ms: Option<u64>,
    pub taken: Option<Taken>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub camera: Camera,
    pub description: String,
    pub rating: Option<u8>,
}

impl Info {
    fn new(format: Format) -> Self {
        Self {
            format,
            width: 0,
            height: 0,
            duration_ms: None,
            taken: None,
            latitude: None,
            longitude: None,
            camera: Camera::default(),
            description: String::new(),
            rating: None,
        }
    }

    fn set_position(&mut self, latitude: f64, longitude: f64) {
        // 0,0 is what a phone without a position writes.
        let real = latitude.abs() <= 90.0 && longitude.abs() <= 180.0 && (latitude, longitude) != (0.0, 0.0);
        if real {
            (self.latitude, self.longitude) = (Some(latitude), Some(longitude));
        }
    }
}

/// The pictures shown in place of the file, as JPEG.
pub struct Previews {
    pub preview: Vec<u8>,
    pub thumb: Vec<u8>,
    /// The average colour, `rrggbb`.
    pub color: String,
    /// The size of the original, the right way up.
    pub width: u32,
    pub height: u32,
}

fn detect(path: &Path, name: &str) -> anyhow::Result<Option<Format>> {
    let mut head = Vec::new();
    File::open(path)?.take(4096).read_to_end(&mut head)?;
    Ok(Format::detect(&head, name))
}

/// None if it is neither a photo nor a video. Damaged metadata is left out, not an error.
pub fn inspect(path: &Path, name: &str) -> anyhow::Result<Option<Info>> {
    let Some(format) = detect(path, name).with_context(|| format!("reading {}", path.display()))? else {
        return Ok(None);
    };
    let mut info = Info::new(format);
    match format {
        Format::Mp4 | Format::Quicktime => video::inspect(path, &mut info),
        Format::Matroska | Format::Webm | Format::Avi => {}
        _ => photo::inspect(path, &mut info),
    }
    Ok(Some(info))
}

/// Decode the file and make its previews. This is slow, and takes some memory:
/// about four bytes for each pixel.
pub fn render(path: &Path, name: &str) -> anyhow::Result<Previews> {
    let format = detect(path, name)?.context("it is neither a photo nor a video")?;
    let (picture, icc) = match format {
        Format::Mp4 | Format::Quicktime => (video::poster(path)?, None),
        Format::Matroska | Format::Webm | Format::Avi => {
            anyhow::bail!("previews of {} files are not supported yet", format.mime())
        }
        _ => photo::decode(path, format)?,
    };
    photo::previews(picture, icc)
}

/// A square around a part of one of our own previews, for a face. The part is
/// given as fractions: left, top, width and height.
pub fn crop(preview: &Path, part: [f32; 4]) -> anyhow::Result<Vec<u8>> {
    photo::crop(&image::open(preview)?, part)
}

fn check_size(width: u32, height: u32) -> anyhow::Result<()> {
    anyhow::ensure!(width > 0 && height > 0, "the picture is empty");
    anyhow::ensure!(u64::from(width) * u64::from(height) <= MAX_PIXELS, "{width}x{height} is too large");
    Ok(())
}

/// Turn a picture clockwise by a multiple of 90 degrees.
fn rotate(picture: DynamicImage, degrees: u32) -> DynamicImage {
    match degrees {
        90 => picture.rotate90(),
        180 => picture.rotate180(),
        270 => picture.rotate270(),
        _ => picture,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        let of = |head: &[u8], name| Format::detect(head, name);
        assert_eq!(of(b"\xff\xd8\xff\xe1", "x"), Some(Format::Jpeg));
        assert_eq!(of(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic", "x"), Some(Format::Heic));
        assert_eq!(of(b"\0\0\0\x18ftypmif1\0\0\0\0mif1avif", "x"), Some(Format::Avif));
        assert_eq!(of(b"\0\0\0\x18ftypisom", "x.jpg"), Some(Format::Mp4));
        assert_eq!(of(b"\0\0\0\x18ftypM4A ", "x"), None);
        assert_eq!(of(b"II*\0", "a.DNG"), Some(Format::Raw));
        assert_eq!(of(b"II*\0", "a.tif"), Some(Format::Tiff));
        assert_eq!(of(b"#!/bin/sh", "a.jpg"), None);
        assert_eq!(of(b"", ""), None);
        assert_eq!(of(b"\0\0\0\x18ftyp", ""), None);
    }
}
