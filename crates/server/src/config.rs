//! Arguments and environment variables. There is no configuration file.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, ensure};
use clap::Parser;

use crate::store::Backend;

#[derive(Debug, Parser)]
#[command(name = "imago-server", version, about = "A self-hosted photo library")]
pub struct Args {
    /// Address to serve HTTP on: HOST:PORT, or unix:/path/to/socket
    #[arg(long, env = "IMAGO_LISTEN", default_value = "127.0.0.1:8430")]
    pub listen: Listen,

    /// Directory for the database and the previews
    #[arg(long, env = "IMAGO_DATA", value_name = "DIR")]
    pub data: PathBuf,

    /// Directory for uploaded photos [default: photos in the data directory]
    #[arg(long, env = "IMAGO_PHOTOS", value_name = "DIR")]
    pub photos: Option<PathBuf>,

    /// A directory of photos to show and never change, as USER=DIR, where USER is the
    /// name of the user they belong to. Repeat for more. In the environment, separate
    /// them with ';'
    #[arg(long = "library", env = "IMAGO_LIBRARIES", value_name = "USER=DIR", value_delimiter = ';')]
    pub libraries: Vec<LibraryConfig>,

    /// Directory of the built web interface
    #[arg(long, env = "IMAGO_WEB", value_name = "DIR")]
    pub web: Option<PathBuf>,

    /// File with the administrator's password. Needed on the first start only;
    /// afterwards the password in the database counts
    #[arg(long, env = "IMAGO_ADMIN_PASSWORD_FILE", value_name = "FILE")]
    pub admin_password_file: Option<PathBuf>,

    /// The administrator's name
    #[arg(long, env = "IMAGO_ADMIN_NAME", default_value = "admin")]
    pub admin_name: String,

    /// A SurrealDB server, ws://HOST:PORT, instead of the database in the data directory
    #[arg(long, env = "IMAGO_DB", value_name = "URL", requires = "db_password_file")]
    pub db: Option<String>,

    /// The user to sign in to the SurrealDB server as; one of the database imago in
    /// the namespace imago
    #[arg(long, env = "IMAGO_DB_USER", default_value = "imago")]
    pub db_user: String,

    /// File with that user's password
    #[arg(long, env = "IMAGO_DB_PASSWORD_FILE", value_name = "FILE")]
    pub db_password_file: Option<PathBuf>,

    /// Photos to make previews of at the same time [default: half the processors]
    #[arg(long, env = "IMAGO_WORKERS")]
    pub workers: Option<usize>,

    /// Days that photos stay in the trash; 0 keeps them until someone empties it
    #[arg(long, env = "IMAGO_TRASH_DAYS", default_value_t = 30)]
    pub trash_days: u32,

    /// Hours between scans of the libraries; 0 to scan only at start and on request
    #[arg(long, env = "IMAGO_SCAN_HOURS", default_value_t = 6)]
    pub scan_hours: u64,
}

impl Args {
    /// Find mistakes before anything is opened.
    pub fn check(&mut self) -> anyhow::Result<()> {
        if let Some(web) = &self.web {
            ensure!(web.join("index.html").is_file(), "--web: {} has no index.html", web.display());
        }
        if let Some(url) = &self.db {
            ensure!(url.starts_with("ws://"), "--db: expected ws://HOST:PORT");
        }
        for (n, library) in self.libraries.iter_mut().enumerate() {
            library.root = std::path::absolute(&library.root)?;
            if !library.root.is_dir() {
                // Not fatal: the disk may be mounted later.
                tracing::warn!("library {} is not a directory", library.root.display());
            }
            tracing::debug!(n, name = library.name, "library");
        }
        for (n, library) in self.libraries.iter().enumerate() {
            ensure!(
                !self.libraries[..n].iter().any(|l| l.name == library.name && l.user == library.user),
                "{} has two libraries called {}; their directories need different names",
                library.user,
                library.name
            );
        }
        Ok(())
    }

    pub fn backend(&self) -> anyhow::Result<Backend> {
        Ok(match (&self.db, &self.db_password_file) {
            (Some(url), Some(file)) => {
                Backend::Server { url: url.clone(), user: self.db_user.clone(), password: read_secret(file)? }
            }
            _ => Backend::Embedded(self.data.join("db")),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Listen {
    Tcp(SocketAddr),
    Unix(PathBuf),
}

impl FromStr for Listen {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s.strip_prefix("unix:") {
            Some(path) if path.starts_with('/') => Ok(Self::Unix(path.into())),
            Some(_) => Err("a socket's path must be absolute".into()),
            None => {
                s.parse().map(Self::Tcp).map_err(|_| "expected an IP address and port, or unix:/path".into())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LibraryConfig {
    pub user: String,
    /// The last part of the directory. With the user it identifies the library, which
    /// can therefore move to another disk and keep its albums and descriptions.
    pub name: String,
    pub root: PathBuf,
}

impl FromStr for LibraryConfig {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let (user, root) = s.split_once('=').ok_or("expected USER=DIR")?;
        let root = PathBuf::from(root);
        let name = root.file_name().and_then(|n| n.to_str()).ok_or("expected USER=DIR")?.to_owned();
        if user.trim().is_empty() {
            return Err("expected USER=DIR".into());
        }
        Ok(Self { user: user.trim().to_owned(), name, root })
    }
}

/// A secret from a file, without the line break at its end.
pub fn read_secret(path: &Path) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let secret = text.trim_end_matches(['\r', '\n']).to_owned();
    ensure!(!secret.is_empty(), "{} is empty", path.display());
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libraries() {
        let l: LibraryConfig = "Ann=/srv/a=b/Old photos/".parse().unwrap();
        assert_eq!((l.user.as_str(), l.name.as_str()), ("Ann", "Old photos"));
        assert!("/srv/photos".parse::<LibraryConfig>().is_err());
        assert!("=/srv/photos".parse::<LibraryConfig>().is_err());
        assert!("Ann=/".parse::<LibraryConfig>().is_err());
    }

    #[test]
    fn addresses() {
        assert_eq!("unix:/run/imago/http.sock".parse(), Ok(Listen::Unix("/run/imago/http.sock".into())));
        assert!("unix:http.sock".parse::<Listen>().is_err());
        assert!("[::]:8430".parse::<Listen>().is_ok());
        assert!("localhost".parse::<Listen>().is_err());
    }
}
