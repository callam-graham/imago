//! The JSON interface, except for the files themselves.

use std::collections::{BTreeMap, HashSet};

use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use imago_protocol::{
    Album, AlbumPatch, Asset, AssetPatch, Batch, BatchAction, Bucket, Changed, CheckRequest, CheckResponse,
    City, Filter, Ids, LoginRequest, MAX_BATCH, Memory, NewAlbum, NewPerson, NewUser, PasswordChange, Person,
    PersonPatch, SetFaces, SetMember, Stats, Tile, UploadQuery, Uploaded, User, Visibility, time,
};
use serde::Deserialize;

use crate::AppState;
use crate::auth::{self, Admin, Auth, COOKIE_AGE_S, random_id};
use crate::error::{Error, Result};
use crate::query::{buckets, tile};
use crate::store::{AlbumRow, AssetRow, FaceRow, Location, PersonRow, now_ms};
use crate::{ingest, scan};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/ping", get(|| async { Json(serde_json::json!({ "imago": env!("CARGO_PKG_VERSION") })) }))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/me", get(async |auth: Auth| Json(auth.user.public())))
        .route("/me/password", post(change_password))
        .route("/users", get(users).post(add_user))
        .route("/users/{id}", delete(delete_user))
        .route("/scan", post(start_scan))
        .route("/stats", get(stats))
        .route("/timeline", get(timeline))
        .route("/timeline/{month}", get(timeline_month))
        .route("/memories", get(memories))
        .route("/cities", get(cities))
        // Videos are large, and the upload goes to the disk and not to memory.
        .route("/assets", post(upload).layer(DefaultBodyLimit::disable()))
        .route("/assets/check", post(check))
        .route("/assets/batch", post(batch))
        .route("/assets/{id}", get(asset).patch(patch_asset))
        .route("/assets/{id}/faces", put(set_faces))
        .route("/trash/empty", post(empty_trash))
        .route("/albums", get(albums).post(add_album))
        .route("/albums/{id}", get(album).patch(patch_album).delete(delete_album))
        .route("/albums/{id}/assets", post(add_to_album).delete(remove_from_album))
        .route("/albums/{id}/members", put(set_member))
        .route("/people", get(people).post(add_person))
        .route("/people/{id}", get(person).patch(patch_person))
        .route("/people/{id}/merge", post(merge_people))
}

fn limit(ids: &[String]) -> Result<()> {
    if ids.len() > MAX_BATCH {
        return Err(Error::bad_request(format!("At most {MAX_BATCH} at a time.")));
    }
    Ok(())
}

fn strs(ids: &[String]) -> impl Iterator<Item = &str> {
    ids.iter().map(String::as_str)
}

// People who use it

async fn login(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<LoginRequest>,
) -> Result<impl IntoResponse> {
    let response = auth::login(&app, request).await?;
    let cookie = auth::session_cookie(&headers, &response.token, COOKIE_AGE_S);
    Ok(([(header::SET_COOKIE, cookie)], Json(response)))
}

async fn logout(State(app): State<AppState>, headers: HeaderMap, auth: Auth) -> Result<impl IntoResponse> {
    app.store.sessions.delete(&[auth.session]).await?;
    Ok(([(header::SET_COOKIE, auth::session_cookie(&headers, "", 0))], StatusCode::NO_CONTENT))
}

async fn change_password(
    State(app): State<AppState>,
    auth: Auth,
    Json(change): Json<PasswordChange>,
) -> Result<StatusCode> {
    auth::confirm_password(&app, &auth.user, change.current).await?;
    let hash = auth::hash_password(change.new).await?;
    app.store
        .users
        .update([auth.user.id.as_str()], |u| {
            u.password_hash.clone_from(&hash);
            true
        })
        .await?;
    // Whoever knew the old one is out.
    let others = app.store.sessions.select(|s| s.user_id == auth.user.id && s.id != auth.session);
    app.store.sessions.delete(&others.iter().map(|s| s.id.clone()).collect::<Vec<_>>()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Everyone sees everyone, to share albums with them.
async fn users(State(app): State<AppState>, _: Auth) -> Json<Vec<User>> {
    let mut users: Vec<User> = app.store.users.all().iter().map(|u| u.public()).collect();
    users.sort_by_key(|u| u.name.to_lowercase());
    Json(users)
}

async fn add_user(State(app): State<AppState>, _: Admin, Json(new): Json<NewUser>) -> Result<Json<User>> {
    Ok(Json(auth::create_user(&app.store, &new.name, new.password, new.admin).await?.public()))
}

async fn delete_user(
    State(app): State<AppState>,
    Admin(auth): Admin,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    if id == auth.user.id {
        return Err(Error::bad_request("You cannot delete yourself."));
    }
    if app.store.assets.find(|a| a.owner_id == id).is_some() {
        return Err(Error::bad_request("They still have photos. Have them deleted first."));
    }
    let of = |keys: Vec<String>| keys;
    let sessions = app.store.sessions.select(|s| s.user_id == id);
    app.store.sessions.delete(&of(sessions.iter().map(|s| s.id.clone()).collect())).await?;
    let albums = app.store.albums.select(|a| a.owner_id == id);
    let links = app.store.links.select(|l| l.owner_id == id);
    app.store.links.delete(&of(links.iter().map(|l| l.id.clone()).collect())).await?;
    app.store.albums.delete(&of(albums.iter().map(|a| a.id.clone()).collect())).await?;
    let people = app.store.people.select(|p| p.owner_id == id);
    app.store.people.delete(&of(people.iter().map(|p| p.id.clone()).collect())).await?;
    let shared = app.store.albums.select(|a| a.members.contains_key(&id));
    app.store
        .albums
        .update(shared.iter().map(|a| a.id.as_str()), |a| a.members.remove(&id).is_some())
        .await?;
    app.store.users.delete(&[id]).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn start_scan(State(app): State<AppState>, _: Admin) -> StatusCode {
    tokio::spawn(async move { scan::scan_all(&app).await });
    StatusCode::ACCEPTED
}

async fn stats(State(app): State<AppState>, auth: Auth) -> Json<Stats> {
    Json(app.store.stats(&auth.user.id))
}

// Grids

async fn timeline(
    State(app): State<AppState>,
    auth: Auth,
    Query(filter): Query<Filter>,
) -> Result<Json<Vec<Bucket>>> {
    Ok(Json(buckets(&app.store.filtered(&auth.user.id, &filter)?)))
}

async fn timeline_month(
    State(app): State<AppState>,
    auth: Auth,
    Path(month): Path<String>,
    Query(filter): Query<Filter>,
) -> Result<Json<Vec<Tile>>> {
    let assets = app.store.filtered(&auth.user.id, &filter)?;
    Ok(Json(assets.iter().filter(|a| time::month(a.local_ms) == month).map(|a| tile(a)).collect()))
}

#[derive(Deserialize)]
struct Today {
    /// The clock on the client's wall.
    local_ms: i64,
}

async fn memories(State(app): State<AppState>, auth: Auth, Query(today): Query<Today>) -> Json<Vec<Memory>> {
    Json(app.store.memories(&auth.user.id, today.local_ms))
}

async fn cities(State(app): State<AppState>, auth: Auth) -> Json<Vec<City>> {
    Json(app.store.cities(&auth.user.id))
}

// Assets

async fn upload(
    State(app): State<AppState>,
    auth: Auth,
    Query(query): Query<UploadQuery>,
    request: Request,
) -> Result<Json<Uploaded>> {
    Ok(Json(ingest::upload(&app, &auth.user, query, request.into_body().into_data_stream()).await?))
}

async fn check(
    State(app): State<AppState>,
    auth: Auth,
    Json(request): Json<CheckRequest>,
) -> Result<Json<CheckResponse>> {
    limit(&request.sha256)?;
    limit(&request.origins)?;
    let sums: HashSet<&str> = strs(&request.sha256).collect();
    let origins: HashSet<&str> = strs(&request.origins).collect();
    let mut found = Vec::new();
    for asset in app.store.assets.select(|a| a.owner_id == auth.user.id && !a.missing) {
        if sums.contains(asset.sha256.as_str()) {
            found.push((asset.sha256.clone(), asset.id.clone()));
        }
        if let Some(origin) = asset.origin.as_ref().filter(|o| origins.contains(o.as_str())) {
            found.push((origin.clone(), asset.id.clone()));
        }
    }
    Ok(Json(CheckResponse { found }))
}

async fn asset(State(app): State<AppState>, auth: Auth, Path(id): Path<String>) -> Result<Json<Asset>> {
    let row = app.store.visible_asset(&auth.user.id, &id)?;
    Ok(Json(app.store.asset(&row, &auth.user.id)))
}

async fn patch_asset(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Json(patch): Json<AssetPatch>,
) -> Result<Json<Asset>> {
    app.store.own_asset(&auth.user.id, &id)?;
    if patch.rating.is_some_and(|r| r > 5) {
        return Err(Error::bad_request("A rating is from 0 to 5."));
    }
    let real = |angle: Option<f64>, most: f64| angle.is_none_or(|a| a.abs() <= most);
    if !real(patch.latitude, 90.0) || !real(patch.longitude, 180.0) {
        return Err(Error::bad_request("There is no such place."));
    }
    if let Some(video) = &patch.live_video_id {
        if *video == id {
            return Err(Error::bad_request("A photo cannot be its own video."));
        }
        app.store.own_asset(&auth.user.id, video)?;
        app.store
            .assets
            .update([video.as_str()], |a| {
                a.visibility = Visibility::Hidden;
                true
            })
            .await?;
    }
    app.store
        .assets
        .update([id.as_str()], |a| {
            let patch = patch.clone();
            a.description = patch.description.unwrap_or_else(|| a.description.clone());
            if let Some(rating) = patch.rating {
                a.rating = (rating > 0).then_some(rating);
            }
            if let Some(tags) = patch.tags {
                a.tags = clean_tags(tags);
            }
            a.favorite = patch.favorite.unwrap_or(a.favorite);
            a.visibility = patch.visibility.unwrap_or(a.visibility);
            a.taken_at = patch.taken_at.unwrap_or(a.taken_at);
            a.local_ms = patch.local_ms.unwrap_or(a.local_ms);
            a.latitude = patch.latitude.or(a.latitude);
            a.longitude = patch.longitude.or(a.longitude);
            a.place = patch.place.unwrap_or_else(|| a.place.clone());
            a.live_video_id = patch.live_video_id.or(a.live_video_id.take());
            a.origin = patch.origin.or(a.origin.take());
            true
        })
        .await?;
    let row = app.store.own_asset(&auth.user.id, &id)?;
    Ok(Json(app.store.asset(&row, &auth.user.id)))
}

fn clean_tags(tags: Vec<String>) -> Vec<String> {
    let mut clean: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag.trim().to_owned();
        if !tag.is_empty() && !clean.contains(&tag) {
            clean.push(tag);
        }
    }
    clean
}

async fn batch(State(app): State<AppState>, auth: Auth, Json(batch): Json<Batch>) -> Result<Json<Changed>> {
    limit(&batch.ids)?;
    let mut ids: Vec<String> = Vec::new();
    for asset in batch.ids.iter().filter_map(|id| app.store.assets.get(id)) {
        if asset.owner_id == auth.user.id {
            // The moving half goes along.
            ids.extend(asset.live_video_id.clone());
            ids.push(asset.id.clone());
        }
    }
    let now = now_ms();
    if batch.action == BatchAction::Delete {
        return Ok(Json(Changed { changed: delete_trashed(&app, &ids).await? }));
    }
    let change = |a: &mut AssetRow| match batch.action {
        BatchAction::Favorite => !std::mem::replace(&mut a.favorite, true),
        BatchAction::Unfavorite => std::mem::replace(&mut a.favorite, false),
        BatchAction::Archive if a.visibility == Visibility::Timeline => {
            a.visibility = Visibility::Archive;
            true
        }
        BatchAction::Unarchive if a.visibility == Visibility::Archive => {
            a.visibility = Visibility::Timeline;
            true
        }
        BatchAction::Trash if a.trashed_at.is_none() => {
            a.trashed_at = Some(now);
            true
        }
        BatchAction::Restore => a.trashed_at.take().is_some(),
        _ => false,
    };
    Ok(Json(Changed { changed: app.store.assets.update(strs(&ids), change).await? }))
}

async fn delete_trashed(app: &AppState, ids: &[String]) -> Result<usize> {
    let deletable = |a: &AssetRow| a.trashed_at.is_some() && matches!(a.location, Location::Photos { .. });
    let ids: Vec<String> =
        ids.iter().filter(|id| app.store.assets.get(id).is_some_and(|a| deletable(&a))).cloned().collect();
    scan::delete(app, &ids).await?;
    Ok(ids.len())
}

async fn empty_trash(State(app): State<AppState>, auth: Auth) -> Result<Json<Changed>> {
    let trash = app.store.assets.select(|a| a.owner_id == auth.user.id && a.trashed_at.is_some());
    let ids: Vec<String> = trash.iter().map(|a| a.id.clone()).collect();
    Ok(Json(Changed { changed: delete_trashed(&app, &ids).await? }))
}

async fn set_faces(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Json(set): Json<SetFaces>,
) -> Result<StatusCode> {
    app.store.own_asset(&auth.user.id, &id)?;
    limit(&set.faces.iter().filter_map(|f| f.person_id.clone()).collect::<Vec<_>>())?;
    for face in &set.faces {
        let inside = [face.x, face.y, face.width, face.height].iter().all(|v| (0.0..=1.0).contains(v));
        if !inside {
            return Err(Error::bad_request("A face's place is in fractions of the picture, from 0 to 1."));
        }
        if let Some(person) = &face.person_id {
            app.store.own_person(&auth.user.id, person)?;
        }
    }
    let faces: Vec<FaceRow> = set
        .faces
        .into_iter()
        .map(|f| FaceRow { person_id: f.person_id, x: f.x, y: f.y, width: f.width, height: f.height })
        .collect();
    app.store
        .assets
        .update([id.as_str()], |a| {
            a.faces.clone_from(&faces);
            true
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// Albums

async fn albums(State(app): State<AppState>, auth: Auth) -> Json<Vec<Album>> {
    let rows = app.store.albums.select(|a| a.can_see(&auth.user.id));
    let mut albums: Vec<Album> = rows.iter().map(|a| app.store.album(a, &auth.user.id)).collect();
    albums.sort_by(|a, b| (b.last_ms, &a.name).cmp(&(a.last_ms, &b.name)));
    Json(albums)
}

/// Those of `ids` a user may put into an album: their own, that can be seen on their own.
fn own(app: &AppState, user: &str, ids: Vec<String>) -> Vec<String> {
    let fits = |a: &AssetRow| a.owner_id == user && a.visibility != Visibility::Hidden;
    ids.into_iter().filter(|id| app.store.assets.get(id).is_some_and(|a| fits(&a))).collect()
}

fn album_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(Error::bad_request("An album's name has 1 to 200 characters."));
    }
    Ok(name.to_owned())
}

async fn add_album(
    State(app): State<AppState>,
    auth: Auth,
    Json(new): Json<NewAlbum>,
) -> Result<Json<Album>> {
    limit(&new.asset_ids)?;
    let user = &auth.user.id;
    let mut row = AlbumRow {
        id: random_id()?,
        owner_id: user.clone(),
        name: album_name(&new.name)?,
        description: new.description,
        cover_id: None,
        members: BTreeMap::new(),
        asset_ids: own(&app, user, new.asset_ids),
        origin: new.origin.clone(),
        created_at: now_ms(),
    };
    let mut seen = HashSet::new();
    row.asset_ids.retain(|id| seen.insert(id.clone()));
    let same = |a: &AlbumRow| a.owner_id == *user && a.origin.is_some() && a.origin == new.origin;
    let found = app.store.albums.insert(row.clone(), same).await?;
    Ok(Json(app.store.album(found.as_deref().unwrap_or(&row), user)))
}

async fn album(State(app): State<AppState>, auth: Auth, Path(id): Path<String>) -> Result<Json<Album>> {
    let row = app.store.visible_album(&auth.user.id, &id)?;
    Ok(Json(app.store.album(&row, &auth.user.id)))
}

fn own_album(app: &AppState, user: &str, id: &str) -> Result<()> {
    if app.store.visible_album(user, id)?.owner_id == user {
        Ok(())
    } else {
        Err(Error::forbidden("Only the album's owner can do that."))
    }
}

async fn patch_album(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Json(patch): Json<AlbumPatch>,
) -> Result<Json<Album>> {
    own_album(&app, &auth.user.id, &id)?;
    let name = patch.name.as_deref().map(album_name).transpose()?;
    app.store
        .albums
        .update([id.as_str()], |a| {
            a.name = name.clone().unwrap_or_else(|| a.name.clone());
            a.description = patch.description.clone().unwrap_or_else(|| a.description.clone());
            if let Some(cover) = patch.cover_id.as_ref().filter(|c| a.asset_ids.contains(c)) {
                a.cover_id = Some(cover.clone());
            }
            true
        })
        .await?;
    album(State(app), auth, Path(id)).await
}

async fn delete_album(State(app): State<AppState>, auth: Auth, Path(id): Path<String>) -> Result<StatusCode> {
    own_album(&app, &auth.user.id, &id)?;
    let links = app.store.links.select(|l| l.album_id == id);
    app.store.links.delete(&links.iter().map(|l| l.id.clone()).collect::<Vec<_>>()).await?;
    app.store.albums.delete(&[id]).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_to_album(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Json(ids): Json<Ids>,
) -> Result<Json<Changed>> {
    limit(&ids.ids)?;
    if !app.store.visible_album(&auth.user.id, &id)?.can_edit(&auth.user.id) {
        return Err(Error::forbidden("You can look at this album, but not change it."));
    }
    let ids = own(&app, &auth.user.id, ids.ids);
    let mut changed = 0;
    app.store
        .albums
        .update([id.as_str()], |a| {
            let mut there: HashSet<String> = a.asset_ids.iter().cloned().collect();
            let before = a.asset_ids.len();
            a.asset_ids.extend(ids.iter().filter(|id| there.insert((*id).clone())).cloned());
            changed = a.asset_ids.len() - before;
            changed > 0
        })
        .await?;
    Ok(Json(Changed { changed }))
}

async fn remove_from_album(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Json(ids): Json<Ids>,
) -> Result<Json<Changed>> {
    limit(&ids.ids)?;
    let row = app.store.visible_album(&auth.user.id, &id)?;
    if !row.can_edit(&auth.user.id) {
        return Err(Error::forbidden("You can look at this album, but not change it."));
    }
    // The owner removes anything, and others what is theirs.
    let mine = |id: &String| {
        row.owner_id == auth.user.id || app.store.assets.get(id).is_some_and(|a| a.owner_id == auth.user.id)
    };
    let gone: HashSet<String> = ids.ids.into_iter().filter(mine).collect();
    let mut changed = 0;
    app.store
        .albums
        .update([id.as_str()], |a| {
            let before = a.asset_ids.len();
            a.asset_ids.retain(|id| !gone.contains(id));
            changed = before - a.asset_ids.len();
            changed > 0
        })
        .await?;
    Ok(Json(Changed { changed }))
}

async fn set_member(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Json(set): Json<SetMember>,
) -> Result<Json<Album>> {
    // Anyone may leave.
    let leaving = set.role.is_none() && set.user_id == auth.user.id;
    if leaving {
        app.store.visible_album(&auth.user.id, &id)?;
    } else {
        own_album(&app, &auth.user.id, &id)?;
    }
    if app.store.users.get(&set.user_id).is_none() {
        return Err(Error::not_found());
    }
    app.store
        .albums
        .update([id.as_str()], |a| match set.role {
            Some(_) if set.user_id == a.owner_id => false,
            Some(role) => a.members.insert(set.user_id.clone(), role) != Some(role),
            None => {
                // And take their photos with them.
                let theirs =
                    |id: &String| app.store.assets.get(id).is_some_and(|x| x.owner_id == set.user_id);
                let left = a.members.remove(&set.user_id).is_some();
                if left {
                    a.asset_ids.retain(|id| !theirs(id));
                }
                left
            }
        })
        .await?;
    let row = app.store.albums.get(&id).ok_or_else(Error::not_found)?;
    Ok(Json(app.store.album(&row, &auth.user.id)))
}

// People

async fn people(State(app): State<AppState>, auth: Auth) -> Json<Vec<Person>> {
    Json(app.store.people_of(&auth.user.id))
}

async fn person(State(app): State<AppState>, auth: Auth, Path(id): Path<String>) -> Result<Json<Person>> {
    app.store.people_of(&auth.user.id).into_iter().find(|p| p.id == id).map(Json).ok_or_else(Error::not_found)
}

async fn add_person(
    State(app): State<AppState>,
    auth: Auth,
    Json(new): Json<NewPerson>,
) -> Result<Json<Person>> {
    let row = PersonRow {
        id: random_id()?,
        owner_id: auth.user.id.clone(),
        name: new.name.trim().chars().take(200).collect(),
        hidden: new.hidden,
        birth_date: new.birth_date,
        origin: new.origin.clone(),
    };
    let same = |p: &PersonRow| p.owner_id == auth.user.id && p.origin.is_some() && p.origin == new.origin;
    let id = app.store.people.insert(row.clone(), same).await?.map_or(row.id, |found| found.id.clone());
    person(State(app), auth, Path(id)).await
}

async fn patch_person(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Json(patch): Json<PersonPatch>,
) -> Result<Json<Person>> {
    app.store.own_person(&auth.user.id, &id)?;
    app.store
        .people
        .update([id.as_str()], |p| {
            if let Some(name) = &patch.name {
                p.name = name.trim().chars().take(200).collect();
            }
            p.hidden = patch.hidden.unwrap_or(p.hidden);
            true
        })
        .await?;
    person(State(app), auth, Path(id)).await
}

/// The others become this one.
async fn merge_people(
    State(app): State<AppState>,
    auth: Auth,
    Path(id): Path<String>,
    Json(others): Json<Ids>,
) -> Result<Json<Person>> {
    app.store.own_person(&auth.user.id, &id)?;
    limit(&others.ids)?;
    let mut merged = HashSet::new();
    for other in others.ids.into_iter().filter(|o| *o != id) {
        app.store.own_person(&auth.user.id, &other)?;
        merged.insert(other);
    }
    let is_merged = |f: &FaceRow| f.person_id.as_ref().is_some_and(|p| merged.contains(p));
    let assets = app.store.assets.select(|a| a.faces.iter().any(is_merged));
    app.store
        .assets
        .update(assets.iter().map(|a| a.id.as_str()), |a| {
            a.faces.iter_mut().filter(|f| is_merged(f)).for_each(|f| f.person_id = Some(id.clone()));
            true
        })
        .await?;
    app.store.people.delete(&merged.into_iter().collect::<Vec<_>>()).await?;
    person(State(app), auth, Path(id)).await
}
