//! The whole server over HTTP, on a temporary directory and a database in memory. No network.

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt;
use imago_server::config::LibraryConfig;
use imago_server::files::{Files, Library};
use imago_server::previews::{self, Queue};
use imago_server::store::{Backend, Store};
use imago_server::{App, AppState, auth, router, scan};
use serde_json::{Value, json};
use tower::ServiceExt;

struct Server {
    app: AppState,
    router: Router,
    dir: tempfile::TempDir,
    ann: String,
    bob: String,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    #[track_caller]
    fn json(&self) -> Value {
        assert!(self.status.is_success(), "{}: {}", self.status, String::from_utf8_lossy(&self.body));
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// A photo that is like no other, taken at this moment.
fn photo(shade: u8, taken: &str) -> Vec<u8> {
    let picture = image::RgbImage::from_pixel(60, 40, image::Rgb([shade, 100, 100]));
    let mut plain = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut plain, image::ImageFormat::Jpeg).unwrap();
    let plain = plain.into_inner();
    // Exif with nothing but DateTime.
    let mut exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x32\0\x02\0\0\0\x14\0\0\0\x1a\0\0\0\0".to_vec();
    exif.extend(taken.as_bytes());
    exif.push(0);
    let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
    out.extend(u16::try_from(exif.len() + 2).unwrap().to_be_bytes());
    out.extend(exif);
    out.extend(&plain[2..]);
    out
}

async fn open(dir: &Path, backend: Backend) -> (AppState, Router) {
    let store = Store::open(backend).await.unwrap();
    std::fs::write(dir.join("password"), "correct horse\n").unwrap();
    auth::bootstrap(&store, "Ann", Some(&dir.join("password"))).await.unwrap();
    std::fs::create_dir_all(dir.join("library/2020")).unwrap();
    std::fs::create_dir_all(dir.join("web")).unwrap();
    std::fs::write(dir.join("web/index.html"), "<html><script>go()</script></html>").unwrap();
    let config: LibraryConfig = format!("ann={}", dir.join("library").display()).parse().unwrap();
    let owner = auth::user_by_name(&store, "ann").unwrap();
    let app = Arc::new(App {
        files: Files::open(dir.join("photos"), dir, vec![Library::new(&config, &owner.id)]).unwrap(),
        store,
        previews: Queue::default(),
        logins: auth::Logins::new().unwrap(),
        scanning: tokio::sync::Mutex::default(),
    });
    let router = router(app.clone(), Some(dir.join("web"))).unwrap();
    (app, router)
}

async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let (app, router) = open(dir.path(), Backend::Memory).await;
    let mut server = Server { app, router, dir, ann: String::new(), bob: String::new() };
    server.ann = server.login("ann").await;
    let bob = json!({ "name": "Bob", "password": "correct horse" });
    server.post(&server.ann, "/api/users", bob).await.json();
    server.bob = server.login("Bob").await;
    server
}

impl Server {
    async fn send(&self, token: &str, method: &str, uri: &str, body: Body) -> Reply {
        let mut request = Request::builder().method(method).uri(uri);
        if !token.is_empty() {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = request.header(header::CONTENT_TYPE, "application/json").body(body).unwrap();
        self.request(request).await
    }

    async fn request(&self, request: Request<Body>) -> Reply {
        let response = self.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let body = body.collect().await.unwrap().to_bytes().to_vec();
        Reply { status: parts.status, headers: parts.headers, body }
    }

    async fn get(&self, token: &str, uri: &str) -> Reply {
        self.send(token, "GET", uri, Body::empty()).await
    }

    async fn post(&self, token: &str, uri: &str, body: Value) -> Reply {
        self.send(token, "POST", uri, Body::from(body.to_string())).await
    }

    async fn login(&self, name: &str) -> String {
        let request = json!({ "username": name, "password": "correct horse" });
        self.post("", "/api/login", request).await.json()["token"].as_str().unwrap().to_owned()
    }

    async fn upload(&self, token: &str, name: &str, bytes: Vec<u8>) -> String {
        let reply = self.send(token, "POST", &format!("/api/assets?name={name}"), Body::from(bytes)).await;
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        previews::make(&self.app, &id).await.unwrap();
        id
    }

    async fn count(&self, token: &str, query: &str) -> u64 {
        let buckets = self.get(token, &format!("/api/timeline?{query}")).await.json();
        buckets.as_array().unwrap().iter().map(|b| b["count"].as_u64().unwrap()).sum()
    }
}

#[tokio::test]
async fn nothing_without_signing_in() {
    let s = server().await;
    let id = s.upload(&s.ann, "a.jpg", photo(1, "2024:07:01 12:00:00")).await;
    for path in [
        "/api/me",
        "/api/users",
        "/api/timeline",
        "/api/albums",
        "/api/people",
        "/api/links",
        "/api/stats",
        &format!("/api/assets/{id}"),
        &format!("/api/assets/{id}/thumb"),
        &format!("/api/assets/{id}/original"),
    ] {
        assert_eq!(s.get("", path).await.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(s.get("0123", path).await.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let wrong = json!({ "username": "ann", "password": "wrong horse" });
    assert_eq!(s.post("", "/api/login", wrong).await.status, StatusCode::UNAUTHORIZED);
    let new = json!({ "name": "Eve", "password": "correct horse", "admin": true });
    assert_eq!(s.post(&s.bob, "/api/users", new).await.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn cookies() {
    let s = server().await;
    let body = json!({ "username": "ann", "password": "correct horse" }).to_string();
    let request = Request::post("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-proto", "https")
        .body(Body::from(body))
        .unwrap();
    let cookie = s.request(request).await.headers[header::SET_COOKIE].to_str().unwrap().to_owned();
    assert!(cookie.contains("HttpOnly; SameSite=Strict; Secure"), "{cookie}");
    let pair = cookie.split(';').next().unwrap();
    let request = Request::get("/api/me").header(header::COOKIE, pair).body(Body::empty()).unwrap();
    assert_eq!(s.request(request).await.json()["name"], "Ann");
}

#[tokio::test]
async fn upload_and_look() {
    let s = server().await;
    let bytes = photo(1, "2024:07:01 12:00:00");
    let id = s.upload(&s.ann, "IMG%201.jpg", bytes.clone()).await;
    assert_eq!(std::fs::read(s.dir.path().join("photos/Ann/2024/07/IMG 1.jpg")).unwrap(), bytes);

    // Once more is the same photo; Bob's is his own.
    let again = s.send(&s.ann, "POST", "/api/assets?name=b.jpg", Body::from(bytes.clone())).await.json();
    assert_eq!((again["id"].as_str(), again["duplicate"].as_bool()), (Some(id.as_str()), Some(true)));
    assert_ne!(s.upload(&s.bob, "a.jpg", bytes.clone()).await, id);

    assert_eq!(s.get(&s.ann, "/api/timeline").await.json(), json!([{ "month": "2024-07", "count": 1 }]));
    let tiles = s.get(&s.ann, "/api/timeline/2024-07").await.json();
    assert_eq!((tiles[0]["id"].as_str(), tiles[0]["ratio"].as_f64()), (Some(id.as_str()), Some(1.5)));
    assert_eq!(tiles[0]["ready"], true);

    let thumb = s.get(&s.ann, &format!("/api/assets/{id}/thumb")).await;
    assert!(image::load_from_memory(&thumb.body).is_ok());
    let original = s.get(&s.ann, &format!("/api/assets/{id}/original?download=true")).await;
    assert_eq!(original.body, bytes);
    assert_eq!(original.headers[header::CONTENT_DISPOSITION], "attachment; filename*=UTF-8''IMG%201.jpg");

    let part = Request::get(format!("/api/assets/{id}/original"))
        .header(header::AUTHORIZATION, format!("Bearer {}", s.ann))
        .header(header::RANGE, "bytes=2-5")
        .body(Body::empty())
        .unwrap();
    let part = s.request(part).await;
    assert_eq!((part.status, part.body.as_slice()), (StatusCode::PARTIAL_CONTENT, &bytes[2..6]));
}

#[tokio::test]
async fn refused_uploads_leave_nothing() {
    let s = server().await;
    let send = |query: &'static str, body: &'static [u8]| s.send(&s.ann, "POST", query, Body::from(body));
    assert_eq!(send("/api/assets?name=a.jpg", b"#!/bin/sh").await.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(send("/api/assets?name=a.jpg", b"").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        send("/api/assets?name=a.jpg&sha256=00", b"\xff\xd8\xff").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(std::fs::read_dir(s.dir.path().join("photos/.incoming")).unwrap().count(), 0);
    assert_eq!(s.count(&s.ann, "").await, 0);
    // A photo that cannot be decoded is kept, and says why it has no preview.
    let id = s.upload(&s.ann, "a.jpg", b"\xff\xd8\xff and no more".to_vec()).await;
    assert!(s.get(&s.ann, &format!("/api/assets/{id}")).await.json()["preview"]["failed"].is_string());
    assert_eq!(s.get(&s.ann, &format!("/api/assets/{id}/thumb")).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn trash() {
    let s = server().await;
    let id = s.upload(&s.ann, "a.jpg", photo(1, "2024:07:01 12:00:00")).await;
    let file = s.dir.path().join("photos/Ann/2024/07/a.jpg");
    let batch = async |token: &str, action: &str| {
        s.post(token, "/api/assets/batch", json!({ "ids": [&id], "action": action })).await.json()["changed"]
            .clone()
    };
    // Only what is in the trash is deleted, and only by its owner.
    assert_eq!(batch(&s.ann, "delete").await, 0);
    assert_eq!(batch(&s.bob, "trash").await, 0);
    assert_eq!(batch(&s.ann, "trash").await, 1);
    assert_eq!((s.count(&s.ann, "").await, s.count(&s.ann, "trashed=true").await), (0, 1));
    assert_eq!(batch(&s.bob, "delete").await, 0);
    assert_eq!(batch(&s.ann, "restore").await, 1);
    assert_eq!(s.count(&s.ann, "").await, 1);
    assert!(file.exists());
    batch(&s.ann, "trash").await;
    assert_eq!(s.post(&s.ann, "/api/trash/empty", json!({})).await.json()["changed"], 1);
    assert!(!file.exists());
    assert_eq!(s.get(&s.ann, &format!("/api/assets/{id}")).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn filters_and_search() {
    let s = server().await;
    let beach = s.upload(&s.ann, "beach.jpg", photo(1, "2024:07:01 12:00:00")).await;
    let dog = s.upload(&s.ann, "dog.jpg", photo(2, "2023:12:23 12:00:00")).await;
    let patch = json!({ "description": "Low tide", "favorite": true, "tags": ["Sea", " Sea "],
                        "place": { "city": "Sydney", "state": null, "country": "Australia" } });
    let patched =
        s.send(&s.ann, "PATCH", &format!("/api/assets/{beach}"), Body::from(patch.to_string())).await;
    assert_eq!(patched.json()["tags"], json!(["Sea"]));
    let person = s.post(&s.ann, "/api/people", json!({ "name": "Rex" })).await.json()["id"].clone();
    let faces =
        json!({ "faces": [{ "person_id": person, "x": 0.1, "y": 0.1, "width": 0.5, "height": 0.5 }] });
    let set = s.send(&s.ann, "PUT", &format!("/api/assets/{dog}/faces"), Body::from(faces.to_string())).await;
    assert_eq!(set.status, StatusCode::NO_CONTENT);

    for (query, count) in [
        ("q=tide%20AUSTRALIA", 1),
        ("q=sea", 1),
        ("q=rex", 1),
        ("q=tide%20rex", 0),
        ("favorites=true", 1),
        ("videos=true", 0),
        ("city=Sydney", 1),
        (&format!("person={}", person.as_str().unwrap()), 1),
    ] {
        assert_eq!(s.count(&s.ann, query).await, count, "{query}");
        assert_eq!(s.count(&s.bob, query).await, 0, "{query}");
    }
    let face = s.get(&s.ann, &format!("/api/people/{}/face", person.as_str().unwrap())).await;
    assert!(image::load_from_memory(&face.body).is_ok());
    assert_eq!(s.get(&s.bob, &format!("/api/people/{}/face", person.as_str().unwrap())).await.status, 404);

    // 23 December 2026
    let memories = s.get(&s.ann, "/api/memories?local_ms=1798033000000").await.json();
    assert_eq!(
        (memories[0]["years_ago"].as_i64(), memories[0]["tiles"][0]["id"].as_str()),
        (Some(3), Some(&*dog))
    );

    s.post(&s.ann, "/api/assets/batch", json!({ "ids": [dog], "action": "archive" })).await.json();
    assert_eq!((s.count(&s.ann, "").await, s.count(&s.ann, "archived=true").await), (1, 1));
}

#[tokio::test]
async fn shared_albums() {
    let s = server().await;
    let id = s.upload(&s.ann, "a.jpg", photo(1, "2024:07:01 12:00:00")).await;
    let other = s.upload(&s.ann, "b.jpg", photo(2, "2024:07:01 12:00:00")).await;
    let bobs = s.upload(&s.bob, "c.jpg", photo(3, "2024:07:01 12:00:00")).await;
    let bob = s.get(&s.bob, "/api/me").await.json()["id"].clone();
    // Bob's photo is not Ann's to add.
    let new = json!({ "name": "Trip", "asset_ids": [id, bobs, id] });
    let album = s.post(&s.ann, "/api/albums", new).await.json();
    assert_eq!(album["count"], 1);
    let album = format!("/api/albums/{}", album["id"].as_str().unwrap());
    let thumb = |id: &str| format!("/api/assets/{id}/thumb");
    assert_eq!(s.get(&s.bob, &album).await.status, StatusCode::NOT_FOUND);
    assert_eq!(s.get(&s.bob, &thumb(&id)).await.status, StatusCode::NOT_FOUND);

    let member = async |role: Value| {
        let body = json!({ "user_id": bob, "role": role });
        s.send(&s.ann, "PUT", &format!("{album}/members"), Body::from(body.to_string())).await.json()
    };
    member(json!("viewer")).await;
    assert_eq!(s.get(&s.bob, &thumb(&id)).await.status, StatusCode::OK);
    assert_eq!(s.get(&s.bob, &thumb(&other)).await.status, StatusCode::NOT_FOUND);
    let add = json!({ "ids": [bobs] });
    assert_eq!(s.post(&s.bob, &format!("{album}/assets"), add.clone()).await.status, StatusCode::FORBIDDEN);
    let patch = Body::from(r#"{"description":"mine now"}"#);
    assert_eq!(
        s.send(&s.bob, "PATCH", &format!("/api/assets/{id}"), patch).await.status,
        StatusCode::NOT_FOUND
    );

    member(json!("editor")).await;
    assert_eq!(s.post(&s.bob, &format!("{album}/assets"), add).await.json()["changed"], 1);
    assert_eq!(s.get(&s.ann, &thumb(&bobs)).await.status, StatusCode::OK);
    // An editor takes out only what is theirs.
    let remove = Body::from(json!({ "ids": [id, bobs] }).to_string());
    assert_eq!(s.send(&s.bob, "DELETE", &format!("{album}/assets"), remove).await.json()["changed"], 1);
    assert_eq!(s.send(&s.bob, "DELETE", &album, Body::empty()).await.status, StatusCode::FORBIDDEN);

    // What is in the trash is gone for others.
    s.post(&s.ann, "/api/assets/batch", json!({ "ids": [id], "action": "trash" })).await.json();
    assert_eq!(s.get(&s.bob, &thumb(&id)).await.status, StatusCode::NOT_FOUND);
    member(Value::Null).await;
    assert_eq!(s.get(&s.bob, &album).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn links() {
    let s = server().await;
    let id = s.upload(&s.ann, "a.jpg", photo(1, "2024:07:01 12:00:00")).await;
    let other = s.upload(&s.ann, "b.jpg", photo(2, "2024:07:01 12:00:00")).await;
    let album = s.post(&s.ann, "/api/albums", json!({ "name": "Trip", "asset_ids": [id] })).await.json();
    let link = async |token: &str, expires: Value, originals: bool| {
        let body = json!({ "album_id": album["id"], "expires_at": expires, "originals": originals });
        s.post(token, "/api/links", body).await
    };
    assert_eq!(link(&s.bob, Value::Null, true).await.status, StatusCode::NOT_FOUND);
    let made = link(&s.ann, Value::Null, false).await.json();
    let shared = format!("/api/shared/{}", made["key"].as_str().unwrap());
    let seen = s.get("", &shared).await.json();
    assert_eq!((seen["name"].as_str(), seen["tiles"].as_array().unwrap().len()), (Some("Trip"), 1));
    assert_eq!(s.get("", &format!("{shared}/{id}/preview")).await.status, StatusCode::OK);
    assert_eq!(s.get("", &format!("{shared}/{id}/original")).await.status, StatusCode::NOT_FOUND);
    assert_eq!(s.get("", &format!("{shared}/{other}/preview")).await.status, StatusCode::NOT_FOUND);

    let expired = link(&s.ann, json!(1), true).await.json();
    let gone = s.get("", &format!("/api/shared/{}", expired["key"].as_str().unwrap())).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    let remove = format!("/api/links/{}", made["id"].as_str().unwrap());
    assert_eq!(s.send(&s.bob, "DELETE", &remove, Body::empty()).await.status, StatusCode::NOT_FOUND);
    assert_eq!(s.send(&s.ann, "DELETE", &remove, Body::empty()).await.status, StatusCode::NO_CONTENT);
    assert_eq!(s.get("", &shared).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn external_library() {
    let s = server().await;
    let library = s.app.files.libraries[0].clone();
    let root = s.dir.path().join("library");
    // Empty is taken for a disk that is not there.
    assert!(scan::scan(&s.app, &library).await.is_err());
    std::fs::write(root.join("2020/a.jpg"), photo(1, "2020:01:01 12:00:00")).unwrap();
    std::fs::write(root.join("2020/b.jpg"), photo(2, "2020:01:02 12:00:00")).unwrap();
    std::fs::write(root.join("2020/notes.txt"), "text").unwrap();
    let scan = async || {
        let c = scan::scan(&s.app, &library).await.unwrap();
        (c.added, c.changed, c.missing)
    };
    assert_eq!(scan().await, (2, 0, 0));
    assert_eq!(scan().await, (0, 0, 0));
    let tiles = s.get(&s.ann, "/api/timeline/2020-01").await.json();
    let first = tiles[1]["id"].as_str().unwrap().to_owned();
    let patch = Body::from(r#"{"favorite":true}"#);
    s.send(&s.ann, "PATCH", &format!("/api/assets/{first}"), patch).await.json();

    // Moved, it is still the favourite.
    std::fs::rename(root.join("2020/a.jpg"), root.join("moved.jpg")).unwrap();
    assert_eq!(scan().await, (1, 0, 0));
    assert_eq!(s.count(&s.ann, "favorites=true").await, 1);
    // Gone and back again, too.
    std::fs::rename(root.join("moved.jpg"), s.dir.path().join("away.jpg")).unwrap();
    assert_eq!(scan().await, (0, 0, 1));
    assert_eq!(s.count(&s.ann, "").await, 1);
    std::fs::rename(s.dir.path().join("away.jpg"), root.join("moved.jpg")).unwrap();
    assert_eq!(scan().await, (1, 0, 0));
    assert_eq!(s.count(&s.ann, "favorites=true").await, 1);

    // Nothing deletes an external file.
    s.post(&s.ann, "/api/assets/batch", json!({ "ids": [first], "action": "trash" })).await.json();
    assert_eq!(s.post(&s.ann, "/api/trash/empty", json!({})).await.json()["changed"], 0);
    assert!(root.join("moved.jpg").exists());
}

#[tokio::test]
async fn live_photos() {
    let s = server().await;
    let still = s.upload(&s.ann, "a.jpg", photo(1, "2024:07:01 12:00:00")).await;
    let moving = s.upload(&s.ann, "a.mov", b"\0\0\0\x14ftypqt  \0\0\0\0qt  ".to_vec()).await;
    let patch = json!({ "live_video_id": moving }).to_string();
    s.send(&s.ann, "PATCH", &format!("/api/assets/{still}"), Body::from(patch)).await.json();
    assert_eq!(s.count(&s.ann, "").await, 1);
    assert_eq!(s.get(&s.ann, &format!("/api/assets/{moving}/original")).await.status, StatusCode::OK);
    // They go to the trash together.
    s.post(&s.ann, "/api/assets/batch", json!({ "ids": [still], "action": "trash" })).await.json();
    assert_eq!(s.post(&s.ann, "/api/trash/empty", json!({})).await.json()["changed"], 2);
}

#[tokio::test]
async fn imports_can_be_repeated() {
    let s = server().await;
    let body = || Body::from(photo(1, "2024:07:01 12:00:00"));
    let id = s.send(&s.ann, "POST", "/api/assets?name=a.jpg", body()).await.json()["id"].clone();
    let done = Body::from(r#"{"origin":"x:1"}"#);
    s.send(&s.ann, "PATCH", &format!("/api/assets/{}", id.as_str().unwrap()), done).await.json();
    let check = json!({ "origins": ["x:1", "x:2"] });
    assert_eq!(
        s.post(&s.ann, "/api/assets/check", check.clone()).await.json(),
        json!({ "found": [["x:1", id]] })
    );
    assert_eq!(s.post(&s.bob, "/api/assets/check", check).await.json(), json!({ "found": [] }));
    let album = json!({ "name": "Trip", "origin": "x:a" });
    let one = s.post(&s.ann, "/api/albums", album.clone()).await.json();
    assert_eq!(one["id"], s.post(&s.ann, "/api/albums", album).await.json()["id"]);
}

#[tokio::test]
async fn the_interface() {
    let s = server().await;
    let page = s.get("", "/albums/123").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("'sha256-"));
    assert_eq!(page.headers[header::CACHE_CONTROL], "no-cache");
}

#[tokio::test]
async fn the_database_outlives_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let backend = || Backend::Embedded(dir.path().join("db"));
    let id = {
        let (app, router) = open(dir.path(), backend()).await;
        let s =
            Server { app, router, dir: tempfile::tempdir().unwrap(), ann: String::new(), bob: String::new() };
        let ann = s.login("ann").await;
        // More than a page of them, to see that they are all read back.
        let row =
            s.app.store.assets.get(&s.upload(&ann, "a.jpg", photo(1, "2024:07:01 12:00:00")).await).unwrap();
        let people: Vec<String> = (0..1005).map(|n| format!("p{n}")).collect();
        for id in &people {
            let person = imago_server::store::PersonRow {
                id: id.clone(),
                owner_id: row.owner_id.clone(),
                name: id.clone(),
                hidden: false,
                birth_date: None,
                origin: None,
            };
            s.app.store.people.insert(person, |_| false).await.unwrap();
        }
        row.id.clone()
    };
    // The files of the database are locked until its tasks have ended.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let store = Store::open(backend()).await.unwrap();
    assert_eq!(store.people.all().len(), 1005);
    let row = store.assets.get(&id).unwrap();
    assert_eq!((row.file_name.as_str(), row.search.contains("a.jpg")), ("a.jpg", true));
}
