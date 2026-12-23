//! Talks to the server, which is where this page came from; its cookie signs us in.

use gloo_net::http::{Request, RequestBuilder, Response};
use imago_protocol::{
    Album, AlbumPatch, ApiError, Asset, AssetPatch, Batch, BatchAction, Bucket, Changed, City, Filter, Ids,
    LoginRequest, LoginResponse, Memory, NewAlbum, NewShareLink, NewUser, PasswordChange, Person,
    PersonPatch, SetMember, ShareLink, SharedAlbum, Stats, Tile, UploadQuery, Uploaded, User,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub type Result<T> = std::result::Result<T, String>;

async fn check(response: std::result::Result<Response, gloo_net::Error>) -> Result<Response> {
    let response = response.map_err(|_| "The server did not answer.".to_owned())?;
    if response.ok() {
        return Ok(response);
    }
    let status = response.status();
    Err(match response.json::<ApiError>().await {
        Ok(e) => e.error,
        Err(_) => format!("The server answered {status}."),
    })
}

async fn read<T: DeserializeOwned>(response: Response) -> Result<T> {
    response.json().await.map_err(|e| format!("The server's answer was not understood: {e}"))
}

async fn get<T: DeserializeOwned>(path: &str) -> Result<T> {
    read(check(Request::get(&format!("/api{path}")).send().await).await?).await
}

async fn send(request: RequestBuilder, body: &impl Serialize) -> Result<Response> {
    check(request.json(body).map_err(|e| e.to_string())?.send().await).await
}

async fn post<T: DeserializeOwned>(path: &str, body: &impl Serialize) -> Result<T> {
    read(send(Request::post(&format!("/api{path}")), body).await?).await
}

fn encode(text: &str) -> String {
    String::from(js_sys::encode_uri_component(text))
}

/// The filter as the query of an address, with the `?`.
pub fn query(filter: &Filter) -> String {
    let mut parts = Vec::new();
    let texts =
        [("album", &filter.album), ("person", &filter.person), ("city", &filter.city), ("q", &filter.q)];
    for (name, value) in texts {
        if let Some(value) = value {
            parts.push(format!("{name}={}", encode(value)));
        }
    }
    let flags = [
        ("favorites", filter.favorites),
        ("videos", filter.videos),
        ("archived", filter.archived),
        ("trashed", filter.trashed),
    ];
    parts.extend(flags.iter().filter(|(_, on)| *on).map(|(name, _)| format!("{name}=true")));
    if parts.is_empty() { String::new() } else { format!("?{}", parts.join("&")) }
}

pub async fn me() -> Result<User> {
    get("/me").await
}

pub async fn login(username: String, password: String) -> Result<User> {
    let request = LoginRequest { username, password, device: "Web browser".into() };
    Ok(post::<LoginResponse>("/login", &request).await?.user)
}

pub async fn logout() -> Result<()> {
    send(Request::post("/api/logout"), &()).await.map(drop)
}

pub async fn change_password(change: &PasswordChange) -> Result<()> {
    send(Request::post("/api/me/password"), change).await.map(drop)
}

pub async fn users() -> Result<Vec<User>> {
    get("/users").await
}

pub async fn add_user(user: &NewUser) -> Result<User> {
    post("/users", user).await
}

pub async fn delete_user(id: &str) -> Result<()> {
    check(Request::delete(&format!("/api/users/{id}")).send().await).await.map(drop)
}

pub async fn scan() -> Result<()> {
    send(Request::post("/api/scan"), &()).await.map(drop)
}

pub async fn stats() -> Result<Stats> {
    get("/stats").await
}

pub async fn timeline(filter: &Filter) -> Result<Vec<Bucket>> {
    get(&format!("/timeline{}", query(filter))).await
}

pub async fn month(month: &str, filter: &Filter) -> Result<Vec<Tile>> {
    get(&format!("/timeline/{month}{}", query(filter))).await
}

pub async fn memories(local_ms: i64) -> Result<Vec<Memory>> {
    get(&format!("/memories?local_ms={local_ms}")).await
}

pub async fn cities() -> Result<Vec<City>> {
    get("/cities").await
}

pub async fn asset(id: &str) -> Result<Asset> {
    get(&format!("/assets/{id}")).await
}

pub async fn patch_asset(id: &str, patch: &AssetPatch) -> Result<Asset> {
    read(send(Request::patch(&format!("/api/assets/{id}")), patch).await?).await
}

/// Any number of them, some at a time.
pub async fn batch(ids: Vec<String>, action: BatchAction) -> Result<usize> {
    let mut changed = 0;
    for ids in ids.chunks(imago_protocol::MAX_BATCH) {
        let batch = Batch { ids: ids.to_vec(), action };
        changed += post::<Changed>("/assets/batch", &batch).await?.changed;
    }
    Ok(changed)
}

pub async fn empty_trash() -> Result<usize> {
    Ok(post::<Changed>("/trash/empty", &()).await?.changed)
}

pub async fn upload(file: &web_sys::File) -> Result<Uploaded> {
    #[expect(clippy::cast_possible_truncation, reason = "milliseconds and minutes")]
    let (modified, offset) =
        (file.last_modified() as i64, -(js_sys::Date::new_0().get_timezone_offset() as i64) * 60_000);
    let query = UploadQuery {
        name: file.name(),
        modified_at: Some(modified),
        offset_ms: Some(offset),
        ..Default::default()
    };
    let mut address = format!("/api/assets?name={}", encode(&query.name));
    for (name, value) in [("modified_at", query.modified_at), ("offset_ms", query.offset_ms)] {
        if let Some(value) = value {
            address += &format!("&{name}={value}");
        }
    }
    let request = Request::post(&address).body(file.clone()).map_err(|e| e.to_string())?;
    read(check(request.send().await).await?).await
}

pub async fn albums() -> Result<Vec<Album>> {
    get("/albums").await
}

pub async fn album(id: &str) -> Result<Album> {
    get(&format!("/albums/{id}")).await
}

pub async fn add_album(name: String) -> Result<Album> {
    post("/albums", &NewAlbum { name, ..Default::default() }).await
}

pub async fn patch_album(id: &str, patch: &AlbumPatch) -> Result<Album> {
    read(send(Request::patch(&format!("/api/albums/{id}")), patch).await?).await
}

pub async fn delete_album(id: &str) -> Result<()> {
    check(Request::delete(&format!("/api/albums/{id}")).send().await).await.map(drop)
}

pub async fn add_to_album(id: &str, ids: Vec<String>) -> Result<usize> {
    let mut changed = 0;
    for ids in ids.chunks(imago_protocol::MAX_BATCH) {
        let ids = Ids { ids: ids.to_vec() };
        changed += post::<Changed>(&format!("/albums/{id}/assets"), &ids).await?.changed;
    }
    Ok(changed)
}

pub async fn remove_from_album(id: &str, ids: Vec<String>) -> Result<()> {
    for ids in ids.chunks(imago_protocol::MAX_BATCH) {
        let ids = Ids { ids: ids.to_vec() };
        send(Request::delete(&format!("/api/albums/{id}/assets")), &ids).await?;
    }
    Ok(())
}

pub async fn set_member(id: &str, member: &SetMember) -> Result<Album> {
    read(send(Request::put(&format!("/api/albums/{id}/members")), member).await?).await
}

pub async fn links() -> Result<Vec<ShareLink>> {
    get("/links").await
}

pub async fn add_link(link: &NewShareLink) -> Result<ShareLink> {
    post("/links", link).await
}

pub async fn delete_link(id: &str) -> Result<()> {
    check(Request::delete(&format!("/api/links/{id}")).send().await).await.map(drop)
}

pub async fn shared(key: &str) -> Result<SharedAlbum> {
    get(&format!("/shared/{key}")).await
}

pub async fn people() -> Result<Vec<Person>> {
    get("/people").await
}

pub async fn person(id: &str) -> Result<Person> {
    get(&format!("/people/{id}")).await
}

pub async fn patch_person(id: &str, patch: &PersonPatch) -> Result<Person> {
    read(send(Request::patch(&format!("/api/people/{id}")), patch).await?).await
}

pub async fn merge_people(id: &str, others: Vec<String>) -> Result<Person> {
    post(&format!("/people/{id}/merge"), &Ids { ids: others }).await
}
