//! The database: SurrealDB, embedded on SurrealKV or a server of its own.
//!
//! The database is the truth, and everything in it is in memory as well: a
//! library of 100,000 photos takes about 100 MiB, and in return no page waits
//! for a query. Writes go to the database first. So one server has a database
//! to itself. All SurrealQL is in this file.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use anyhow::{Context, ensure};
use imago_protocol::{AssetKind, Camera, Place, PreviewState, Role, User, Visibility};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use surrealdb::Surreal;
use surrealdb::engine::any::Any;
use surrealdb::opt::auth::Database;

/// Raised when stored documents change shape; the migration goes in `Store::open`.
const SCHEMA: u64 = 1;
/// Documents written in one transaction.
const BATCH: usize = 200;

/// How long a database server may take to say that it is there.
const ANSWER: Duration = Duration::from_secs(5);

const DEFINITIONS: &str = "
    DEFINE TABLE IF NOT EXISTS user SCHEMALESS;
    DEFINE TABLE IF NOT EXISTS session SCHEMALESS;
    DEFINE TABLE IF NOT EXISTS asset SCHEMALESS;
    DEFINE TABLE IF NOT EXISTS album SCHEMALESS;
    DEFINE TABLE IF NOT EXISTS person SCHEMALESS;
    DEFINE TABLE IF NOT EXISTS link SCHEMALESS;
    DEFINE TABLE IF NOT EXISTS meta SCHEMALESS;
";

/// A kind of document.
pub trait Document: Serialize + DeserializeOwned + Clone + Send + Sync + 'static {
    const TABLE: &str;
    fn id(&self) -> &str;
    /// Fill in what is kept in memory only.
    fn derive(&mut self) {}
}

macro_rules! document {
    ($type:ty, $table:literal) => {
        impl Document for $type {
            const TABLE: &str = $table;
            fn id(&self) -> &str {
                &self.id
            }
        }
    };
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserRow {
    pub id: String,
    pub name: String,
    pub admin: bool,
    pub password_hash: String,
    /// Their directory among the photos. It stays when the name changes.
    pub folder: String,
}
document!(UserRow, "user");

impl UserRow {
    pub fn public(&self) -> User {
        User { id: self.id.clone(), name: self.name.clone(), admin: self.admin }
    }
}

/// A signed-in device. The id is the hash of its token, so a copy of the database signs nobody in.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub user_id: String,
    pub device: String,
    pub created_at: i64,
    pub seen_at: i64,
}
document!(Session, "session");

/// Where an asset's file is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "in")]
pub enum Location {
    /// Below the directory of photos, which is Imago's.
    Photos { path: PathBuf },
    /// Below an external library's, which is only read.
    Library { library: String, path: PathBuf, modified_ms: i64 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FaceRow {
    pub person_id: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetRow {
    pub id: String,
    pub owner_id: String,
    pub kind: AssetKind,
    pub location: Location,
    pub file_name: String,
    pub mime: String,
    pub size: u64,
    pub sha256: String,
    pub width: u32,
    pub height: u32,
    pub duration_ms: Option<u64>,
    pub taken_at: i64,
    pub local_ms: i64,
    pub added_at: i64,
    pub camera: Camera,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub place: Place,
    pub description: String,
    pub rating: Option<u8>,
    pub tags: Vec<String>,
    pub favorite: bool,
    pub visibility: Visibility,
    pub trashed_at: Option<i64>,
    pub live_video_id: Option<String>,
    pub preview: PreviewState,
    pub color: Option<String>,
    pub faces: Vec<FaceRow>,
    /// Where an importer got it.
    pub origin: Option<String>,
    /// The external file was not there at the last scan.
    #[serde(default)]
    pub missing: bool,
    /// Lower-case text to search in.
    #[serde(skip)]
    pub search: String,
}

impl Document for AssetRow {
    const TABLE: &str = "asset";

    fn id(&self) -> &str {
        &self.id
    }

    fn derive(&mut self) {
        let mut parts: Vec<&str> = vec![&self.file_name, &self.description];
        let camera = [&self.camera.make, &self.camera.model, &self.camera.lens];
        let place = [&self.place.city, &self.place.state, &self.place.country];
        parts.extend(camera.into_iter().chain(place).filter_map(Option::as_deref));
        parts.extend(self.tags.iter().map(String::as_str));
        self.search = parts.join("\n").to_lowercase();
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlbumRow {
    pub id: String,
    pub owner_id: String,
    pub name: String,
    pub description: String,
    pub cover_id: Option<String>,
    pub members: BTreeMap<String, Role>,
    pub asset_ids: Vec<String>,
    pub origin: Option<String>,
    pub created_at: i64,
}
document!(AlbumRow, "album");

impl AlbumRow {
    pub fn can_see(&self, user: &str) -> bool {
        self.owner_id == user || self.members.contains_key(user)
    }

    pub fn can_edit(&self, user: &str) -> bool {
        self.owner_id == user || self.members.get(user) == Some(&Role::Editor)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersonRow {
    pub id: String,
    pub owner_id: String,
    pub name: String,
    pub hidden: bool,
    pub birth_date: Option<String>,
    pub origin: Option<String>,
}
document!(PersonRow, "person");

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkRow {
    pub id: String,
    pub key: String,
    pub owner_id: String,
    pub album_id: String,
    pub expires_at: Option<i64>,
    pub originals: bool,
}
document!(LinkRow, "link");

pub fn now_ms() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.ok().and_then(|d| i64::try_from(d.as_millis()).ok()).unwrap_or(0)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Parts are kept apart: `ab, c` is not `a, bc`.
pub fn hash(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hex(&hasher.finalize())
}

/// Where the database is.
#[derive(Clone, Debug)]
pub enum Backend {
    /// A directory.
    Embedded(PathBuf),
    /// `ws://HOST:PORT`, and a user of the database `imago` in the namespace `imago`.
    Server { url: String, user: String, password: String },
    /// Gone at the end. For tests.
    Memory,
}

struct Connection {
    db: Surreal<Any>,
    login: Option<(String, String)>,
}

impl Connection {
    async fn open(backend: Backend) -> anyhow::Result<Self> {
        let (url, login) = match backend {
            Backend::Memory => ("mem://".to_owned(), None),
            Backend::Embedded(dir) => {
                let path = dir.to_str().context("the data directory's path is not UTF-8")?;
                (format!("surrealkv://{path}"), None)
            }
            Backend::Server { url, user, password } => (url, Some((user, password))),
        };
        if login.is_none() {
            let db = surrealdb::engine::any::connect(&url).await.with_context(|| format!("opening {url}"))?;
            let connection = Self { db, login };
            connection.sign_in().await?;
            return Ok(connection);
        }
        // It may be starting, or an administrator has yet to create the user: ruix's
        // guide asks apps to keep trying.
        let mut told = false;
        loop {
            let attempt = async {
                let db = surrealdb::engine::any::connect(&url).await?;
                let connection = Self { db, login: login.clone() };
                connection.sign_in().await?;
                anyhow::Ok(connection)
            };
            match attempt.await {
                Ok(connection) => return Ok(connection),
                Err(e) if !told => {
                    tracing::warn!("the database at {url} is not ready, and tried again: {e:#}")
                }
                Err(e) => tracing::debug!("{e:#}"),
            }
            told = true;
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }

    async fn sign_in(&self) -> anyhow::Result<()> {
        if let Some((username, password)) = self.login.clone() {
            let (namespace, database) = ("imago".to_owned(), "imago".to_owned());
            self.db.signin(Database { namespace, database, username, password }).await?;
        }
        self.db.use_ns("imago").use_db("imago").await?;
        Ok(())
    }

    async fn once(&self, sql: &str, binds: &[(&str, Value)]) -> anyhow::Result<surrealdb::IndexedResults> {
        let mut query = self.db.query(sql);
        for (name, value) in binds {
            query = query.bind(((*name).to_owned(), value.clone()));
        }
        Ok(query.await?.check()?)
    }

    /// Everything run here can be run twice, so a lost connection is not an error yet.
    async fn run(&self, sql: &str, binds: &[(&str, Value)]) -> anyhow::Result<surrealdb::IndexedResults> {
        if self.login.is_some() {
            // While a server is away the client holds queries back, for as long as it
            // takes. Better to say so than to write long after someone gave up.
            let answer = tokio::time::timeout(ANSWER, self.db.health()).await;
            answer.context("the database does not answer")??;
        }
        match self.once(sql, binds).await {
            Err(e) if self.login.is_some() => {
                tracing::warn!("signing in to the database again: {e:#}");
                self.sign_in().await?;
                self.once(sql, binds).await
            }
            result => result,
        }
    }
}

pub struct Table<T> {
    connection: Arc<Connection>,
    rows: RwLock<BTreeMap<String, Arc<T>>>,
    /// Held while a document is read, changed and written.
    changing: tokio::sync::Mutex<()>,
}

impl<T: Document> Table<T> {
    async fn load(connection: &Arc<Connection>) -> anyhow::Result<Self> {
        let mut rows = BTreeMap::new();
        // A page at a time: a server has a limit on the size of an answer.
        let mut after = String::new();
        loop {
            // There is no record with an empty id to be after.
            let from = match after.as_str() {
                "" => String::new(),
                _ => format!("WHERE id > type::record('{}', $after)", T::TABLE),
            };
            let page =
                format!("SELECT *, record::id(id) AS id FROM {} {from} ORDER BY id LIMIT 1000", T::TABLE);
            let found: Vec<Value> = connection.run(&page, &[("after", json!(after))]).await?.take(0)?;
            let full = found.len() == 1000;
            for value in found {
                let mut row: T = serde_json::from_value(value)
                    .with_context(|| format!("a stored {} is damaged", T::TABLE))?;
                row.derive();
                after = row.id().to_owned();
                rows.insert(after.clone(), Arc::new(row));
            }
            if !full {
                break;
            }
        }
        Ok(Self {
            connection: connection.clone(),
            rows: RwLock::new(rows),
            changing: tokio::sync::Mutex::default(),
        })
    }

    pub fn get(&self, id: &str) -> Option<Arc<T>> {
        self.rows.read().unwrap_or_else(PoisonError::into_inner).get(id).cloned()
    }

    pub fn all(&self) -> Vec<Arc<T>> {
        self.rows.read().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
    }

    pub fn select(&self, keep: impl Fn(&T) -> bool) -> Vec<Arc<T>> {
        let rows = self.rows.read().unwrap_or_else(PoisonError::into_inner);
        rows.values().filter(|r| keep(r)).cloned().collect()
    }

    pub fn find(&self, keep: impl Fn(&T) -> bool) -> Option<Arc<T>> {
        let rows = self.rows.read().unwrap_or_else(PoisonError::into_inner);
        rows.values().find(|r| keep(r)).cloned()
    }

    async fn write(&self, rows: Vec<T>) -> anyhow::Result<()> {
        for batch in rows.chunks(BATCH) {
            let sql = format!(
                "BEGIN;
                 FOR $row IN $rows {{
                     UPSERT type::record('{}', $row.id) CONTENT object::remove($row, 'id')
                 }};
                 COMMIT;",
                T::TABLE
            );
            self.connection.run(&sql, &[("rows", json!(batch))]).await?;
            let mut memory = self.rows.write().unwrap_or_else(PoisonError::into_inner);
            for row in batch {
                let mut row = row.clone();
                row.derive();
                memory.insert(row.id().to_owned(), Arc::new(row));
            }
        }
        Ok(())
    }

    /// Add one, unless there is one like it, which is returned.
    pub async fn insert(&self, row: T, like: impl Fn(&T) -> bool) -> anyhow::Result<Option<Arc<T>>> {
        let _changing = self.changing.lock().await;
        if let Some(found) = self.find(like) {
            return Ok(Some(found));
        }
        self.write(vec![row]).await?;
        Ok(None)
    }

    /// Change documents. Those that are gone, and those that `change` says it left alone, are skipped.
    pub async fn update<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a str>,
        mut change: impl FnMut(&mut T) -> bool,
    ) -> anyhow::Result<usize> {
        let _changing = self.changing.lock().await;
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for id in ids {
            if !seen.insert(id) {
                continue;
            }
            if let Some(row) = self.get(id) {
                let mut row = T::clone(&row);
                if change(&mut row) {
                    rows.push(row);
                }
            }
        }
        let count = rows.len();
        self.write(rows).await?;
        Ok(count)
    }

    pub async fn delete(&self, ids: &[String]) -> anyhow::Result<()> {
        let _changing = self.changing.lock().await;
        for batch in ids.chunks(BATCH) {
            let sql =
                format!("BEGIN; FOR $id IN $ids {{ DELETE type::record('{}', $id) }}; COMMIT;", T::TABLE);
            self.connection.run(&sql, &[("ids", json!(batch))]).await?;
            let mut memory = self.rows.write().unwrap_or_else(PoisonError::into_inner);
            for id in batch {
                memory.remove(id);
            }
        }
        Ok(())
    }
}

pub struct Store {
    pub users: Table<UserRow>,
    pub sessions: Table<Session>,
    pub assets: Table<AssetRow>,
    pub albums: Table<AlbumRow>,
    pub people: Table<PersonRow>,
    pub links: Table<LinkRow>,
}

impl Store {
    pub async fn open(backend: Backend) -> anyhow::Result<Self> {
        let connection = Arc::new(Connection::open(backend).await?);
        connection.run(DEFINITIONS, &[]).await.context("preparing the database")?;
        let found: Vec<Value> = connection.run("SELECT version FROM meta:schema", &[]).await?.take(0)?;
        let version = found.first().and_then(|v| v["version"].as_u64()).unwrap_or(SCHEMA);
        ensure!(
            version <= SCHEMA,
            "the database is from a newer Imago (schema {version}; this one knows {SCHEMA})"
        );
        connection.run("UPSERT meta:schema SET version = $version", &[("version", json!(SCHEMA))]).await?;
        Ok(Self {
            users: Table::load(&connection).await?,
            sessions: Table::load(&connection).await?,
            assets: Table::load(&connection).await?,
            albums: Table::load(&connection).await?,
            people: Table::load(&connection).await?,
            links: Table::load(&connection).await?,
        })
    }
}
