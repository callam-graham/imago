# Imago

A private photo library for a homelab, to replace Immich, in Rust: a server, a
web interface and an Android app. Read [docs/architecture.md](docs/architecture.md) first.

## Imago is part of the ruix ecosystem

[ruix](https://github.com/callam-graham/ruix) is the declarative Linux
distribution Imago is meant to run on, as a container behind ruix's proxy.
**Before designing or changing anything about how Imago runs, read**
[Building apps for ruix](https://callam-graham.github.io/ruix/building-apps.html),
the contract for processes, configuration, state, secrets, networking, logging,
cryptography and builds. [docs/ruix.md](docs/ruix.md) says how Imago maps onto
it. Keep that true. Something Imago needs that ruix lacks goes in its last
section, not into a workaround.

## Rules

- **Pure Rust where there is a choice.** No Node or npm. Nothing the server
  needs is a C library or another program without a reason in the change that
  adds it. Kotlin for the Android interface and for what only Android can do;
  whatever can be decided in Rust goes in `crates/ffi`.
- **An original is never altered, replaced or lost.** Files are moved into place
  without replacing any, deleted only through the trash, and read only in libraries.
- **A missing file is not a deleted one.** Neither is an empty directory.
- **Immich is AGPL.** Match what it does, and do not read or copy its code into
  this repository. Check the licences of decoders too: some are AGPL.
- **The server's workspace builds with Rust 1.98**, which is what ruix has, as
  static musl programs. `Cargo.lock` is committed, and nothing may download in a build.
- **Tests use no network.** The importer's run against a made-up Immich and made-up backups of it.
- **All SurrealQL is in `crates/server/src/store.rs`.** If stored documents
  change shape, raise `SCHEMA` and write the migration.
- **What people see is their own**, or shared with them. Every new route needs a
  test that someone else is refused.
- The repository is public. No personal details, host names or real photos in
  code, tests, documents or commits. Commits use the noreply address set in this
  checkout's Git configuration.

## Layout

| | |
|---|---|
| `crates/` | The server's workspace; `crates/ffi`, the app's core, is a workspace of its own |
| `android/` | The app: `build-rust.sh`, then Gradle |
| `docs/` | Also [moving from Immich](docs/immich.md) and [the roadmap](docs/roadmap.md) |
| `scripts/` | `dev-server.sh` runs the server on `./data`; `release-files.sh` packs a release |

## Commands

```sh
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo clippy -p imago-web --target wasm32-unknown-unknown -- -D warnings
cargo test
(cd crates/ffi && cargo test)
(cd crates/web && trunk serve)     # with scripts/dev-server.sh beside it
```

The first build compiles SurrealDB, which takes a while and more than 5 GB of
memory. `cargo clippy` needs half of that; where there is less, let CI run the tests.

A release: raise the version in `Cargo.toml`, commit, and push a tag `vVERSION`.
CI makes a draft release with the static programs and the web interface.
