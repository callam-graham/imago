# Architecture

```
 browser ──► imago-web (Leptos, WebAssembly) ─┐
 phone ───► Kotlin ─► imago-ffi ─► imago-client ┼─► imago-server ─► SurrealDB, embedded or a server
 Immich ──► imago-import ───────► imago-client ┘        │
                                                        └─► files: photos, previews, libraries
```

| Crate | |
|---|---|
| `protocol` | What goes over the wire, and the calendar. Everything else uses it, the browser too |
| `media` | What a file is, what it says about itself, and previews of it. Knows nothing of servers |
| `server` | The HTTP interface, the database, scans and the queue of previews |
| `client` | The HTTP interface from the other side, for the importer and the app |
| `import` | `imago-import`, which copies an [Immich library](immich.md) from a backup, or from Immich as it runs |
| `web` | The web interface: static files that the server hands out |
| `ffi` | The Android app's core. A workspace of its own, as it is built for another machine |

`android/` has the Kotlin: screens, the photos on the phone, and when Android
lets a backup run. Whatever could be decided in Rust is.

## Files are the point

Uploads go to `photos/.incoming` while their hash is taken, then to
`photos/USER/YEAR/MONTH/NAME`. The move never replaces a file; a second
`IMG_0001.jpg` gets another name. If the same bytes are there already, for the
same person, the first copy stays and the second is dropped. Nothing ever
writes into an original: corrections of a date or a place are in the database.

A library (`--library USER=DIR`) is only read. A file that has gone is marked
as missing and not forgotten, since a disk that is not mounted looks the same;
if it comes back, or turns up under another name, its albums and descriptions
are still there. A directory that is empty or cannot be read changes nothing.

Everything in `data/previews` can be made again from the originals.

## The database

The database is the truth, and all of it is in memory too: about 1 KB for each
photo. The timeline, filters and search are plain loops over it, so there is
nothing to tune and no page waits for a query. Two things follow: **one server
per database**, and changes made in the database by other means are not seen
until a restart.

All SurrealQL is in `crates/server/src/store.rs`, where documents are stored
whole. It is embedded (SurrealKV, in `data/db`) unless `--db ws://…` names a
server.

## Previews

Two JPEGs of each photo: a small one for the grid, and one that fills a screen.
A few threads make them in the background, starting again after a restart with
what is not done. The decoders are Rust, without `unsafe` in this repository,
and each file is decoded on its own, so that a damaged one costs only its own
preview.

Videos get a poster from their first keyframe, if they are MP4 or QuickTime
with H.264 or H.265. They are played as they are, by the browser or the phone:
nothing is converted.

## Signing in

Passwords are kept as Argon2id. A session is a random token, in a cookie for
the browser or a header for the app, and the database has only its hash. A link
to an album has a random key, which gives that album and nothing else.
Originals are left out unless the link allows them, for they say where a photo
was taken.

## The backup

The app lists the phone's photos and videos and asks the core what to do. The
core remembers what it has sent, hashes the rest, asks the server which hashes
it lacks, and uploads those. WorkManager runs it when there is network, on
Wi-Fi only unless told otherwise. Nothing is ever deleted from the phone.
