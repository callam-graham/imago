//! What the Android app does that is not Android: the session, the protocol,
//! and which of the phone's photos are safe on the server.

mod backup;

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use imago_client::Client;
use imago_protocol as api;
use serde::{Deserialize, Serialize};

use crate::backup::{Backup, LocalFile};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum ImagoError {
    /// Sign in again.
    #[error("{0}")]
    SignedOut(String),
    /// Trying again will not help.
    #[error("{0}")]
    Refused(String),
    /// Trying again later will.
    #[error("{0}")]
    Unreachable(String),
    #[error("{0}")]
    Storage(String),
}

impl From<imago_client::Error> for ImagoError {
    fn from(error: imago_client::Error) -> Self {
        use imago_client::Error;
        let text = error.to_string();
        match error {
            Error::SignedOut(_) => Self::SignedOut(text),
            Error::Refused { .. } => Self::Refused(text),
            Error::Unreachable(_) => Self::Unreachable(text),
            Error::File(..) => Self::Storage(text),
        }
    }
}

impl From<std::io::Error> for ImagoError {
    fn from(error: std::io::Error) -> Self {
        Self::Storage(error.to_string())
    }
}

type Result<T> = std::result::Result<T, ImagoError>;

#[derive(Clone, Debug, uniffi::Record)]
pub struct Tile {
    pub id: String,
    pub is_video: bool,
    /// `Wednesday, 23 December 2026`
    pub day: String,
    pub duration_ms: Option<u64>,
    pub favorite: bool,
    /// `rrggbb`
    pub color: Option<String>,
    pub ready: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Month {
    /// `2026-12`, to ask for its photos with.
    pub key: String,
    /// `December 2026`
    pub title: String,
    pub count: u32,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Album {
    pub id: String,
    pub name: String,
    pub count: u32,
    pub cover_id: Option<String>,
}

/// What to show. All empty is the timeline.
#[derive(Clone, Debug, Default, uniffi::Record)]
pub struct Filter {
    pub album: Option<String>,
    pub words: Option<String>,
    pub favorites: bool,
}

impl From<Filter> for api::Filter {
    fn from(f: Filter) -> Self {
        Self { album: f.album, q: f.words, favorites: f.favorites, ..Default::default() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Session {
    address: String,
    token: String,
    user_id: String,
    name: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Connection {
    pub address: String,
    pub token: String,
    pub name: String,
}

struct State {
    session: Option<Session>,
    client: Option<Client>,
    backup: Option<Backup>,
}

#[derive(uniffi::Object)]
pub struct Imago {
    dir: PathBuf,
    /// The certificate authorities the phone trusts.
    roots: Vec<Vec<u8>>,
    state: Mutex<State>,
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Imago {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn client(&self) -> Result<Client> {
        self.state().client.clone().ok_or_else(|| ImagoError::SignedOut("Sign in first.".into()))
    }

    /// What has been backed up is remembered for each server and user.
    fn open_backup(&self, session: &Session) -> Result<Backup> {
        let host: String =
            session.address.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        Ok(Backup::open(self.dir.join(format!("backup-{host}-{}.log", session.user_id)))?)
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Imago {
    /// `dir` is private to the app. `roots` are certificates as DER.
    #[uniffi::constructor]
    pub fn new(dir: String, roots: Vec<Vec<u8>>) -> Result<Self> {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir)?;
        let imago =
            Self { dir, roots, state: Mutex::new(State { session: None, client: None, backup: None }) };
        let stored = std::fs::read(imago.dir.join("session.json")).ok();
        if let Some(session) = stored.and_then(|s| serde_json::from_slice::<Session>(&s).ok()) {
            let client = Client::with_roots(&session.address, Some(session.token.clone()), &imago.roots)?;
            let backup = imago.open_backup(&session)?;
            *imago.state() = State { session: Some(session), client: Some(client), backup: Some(backup) };
        }
        Ok(imago)
    }

    /// None when nobody is signed in.
    pub fn connection(&self) -> Option<Connection> {
        let state = self.state();
        let session = state.session.as_ref()?;
        Some(Connection {
            address: session.address.clone(),
            token: session.token.clone(),
            name: session.name.clone(),
        })
    }

    pub async fn sign_in(
        &self,
        address: String,
        name: String,
        password: String,
        device: String,
    ) -> Result<()> {
        let mut client = Client::with_roots(&address, None, &self.roots)?;
        let user = client.login(&api::LoginRequest { username: name, password, device }).await?;
        let token = client.token().unwrap_or_default().to_owned();
        let session = Session { address: client.base().to_owned(), token, user_id: user.id, name: user.name };
        let backup = self.open_backup(&session)?;
        let path = self.dir.join("session.json");
        let partial = path.with_extension("partial");
        std::fs::write(&partial, serde_json::to_vec(&session).unwrap_or_default())?;
        std::fs::rename(partial, path)?;
        *self.state() = State { session: Some(session), client: Some(client), backup: Some(backup) };
        Ok(())
    }

    /// Forgets the session, also when the server cannot be told.
    pub async fn sign_out(&self) -> Result<()> {
        let client = self.client();
        *self.state() = State { session: None, client: None, backup: None };
        let removed = std::fs::remove_file(self.dir.join("session.json"));
        if let Ok(mut client) = client {
            let _ = client.logout().await;
        }
        Ok(removed?)
    }

    pub async fn months(&self, filter: Filter) -> Result<Vec<Month>> {
        let buckets = self.client()?.timeline(&filter.into()).await?;
        let month = |b: api::Bucket| Month {
            title: api::time::month_title(&b.month),
            key: b.month,
            count: count(b.count),
        };
        Ok(buckets.into_iter().map(month).collect())
    }

    pub async fn photos(&self, month: String, filter: Filter) -> Result<Vec<Tile>> {
        let tiles = self.client()?.month(&month, &filter.into()).await?;
        let tile = |t: api::Tile| Tile {
            id: t.id,
            is_video: t.kind == api::AssetKind::Video,
            day: api::time::day_title(t.local_ms),
            duration_ms: t.duration_ms,
            favorite: t.favorite,
            color: t.color,
            ready: t.ready,
        };
        Ok(tiles.into_iter().map(tile).collect())
    }

    pub async fn albums(&self) -> Result<Vec<Album>> {
        let album =
            |a: api::Album| Album { id: a.id, name: a.name, count: count(a.count), cover_id: a.cover_id };
        Ok(self.client()?.albums().await?.into_iter().map(album).collect())
    }

    pub async fn set_favorite(&self, id: String, favorite: bool) -> Result<()> {
        let action = if favorite { api::BatchAction::Favorite } else { api::BatchAction::Unfavorite };
        self.client()?.batch(vec![id], action).await?;
        Ok(())
    }

    pub async fn trash(&self, id: String) -> Result<()> {
        self.client()?.batch(vec![id], api::BatchAction::Trash).await?;
        Ok(())
    }

    /// Those of the phone's files that are not known to be on the server, in the same order.
    pub fn not_backed_up(&self, files: Vec<LocalFile>) -> Vec<LocalFile> {
        let state = self.state();
        let done = |f: &LocalFile| state.backup.as_ref().is_some_and(|b| b.contains(f));
        files.into_iter().filter(|f| !done(f)).collect()
    }

    /// Puts one file on the server, unless it is there. Takes over the file
    /// descriptor, which has to be one the caller has detached. `offset_ms` is how
    /// far the phone's clock is ahead of UTC.
    pub async fn back_up(&self, file: LocalFile, descriptor: i32, offset_ms: i64) -> Result<()> {
        let mut opened = tokio::fs::File::from_std(backup::take(descriptor)?);
        let client = self.client()?;
        let sha256 = imago_client::sha256(&mut opened).await?;
        let check = api::CheckRequest { sha256: vec![sha256.clone()], ..Default::default() };
        if client.check(&check).await?.found.is_empty() {
            tokio::io::AsyncSeekExt::rewind(&mut opened).await?;
            let query = api::UploadQuery {
                name: file.name.clone(),
                modified_at: Some(file.modified_ms),
                offset_ms: Some(offset_ms),
                sha256: Some(sha256),
            };
            client.upload(opened, &query).await?;
        }
        if let Some(backup) = &mut self.state().backup {
            backup.add(&file)?;
        }
        Ok(())
    }
}
