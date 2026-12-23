//! Immich's own backup: its media directory, and a dump of its database. Neither
//! Immich nor PostgreSQL has to run.
//!
//! What a table or a column is called has changed over the years. What is there
//! decides how it is read, and not the version, which old dumps do not say.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, bail, ensure};
use base64::Engine;
use imago_protocol::time::{Civil, parse_rfc3339};

use crate::dump::{self, Row, Table};
use crate::immich::{Album, AlbumUser, Asset, Exif, Face, Person, Tag, User};

/// Each with its name before Immich 1.136.
const TABLES: [[&str; 2]; 10] = [
    ["user", "users"],
    ["asset", "assets"],
    ["asset_exif", "exif"],
    ["asset_face", "asset_faces"],
    ["person", "person"],
    ["album", "albums"],
    ["album_asset", "albums_assets_assets"],
    ["album_user", "albums_shared_users_users"],
    ["tag", "tags"],
    ["tag_asset", "tag_asset"],
];

/// An external library's directory: as Immich knew it, and where it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct External {
    pub was: PathBuf,
    pub is: PathBuf,
}

impl FromStr for External {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s.split_once('=') {
            Some((was, is)) if !was.is_empty() && !is.is_empty() => {
                Ok(Self { was: was.into(), is: is.into() })
            }
            _ => Err("expected IMMICH_DIR=DIR".into()),
        }
    }
}

#[derive(Debug, Default)]
pub struct Backup {
    dir: PathBuf,
    external: Vec<External>,
    me: User,
    assets: Vec<Asset>,
    /// Where Immich says the originals are.
    paths: HashMap<String, PathBuf>,
    albums: Vec<Album>,
    inside: HashMap<String, Vec<String>>,
    faces: HashMap<String, Vec<Face>>,
    /// In the locked folder, and left there.
    pub locked: usize,
}

/// The newest dump that Immich has put into its media directory.
pub fn newest_dump(dir: &Path) -> anyhow::Result<PathBuf> {
    let backups = dir.join("backups");
    let list = std::fs::read_dir(&backups).with_context(|| {
        format!("looking for a dump in {}; --dump names one elsewhere", backups.display())
    })?;
    let mut dumps = Vec::new();
    for entry in list {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.starts_with("immich-db-backup-") && (name.ends_with(".sql.gz") || name.ends_with(".sql")) {
            dumps.push(name);
        }
    }
    // The names have the time in them, and those of old versions, in milliseconds, sort first.
    let newest = dumps.into_iter().max();
    Ok(backups.join(newest.with_context(|| {
        format!("there is no dump called immich-db-backup-… in {}; --dump names another", backups.display())
    })?))
}

/// PostgreSQL's `2023-06-30 22:30:00.5+00` as Immich's interface writes it. The offset is
/// that of whoever made the dump, and says nothing.
fn time(text: Option<&str>) -> String {
    let Some((date, clock)) = text.and_then(|t| t.split_once(' ')) else { return String::new() };
    let sign = clock.rfind(['+', '-']);
    let (clock, offset) = sign.map_or((clock, "+00"), |at| clock.split_at(at));
    let minutes = if offset.contains(':') { "" } else { ":00" };
    match parse_rfc3339(&format!("{date}T{clock}{offset}{minutes}")) {
        Some((ms, _)) => {
            let c = Civil::from_ms(ms);
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
                c.year,
                c.month,
                c.day,
                c.hour,
                c.minute,
                c.second,
                ms.rem_euclid(1000)
            )
        }
        None => String::new(),
    }
}

/// `\x0aff…` as the interface writes a checksum.
fn checksum(text: Option<&str>) -> String {
    let digits = text.and_then(|t| t.strip_prefix("\\x")).unwrap_or_default().as_bytes();
    let byte = |pair: &[u8]| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok();
    let bytes: Vec<u8> = digits.chunks(2).filter_map(byte).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn either<'a>(row: &Row<'a>, columns: [&str; 2]) -> Option<&'a str> {
    row.get(columns[0]).or_else(|| row.get(columns[1]))
}

fn visibility(row: &Row) -> &'static str {
    match row.get("visibility") {
        Some("archive") => "archive",
        Some("hidden") => "hidden",
        Some("locked") => "locked",
        Some(_) => "timeline",
        // Until 1.133.
        None if row.is("isArchived") => "archive",
        None if row.get("isVisible") == Some("f") => "hidden",
        None => "timeline",
    }
}

fn asset(row: &Row) -> Asset {
    let offline = row.is("isOffline");
    Asset {
        id: row.text("id"),
        checksum: checksum(row.get("checksum")),
        // Without one, the checksum has to be the file's.
        library_id: row
            .get("libraryId")
            .map(str::to_owned)
            .or_else(|| row.is("isExternal").then(|| "external".to_owned())),
        original_file_name: row.text("originalFileName"),
        file_created_at: time(row.get("fileCreatedAt")),
        file_modified_at: time(row.get("fileModifiedAt")),
        local_date_time: time(row.get("localDateTime")),
        is_favorite: row.is("isFavorite"),
        // Some versions put what they could not find into the trash.
        is_trashed: row.get("deletedAt").is_some() && !offline,
        // Whether it is there now is seen when it is read.
        is_offline: false,
        visibility: visibility(row).to_owned(),
        live_photo_video_id: row.get("livePhotoVideoId").map(str::to_owned),
        ..Default::default()
    }
}

fn exif(row: &Row) -> Exif {
    let text = |column| row.get(column).map(str::to_owned);
    Exif {
        description: text("description"),
        rating: row.number("rating"),
        latitude: row.number("latitude"),
        longitude: row.number("longitude"),
        city: text("city"),
        state: text("state"),
        country: text("country"),
    }
}

/// Whom `wanted` means, by name or address. With nobody asked for, the only one there is.
fn choose(users: &[(User, String)], wanted: Option<&str>) -> anyhow::Result<User> {
    let list =
        || users.iter().map(|(u, email)| format!("{} ({email})", u.name)).collect::<Vec<_>>().join(", ");
    let Some(wanted) = wanted else {
        ensure!(
            users.len() == 1,
            "the backup has several people, so --immich-user has to name one: {}",
            list()
        );
        return Ok(users[0].0.clone());
    };
    let is = |a: &str| a.trim().to_lowercase() == wanted.trim().to_lowercase();
    let found: Vec<_> = users.iter().filter(|(u, email)| is(email) || is(&u.name)).collect();
    match found.as_slice() {
        [(user, _)] => Ok(user.clone()),
        [] => bail!("the backup has nobody called {wanted:?}, only {}", list()),
        _ => bail!("the backup has several people called {wanted:?}; use an address: {}", list()),
    }
}

impl Backup {
    /// What `user` has in the backup. `dir` is the media directory, Immich's `UPLOAD_LOCATION`.
    pub fn open(
        dir: &Path,
        dump: &Path,
        user: Option<&str>,
        external: Vec<External>,
    ) -> anyhow::Result<Self> {
        let mut tables = dump::read(dump, TABLES.as_flattened())?;
        let [users, assets, exifs, faces, people, albums, album_assets, album_users, tags, tag_assets] =
            TABLES.map(|[now, before]| tables.remove(now).or_else(|| tables.remove(before)));
        let needed = "is not a whole dump of Immich's database: there is no table of";
        let users = users.with_context(|| format!("{} {needed} users", dump.display()))?;
        let assets = assets.with_context(|| format!("{} {needed} assets", dump.display()))?;
        let [exifs, faces, people, albums, album_assets, album_users, tags, tag_assets]: [Table; 8] =
            [exifs, faces, people, albums, album_assets, album_users, tags, tag_assets]
                .map(Option::unwrap_or_default);

        let users: Vec<(User, String)> = users
            .rows()
            .map(|r| (User { id: r.text("id"), name: r.text("name") }, r.text("email")))
            .collect();
        let me = choose(&users, user)?;
        let mut backup = Self { dir: dir.to_owned(), external, ..Default::default() };

        for row in assets.rows() {
            if row.get("ownerId") != Some(&me.id) || row.get("status") == Some("deleted") {
                continue;
            }
            let asset = asset(&row);
            if asset.visibility == "locked" {
                backup.locked += 1;
                continue;
            }
            backup.paths.insert(asset.id.clone(), row.text("originalPath").into());
            backup.assets.push(asset);
        }

        let mut exifs: HashMap<&str, Exif> =
            exifs.rows().filter_map(|r| Some((r.get("assetId")?, exif(&r)))).collect();
        // Until 1.113 they had a name only.
        let tags: HashMap<&str, &str> =
            tags.rows().filter_map(|r| Some((r.get("id")?, either(&r, ["value", "name"])?))).collect();
        let mut tagged: HashMap<&str, Vec<Tag>> = HashMap::new();
        for row in tag_assets.rows() {
            let (asset, tag) = (either(&row, ["assetId", "assetsId"]), either(&row, ["tagId", "tagsId"]));
            if let (Some(asset), Some(tag)) = (asset, tag.and_then(|t| tags.get(t))) {
                tagged.entry(asset).or_default().push(Tag { value: (*tag).to_owned() });
            }
        }
        // From 3.2 several people's libraries can have one person, each under a name of their own.
        let people: HashMap<&str, Person> = people
            .rows()
            .filter(|r| r.get("ownerId") == Some(&me.id))
            .filter_map(|r| {
                let id = either(&r, ["personGroupId", "id"])?;
                let birth_date = r.get("birthDate").map(str::to_owned);
                Some((
                    id,
                    Person { id: id.into(), name: r.text("name"), birth_date, is_hidden: r.is("isHidden") },
                ))
            })
            .collect();
        for row in faces.rows() {
            let (Some(asset), None) = (row.get("assetId"), row.get("deletedAt")) else { continue };
            if !backup.paths.contains_key(asset) || row.get("isVisible") == Some("f") {
                continue;
            }
            let side = |column| row.number(column).unwrap_or(0.0);
            backup.faces.entry(asset.to_owned()).or_default().push(Face {
                image_width: side("imageWidth"),
                image_height: side("imageHeight"),
                bounding_box_x1: side("boundingBoxX1"),
                bounding_box_x2: side("boundingBoxX2"),
                bounding_box_y1: side("boundingBoxY1"),
                bounding_box_y2: side("boundingBoxY2"),
                person: either(&row, ["personGroupId", "personId"]).and_then(|p| people.get(p)).cloned(),
            });
        }
        for asset in &mut backup.assets {
            asset.exif_info = exifs.remove(asset.id.as_str()).unwrap_or_default();
            asset.tags = tagged.remove(asset.id.as_str()).unwrap_or_default();
            let faces = backup.faces.get(&asset.id).into_iter().flatten();
            asset.people = faces.filter_map(|f| f.person.clone()).collect();
        }

        backup.read_albums(&me, &users, [&albums, &album_users, &album_assets]);
        backup.me = me;
        backup.forget_lost_motion();
        Ok(backup)
    }

    fn read_albums(&mut self, me: &User, users: &[(User, String)], [albums, members, inside]: [&Table; 3]) {
        let names: HashMap<&str, &User> = users.iter().map(|(u, _)| (u.id.as_str(), u)).collect();
        let mut shared: HashMap<&str, Vec<AlbumUser>> = HashMap::new();
        for row in members.rows() {
            let (album, user) = (either(&row, ["albumId", "albumsId"]), either(&row, ["userId", "usersId"]));
            if let (Some(album), Some(user)) = (album, user.and_then(|u| names.get(u))) {
                let member = AlbumUser { role: row.text("role"), user: (*user).clone() };
                shared.entry(album).or_default().push(member);
            }
        }
        for row in albums.rows().filter(|r| r.get("deletedAt").is_none()) {
            let id = row.text("id");
            let album_users = shared.remove(id.as_str()).unwrap_or_default();
            // From 3.0 the owner is one of the users.
            let owner_id = row
                .get("ownerId")
                .or_else(|| album_users.iter().find(|u| u.role == "owner").map(|u| u.user.id.as_str()))
                .map(str::to_owned);
            if owner_id.as_ref() != Some(&me.id) && !album_users.iter().any(|u| u.user.id == me.id) {
                continue;
            }
            self.albums.push(Album {
                id,
                album_name: row.text("albumName"),
                description: row.text("description"),
                album_thumbnail_asset_id: row.get("albumThumbnailAssetId").map(str::to_owned),
                owner_id,
                album_users,
                ..Default::default()
            });
        }
        let seen: HashSet<&str> = self.albums.iter().map(|a| a.id.as_str()).collect();
        for row in inside.rows() {
            let (album, asset) =
                (either(&row, ["albumId", "albumsId"]), either(&row, ["assetId", "assetsId"]));
            if let (Some(album), Some(asset)) = (album.filter(|a| seen.contains(a)), asset) {
                self.inside.entry(album.to_owned()).or_default().push(asset.to_owned());
            }
        }
    }

    /// Immich takes the video out of a motion photo and puts it among the files that it
    /// can make again, which not every backup has. It is still inside the photo.
    fn forget_lost_motion(&mut self) {
        let made =
            |id: &str| self.paths.get(id).is_some_and(|p| p.iter().any(|part| part == "encoded-video"));
        let halves = self.assets.iter().filter_map(|a| a.live_photo_video_id.clone());
        let lost: HashSet<String> = halves.filter(|id| made(id) && self.original(id).is_err()).collect();
        if !lost.is_empty() {
            tracing::warn!(
                "the backup lacks the videos of {} motion photos, which come as photos",
                lost.len()
            );
        }
        self.assets.retain(|a| !lost.contains(&a.id));
        for asset in &mut self.assets {
            asset.live_photo_video_id.take_if(|id| lost.contains(id));
        }
    }

    pub fn me(&self) -> &User {
        &self.me
    }

    pub fn assets(&self) -> Vec<Asset> {
        self.assets.clone()
    }

    pub fn albums(&self) -> Vec<Album> {
        self.albums.clone()
    }

    pub fn inside(&self, album: &str) -> Vec<String> {
        self.inside.get(album).cloned().unwrap_or_default()
    }

    pub fn faces(&self, asset: &str) -> Vec<Face> {
        self.faces.get(asset).cloned().unwrap_or_default()
    }

    /// Where an original is now.
    pub fn original(&self, asset: &str) -> anyhow::Result<PathBuf> {
        let was = self.paths.get(asset).context("it is not in the backup")?;
        ensure!(!was.components().any(|c| c == Component::ParentDir), "its path is {}", was.display());
        for external in &self.external {
            if let Ok(rest) = was.strip_prefix(&external.was) {
                let path = external.is.join(rest);
                ensure!(path.is_file(), "its original is not at {}", path.display());
                return Ok(path);
            }
        }
        // Before these come /data, /usr/src/app/upload, upload, or what someone chose.
        let parts: Vec<_> = was.components().collect();
        for (n, part) in parts.iter().enumerate() {
            if ["upload", "library", "encoded-video"].iter().any(|dir| part.as_os_str() == *dir) {
                let path = self.dir.join(parts[n..].iter().collect::<PathBuf>());
                if path.is_file() {
                    return Ok(path);
                }
            }
        }
        bail!("its original, {}, is not in the backup", was.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(time(Some("2023-06-30 22:30:00+00")), "2023-06-30T22:30:00.000Z");
        assert_eq!(time(Some("2023-07-01 08:30:00.25+10")), "2023-06-30T22:30:00.250Z");
        assert_eq!(time(Some("2023-06-30 19:00:00-03:30")), "2023-06-30T22:30:00.000Z");
        assert_eq!((time(None), time(Some("infinity"))), (String::new(), String::new()));
    }

    #[test]
    fn who() {
        let user = |name: &str| (User { id: name.into(), name: name.into() }, format!("{name}@example.org"));
        let (one, two) = (vec![user("Ann")], vec![user("Ann"), user("Bob")]);
        assert_eq!(choose(&one, None).unwrap().name, "Ann");
        assert!(choose(&two, None).unwrap_err().to_string().contains("Bob"));
        assert_eq!(choose(&two, Some("bob@EXAMPLE.org")).unwrap().name, "Bob");
        assert!(choose(&two, Some("Carol")).is_err());
    }
}
