//! New photos.

use std::path::Path;

use anyhow::Context;
use axum::body::BodyDataStream;
use futures_util::TryStreamExt;
use imago_media::Info;
use imago_protocol::{Place, PreviewState, UploadQuery, Uploaded, Visibility};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::AppState;
use crate::auth::random_id;
use crate::error::{Error, Result};
use crate::files::safe_name;
use crate::store::{AssetRow, Location, UserRow, hex, now_ms};

/// Removes the upload however its request ends, unless it has been moved away.
struct Incoming(std::path::PathBuf);

impl Drop for Incoming {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub async fn upload(
    app: &AppState,
    user: &UserRow,
    query: UploadQuery,
    body: BodyDataStream,
) -> Result<Uploaded> {
    let id = random_id()?;
    let incoming = Incoming(app.files.incoming(&id));
    let (size, sha256) = receive(&incoming.0, body).await?;
    if query.sha256.as_ref().is_some_and(|wanted| !wanted.eq_ignore_ascii_case(&sha256)) {
        return Err(Error::bad_request(
            "The file was damaged on the way: its checksum is not the one announced.",
        ));
    }
    let same = |a: &AssetRow| a.owner_id == user.id && a.sha256 == sha256 && !a.missing;
    if let Some(found) = app.store.assets.find(same) {
        return Ok(Uploaded { id: found.id.clone(), duplicate: true });
    }

    let (path, name) = (incoming.0.clone(), query.name.clone());
    let info = tokio::task::spawn_blocking(move || imago_media::inspect(&path, &name)).await??;
    let info = info.ok_or_else(|| {
        Error::Client(
            axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "That is neither a photo nor a video.".into(),
        )
    })?;
    let mut row = describe(info, &query);
    row.id.clone_from(&id);
    row.owner_id.clone_from(&user.id);
    (row.size, row.sha256) = (size, sha256.clone());

    let (state, folder, local_ms) = (app.clone(), user.folder.clone(), row.local_ms);
    let (path, name) = (incoming.0.clone(), row.file_name.clone());
    let kept =
        tokio::task::spawn_blocking(move || state.files.keep(&path, &folder, local_ms, &name)).await??;
    row.location = Location::Photos { path: kept };

    // The same file may have arrived twice at once.
    let raced = match app.store.assets.insert(row.clone(), same).await {
        Ok(raced) => raced,
        Err(e) => {
            app.files.remove(&row)?;
            return Err(e.into());
        }
    };
    if let Some(first) = raced {
        app.files.remove(&row)?;
        return Ok(Uploaded { id: first.id.clone(), duplicate: true });
    }
    app.previews.add(id.clone());
    Ok(Uploaded { id, duplicate: false })
}

async fn receive(path: &Path, mut body: BodyDataStream) -> Result<(u64, String)> {
    let mut file =
        tokio::fs::File::create_new(path).await.with_context(|| format!("creating {}", path.display()))?;
    let (mut size, mut hasher) = (0, Sha256::new());
    let cut = |_| Error::bad_request("The upload was cut short.");
    while let Some(chunk) = body.try_next().await.map_err(cut)? {
        size += chunk.len() as u64;
        hasher.update(&chunk);
        file.write_all(&chunk).await.context("writing an upload")?;
    }
    // The phone may delete its copy once it is told that this one is safe.
    file.sync_all().await.context("writing an upload")?;
    if size == 0 {
        return Err(Error::bad_request("The file is empty."));
    }
    Ok((size, hex(&hasher.finalize())))
}

/// A row of what the file says, with its place and owner left to fill in.
pub fn describe(info: Info, query: &UploadQuery) -> AssetRow {
    let now = now_ms();
    let guess = query.offset_ms.filter(|o| o.abs() <= 15 * 3_600_000).unwrap_or(0);
    let (taken_at, local_ms) = match info.taken {
        Some(taken) => match taken.offset_ms {
            // Videos have the time in UTC, and nothing about the clock there.
            Some(0) if info.format.kind() == imago_protocol::AssetKind::Video => {
                (taken.local_ms, taken.local_ms + guess)
            }
            offset => (taken.local_ms - offset.unwrap_or(guess), taken.local_ms),
        },
        None => {
            let at = query.modified_at.unwrap_or(now);
            (at, at + guess)
        }
    };
    AssetRow {
        id: String::new(),
        owner_id: String::new(),
        kind: info.format.kind(),
        location: Location::Photos { path: Default::default() },
        file_name: safe_name(&query.name),
        mime: info.format.mime().to_owned(),
        size: 0,
        sha256: String::new(),
        width: info.width,
        height: info.height,
        duration_ms: info.duration_ms,
        taken_at,
        local_ms,
        added_at: now,
        camera: info.camera,
        latitude: info.latitude,
        longitude: info.longitude,
        place: Place::default(),
        description: info.description,
        rating: info.rating,
        tags: Vec::new(),
        favorite: false,
        visibility: Visibility::Timeline,
        trashed_at: None,
        live_video_id: None,
        preview: PreviewState::Pending,
        color: None,
        faces: Vec::new(),
        origin: None,
        missing: false,
        search: String::new(),
    }
}
