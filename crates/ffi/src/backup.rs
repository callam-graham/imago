//! Remembers what has been backed up, in a file that only grows: a line for
//! each photo, written once the server has it.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::PathBuf;

/// A photo or video on the phone.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct LocalFile {
    /// The phone's name for it, which stays the same.
    pub key: String,
    pub name: String,
    pub size: i64,
    pub modified_ms: i64,
}

impl LocalFile {
    /// An edited photo is another one.
    fn line(&self) -> String {
        format!("{} {} {}", self.key.replace(char::is_whitespace, "_"), self.size, self.modified_ms)
    }
}

pub struct Backup {
    file: File,
    done: HashSet<String>,
}

impl Backup {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        if !text.is_empty() && !text.ends_with('\n') {
            // Cut short; what is written next begins a line of its own.
            file.write_all(b"\n")?;
        }
        Ok(Self { file, done: text.lines().map(str::to_owned).collect() })
    }

    pub fn contains(&self, file: &LocalFile) -> bool {
        self.done.contains(&file.line())
    }

    pub fn add(&mut self, file: &LocalFile) -> io::Result<()> {
        let line = file.line();
        self.file.write_all(format!("{line}\n").as_bytes())?;
        self.done.insert(line);
        Ok(())
    }
}

/// The file behind a descriptor that Kotlin has detached and will not use again.
pub fn take(descriptor: i32) -> io::Result<File> {
    if descriptor < 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: the caller has detached it (`ParcelFileDescriptor.detachFd`), so it
    // is open and nothing else will close it.
    Ok(File::from(unsafe { OwnedFd::from_raw_fd(descriptor) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let photo = LocalFile { key: "external/12".into(), name: "a b.jpg".into(), size: 5, modified_ms: 7 };
        let edited = LocalFile { modified_ms: 8, ..photo.clone() };
        let mut backup = Backup::open(path.clone()).unwrap();
        assert!(!backup.contains(&photo));
        backup.add(&photo).unwrap();
        // The phone was switched off in the middle of the next line.
        backup.file.write_all(b"external/13 1").unwrap();
        drop(backup);
        let mut backup = Backup::open(path.clone()).unwrap();
        assert!(backup.contains(&photo) && !backup.contains(&edited));
        backup.add(&edited).unwrap();
        assert!(Backup::open(path).unwrap().contains(&edited));
    }
}
