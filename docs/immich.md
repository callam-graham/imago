# Moving from Immich

`imago-import` copies a person's Immich library to Imago. It reads a **backup** of
Immich, and neither Immich nor its database has to run. It can also read a
[running Immich](#from-a-running-immich). It changes nothing in either.

## What to keep of Immich

Immich's media directory, which its configuration calls `UPLOAD_LOCATION`, whole:

| In it | |
|---|---|
| `upload`, `library` | The originals. Without these there is nothing to import |
| `backups` | A dump of the database for each of the last nights. The import takes the newest |
| `encoded-video` | Can be left out. The import then takes motion photos from Android phones without their videos as separate files; the photo still has it inside |
| `thumbs` | Can be left out |

Before Immich is switched off for good, make one more dump, so that it has the
newest photos: under *Administration → Job queues* there is a job for it.
A dump made by hand will do too: `pg_dump` or `pg_dumpall`, as SQL, compressed
with gzip or not.

**External libraries** are outside that directory, and need a backup of their own.

## Importing

1. In Imago, as the administrator, add a user for each person in Immich, with the
   name that they had there.
2. For each of them, put their Imago password into a file, and run:

```sh
imago-import --backup /srv/immich --immich-user ann@example.org \
    --imago http://IMAGO:8430 --user Ann --password-file ann.password --dry-run
```

`--dry-run` says what there is, and which originals the backup lacks. Without it
the copying starts. It can be stopped at any time and started again: what is
finished is not copied twice, and what was left half done is completed.

- `--immich-user` is a name or an address in Immich. It is not needed if the
  backup has one person only.
- `--dump FILE` names a dump that is not in `backups`.
- `--external /mnt/photos=/srv/photos` says that the external library which Immich
  had at `/mnt/photos` is at `/srv/photos`. Its photos are then copied like the rest.
  If they should stay where they are, give the directory to Imago with `--library`
  first, and let it finish looking through it. The import finds that Imago has these
  files, and only adds what was said about them.

Dumps are read by what is in them, and not by Immich's version. The tables of
Immich 1.120 to 4.0 are known. This has been tested with made-up backups; begin
with `--dry-run`, and keep the backup until you have looked through the result.

## From a running Immich

Each person makes an API key in Immich, under *Account settings*, which can read
assets, download them, and read albums and people. Then, in place of `--backup`:

```sh
imago-import --immich http://IMMICH:2283 --immich-key-file ann.key …
```

Run it a last time just before switching over, to fetch the newest photos. It was
written for Immich 4's API.

## What comes along

| In Immich | In Imago |
|---|---|
| Photos and videos | The original files. A file that no longer has the checksum it was uploaded with is copied, with a warning |
| When and where they were taken | As Immich shows it, corrections included |
| Descriptions, ratings, tags | The same |
| Favourites, archive, trash | The same |
| Live photos | The photo and its video, together |
| Albums | With their description and cover |
| Albums shared with others | Shared with the Imago users of the same name. Import the owner's library first, then those of the others, whose photos join the album |
| People | Names, birth dates, who is hidden, and where the faces are |

## What does not

- **The locked folder**, which Immich shows only after a PIN. The import says how
  much a backup has in it. To have it in Imago, take things out of it before the dump.
- **Stacks.** All their photos come, each on its own.
- **Edits made in Immich.** The original comes.
- **Links** that share something with anyone. Make them again.
- **Accounts.** Passwords cannot be read out of Immich.
