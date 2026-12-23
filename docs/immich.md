# Moving from Immich

`imago-import` copies a person's Immich library to Imago over both servers' web
interfaces. It changes nothing in Immich. It was written for Immich 4's API.

1. In Imago, as the administrator, add a user for each person in Immich.
2. Each person makes an API key in Immich, under *Account settings*. It needs to
   read assets, download them, and read albums and people.
3. For each person, put the key and their Imago password into files, and run:

```sh
imago-import --immich http://IMMICH:2283 --immich-key-file ann.key \
    --imago http://IMAGO:8430 --user Ann --password-file ann.password --dry-run
```

`--dry-run` only says what there is. Without it the copying starts. It can be
stopped at any time and started again: what is finished is not copied twice, and
what was left half done is completed. Run it a last time just before switching
over, to fetch the newest photos.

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

- **The locked folder**, which Immich shows only after a PIN. Take things out of
  it first.
- **Stacks.** All their photos come, each on its own.
- **Edits made in Immich.** The original comes.
- **Links** that share something with anyone. Make them again.
- **Accounts.** Passwords cannot be read out of Immich.

Photos in Immich's external libraries are copied like the rest. If they should
stay where they are, give the directory to Imago with `--library` instead.
