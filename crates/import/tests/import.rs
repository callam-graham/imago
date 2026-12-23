//! From something that answers as Immich does to a real Imago server.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use imago_client::Client;
use imago_import::Import;
use imago_import::immich::Immich;
use imago_protocol::{Filter, LoginRequest, Visibility};
use imago_server::files::Files;
use imago_server::store::{Backend, Store};
use imago_server::{App, auth};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

#[derive(Default)]
struct Fake {
    downloads: AtomicUsize,
    /// Assets whose originals cannot be had at the moment.
    broken: Mutex<Vec<String>>,
}

fn picture(id: &str) -> Vec<u8> {
    if id == "motion" {
        return b"\0\0\0\x14ftypqt  \0\0\0\0qt  ".to_vec();
    }
    let shade = id.bytes().fold(0u8, |a, b| a.wrapping_mul(31).wrapping_add(b));
    let mut out = std::io::Cursor::new(Vec::new());
    let picture = image::RgbImage::from_pixel(40, 30, image::Rgb([shade, 0, 0]));
    picture.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
    out.into_inner()
}

/// As in the specification of Immich 4.0.1, with its nulls.
fn asset(id: &str) -> Value {
    json!({
        "id": id,
        "checksum": base64::engine::general_purpose::STANDARD.encode(Sha1::digest(picture(id))),
        "originalFileName": if id == "motion" { "live.mov".into() } else { format!("{id}.jpg") },
        "fileCreatedAt": "2023-06-30T22:30:00.000Z",
        "fileModifiedAt": "2023-06-30T22:30:00.000Z",
        "localDateTime": "2023-07-01T08:30:00.000Z",
        "isFavorite": id == "beach", "isArchived": id == "old", "isTrashed": id == "bin", "isOffline": false,
        "visibility": match id { "motion" => "hidden", "old" => "archive", _ => "timeline" },
        "livePhotoVideoId": if id == "live" { json!("motion") } else { Value::Null },
        "exifInfo": { "description": if id == "beach" { json!("Low tide") } else { Value::Null }, "rating": null,
                      "latitude": -33.89, "longitude": 151.27, "city": "Sydney", "state": null, "country": "Australia" },
        "people": if id == "beach" { json!([{ "id": "p1", "name": "Rex", "birthDate": null, "isHidden": false }]) } else { json!([]) },
    })
}

async fn search(Json(query): Json<Value>) -> Json<Value> {
    let trashed = query["trashedAfter"].is_string();
    let ids: Vec<&str> = match (query["visibility"].as_str().unwrap(), trashed, query["albumIds"].is_array())
    {
        // "bobs" is someone else's, and only the album shows it.
        ("timeline", false, true) => vec!["beach", "bobs"],
        ("timeline", false, false) => vec!["beach", "live", "plain"],
        ("timeline", true, false) => vec!["bin"],
        ("archive", false, false) => vec!["old"],
        ("hidden", false, false) => vec!["motion"],
        _ => vec![],
    };
    // One on each page.
    let at = query["cursor"].as_str().map_or(0, |c| c.parse::<usize>().unwrap());
    let next = (at + 1 < ids.len()).then(|| (at + 1).to_string());
    let items: Vec<Value> = ids.get(at).map(|id| asset(id)).into_iter().collect();
    Json(json!({ "assets": { "count": items.len(), "items": items, "nextCursor": next, "nextPage": null } }))
}

async fn one(Path(id): Path<String>) -> Json<Value> {
    let mut asset = asset(&id);
    if id == "beach" {
        asset["tags"] = json!([{ "id": "t", "name": "Sea", "value": "Places/Sea" }]);
    }
    Json(asset)
}

async fn original(State(fake): State<Arc<Fake>>, Path(id): Path<String>) -> Result<Vec<u8>, StatusCode> {
    if fake.broken.lock().unwrap().contains(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    fake.downloads.fetch_add(1, Relaxed);
    Ok(picture(&id))
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    address
}

async fn immich(fake: Arc<Fake>) -> String {
    let user = |id: &str, name: &str| json!({ "id": id, "name": name, "email": "x@example.org" });
    let me = user("u1", "Ann");
    let albums = json!([{
        "id": "a1", "albumName": "Trip", "description": null, "albumThumbnailAssetId": "beach", "assetCount": 2,
        "albumUsers": [{ "role": "owner", "user": me }, { "role": "editor", "user": user("u2", "bob") },
                       { "role": "viewer", "user": user("u3", "Carol") }],
    }]);
    let faces = json!([{ "id": "f", "imageWidth": 400, "imageHeight": 300, "boundingBoxX1": 100, "boundingBoxX2": 200,
                         "boundingBoxY1": 30, "boundingBoxY2": 330, "person": { "id": "p1", "name": "Rex" } }]);
    let answer = |value: Value| get(move || async move { Json(value) });
    serve(
        Router::new()
            .route("/api/users/me", answer(me))
            .route("/api/albums", answer(albums))
            .route("/api/faces", answer(faces))
            .route("/api/search/metadata", post(search))
            .route("/api/assets/{id}", get(one))
            .route("/api/assets/{id}/original", get(original))
            .with_state(fake),
    )
    .await
}

#[tokio::test]
async fn everything_comes_across_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(Backend::Memory).await.unwrap();
    for name in ["Ann", "Bob"] {
        let made = auth::create_user(&store, name, "correct horse".into(), false).await;
        assert!(made.is_ok());
    }
    let app = Arc::new(App {
        store,
        files: Files::open(dir.path().join("photos"), dir.path(), vec![]).unwrap(),
        previews: Default::default(),
        logins: auth::Logins::new().unwrap(),
        scanning: Default::default(),
    });
    let imago = serve(imago_server::router(app, None).unwrap()).await;
    let mut client = Client::new(&imago, None).unwrap();
    let login =
        LoginRequest { username: "ann".into(), password: "correct horse".into(), device: String::new() };
    client.login(&login).await.unwrap();

    let fake = Arc::new(Fake::default());
    let address = immich(fake.clone()).await;
    let run = async |dry_run| {
        let immich = Immich::new(&address, "key".into()).unwrap();
        Import::new(immich, client.clone(), 2).run(dry_run).await.unwrap()
    };
    assert_eq!((run(true).await.found, fake.downloads.load(Relaxed)), (6, 0));

    // Without its video, a live photo waits for the next time.
    fake.broken.lock().unwrap().push("motion".into());
    let report = run(false).await;
    assert_eq!((report.copied, report.albums, report.people), (4, 1, 1), "{:?}", report.problems);
    assert_eq!(report.problems.len(), 3, "{:?}", report.problems);
    assert!(report.problems[2].contains("Carol"));
    fake.broken.lock().unwrap().clear();
    let report = run(false).await;
    assert_eq!((report.before, report.copied), (4, 2), "{:?}", report.problems);
    let downloads = fake.downloads.load(Relaxed);
    assert_eq!((run(false).await.copied, fake.downloads.load(Relaxed)), (0, downloads));

    // The first of July there, though still June in UTC.
    let july = client.month("2023-07", &Filter::default()).await.unwrap();
    assert_eq!(july.len(), 3);
    assert!(july.iter().any(|t| t.live));
    let beach = client.month("2023-07", &Filter { favorites: true, ..Default::default() }).await.unwrap();
    let beach = client.asset(&beach[0].id).await.unwrap();
    assert_eq!(
        (beach.description.as_str(), beach.tags.as_slice()),
        ("Low tide", &["Places/Sea".to_owned()][..])
    );
    assert_eq!((beach.people[0].name.as_str(), beach.place.city.as_deref()), ("Rex", Some("Sydney")));
    assert_eq!(beach.taken_at + 10 * 3_600_000, beach.local_ms);
    let archived = client.month("2023-07", &Filter { archived: true, ..Default::default() }).await.unwrap();
    assert_eq!(client.asset(&archived[0].id).await.unwrap().visibility, Visibility::Archive);
    let trashed = client.month("2023-07", &Filter { trashed: true, ..Default::default() }).await.unwrap();
    assert_eq!(trashed.len(), 1);

    let albums = client.albums().await.unwrap();
    assert_eq!((albums.len(), albums[0].name.as_str(), albums[0].count), (1, "Trip", 1));
    assert_eq!(albums[0].cover_id.as_ref(), Some(&beach.id));
    assert_eq!((albums[0].members.len(), albums[0].members[0].user.name.as_str()), (1, "Bob"));
}
