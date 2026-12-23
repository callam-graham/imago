# Imago on ruix

Imago is written to run on [ruix](https://github.com/callam-graham/ruix) and
follows [Building apps for ruix](https://callam-graham.github.io/ruix/building-apps.html).
Nothing ties it to ruix: the same program runs under systemd or by hand.

**It runs as a native container**, not as a WebAssembly component. It keeps a
database open, makes previews on several threads and scans in the background,
and none of that fits WASI 0.2.

| The contract | Imago |
|---|---|
| Configuration | Arguments, or `IMAGO_*` environment variables. No configuration file. `imago-server --help` |
| State | `--data`, with the database, the previews and the photos; `--photos` puts the photos on another disk |
| Libraries | Each `--library USER=DIR`; read only |
| Secrets | `--admin-password-file` (first start only), and `--db-password-file` with a SurrealDB server |
| Network, in | `--listen unix:/run/imago/http.sock`, plain HTTP/1.1 behind `ruix-proxy`; uses `X-Forwarded-Proto` |
| Network, out | None, unless `--db` names a SurrealDB server. The container needs no network |
| Programs | None. HEIC, H.264 and H.265 are decoded by Rust libraries |
| Signals | Ends on SIGTERM, even while files are being sent |
| Logs | Standard error, one line for each event. `IMAGO_LOG=debug` for more |
| Cryptography | The server speaks no TLS. The app and the importer: rustls with aws-lc-rs, which prefers X25519MLKEM768. Passwords: Argon2id |
| Build | `cargo build --release --locked -p imago-server -p imago-import`; no network, no Node. The web interface is a separate archive of static files for `--web`, attached to each release |

## Which database

The embedded one, unless there is a reason. Imago keeps all documents in
memory and has the database to itself, so a server of its own brings it nothing;
what it brings the machine is one place to back up and to look at. With
ruix's `surrealdb-service-type`, make a user for the database `imago` in the
namespace `imago`, with the role `EDITOR`, and pass
`--db ws://127.0.0.1:8000 --db-password-file FILE`. The container then needs
`(host-network)`. Imago waits for a database that is not up yet.

Moving from one kind to the other later has no tool yet.

## The package and the service

They are in the ruix channel: `scheme/lib/imago.scm` pins a release, and
`scheme/lib/services/imago.scm` runs it as the account `imago` in a container
without a network. `scheme/systems/photos.scm` there is a whole machine with it:

```scheme
(service imago-service-type
         (imago-configuration
          (list (imago-library "Ann" "/srv/photos/Ann"))
          (imago-photos "/srv/imago")))
(service reverse-proxy-service-type
         (reverse-proxy-configuration
          (list (proxy-route "photos.example.org" (unix-backend "/run/imago" "http.sock")))))
```

The administrator's first password is the secret `imago/admin`. A library is left
out until its user exists: create the user, then restart the service. The machine
also gets the command `imago-import`, for [moving from Immich](immich.md).

An upload can take minutes, and the proxy passes it on as it arrives, without
a limit on its size. The Android app trusts the certificates the phone trusts,
so a private authority has to be installed on the phone.

## What Imago needs from ruix

ruix's roadmap keeps a list, "What the apps need". From Imago:

- The `wasm32-unknown-unknown` target, wasm-bindgen and Trunk, to build the web
  interface on ruix rather than ship it as prebuilt files.
- Later, for finding faces and searching by content: a way to run a second,
  optional container beside the server with models as pinned files, and access
  to a GPU from it. On a processor alone it should work, slowly.
- Later, and only for videos that a browser cannot play: ffmpeg. **Previews do
  not need it.**
