//! Originals, previews and faces.

use std::path::Path as FsPath;

use anyhow::Context;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use imago_protocol::PreviewState;
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::AppState;
use crate::auth::Auth;
use crate::error::{Error, Result};
use crate::files::Size;
use crate::store::{AssetRow, FaceRow};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/assets/{id}/thumb", get(thumb))
        .route("/assets/{id}/preview", get(preview))
        .route("/assets/{id}/original", get(original))
        .route("/people/{id}/face", get(face))
}

/// A file, or the part of it that is asked for.
async fn serve(path: &FsPath, mime: &str, request: Request) -> Result<Response> {
    let mut response =
        ServeFile::new(path).oneshot(request).await.map_err(anyhow::Error::from)?.map(Body::new);
    if response.status().is_success() {
        response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_str(mime)?);
    }
    // A video's preview may be there later, and an edited photo's is another.
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    Ok(response)
}

pub async fn serve_preview(
    app: &AppState,
    asset: &AssetRow,
    size: Size,
    request: Request,
) -> Result<Response> {
    if asset.preview != PreviewState::Ready {
        return Err(Error::not_found());
    }
    serve(&app.files.preview(&asset.id, size), "image/jpeg", request).await
}

pub async fn serve_original(
    app: &AppState,
    asset: &AssetRow,
    download: bool,
    request: Request,
) -> Result<Response> {
    let path = app.files.original(asset).ok_or_else(Error::not_found)?;
    let mut response = serve(&path, &asset.mime, request).await?;
    if download {
        // RFC 6266, with the name as RFC 5987 writes it.
        let name: String = asset
            .file_name
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"-._".contains(&b) {
                    char::from(b).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        let value = HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{name}"))?;
        response.headers_mut().insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}

async fn thumb(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response> {
    let asset = app.store.visible_asset(&auth.user.id, &id)?;
    serve_preview(&app, &asset, Size::Thumb, request).await
}

async fn preview(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response> {
    let asset = app.store.visible_asset(&auth.user.id, &id)?;
    serve_preview(&app, &asset, Size::Preview, request).await
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Download {
    pub download: bool,
}

async fn original(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Query(query): Query<Download>,
    request: Request,
) -> Result<Response> {
    let asset = app.store.visible_asset(&auth.user.id, &id)?;
    serve_original(&app, &asset, query.download, request).await
}

/// A person's largest face.
async fn face(State(app): State<AppState>, auth: Auth, Path(id): Path<String>) -> Result<Response> {
    app.store.own_person(&auth.user.id, &id)?;
    let mut best: Option<(f32, String, FaceRow)> = None;
    let assets = app.store.assets.select(|a| {
        a.owner_id == auth.user.id && a.preview == PreviewState::Ready && a.trashed_at.is_none() && !a.missing
    });
    for asset in assets {
        for face in asset.faces.iter().filter(|f| f.person_id.as_ref() == Some(&id)) {
            let area = face.width * face.height;
            if best.as_ref().is_none_or(|(b, ..)| area > *b) {
                best = Some((area, asset.id.clone(), face.clone()));
            }
        }
    }
    let (_, asset, face) = best.ok_or_else(Error::not_found)?;
    let path = app.files.preview(&asset, Size::Preview);
    let bytes = tokio::task::spawn_blocking(move || {
        imago_media::crop(&path, [face.x, face.y, face.width, face.height])
    })
    .await?
    .context("cutting out a face")?;
    let headers = [(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "private, max-age=86400")];
    Ok((headers, bytes).into_response())
}
