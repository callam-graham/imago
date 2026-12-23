//! What the server and its clients say to each other. No I/O, and only serde,
//! so that it builds for WebAssembly and Android too.
//!
//! Times are milliseconds since 1970. `*_at` is an instant; `local_ms` is what
//! the clock on the wall said where the photo was taken, as if it were UTC,
//! and is what the timeline is sorted and divided by.

pub mod time;

use serde::{Deserialize, Serialize};

/// Ids in one request, at most.
pub const MAX_BATCH: usize = 1000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    /// What to call this device in the list of sessions.
    #[serde(default)]
    pub device: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoginResponse {
    pub user: User,
    /// For `Authorization: Bearer`. Browsers use the cookie instead.
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub name: String,
    pub admin: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewUser {
    pub name: String,
    pub password: String,
    #[serde(default)]
    pub admin: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PasswordChange {
    pub current: String,
    pub new: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    #[default]
    Photo,
    Video,
}

/// Where an asset is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    #[default]
    Timeline,
    Archive,
    /// The moving half of a live photo: reached through the photo only.
    Hidden,
}

/// Whether the previews have been made.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewState {
    #[default]
    Pending,
    Ready,
    /// There will be none, and why.
    Failed(String),
}

/// As much of an asset as a grid needs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tile {
    pub id: String,
    pub kind: AssetKind,
    pub local_ms: i64,
    /// Width divided by height, the right way up.
    pub ratio: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub favorite: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live: bool,
    /// The average colour, `rrggbb`, to show until the thumbnail is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// There is a thumbnail to ask for.
    pub ready: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub f_number: Option<f64>,
    /// In seconds, as cameras write it: `1/250`.
    pub exposure: Option<String>,
    pub iso: Option<u32>,
    pub focal_length: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub city: Option<String>,
    pub state: Option<String>,
    pub country: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub id: String,
    pub owner_id: String,
    pub kind: AssetKind,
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
    /// The moving half of a live photo.
    pub live_video_id: Option<String>,
    pub preview: PreviewState,
    /// In a directory the server only reads.
    pub external: bool,
    pub people: Vec<PersonRef>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersonRef {
    pub id: String,
    pub name: String,
}

/// Changes to one asset. What is absent stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 0 removes the rating.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Visibility>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taken_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_video_id: Option<String>,
    /// Where a program that imports got it. It sets this last, and later asks
    /// [`CheckRequest`] for it, to know what it need not do again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchAction {
    Favorite,
    Unfavorite,
    Archive,
    Unarchive,
    Trash,
    Restore,
    /// For good. Only what is in the trash.
    Delete,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    pub ids: Vec<String>,
    pub action: BatchAction,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Changed {
    pub changed: usize,
}

/// The query of an upload; the body is the file itself.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UploadQuery {
    pub name: String,
    /// The file's modification time, for files that do not say when they were taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<i64>,
    /// How far the clock there is ahead of UTC, for files that do not say it either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_ms: Option<i64>,
    /// If given, the upload is refused unless it matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Uploaded {
    pub id: String,
    /// It was there already.
    pub duplicate: bool,
}

/// Which of these files (by SHA-256) or origins does the server have?
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CheckRequest {
    pub sha256: Vec<String>,
    pub origins: Vec<String>,
}

/// Pairs of what was asked for and the asset's id.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckResponse {
    pub found: Vec<(String, String)>,
}

/// What to show in a grid. Conditions add up; none is the timeline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    /// Every word has to be somewhere in the metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub favorites: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub videos: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub trashed: bool,
}

/// A month of a grid, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bucket {
    /// `2026-12`
    pub month: String,
    pub count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Viewer,
    /// May add and remove photos too.
    Editor,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub user: User,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Album {
    pub id: String,
    pub name: String,
    pub description: String,
    pub owner: User,
    pub members: Vec<Member>,
    pub cover_id: Option<String>,
    pub count: usize,
    pub first_ms: Option<i64>,
    pub last_ms: Option<i64>,
    /// Whether the one who asks may add and remove photos.
    pub can_edit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewAlbum {
    pub name: String,
    pub description: String,
    pub asset_ids: Vec<String>,
    /// As in [`AssetPatch`]. A second album from one origin is the first again.
    pub origin: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlbumPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    pub cover_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ids {
    pub ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetMember {
    pub user_id: String,
    /// None removes them.
    pub role: Option<Role>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub hidden: bool,
    pub count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewPerson {
    pub name: String,
    pub hidden: bool,
    /// `2001-02-28`
    pub birth_date: Option<String>,
    pub origin: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonPatch {
    pub name: Option<String>,
    pub hidden: Option<bool>,
}

/// A face, with its place as fractions of the picture's width and height.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Face {
    pub person_id: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetFaces {
    pub faces: Vec<Face>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct City {
    pub name: String,
    pub count: usize,
    pub cover_id: String,
}

/// This day, some years ago.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub years_ago: i64,
    pub tiles: Vec<Tile>,
}

/// A link that shows an album to anyone who has it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShareLink {
    pub id: String,
    /// The secret part of the address, `/s/KEY`.
    pub key: String,
    pub album_id: String,
    pub expires_at: Option<i64>,
    pub originals: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewShareLink {
    pub album_id: String,
    pub expires_at: Option<i64>,
    /// Allow downloading the originals, which say where they were taken.
    pub originals: bool,
}

/// What someone with a link sees.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedAlbum {
    pub name: String,
    pub description: String,
    pub originals: bool,
    pub tiles: Vec<Tile>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub photos: usize,
    pub videos: usize,
    pub bytes: u64,
    /// Waiting for previews.
    pub pending: usize,
    pub failed: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tile_is_small() {
        let tile = Tile {
            id: "a".into(),
            kind: AssetKind::Photo,
            local_ms: 0,
            ratio: 1.5,
            duration_ms: None,
            favorite: false,
            live: false,
            color: None,
            ready: true,
        };
        let text = serde_json::to_string(&tile).unwrap();
        assert_eq!(text, r#"{"id":"a","kind":"photo","local_ms":0,"ratio":1.5,"ready":true}"#);
        assert_eq!(serde_json::from_str::<Tile>(&text).unwrap(), tile);
    }

    #[test]
    fn an_empty_patch_changes_nothing() {
        assert_eq!(serde_json::from_str::<AssetPatch>("{}").unwrap(), AssetPatch::default());
    }
}
