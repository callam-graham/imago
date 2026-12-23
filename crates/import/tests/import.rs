//! From something that answers as Immich does, and from made-up backups, to a real Imago server.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use imago_client::Client;
use imago_import::backup::{Backup, External, newest_dump};
use imago_import::immich::Immich;
use imago_import::{Import, Source};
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

/// An Imago with Ann and Bob, and each of them signed in.
async fn imago(dir: &std::path::Path) -> [Client; 2] {
    let store = Store::open(Backend::Memory).await.unwrap();
    for name in ["Ann", "Bob"] {
        let made = auth::create_user(&store, name, "correct horse".into(), false).await;
        assert!(made.is_ok());
    }
    let app = Arc::new(App {
        store,
        files: Files::open(dir.join("photos"), dir, vec![]).unwrap(),
        previews: Default::default(),
        logins: auth::Logins::new().unwrap(),
        scanning: Default::default(),
    });
    let address = serve(imago_server::router(app, None).unwrap()).await;
    let mut clients = [Client::new(&address, None).unwrap(), Client::new(&address, None).unwrap()];
    for (client, name) in clients.iter_mut().zip(["ann", "bob"]) {
        let login =
            LoginRequest { username: name.into(), password: "correct horse".into(), device: String::new() };
        client.login(&login).await.unwrap();
    }
    clients
}

#[tokio::test]
async fn everything_comes_across_once() {
    let dir = tempfile::tempdir().unwrap();
    let [client, _] = imago(dir.path()).await;

    let fake = Arc::new(Fake::default());
    let address = immich(fake.clone()).await;
    let run = async |dry_run| {
        let immich = Immich::new(&address, "key".into()).unwrap();
        Import::new(Source::Live(immich), client.clone(), 2).run(dry_run).await.unwrap()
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

/// A table as a dump has it. Nothing, `t` and `f` are as PostgreSQL writes them.
fn table(name: &str, columns: &str, rows: &[&[&str]]) -> String {
    let rows: String = rows.iter().map(|row| row.join("\t") + "\n").collect();
    format!("COPY public.{name} ({columns}) FROM stdin;\n{rows}\\.\n\n")
}

fn write(path: std::path::PathBuf, content: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn compressed(text: &str) -> Vec<u8> {
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut out, text.as_bytes()).unwrap();
    out.finish().unwrap()
}

fn sha1(id: &str) -> String {
    Sha1::digest(picture(id)).iter().fold("\\\\x".into(), |all, byte| format!("{all}{byte:02x}"))
}

const N: &str = "\\N";

/// As a new Immich leaves it, with two people.
#[tokio::test]
async fn a_backup_is_enough() {
    let dir = tempfile::tempdir().unwrap();
    let [ann, bob] = imago(dir.path()).await;
    let media = dir.path().join("immich");
    let elsewhere = dir.path().join("nas");
    for (path, id) in [
        ("library/ann/2023/beach.jpg", "beach"),
        ("upload/u1/aa/live.jpg", "live"),
        ("upload/u1/aa/live.mov", "motion"),
        ("upload/u1/aa/pixel.jpg", "pixel"),
        ("upload/u1/aa/old.jpg", "old"),
        ("upload/u1/aa/bin.jpg", "bin"),
        ("upload/u1/aa/secret.jpg", "secret"),
        ("upload/u2/aa/bobs.jpg", "bobs"),
    ] {
        write(media.join(path), &picture(id));
    }
    write(elsewhere.join("trips/far.jpg"), &picture("far"));

    let asset = |id: &str, owner: &str, path: &str, visibility: &str, rest: [&str; 5]| {
        let sum = if id == "far" { "\\\\x00ff".to_owned() } else { sha1(id) };
        let [favourite, deleted, status, live, library] = rest;
        [id, owner, path, &sum, &format!("{id}.jpg"), visibility, favourite, deleted, status, live, library]
            .map(str::to_owned)
            .into_iter()
            .chain(
                ["2023-07-01 00:30:00+02", "2023-07-01 00:30:00+02", "2023-07-01 10:30:00+02"]
                    .map(str::to_owned),
            )
            .collect::<Vec<_>>()
    };
    let plain = ["f", N, "active", N, N];
    let assets = [
        asset("beach", "u1", "/data/library/ann/2023/beach.jpg", "timeline", ["t", N, "active", N, N]),
        asset("live", "u1", "/data/upload/u1/aa/live.jpg", "timeline", ["f", N, "active", "motion", N]),
        asset("motion", "u1", "/data/upload/u1/aa/live.mov", "hidden", plain),
        // Its video can be made again, and is not in the backup.
        asset("pixel", "u1", "/data/upload/u1/aa/pixel.jpg", "timeline", ["f", N, "active", "part", N]),
        asset("part", "u1", "/data/encoded-video/u1/aa/part-MP.mp4", "hidden", plain),
        asset("old", "u1", "/data/upload/u1/aa/old.jpg", "archive", plain),
        asset(
            "bin",
            "u1",
            "/data/upload/u1/aa/bin.jpg",
            "timeline",
            ["f", "2024-01-01 00:00:00+01", "trashed", N, N],
        ),
        asset(
            "gone",
            "u1",
            "/data/upload/u1/aa/gone.jpg",
            "timeline",
            ["f", "2024-01-01 00:00:00+01", "deleted", N, N],
        ),
        asset("lost", "u1", "/data/upload/u1/aa/lost.jpg", "timeline", plain),
        asset("secret", "u1", "/data/upload/u1/aa/secret.jpg", "locked", plain),
        asset("far", "u1", "/mnt/photos/trips/far.jpg", "timeline", ["f", N, "active", N, "lib"]),
        asset("bobs", "u2", "/data/upload/u2/aa/bobs.jpg", "timeline", plain),
    ];
    let assets: Vec<Vec<&str>> = assets.iter().map(|row| row.iter().map(String::as_str).collect()).collect();
    let assets: Vec<&[&str]> = assets.iter().map(Vec::as_slice).collect();
    let dump = [
        table("\"user\"", "id, name, email", &[&["u1", "Ann", "ann@example.org"], &["u2", "Bob", "bob@example.org"]]),
        table(
            "asset",
            "id, \"ownerId\", \"originalPath\", checksum, \"originalFileName\", visibility, \"isFavorite\", \
             \"deletedAt\", status, \"livePhotoVideoId\", \"libraryId\", \"fileCreatedAt\", \"fileModifiedAt\", \
             \"localDateTime\"",
            &assets,
        ),
        table(
            "asset_exif",
            "\"assetId\", description, rating, latitude, longitude, city, state, country",
            &[&["beach", "Low\\ntide", "4", "-33.89", "151.27", "Sydney", N, "Australia"]],
        ),
        table("tag", "id, value", &[&["t", "Places/Sea"]]),
        table("tag_asset", "\"assetId\", \"tagId\"", &[&["beach", "t"]]),
        table(
            "person",
            "\"ownerId\", \"personGroupId\", name, \"birthDate\", \"isHidden\"",
            &[&["u2", "g1", "The dog", N, "f"], &["u1", "g1", "Rex", "2015-02-03", "f"]],
        ),
        table(
            "asset_face",
            "\"assetId\", \"personGroupId\", \"imageWidth\", \"imageHeight\", \"boundingBoxX1\", \"boundingBoxY1\", \
             \"boundingBoxX2\", \"boundingBoxY2\", \"deletedAt\", \"isVisible\"",
            &[
                &["beach", "g1", "400", "300", "100", "30", "200", "330", N, "t"],
                &["beach", "g1", "400", "300", "1", "3", "2", "3", "2024-01-01 00:00:00+01", "t"],
            ],
        ),
        table(
            "album",
            "id, \"albumName\", description, \"albumThumbnailAssetId\", \"deletedAt\"",
            &[&["a1", "Trip", "By the sea", "beach", N], &["a2", "Thrown away", "", N, "2024-01-01 00:00:00+01"]],
        ),
        table(
            "album_user",
            "\"albumId\", \"userId\", role",
            &[&["a1", "u1", "owner"], &["a1", "u2", "editor"], &["a2", "u1", "owner"]],
        ),
        table("album_asset", "\"albumId\", \"assetId\"", &[&["a1", "beach"], &["a1", "far"], &["a1", "bobs"]]),
    ]
    .concat();
    let backups = media.join("backups");
    write(backups.join("immich-db-backup-1735700000000.sql.gz"), b"an older one");
    write(backups.join("immich-db-backup-20261201T020000-v4.0.1-pg14.sql.gz"), &compressed(&dump));
    write(backups.join("immich-db-backup-20261202T020000-v4.0.1-pg14.sql.gz.tmp"), b"half of one");

    let open = |user| {
        let external = vec![External { was: "/mnt/photos".into(), is: elsewhere.clone() }];
        Backup::open(&media, &newest_dump(&media).unwrap(), user, external)
    };
    assert!(open(None).is_err());
    let run = async |client: &Client, user, dry_run| {
        let from = Source::Backup(Box::new(open(Some(user)).unwrap()));
        Import::new(from, client.clone(), 2).run(dry_run).await.unwrap()
    };

    // What is not in the backup is known before anything is copied.
    let report = run(&ann, "Ann", true).await;
    assert_eq!((report.found, report.copied, report.problems.len()), (8, 0, 2), "{:?}", report.problems);
    assert!(report.problems[0].contains("locked") && report.problems[1].contains("lost.jpg"));
    let report = run(&ann, "ann@example.org", false).await;
    assert_eq!((report.copied, report.albums, report.people), (7, 1, 1), "{:?}", report.problems);
    assert_eq!(report.problems.len(), 2, "{:?}", report.problems);
    let report = run(&ann, "Ann", false).await;
    assert_eq!((report.before, report.copied), (7, 0), "{:?}", report.problems);
    let report = run(&bob, "Bob", false).await;
    assert_eq!((report.found, report.copied, report.albums), (1, 1, 1), "{:?}", report.problems);

    let july = ann.month("2023-07", &Filter::default()).await.unwrap();
    assert_eq!((july.len(), july.iter().filter(|t| t.live).count()), (4, 1));
    let beach = ann.month("2023-07", &Filter { favorites: true, ..Default::default() }).await.unwrap();
    let beach = ann.asset(&beach[0].id).await.unwrap();
    assert_eq!(
        (beach.description.as_str(), beach.tags.as_slice()),
        ("Low\ntide", &["Places/Sea".to_owned()][..])
    );
    assert_eq!((beach.people.len(), beach.people[0].name.as_str()), (1, "Rex"));
    assert_eq!((beach.place.city.as_deref(), beach.rating), (Some("Sydney"), Some(4)));
    assert_eq!(beach.taken_at + 10 * 3_600_000, beach.local_ms);
    for filter in
        [Filter { archived: true, ..Default::default() }, Filter { trashed: true, ..Default::default() }]
    {
        assert_eq!(ann.month("2023-07", &filter).await.unwrap().len(), 1);
    }
    let albums = ann.albums().await.unwrap();
    assert_eq!((albums.len(), albums[0].name.as_str(), albums[0].count), (1, "Trip", 3));
    assert_eq!(albums[0].cover_id.as_ref(), Some(&beach.id));

    // The backup is as it was.
    assert_eq!(std::fs::read(media.join("library/ann/2023/beach.jpg")).unwrap(), picture("beach"));
    assert_eq!(std::fs::read(elsewhere.join("trips/far.jpg")).unwrap(), picture("far"));
}

/// As Immich 1.120 left it, when nearly everything was called something else.
#[tokio::test]
async fn an_old_backup_will_do() {
    let dir = tempfile::tempdir().unwrap();
    let [ann, _] = imago(dir.path()).await;
    let media = dir.path().join("immich");
    for id in ["beach", "old"] {
        write(media.join(format!("upload/u1/aa/{id}.jpg")), &picture(id));
    }
    let (beach, old) = (sha1("beach"), sha1("old"));
    let at = "2023-06-30 22:30:00+00";
    let dump = [
        "\\connect immich\n".to_owned(),
        table("users", "id, name, email", &[&["u1", "Ann", "ann@example.org"]]),
        table(
            "assets",
            "id, \"ownerId\", \"originalPath\", checksum, \"originalFileName\", \"isArchived\", \"isVisible\", \
             \"deletedAt\", \"fileCreatedAt\", \"fileModifiedAt\", \"localDateTime\"",
            &[
                &["beach", "u1", "upload/upload/u1/aa/beach.jpg", &beach, "beach.jpg", "f", "t", N, at, at, at],
                &["old", "u1", "upload/upload/u1/aa/old.jpg", &old, "old.jpg", "t", "t", N, at, at, at],
            ],
        ),
        table("exif", "\"assetId\", description", &[&["beach", "Low tide"]]),
        table("tags", "id, value", &[&["t", "Sea"]]),
        table("tag_asset", "\"assetsId\", \"tagsId\"", &[&["beach", "t"]]),
        table("person", "id, \"ownerId\", name, \"isHidden\"", &[&["p1", "u1", "Rex", "f"]]),
        table(
            "asset_faces",
            "\"assetId\", \"personId\", \"imageWidth\", \"imageHeight\", \"boundingBoxX1\", \"boundingBoxY1\", \
             \"boundingBoxX2\", \"boundingBoxY2\"",
            &[&["beach", "p1", "400", "300", "100", "30", "200", "130"]],
        ),
        table("albums", "id, \"ownerId\", \"albumName\", description, \"deletedAt\"", &[&["a1", "u1", "Trip", "", N]]),
        table("albums_assets_assets", "\"albumsId\", \"assetsId\"", &[&["a1", "beach"], &["a1", "old"]]),
        table("albums_shared_users_users", "\"albumsId\", \"usersId\", role", &[]),
    ]
    .concat();
    let file = dir.path().join("dump.sql");
    write(file.clone(), dump.as_bytes());

    let from = Source::Backup(Box::new(Backup::open(&media, &file, None, vec![]).unwrap()));
    let report = Import::new(from, ann.clone(), 2).run(false).await.unwrap();
    assert_eq!((report.copied, report.albums, report.people), (2, 1, 1), "{:?}", report.problems);
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let june = ann.month("2023-06", &Filter::default()).await.unwrap();
    assert_eq!(june.len(), 1);
    let beach = ann.asset(&june[0].id).await.unwrap();
    assert_eq!((beach.description.as_str(), beach.tags.as_slice()), ("Low tide", &["Sea".to_owned()][..]));
    assert_eq!(beach.people[0].name, "Rex");
    assert_eq!(ann.albums().await.unwrap()[0].count, 2);
}
