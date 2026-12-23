//! Keeps external libraries in step with their directories, which are only
//! read, and empties the trash.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use imago_protocol::time::DAY_MS;
use imago_protocol::{PreviewState, UploadQuery};
use sha2::{Digest, Sha256};

use crate::AppState;
use crate::files::Library;
use crate::ingest::describe;
use crate::store::{AssetRow, Location, hash, hex, now_ms};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub added: usize,
    pub changed: usize,
    pub missing: usize,
}

pub async fn run(app: AppState, scan_hours: u64, trash_days: u32) {
    let hour = Duration::from_secs(3600);
    let mut hours = 0u64;
    loop {
        // With 0 hours between scans, this is so the first time only.
        if hours.is_multiple_of(scan_hours) {
            scan_all(&app).await;
        }
        if trash_days > 0 {
            let limit = now_ms() - i64::from(trash_days) * DAY_MS;
            // An external file cannot be deleted, and would be back after the next scan.
            let old = app.store.assets.select(|a| {
                a.trashed_at.is_some_and(|t| t < limit) && matches!(a.location, Location::Photos { .. })
            });
            let ids: Vec<String> = old.iter().map(|a| a.id.clone()).collect();
            if let Err(e) = delete(&app, &ids).await {
                tracing::error!("emptying the trash: {e:#}");
            }
        }
        tokio::time::sleep(hour).await;
        hours += 1;
    }
}

/// Delete for good.
pub async fn delete(app: &AppState, ids: &[String]) -> anyhow::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let gone: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let albums = app.store.albums.select(|a| a.asset_ids.iter().any(|id| gone.contains(id.as_str())));
    app.store
        .albums
        .update(albums.iter().map(|a| a.id.as_str()), |album| {
            album.asset_ids.retain(|id| !gone.contains(id.as_str()));
            album.cover_id = album.cover_id.take().filter(|id| !gone.contains(id.as_str()));
            true
        })
        .await?;
    let assets: Vec<_> = ids.iter().filter_map(|id| app.store.assets.get(id)).collect();
    app.store.assets.delete(ids).await?;
    let app = app.clone();
    tokio::task::spawn_blocking(move || assets.iter().try_for_each(|a| app.files.remove(a))).await?
}

pub async fn scan_all(app: &AppState) {
    let _one = app.scanning.lock().await;
    for library in &app.files.libraries {
        match scan(app, library).await {
            Ok(c) if c == Changes::default() => {}
            Ok(c) => tracing::info!(
                "{}: {} added, {} changed, {} missing",
                library.root.display(),
                c.added,
                c.changed,
                c.missing
            ),
            Err(e) => tracing::error!("scanning {}: {e:#}", library.root.display()),
        }
    }
}

struct Found {
    path: PathBuf,
    size: u64,
    modified_ms: i64,
}

/// All files below `dir`, and the directories that could not be read.
fn walk(root: &Path, dir: &Path, found: &mut Vec<Found>, unread: &mut Vec<PathBuf>) {
    let relative = |path: &Path| path.strip_prefix(root).map(Path::to_owned).unwrap_or_default();
    let entries = match std::fs::read_dir(dir).and_then(Iterator::collect::<Result<Vec<_>, _>>) {
        Ok(entries) => entries,
        Err(e) => {
            tracing::warn!("{}: {e}", dir.display());
            unread.push(relative(dir));
            return;
        }
    };
    for entry in entries {
        // Synology's and macOS's own things among them.
        if entry.file_name().as_encoded_bytes().starts_with(b".") || entry.file_name() == "@eaDir" {
            continue;
        }
        let path = entry.path();
        // Symbolic links are not followed: they could lead anywhere, or in a circle.
        match entry.metadata() {
            Ok(m) if m.is_dir() => walk(root, &path, found, unread),
            Ok(m) if m.is_file() => {
                let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
                let modified_ms = modified.and_then(|d| i64::try_from(d.as_millis()).ok()).unwrap_or(0);
                found.push(Found { path: relative(&path), size: m.len(), modified_ms });
            }
            Ok(_) => {}
            Err(_) => unread.push(relative(&path)),
        }
    }
}

pub async fn scan(app: &AppState, library: &Library) -> anyhow::Result<Changes> {
    let root = library.root.clone();
    let (found, unread) = tokio::task::spawn_blocking(move || {
        let (mut found, mut unread) = (Vec::new(), Vec::new());
        walk(&root, &root, &mut found, &mut unread);
        (found, unread)
    })
    .await?;
    // More likely a disk that is not mounted than that everything was deleted.
    anyhow::ensure!(!found.is_empty(), "it is empty or cannot be read; nothing is changed");

    let mut known: HashMap<PathBuf, std::sync::Arc<AssetRow>> = HashMap::new();
    for asset in app.store.assets.all() {
        if let Location::Library { library: id, path, .. } = &asset.location
            && *id == library.id
        {
            known.insert(path.clone(), asset.clone());
        }
    }
    let mut changes = Changes::default();
    for file in found {
        let before = known.remove(&file.path);
        if let Some(before) = &before
            && let Location::Library { modified_ms, .. } = before.location
            && (before.size, modified_ms) == (file.size, file.modified_ms)
        {
            if before.missing {
                app.store.assets.update([before.id.as_str()], |a| std::mem::take(&mut a.missing)).await?;
                if before.preview == PreviewState::Pending {
                    app.previews.add(before.id.clone());
                }
                changes.added += 1;
            }
            continue;
        }
        let path = library.root.join(&file.path);
        let read = match tokio::task::spawn_blocking(move || read(&path)).await? {
            Ok(Some(read)) => read,
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!("{e:#}");
                continue;
            }
        };
        if before.is_some() {
            changes.changed += 1
        } else {
            changes.added += 1
        }
        put(app, library, file, before.as_deref(), read).await?;
    }
    // What is left was not found. In a directory that could not be read, that says nothing.
    let missing: Vec<&str> = known
        .iter()
        .filter(|(path, asset)| !asset.missing && !unread.iter().any(|dir| path.starts_with(dir)))
        .map(|(_, asset)| asset.id.as_str())
        .collect();
    changes.missing = app
        .store
        .assets
        .update(missing, |a| {
            // Unless it was found in another place just now.
            a.missing =
                matches!(&a.location, Location::Library { path, .. } if !library.root.join(path).exists());
            a.missing
        })
        .await?;
    Ok(changes)
}

fn read(path: &Path) -> anyhow::Result<Option<(imago_media::Info, String)>> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let Some(info) = imago_media::inspect(path, &name)? else { return Ok(None) };
    let mut file = File::open(path)?;
    let (mut hasher, mut buffer) = (Sha256::new(), vec![0; 1 << 20]);
    loop {
        match file.read(&mut buffer).with_context(|| format!("reading {}", path.display()))? {
            0 => break,
            n => hasher.update(&buffer[..n]),
        }
    }
    Ok(Some((info, hex(&hasher.finalize()))))
}

async fn put(
    app: &AppState,
    library: &Library,
    file: Found,
    before: Option<&AssetRow>,
    (info, sha256): (imago_media::Info, String),
) -> anyhow::Result<()> {
    let location = Location::Library {
        library: library.id.clone(),
        path: file.path.clone(),
        modified_ms: file.modified_ms,
    };
    // A file that was moved keeps its albums and its description.
    let moved = || {
        app.store.assets.find(|a| {
            let here = matches!(&a.location, Location::Library { library: id, path, .. }
                if *id == library.id && !library.root.join(path).exists());
            here && a.sha256 == sha256
        })
    };
    if before.is_none()
        && let Some(moved) = moved()
    {
        app.store
            .assets
            .update([moved.id.as_str()], |a| {
                a.location = location.clone();
                a.file_name = file.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                a.missing = false;
                true
            })
            .await?;
        return Ok(());
    }
    let name = file.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let query = UploadQuery { name: name.clone(), modified_at: Some(file.modified_ms), ..Default::default() };
    let mut row = describe(info, &query);
    row.id = hash(&[&library.id, &file.path.to_string_lossy()])[..24].to_owned();
    row.owner_id.clone_from(&library.owner_id);
    (row.file_name, row.location, row.size, row.sha256) = (name, location, file.size, sha256);
    let id = row.id.clone();
    if let Some(before) = before {
        // What people have said about it stays.
        app.store
            .assets
            .update([before.id.as_str()], |a| {
                let old = std::mem::replace(a, row.clone());
                a.id = old.id;
                a.added_at = old.added_at;
                (a.favorite, a.visibility, a.trashed_at) = (old.favorite, old.visibility, old.trashed_at);
                (a.tags, a.faces, a.live_video_id) = (old.tags, old.faces, old.live_video_id);
                if a.description.is_empty() {
                    a.description = old.description;
                }
                true
            })
            .await?;
        app.previews.add(before.id.clone());
    } else {
        // Its id may be taken by a file that was here before and has moved on.
        if app.store.assets.get(&id).is_some() {
            row.id = crate::auth::random_id()?;
        }
        let id = row.id.clone();
        app.store.assets.insert(row, |_| false).await?;
        app.previews.add(id);
    }
    Ok(())
}
