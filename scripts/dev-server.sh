#!/bin/sh
# Run the server with its state in ./data. Sign in as "admin" with the password
# "dev password". Extra arguments are passed on.
set -eu
cd "$(dirname "$0")/.."
mkdir -p data
[ -e data/admin.password ] || (umask 077 && echo "dev password" >data/admin.password)
web=crates/web/dist
[ -e "$web/index.html" ] && set -- --web "$web" "$@"
exec cargo run -p imago-server -- --data data --admin-password-file data/admin.password "$@"
