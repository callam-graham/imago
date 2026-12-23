#!/bin/sh
# Pack the static programs and the web interface for a release, with their checksums.
# The same input always gives the same archives.
#   scripts/release-files.sh DIR_OF_PROGRAMS WEB_DIST OUT_DIR
set -eu
programs=$(realpath "$1") dist=$(realpath "$2") out=$3
cd "$(dirname "$0")/.."
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
[ -n "$version" ] && [ -f "$dist/index.html" ]
mkdir -p "$out"
out=$(realpath "$out")
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT

web=imago-web-$version
mkdir "$work/$web"
cp -r "$dist/." LICENSE "$work/$web/"

bin=imago-$version-x86_64-linux-musl
mkdir "$work/$bin"
install -m 755 "$programs/imago-server" "$programs/imago-import" "$work/$bin/"
cp LICENSE README.md "$work/$bin/"

for name in "$web" "$bin"; do
    tar -C "$work" --sort=name --format=ustar --mtime=@0 --owner=0 --group=0 --numeric-owner \
        --mode=u=rwX,go=rX -cf - "$name" | gzip -9n >"$out/$name.tar.gz"
done
cd "$out"
sha256sum "$web.tar.gz" "$bin.tar.gz" | tee SHA256SUMS
