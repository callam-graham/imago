//! Copies one person's Immich library to Imago: photos and videos, and what
//! has been said about them. It reads a backup of Immich, or Immich itself
//! while it runs, and changes neither. It can be stopped and started again:
//! what is finished is not done twice.

pub mod backup;
pub mod dump;
pub mod immich;

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, ensure};
use base64::Engine;
use futures_util::StreamExt;
use imago_client::Client;
use imago_protocol::time::parse_rfc3339;
use imago_protocol::{
    AlbumPatch, AssetPatch, BatchAction, CheckRequest, Face, MAX_BATCH, NewAlbum, NewPerson, Place, Role,
    SetFaces, SetMember, UploadQuery, Visibility,
};
use serde_json::json;
use sha1::{Digest, Sha1};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::backup::Backup;
use crate::immich::{Album, Asset, Face as ImmichFace, Immich, Person, User};

fn origin(immich_id: &str) -> String {
    format!("immich:{immich_id}")
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub found: usize,
    pub copied: usize,
    pub before: usize,
    pub albums: usize,
    pub people: usize,
    /// What did not come across, and why. Another run tries again.
    pub problems: Vec<String>,
}

/// Where a library comes from.
pub enum Source {
    Live(Immich),
    Backup(Box<Backup>),
}

impl Source {
    async fn me(&self) -> anyhow::Result<User> {
        match self {
            Self::Live(immich) => immich.me().await.context("signing in to Immich"),
            Self::Backup(backup) => Ok(backup.me().clone()),
        }
    }

    async fn list(&self) -> anyhow::Result<Vec<Asset>> {
        match self {
            Self::Live(immich) => list_live(immich).await,
            Self::Backup(backup) => Ok(backup.assets()),
        }
    }

    /// With what a list leaves out, tags among them.
    async fn asset(&self, asset: &Asset) -> anyhow::Result<Asset> {
        match self {
            Self::Live(immich) => immich.asset(&asset.id).await,
            Self::Backup(_) => Ok(asset.clone()),
        }
    }

    async fn albums(&self) -> anyhow::Result<Vec<Album>> {
        match self {
            Self::Live(immich) => immich.albums().await.context("listing Immich's albums"),
            Self::Backup(backup) => Ok(backup.albums()),
        }
    }

    /// The identifiers of what is in an album, as far as this person can see it.
    async fn inside(&self, album: &Album) -> anyhow::Result<Vec<String>> {
        let immich = match self {
            Self::Live(immich) => immich,
            Self::Backup(backup) => return Ok(backup.inside(&album.id)),
        };
        let mut query = json!({ "albumIds": [album.id], "size": 1000 });
        let mut inside = Vec::new();
        for visibility in ["timeline", "archive"] {
            query["visibility"] = json!(visibility);
            inside.extend(immich.search(&query).await?.into_iter().map(|a| a.id));
        }
        Ok(inside)
    }

    async fn faces(&self, asset: &str) -> anyhow::Result<Vec<ImmichFace>> {
        match self {
            Self::Live(immich) => immich.faces(asset).await,
            Self::Backup(backup) => Ok(backup.faces(asset)),
        }
    }

    /// The original, and its SHA-1 as Immich writes it.
    async fn original(&self, asset: &Asset) -> anyhow::Result<(tokio::fs::File, String)> {
        let mut sha1 = Sha1::new();
        let mut file = match self {
            Self::Live(immich) => {
                let mut file = tokio::fs::File::from_std(tempfile::tempfile()?);
                let mut response = immich.original(&asset.id).await?;
                while let Some(chunk) = response.chunk().await.context("downloading from Immich")? {
                    sha1.update(&chunk);
                    file.write_all(&chunk).await?;
                }
                file.flush().await?;
                file
            }
            Self::Backup(backup) => {
                let path = backup.original(&asset.id)?;
                let mut file = tokio::fs::File::open(&path)
                    .await
                    .with_context(|| format!("opening {}", path.display()))?;
                let mut buffer = vec![0; 1 << 18];
                loop {
                    let read = file
                        .read(&mut buffer)
                        .await
                        .with_context(|| format!("reading {}", path.display()))?;
                    if read == 0 {
                        break;
                    }
                    sha1.update(&buffer[..read]);
                }
                file
            }
        };
        file.rewind().await?;
        Ok((file, base64::engine::general_purpose::STANDARD.encode(sha1.finalize())))
    }
}

/// Everything in the library, without what is behind Immich's PIN.
async fn list_live(immich: &Immich) -> anyhow::Result<Vec<Asset>> {
    let mut assets: BTreeMap<String, Asset> = BTreeMap::new();
    for visibility in ["hidden", "timeline", "archive"] {
        for deleted in [false, true] {
            let mut query = json!({
                "visibility": visibility, "withExif": true, "withPeople": true, "size": 1000,
            });
            if deleted {
                // On its own, this would not find it in every version.
                query["withDeleted"] = json!(true);
                query["trashedAfter"] = json!("1970-01-01T00:00:00.000Z");
            }
            for mut asset in immich.search(&query).await.context("listing Immich's assets")? {
                asset.visibility = visibility.to_owned();
                asset.is_trashed |= deleted;
                assets.insert(asset.id.clone(), asset);
            }
        }
    }
    Ok(assets.into_values().collect())
}

pub struct Import {
    pub from: Source,
    pub imago: Client,
    /// Files on their way at the same time.
    pub parallel: usize,
    people: Mutex<HashMap<String, String>>,
}

impl Import {
    pub fn new(from: Source, imago: Client, parallel: usize) -> Self {
        Self { from, imago, parallel: parallel.max(1), people: Mutex::default() }
    }

    /// Which of these are done, as pairs of Immich's and Imago's identifiers.
    async fn done(&self, assets: &[Asset]) -> anyhow::Result<HashMap<String, String>> {
        let mut done = HashMap::new();
        for batch in assets.chunks(MAX_BATCH) {
            let request =
                CheckRequest { origins: batch.iter().map(|a| origin(&a.id)).collect(), ..Default::default() };
            for (origin, id) in self.imago.check(&request).await?.found {
                done.insert(origin.trim_start_matches("immich:").to_owned(), id);
            }
        }
        Ok(done)
    }

    pub async fn run(&self, dry_run: bool) -> anyhow::Result<Report> {
        let me = self.from.me().await?;
        let assets = self.from.list().await?;
        let mut ids = self.done(&assets).await.context("asking Imago what it has")?;
        let mut report = Report { found: assets.len(), before: ids.len(), ..Default::default() };
        let albums = self.from.albums().await?;
        tracing::info!(
            "{} assets and {} albums in Immich; {} are here already",
            assets.len(),
            albums.len(),
            ids.len()
        );
        if let Source::Backup(backup) = &self.from {
            if backup.locked > 0 {
                report.problems.push(format!("{} in Immich's locked folder", backup.locked));
            }
            if dry_run {
                for asset in assets.iter().filter(|a| !ids.contains_key(&a.id)) {
                    if let Err(e) = backup.original(&asset.id) {
                        report.problems.push(format!("{} ({}): {e:#}", asset.original_file_name, asset.id));
                    }
                }
            }
        }
        if dry_run {
            return Ok(report);
        }

        // The moving halves of live photos first, for the photos to refer to.
        let halves: HashSet<String> = assets.iter().filter_map(|a| a.live_photo_video_id.clone()).collect();
        let (first, second): (Vec<Asset>, Vec<Asset>) =
            assets.into_iter().filter(|a| !ids.contains_key(&a.id)).partition(|a| halves.contains(&a.id));
        let total = first.len() + second.len();
        for part in [first, second] {
            let known = &ids;
            let mut copies = futures_util::stream::iter(part)
                .map(|asset| async move { (self.copy(&asset, known).await, asset) })
                .buffer_unordered(self.parallel);
            let mut copied = Vec::new();
            while let Some((result, asset)) = copies.next().await {
                match result {
                    Ok(id) => {
                        report.copied += 1;
                        copied.push((asset.id, id));
                        if report.copied.is_multiple_of(100) {
                            tracing::info!("{} of {total}", report.copied);
                        }
                    }
                    Err(e) => {
                        let problem = format!("{} ({}): {e:#}", asset.original_file_name, asset.id);
                        tracing::warn!("{problem}");
                        report.problems.push(problem);
                    }
                }
            }
            drop(copies);
            ids.extend(copied);
        }
        for album in &albums {
            match self.album(album, &me.id, &ids, &mut report.problems).await {
                Ok(()) => report.albums += 1,
                Err(e) => report.problems.push(format!("the album {:?}: {e:#}", album.album_name)),
            }
        }
        report.people = self.people.lock().await.len();
        Ok(report)
    }

    /// Imago's identifier of a copy that is complete.
    async fn copy(&self, asset: &Asset, done: &HashMap<String, String>) -> anyhow::Result<String> {
        ensure!(!asset.is_offline, "Immich says that the original is not there");
        let full = self.from.asset(asset).await?;

        let id = self.transfer(asset).await?;
        if !full.people.is_empty() || !asset.people.is_empty() {
            self.faces(asset, &id).await.context("faces")?;
        }
        let live = match &asset.live_photo_video_id {
            Some(video) => Some(done.get(video).context("its video has not been copied")?.clone()),
            None => None,
        };
        if asset.is_trashed {
            self.imago.batch(vec![id.clone()], BatchAction::Trash).await?;
        }
        let mut patch = patch(asset, &full);
        (patch.live_video_id, patch.origin) = (live, Some(origin(&asset.id)));
        self.imago.patch_asset(&id, &patch).await?;
        Ok(id)
    }

    async fn transfer(&self, asset: &Asset) -> anyhow::Result<String> {
        let (mut file, found) = self.from.original(asset).await?;
        // For its external libraries, Immich has a checksum of the path and not of the file.
        if found != asset.checksum && asset.library_id.is_none() {
            // Copied all the same: a damaged photo is better than none.
            tracing::warn!(
                "{} ({}) is not the file that Immich was given: its checksum differs",
                asset.original_file_name,
                asset.id
            );
        }
        let sha256 = imago_client::sha256(&mut file).await?;
        file.rewind().await?;
        let query = UploadQuery {
            name: asset.original_file_name.clone(),
            modified_at: parse_rfc3339(&asset.file_modified_at).map(|t| t.0),
            offset_ms: None,
            sha256: Some(sha256),
        };
        Ok(self.imago.upload(file, &query).await?.id)
    }

    async fn person(&self, person: &Person) -> anyhow::Result<String> {
        // Held while asking, so that nobody is made twice.
        let mut people = self.people.lock().await;
        if let Some(id) = people.get(&person.id) {
            return Ok(id.clone());
        }
        let new = NewPerson {
            name: person.name.clone(),
            hidden: person.is_hidden,
            birth_date: person.birth_date.clone(),
            origin: Some(origin(&person.id)),
        };
        let id = self.imago.add_person(&new).await?.id;
        people.insert(person.id.clone(), id.clone());
        Ok(id)
    }

    async fn faces(&self, asset: &Asset, id: &str) -> anyhow::Result<()> {
        let mut faces = Vec::new();
        for face in self.from.faces(&asset.id).await? {
            if !(face.image_width > 0.0 && face.image_height > 0.0) {
                continue;
            }
            let part = |v: f32, whole: f32| (v / whole).clamp(0.0, 1.0);
            let (x, y) =
                (part(face.bounding_box_x1, face.image_width), part(face.bounding_box_y1, face.image_height));
            let person_id = match &face.person {
                Some(person) => Some(self.person(person).await?),
                None => None,
            };
            faces.push(Face {
                person_id,
                x,
                y,
                width: (part(face.bounding_box_x2, face.image_width) - x).max(0.0),
                height: (part(face.bounding_box_y2, face.image_height) - y).max(0.0),
            });
        }
        Ok(self.imago.set_faces(id, &SetFaces { faces }).await?)
    }

    async fn album(
        &self,
        album: &Album,
        me: &str,
        ids: &HashMap<String, String>,
        problems: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let owner = album
            .owner_id
            .clone()
            .or_else(|| album.album_users.iter().find(|u| u.role == "owner").map(|u| u.user.id.clone()));
        let mine = owner.is_none_or(|o| o == me);
        let origin = Some(origin(&album.id));
        let here = self.imago.albums().await?.into_iter().find(|a| a.origin == origin);
        let here = match here {
            Some(here) => here,
            None if mine => {
                let new = NewAlbum {
                    name: if album.album_name.trim().is_empty() {
                        "Untitled".into()
                    } else {
                        album.album_name.clone()
                    },
                    description: album.description.clone(),
                    origin,
                    ..Default::default()
                };
                self.imago.add_album(&new).await?
            }
            None => {
                problems.push(format!(
                    "the album {:?} belongs to someone else: import theirs first, then this library again",
                    album.album_name
                ));
                return Ok(());
            }
        };
        let inside: Vec<String> =
            self.from.inside(album).await?.iter().filter_map(|id| ids.get(id).cloned()).collect();
        // What others have put in is theirs to import.
        if here.can_edit {
            for batch in inside.chunks(MAX_BATCH) {
                self.imago.add_to_album(&here.id, batch.to_vec()).await?;
            }
        }
        if !mine {
            return Ok(());
        }
        if let Some(cover) = album.album_thumbnail_asset_id.as_ref().and_then(|id| ids.get(id)) {
            let patch = AlbumPatch { cover_id: Some(cover.clone()), ..Default::default() };
            self.imago.patch_album(&here.id, &patch).await?;
        }
        let users = self.imago.users().await?;
        for member in album.album_users.iter().filter(|u| u.user.id != me && u.role != "owner") {
            let name = member.user.name.trim().to_lowercase();
            match users.iter().find(|u| u.name.to_lowercase() == name) {
                Some(user) => {
                    let role = if member.role == "editor" { Role::Editor } else { Role::Viewer };
                    let member = SetMember { user_id: user.id.clone(), role: Some(role) };
                    self.imago.set_member(&here.id, &member).await?;
                }
                None => problems.push(format!(
                    "the album {:?} is not shared with {:?}: Imago has no user of that name",
                    album.album_name, member.user.name
                )),
            }
        }
        Ok(())
    }
}

fn patch(listed: &Asset, full: &Asset) -> AssetPatch {
    let exif = &full.exif_info;
    let some = |text: &Option<String>| text.clone().filter(|t| !t.is_empty());
    let place = Place { city: some(&exif.city), state: some(&exif.state), country: some(&exif.country) };
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "checked to be from 1 to 5")]
    let rating = exif.rating.filter(|r| (1.0..=5.0).contains(r)).map(|r| r as u8);
    AssetPatch {
        description: some(&exif.description),
        rating,
        tags: Some(full.tags.iter().map(|t| t.value.clone()).collect())
            .filter(|t: &Vec<String>| !t.is_empty()),
        favorite: Some(listed.is_favorite),
        visibility: match listed.visibility.as_str() {
            "archive" => Some(Visibility::Archive),
            "hidden" => Some(Visibility::Hidden),
            _ if listed.is_archived => Some(Visibility::Archive),
            _ => None,
        },
        taken_at: parse_rfc3339(&listed.file_created_at).map(|t| t.0),
        // It says Z, and means the clock on the wall.
        local_ms: parse_rfc3339(&listed.local_date_time).map(|t| t.1),
        latitude: exif.latitude,
        longitude: exif.longitude,
        place: Some(place).filter(|p| *p != Place::default()),
        live_video_id: None,
        origin: None,
    }
}
