//! Links that show an album to anyone who has them, without an account.

use std::sync::Arc;

use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get};
use axum::{Json, Router};
use imago_protocol::{NewShareLink, ShareLink, SharedAlbum};

use crate::AppState;
use crate::auth::{Auth, random_id, random_token};
use crate::error::{Error, Result};
use crate::files::Size;
use crate::media::{Download, serve_original, serve_preview};
use crate::query::tile;
use crate::store::{AlbumRow, AssetRow, LinkRow, now_ms};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/links", get(links).post(add))
        .route("/links/{id}", delete(remove))
        .route("/shared/{key}", get(shared))
        .route("/shared/{key}/{id}/{what}", get(file))
}

fn public(row: &LinkRow) -> ShareLink {
    ShareLink {
        id: row.id.clone(),
        key: row.key.clone(),
        album_id: row.album_id.clone(),
        expires_at: row.expires_at,
        originals: row.originals,
    }
}

async fn links(State(app): State<AppState>, auth: Auth) -> Json<Vec<ShareLink>> {
    Json(app.store.links.select(|l| l.owner_id == auth.user.id).iter().map(|l| public(l)).collect())
}

async fn add(
    State(app): State<AppState>,
    auth: Auth,
    Json(new): Json<NewShareLink>,
) -> Result<Json<ShareLink>> {
    let album = app.store.visible_album(&auth.user.id, &new.album_id)?;
    if album.owner_id != auth.user.id {
        return Err(Error::forbidden("Only the album's owner can do that."));
    }
    let row = LinkRow {
        id: random_id()?,
        key: random_token()?[..40].to_owned(),
        owner_id: auth.user.id.clone(),
        album_id: new.album_id,
        expires_at: new.expires_at,
        originals: new.originals,
    };
    app.store.links.insert(row.clone(), |_| false).await?;
    Ok(Json(public(&row)))
}

async fn remove(State(app): State<AppState>, auth: Auth, Path(id): Path<String>) -> Result<StatusCode> {
    app.store.links.get(&id).filter(|l| l.owner_id == auth.user.id).ok_or_else(Error::not_found)?;
    app.store.links.delete(&[id]).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The link and its album, if it still opens anything.
fn open(app: &AppState, key: &str) -> Result<(Arc<LinkRow>, Arc<AlbumRow>)> {
    let link = app.store.links.find(|l| l.key == key && l.expires_at.is_none_or(|t| t > now_ms()));
    let link = link.ok_or_else(Error::not_found)?;
    let album = app.store.albums.get(&link.album_id).ok_or_else(Error::not_found)?;
    Ok((link, album))
}

async fn shared(State(app): State<AppState>, Path(key): Path<String>) -> Result<Json<SharedAlbum>> {
    let (link, album) = open(&app, &key)?;
    let mut tiles: Vec<_> = app.store.album_assets(&album).iter().map(|a| tile(a)).collect();
    // What someone likes is theirs to know.
    tiles.iter_mut().for_each(|t| t.favorite = false);
    Ok(Json(SharedAlbum {
        name: album.name.clone(),
        description: album.description.clone(),
        originals: link.originals,
        tiles,
    }))
}

async fn file(
    State(app): State<AppState>,
    Path((key, id, what)): Path<(String, String, String)>,
    Query(query): Query<Download>,
    request: Request,
) -> Result<Response> {
    let (link, album) = open(&app, &key)?;
    let asset: Arc<AssetRow> =
        app.store.album_assets(&album).into_iter().find(|a| a.id == id).ok_or_else(Error::not_found)?;
    match what.as_str() {
        "thumb" => serve_preview(&app, &asset, Size::Thumb, request).await,
        "preview" => serve_preview(&app, &asset, Size::Preview, request).await,
        "original" if link.originals => serve_original(&app, &asset, query.download, request).await,
        _ => Err(Error::not_found()),
    }
}
