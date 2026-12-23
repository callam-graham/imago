# Roadmap

What is missing, roughly in the order it would be missed. Nothing here is
started unless it says so.

## Finding things

- **Faces**: finding them and putting them together by person. People that come
  from Immich keep their faces; new photos get none.
- **Search by what a photo shows** ("a dog on a beach").
- Both by a worker of its own, in Rust, that is optional. It asks the server for
  work, so the server needs no network and no models, and it can run on another
  machine, one with a GPU perhaps.
- Names of places for coordinates, without asking anyone on the internet, and
  a map. Places that come from Immich are kept.
- Showing photos that are nearly the same.

## Formats

- Previews of AVIF and of raw files, many of which have a JPEG inside.
- Posters for AV1, VP9 and Matroska.
- Converting videos that a browser cannot play, H.265 above all. This is what
  would need ffmpeg: no Rust library does it at a useful speed.
- Motion photos from Android, which have their video at the end of the JPEG.

## The apps

- Using the Android app on a phone. So far it is only known to start, in an emulator.
- A signed APK with each release.
- Freeing space on the phone after a backup.
- Making and sharing albums in the app, which only shows them so far.
- Sharing to Imago from other apps.
- Choosing a whole range of photos in the web interface with one click.

## The server

- A limit on failed sign-ins. Until then, keep it off the open internet.
- Signing in through something else (OpenID Connect).
- Moving between the embedded database and a server.
- A backup of the database while it runs.
- Uploads that go on where they stopped.
- Stacks, and editing photos.
- Watching libraries for changes, rather than scanning on a timer.

## On ruix

- Building the web interface there, rather than taking it from the release.
- Trying the service in a virtual machine, as ruix does with its own.
