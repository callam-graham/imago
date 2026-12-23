//! Files on disk: the photos, which are Imago's to keep safe, and the
//! previews, which can be made again.
//!
//! Photos are at `USER/YEAR/MONTH/NAME`, as they came, so they are of use without Imago.

use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use imago_protocol::time::Civil;

use crate::config::LibraryConfig;
use crate::store::{AssetRow, Location, hash};

/// Uploads that are not finished. On the same disk as the photos, to be moved at once.
const INCOMING: &str = ".incoming";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Thumb,
    Preview,
}

/// An external library whose user exists.
#[derive(Clone, Debug)]
pub struct Library {
    pub id: String,
    pub owner_id: String,
    pub root: PathBuf,
}

impl Library {
    pub fn new(config: &LibraryConfig, owner_id: &str) -> Self {
        let id = hash(&[owner_id, &config.name])[..24].to_owned();
        Self { id, owner_id: owner_id.to_owned(), root: config.root.clone() }
    }
}

pub struct Files {
    photos: PathBuf,
    previews: PathBuf,
    pub libraries: Vec<Library>,
}

impl Files {
    pub fn open(photos: PathBuf, data: &Path, libraries: Vec<Library>) -> anyhow::Result<Self> {
        let previews = data.join("previews");
        let incoming = photos.join(INCOMING);
        // What a server that was stopped left behind.
        if incoming.is_dir() {
            std::fs::remove_dir_all(&incoming).with_context(|| format!("clearing {}", incoming.display()))?;
        }
        for dir in [&incoming, &previews] {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        Ok(Self { photos, previews, libraries })
    }

    pub fn incoming(&self, token: &str) -> PathBuf {
        self.photos.join(INCOMING).join(token)
    }

    /// None if it is in a library that is not configured any more.
    pub fn original(&self, asset: &AssetRow) -> Option<PathBuf> {
        Some(match &asset.location {
            Location::Photos { path } => self.photos.join(path),
            Location::Library { library, path, .. } => {
                self.libraries.iter().find(|l| l.id == *library)?.root.join(path)
            }
        })
    }

    pub fn preview(&self, id: &str, size: Size) -> PathBuf {
        let suffix = match size {
            Size::Thumb => "thumb",
            Size::Preview => "preview",
        };
        self.previews.join(id.get(..2).unwrap_or("_")).join(format!("{id}-{suffix}.jpg"))
    }

    /// Move a finished upload to its place, and return that. Never replaces a file.
    pub fn keep(&self, incoming: &Path, folder: &str, local_ms: i64, name: &str) -> anyhow::Result<PathBuf> {
        let date = Civil::from_ms(local_ms);
        let dir = PathBuf::from(folder).join(format!("{:04}", date.year)).join(format!("{:02}", date.month));
        let absolute = self.photos.join(&dir);
        std::fs::create_dir_all(&absolute).with_context(|| format!("creating {}", absolute.display()))?;
        let name = safe_name(name);
        let (stem, extension) = match name.rsplit_once('.') {
            Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
            _ => (name.as_str(), String::new()),
        };
        for n in 1..10_000 {
            let name = if n == 1 { name.clone() } else { format!("{stem}-{n}{extension}") };
            let target = absolute.join(&name);
            // Claims the name; the upload then takes the empty file's place.
            match OpenOptions::new().write(true).create_new(true).open(&target) {
                Ok(_) => {
                    if let Err(e) = std::fs::rename(incoming, &target) {
                        let _ = std::fs::remove_file(&target);
                        return Err(e).with_context(|| format!("moving a photo to {}", target.display()));
                    }
                    // The name has to survive a power cut as much as the contents.
                    File::open(&absolute)?.sync_all()?;
                    return Ok(dir.join(name));
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e).with_context(|| format!("creating {}", target.display())),
            }
        }
        bail!("too many files called {name:?}")
    }

    pub fn write_preview(&self, id: &str, size: Size, bytes: &[u8]) -> anyhow::Result<()> {
        let path = self.preview(id, size);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let partial = path.with_extension("partial");
        std::fs::write(&partial, bytes).with_context(|| format!("writing {}", partial.display()))?;
        std::fs::rename(partial, path)?;
        Ok(())
    }

    /// Delete an asset's files for good. Those in a library are not Imago's to delete.
    pub fn remove(&self, asset: &AssetRow) -> anyhow::Result<()> {
        let mut paths = vec![self.preview(&asset.id, Size::Thumb), self.preview(&asset.id, Size::Preview)];
        if let Location::Photos { path } = &asset.location {
            paths.push(self.photos.join(path));
        }
        for path in paths {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != ErrorKind::NotFound => {
                    return Err(e).with_context(|| format!("deleting {}", path.display()));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// One part of a path that any file system takes, and that leads nowhere else.
pub fn safe_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean = |c: char| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c };
    let name: String = name.chars().map(clean).collect();
    let name = name.trim_matches(|c: char| c.is_whitespace() || c == '.');
    // Most file systems stop at 255 bytes; keep the extension and room for a number.
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if extension.len() <= 10 => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    let mut end = stem.len().min(200);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    match &stem[..end] {
        "" => format!("unnamed{extension}"),
        stem => format!("{stem}{extension}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(safe_name("IMG_1234.JPG"), "IMG_1234.JPG");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\a\\b.jpg"), "b.jpg");
        assert_eq!(safe_name(".."), "unnamed");
        assert_eq!(safe_name(".hidden"), "hidden");
        assert_eq!(safe_name("a\0b?.jpg"), "a_b_.jpg");
        assert_eq!(safe_name("Zoë"), "Zoë");
        assert!(safe_name(&"é".repeat(500)).len() <= 200);
    }

    #[test]
    fn keeps_both_files_of_one_name() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::open(dir.path().join("photos"), dir.path(), vec![]).unwrap();
        let ms = Civil::new(2024, 7, 1, 0, 0, 0).unwrap().to_ms();
        let keep = |text: &str| {
            let incoming = files.incoming("x");
            std::fs::write(&incoming, text).unwrap();
            files.keep(&incoming, "ann", ms, "a.jpg").unwrap()
        };
        assert_eq!(keep("one"), Path::new("ann/2024/07/a.jpg"));
        assert_eq!(keep("two"), Path::new("ann/2024/07/a-2.jpg"));
        assert_eq!(std::fs::read(dir.path().join("photos/ann/2024/07/a.jpg")).unwrap(), b"one");
    }
}
