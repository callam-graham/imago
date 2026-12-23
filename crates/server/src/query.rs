//! Finding assets, and who may see them.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use imago_protocol::time::{self, Civil};
use imago_protocol::{
    Album, Asset, AssetKind, Bucket, City, Filter, Member, Memory, Person, PersonRef, PreviewState, Stats,
    Tile, User, Visibility,
};

use crate::error::{Error, Result};
use crate::store::{AlbumRow, AssetRow, Location, PersonRow, Store};

/// Whether it is there at all, apart from who asks and where it is shown.
fn present(asset: &AssetRow) -> bool {
    !asset.missing && asset.trashed_at.is_none() && asset.visibility != Visibility::Hidden
}

impl Store {
    pub fn can_see(&self, user: &str, asset: &AssetRow) -> bool {
        if asset.owner_id == user {
            return true;
        }
        let shared =
            |id: &str| self.albums.find(|a| a.can_see(user) && a.asset_ids.iter().any(|i| i == id)).is_some();
        if asset.visibility == Visibility::Hidden {
            // The moving half goes where the photo goes.
            let whole = |a: &AssetRow| a.live_video_id.as_deref() == Some(&asset.id) && present(a);
            return self.assets.find(whole).is_some_and(|photo| shared(&photo.id));
        }
        present(asset) && shared(&asset.id)
    }

    /// Those a user may see, or that there is no such asset, whichever of the two it is.
    pub fn visible_asset(&self, user: &str, id: &str) -> Result<Arc<AssetRow>> {
        self.assets.get(id).filter(|a| self.can_see(user, a)).ok_or_else(Error::not_found)
    }

    pub fn own_asset(&self, user: &str, id: &str) -> Result<Arc<AssetRow>> {
        self.assets.get(id).filter(|a| a.owner_id == user).ok_or_else(Error::not_found)
    }

    pub fn visible_album(&self, user: &str, id: &str) -> Result<Arc<AlbumRow>> {
        self.albums.get(id).filter(|a| a.can_see(user)).ok_or_else(Error::not_found)
    }

    pub fn album_assets(&self, album: &AlbumRow) -> Vec<Arc<AssetRow>> {
        let assets = album.asset_ids.iter().filter_map(|id| self.assets.get(id));
        newest_first(assets.filter(|a| present(a)).collect())
    }

    /// What a user sees through a filter, newest first.
    pub fn filtered(&self, user: &str, filter: &Filter) -> Result<Vec<Arc<AssetRow>>> {
        let words: Vec<String> =
            filter.q.iter().flat_map(|q| q.split_whitespace()).map(str::to_lowercase).collect();
        // The names of people are searched as well.
        let named: Vec<HashSet<String>> = words
            .iter()
            .map(|word| {
                let people = self
                    .people
                    .select(|p| p.owner_id == user && !p.hidden && p.name.to_lowercase().contains(word));
                people.iter().map(|p| p.id.clone()).collect()
            })
            .collect();
        let has = |a: &AssetRow, wanted: &dyn Fn(&str) -> bool| {
            a.faces.iter().any(|f| f.person_id.as_deref().is_some_and(wanted))
        };
        let matches = |a: &AssetRow| {
            let shown = if filter.trashed {
                a.trashed_at.is_some() && a.visibility != Visibility::Hidden && !a.missing
            } else if filter.archived {
                present(a) && a.visibility == Visibility::Archive
            } else {
                // The archive is kept out of the timeline, not out of what is asked for by name.
                let named = filter.album.is_some() || filter.person.is_some() || filter.q.is_some();
                present(a) && (named || a.visibility == Visibility::Timeline)
            };
            shown
                && (!filter.favorites || (a.favorite && a.owner_id == user))
                && (!filter.videos || a.kind == AssetKind::Video)
                && filter.city.as_ref().is_none_or(|c| a.place.city.as_ref() == Some(c))
                && filter.person.as_ref().is_none_or(|p| has(a, &|id| id == p))
                && words
                    .iter()
                    .zip(&named)
                    .all(|(w, ids)| a.search.contains(w) || has(a, &|id| ids.contains(id)))
        };
        Ok(match &filter.album {
            Some(id) => {
                let album = self.visible_album(user, id)?;
                self.album_assets(&album).into_iter().filter(|a| matches(a)).collect()
            }
            None => newest_first(self.assets.select(|a| a.owner_id == user && matches(a))),
        })
    }

    pub fn album(&self, row: &AlbumRow, user: &str) -> Album {
        let assets = self.album_assets(row);
        let cover = row.cover_id.as_ref().filter(|id| assets.iter().any(|a| a.id == **id)).cloned();
        let person = |id: &str| self.users.get(id).map(|u| u.public());
        let gone = || User { id: row.owner_id.clone(), name: String::new(), admin: false };
        Album {
            id: row.id.clone(),
            name: row.name.clone(),
            description: row.description.clone(),
            owner: person(&row.owner_id).unwrap_or_else(gone),
            members: row
                .members
                .iter()
                .filter_map(|(id, role)| Some(Member { user: person(id)?, role: *role }))
                .collect(),
            cover_id: cover
                .or_else(|| assets.iter().find(|a| a.preview == PreviewState::Ready).map(|a| a.id.clone())),
            count: assets.len(),
            first_ms: assets.last().map(|a| a.local_ms),
            last_ms: assets.first().map(|a| a.local_ms),
            can_edit: row.can_edit(user),
            origin: row.origin.clone(),
        }
    }

    pub fn people_of(&self, user: &str) -> Vec<Person> {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        let assets = self.assets.select(|a| a.owner_id == user && present(a) && !a.faces.is_empty());
        for asset in &assets {
            let ids: HashSet<&str> = asset.faces.iter().filter_map(|f| f.person_id.as_deref()).collect();
            for id in ids {
                *counts.entry(id).or_default() += 1;
            }
        }
        let mut people: Vec<Person> = self
            .people
            .select(|p| p.owner_id == user)
            .iter()
            .map(|p| Person {
                id: p.id.clone(),
                name: p.name.clone(),
                hidden: p.hidden,
                count: counts.get(p.id.as_str()).copied().unwrap_or(0),
            })
            .collect();
        people.sort_by(|a, b| {
            (a.name.is_empty(), Reverse(a.count), &a.name).cmp(&(
                b.name.is_empty(),
                Reverse(b.count),
                &b.name,
            ))
        });
        people
    }

    pub fn own_person(&self, user: &str, id: &str) -> Result<Arc<PersonRow>> {
        self.people.get(id).filter(|p| p.owner_id == user).ok_or_else(Error::not_found)
    }

    pub fn cities(&self, user: &str) -> Vec<City> {
        let mut cities: BTreeMap<String, City> = BTreeMap::new();
        let assets = self.assets.select(|a| {
            a.owner_id == user && present(a) && a.visibility == Visibility::Timeline && a.place.city.is_some()
        });
        for asset in newest_first(assets) {
            let Some(name) = asset.place.city.clone() else { continue };
            cities
                .entry(name.clone())
                .or_insert_with(|| City { name, count: 0, cover_id: asset.id.clone() })
                .count += 1;
        }
        let mut cities: Vec<City> = cities.into_values().collect();
        cities.sort_by_key(|c| Reverse(c.count));
        cities
    }

    /// The same day in earlier years.
    pub fn memories(&self, user: &str, today_ms: i64) -> Vec<Memory> {
        let today = Civil::from_ms(today_ms);
        let mut years: BTreeMap<i64, Vec<Tile>> = BTreeMap::new();
        let assets = self.assets.select(|a| {
            let day = Civil::from_ms(a.local_ms);
            a.owner_id == user
                && present(a)
                && a.visibility == Visibility::Timeline
                && (day.month, day.day) == (today.month, today.day)
                && day.year < today.year
        });
        for asset in newest_first(assets) {
            years.entry(today.year - Civil::from_ms(asset.local_ms).year).or_default().push(tile(&asset));
        }
        years.into_iter().map(|(years_ago, tiles)| Memory { years_ago, tiles }).collect()
    }

    pub fn stats(&self, user: &str) -> Stats {
        let mut stats = Stats::default();
        for asset in self.assets.select(|a| a.owner_id == user && !a.missing) {
            stats.bytes += asset.size;
            match asset.preview {
                PreviewState::Pending => stats.pending += 1,
                PreviewState::Failed(_) => stats.failed += 1,
                PreviewState::Ready => {}
            }
            if present(&asset) {
                match asset.kind {
                    AssetKind::Photo => stats.photos += 1,
                    AssetKind::Video => stats.videos += 1,
                }
            }
        }
        stats
    }

    pub fn asset(&self, row: &AssetRow, user: &str) -> Asset {
        let own = row.owner_id == user;
        let mut people: Vec<PersonRef> = Vec::new();
        for id in row.faces.iter().filter_map(|f| f.person_id.as_deref()).filter(|_| own) {
            if let Some(p) = self.people.get(id).filter(|p| !p.hidden && !people.iter().any(|o| o.id == p.id))
            {
                people.push(PersonRef { id: p.id.clone(), name: p.name.clone() });
            }
        }
        Asset {
            id: row.id.clone(),
            owner_id: row.owner_id.clone(),
            kind: row.kind,
            file_name: row.file_name.clone(),
            mime: row.mime.clone(),
            size: row.size,
            sha256: row.sha256.clone(),
            width: row.width,
            height: row.height,
            duration_ms: row.duration_ms,
            taken_at: row.taken_at,
            local_ms: row.local_ms,
            added_at: row.added_at,
            camera: row.camera.clone(),
            latitude: row.latitude,
            longitude: row.longitude,
            place: row.place.clone(),
            description: row.description.clone(),
            rating: row.rating,
            tags: row.tags.clone(),
            favorite: own && row.favorite,
            visibility: row.visibility,
            trashed_at: row.trashed_at,
            live_video_id: row.live_video_id.clone(),
            preview: row.preview.clone(),
            external: matches!(row.location, Location::Library { .. }),
            people,
        }
    }
}

fn newest_first(mut assets: Vec<Arc<AssetRow>>) -> Vec<Arc<AssetRow>> {
    assets.sort_by(|a, b| (b.local_ms, &b.id).cmp(&(a.local_ms, &a.id)));
    assets
}

pub fn buckets(assets: &[Arc<AssetRow>]) -> Vec<Bucket> {
    let mut buckets: Vec<Bucket> = Vec::new();
    for asset in assets {
        let month = time::month(asset.local_ms);
        match buckets.last_mut() {
            Some(last) if last.month == month => last.count += 1,
            _ => buckets.push(Bucket { month, count: 1 }),
        }
    }
    buckets
}

pub fn tile(asset: &AssetRow) -> Tile {
    #[expect(clippy::cast_precision_loss, reason = "sizes of pictures are small")]
    let ratio =
        if asset.width > 0 && asset.height > 0 { asset.width as f32 / asset.height as f32 } else { 1.0 };
    Tile {
        id: asset.id.clone(),
        kind: asset.kind,
        local_ms: asset.local_ms,
        ratio: (ratio * 1000.0).round() / 1000.0,
        duration_ms: asset.duration_ms,
        favorite: asset.favorite,
        live: asset.live_video_id.is_some(),
        color: asset.color.clone(),
        ready: asset.preview == PreviewState::Ready,
    }
}
