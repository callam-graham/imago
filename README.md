# Imago

A private photo library for a homelab, to replace Immich or Google Photos. The
server, the web interface and the core of the Android app are written in Rust.

**It is young.** It has tests and has not been lived with yet. Keep your
originals elsewhere too, and keep Imago inside your network or behind a VPN.
[The roadmap](docs/roadmap.md) says what is missing; the largest gaps are
finding faces and searching by what a photo shows.

- **Your files stay your files.** Uploads are kept as they were, in
  `NAME/YEAR/MONTH/`, and never altered. Directories of photos that you have
  already can be shown where they are; Imago only reads them.
- **A timeline of everything**, with albums, favourites, an archive, a trash,
  people, places, memories of past years, and search by name, description,
  tag, camera and place.
- **Sharing** of albums with others on the server, to look at or to add to, and
  with anyone by link.
- **JPEG, HEIC, PNG, WebP, GIF and TIFF, and posters of H.264 and H.265 videos**,
  without ffmpeg or any other program. Live photos are kept together.
- **An Android app** that backs up the phone's photos in the background.
- **Moving from Immich**: photos, albums, favourites, people and descriptions
  [come along](docs/immich.md), from a backup, without Immich running.
- **One program and one directory.** The database, SurrealDB, is inside. A
  SurrealDB server can be used instead.

It is part of [ruix](https://github.com/callam-graham/ruix), where it runs as a
container, but runs on any Linux: see [docs/ruix.md](docs/ruix.md).

## Try it

With Rust 1.98 or newer, and [Trunk](https://trunkrs.dev) for the web interface:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked trunk
(cd crates/web && trunk build --release)
cargo build --release -p imago-server

echo "a good password" > admin.password
target/release/imago-server --data data --web crates/web/dist \
    --admin-password-file admin.password
```

Open <http://127.0.0.1:8430> and sign in as `admin`. To show photos that are
somewhere already, add `--library admin=/srv/photos`. `--help` lists the rest,
and everything can be set with `IMAGO_*` variables too. To be reached from
other machines it needs `--listen 0.0.0.0:8430`, or better, a proxy that adds
HTTPS.

## The Android app

Kotlin and Jetpack Compose for the interface; signing in, hashing, uploading
and deciding what to back up are Rust, called through
[UniFFI](https://mozilla.github.io/uniffi-rs/). It needs Android 13. The build
needs the Android SDK and NDK, `cargo-ndk`, and Java 21:

```sh
rustup target add aarch64-linux-android
android/build-rust.sh
(cd android && ./gradlew assembleDebug)
```

Every CI run has an APK among its artifacts, signed with a throwaway key. **It
starts in an emulator, and has not yet been used on a phone or with a server.**

## More

[Architecture](docs/architecture.md) ·
[Moving from Immich](docs/immich.md) ·
[Running on ruix](docs/ruix.md) ·
[Roadmap](docs/roadmap.md)

MIT licence. Imago shares no code with Immich.
