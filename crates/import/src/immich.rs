//! As much of Immich's API as an import needs. Written against version 4.0.1,
//! and lenient about what other versions leave out or call null.

use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::{Method, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

fn null<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Asset {
    pub id: String,
    /// SHA-1, in base64.
    pub checksum: String,
    /// The external library it is in.
    pub library_id: Option<String>,
    pub original_file_name: String,
    pub file_created_at: String,
    pub file_modified_at: String,
    /// The clock where it was taken, as if in UTC.
    pub local_date_time: String,
    pub is_favorite: bool,
    pub is_archived: bool,
    pub is_trashed: bool,
    /// The original is not there.
    pub is_offline: bool,
    #[serde(deserialize_with = "null")]
    pub visibility: String,
    pub live_photo_video_id: Option<String>,
    #[serde(deserialize_with = "null")]
    pub exif_info: Exif,
    #[serde(deserialize_with = "null")]
    pub tags: Vec<Tag>,
    #[serde(deserialize_with = "null")]
    pub people: Vec<Person>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Exif {
    pub description: Option<String>,
    pub rating: Option<f64>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub city: Option<String>,
    pub state: Option<String>,
    pub country: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Tag {
    pub value: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Person {
    pub id: String,
    #[serde(deserialize_with = "null")]
    pub name: String,
    pub birth_date: Option<String>,
    pub is_hidden: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Album {
    pub id: String,
    pub album_name: String,
    #[serde(deserialize_with = "null")]
    pub description: String,
    pub album_thumbnail_asset_id: Option<String>,
    pub asset_count: usize,
    /// Until version 4; later the owner is among the users.
    pub owner_id: Option<String>,
    pub album_users: Vec<AlbumUser>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AlbumUser {
    pub role: String,
    pub user: User,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: String,
    #[serde(deserialize_with = "null")]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Face {
    pub image_width: f32,
    pub image_height: f32,
    pub bounding_box_x1: f32,
    pub bounding_box_x2: f32,
    pub bounding_box_y1: f32,
    pub bounding_box_y2: f32,
    pub person: Option<Person>,
}

pub struct Immich {
    http: reqwest::Client,
    base: String,
    key: String,
}

/// Tries for each request, some seconds apart.
const TRIES: u32 = 4;

impl Immich {
    pub fn new(address: &str, key: String) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(120))
            .build()?;
        let base = address.trim().trim_end_matches('/').trim_end_matches("/api").to_owned();
        Ok(Self { http, base, key })
    }

    async fn request(&self, method: Method, path: &str, body: Option<&Value>) -> anyhow::Result<Response> {
        let mut tries = 0;
        loop {
            tries += 1;
            let mut request = self
                .http
                .request(method.clone(), format!("{}/api{path}", self.base))
                .header("x-api-key", &self.key);
            if let Some(body) = body {
                request = request.json(body);
            }
            let problem = match request.send().await {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) => {
                    let status = response.status();
                    let text = response.text().await.unwrap_or_default();
                    let text: String = text.chars().take(300).collect();
                    let problem = anyhow::anyhow!("Immich answered {status} to {method} {path}: {text}");
                    if status.is_client_error() && status != StatusCode::TOO_MANY_REQUESTS {
                        return Err(problem);
                    }
                    problem
                }
                Err(e) => anyhow::Error::from(e).context("Immich cannot be reached"),
            };
            if tries == TRIES {
                return Err(problem);
            }
            tracing::debug!("{problem:#}; trying again");
            tokio::time::sleep(Duration::from_secs(2 << tries)).await;
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<T> {
        let response = self.request(Method::GET, path, None).await?;
        response.json().await.with_context(|| format!("Immich's answer to {path} was not understood"))
    }

    pub async fn me(&self) -> anyhow::Result<User> {
        self.get("/users/me").await
    }

    /// A page of assets that match, and what to ask the next one with.
    async fn page(&self, query: &Value, next: Option<&Value>) -> anyhow::Result<(Vec<Asset>, Option<Value>)> {
        let mut body = query.clone();
        if let (Some(body), Some(Value::Object(next))) = (body.as_object_mut(), next) {
            body.extend(next.clone());
        }
        let response = self.request(Method::POST, "/search/metadata", Some(&body)).await?;
        let mut found: Value = response.json().await?;
        let found = found["assets"].take();
        let next = match (&found["nextCursor"], &found["nextPage"]) {
            (Value::String(cursor), _) => Some(json!({ "cursor": cursor })),
            // Before 3.2: a number in a string.
            (_, Value::String(page)) => {
                Some(json!({ "page": page.parse::<u64>().context("Immich's page")? }))
            }
            _ => None,
        };
        let items =
            serde_json::from_value(found["items"].clone()).context("Immich's assets were not understood")?;
        Ok((items, next))
    }

    pub async fn search(&self, query: &Value) -> anyhow::Result<Vec<Asset>> {
        let (mut all, mut next) = (Vec::new(), None);
        loop {
            let (assets, after) = self.page(query, next.as_ref()).await?;
            all.extend(assets);
            if after.is_none() {
                return Ok(all);
            }
            if after == next {
                bail!("Immich repeats a page");
            }
            next = after;
        }
    }

    pub async fn asset(&self, id: &str) -> anyhow::Result<Asset> {
        self.get(&format!("/assets/{id}")).await
    }

    pub async fn albums(&self) -> anyhow::Result<Vec<Album>> {
        self.get("/albums").await
    }

    pub async fn faces(&self, asset: &str) -> anyhow::Result<Vec<Face>> {
        self.get(&format!("/faces?id={asset}")).await
    }

    pub async fn original(&self, asset: &str) -> anyhow::Result<Response> {
        self.request(Method::GET, &format!("/assets/{asset}/original"), None).await
    }
}
