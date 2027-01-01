#!/bin/sh
# Puts what dot1os is linked with beside it: parts.sh <chip>
#
# `make image-parts` built it in the image with the tools of the chip. It is copied again when that is another one, to
# target/parts/<chip>.
set -eu
cd "$(dirname "$0")/.."
to=target/parts/$1
if [ "${DOT1OS_USE_CACHED_PARTS:-}" = 1 ] && [ -f "$to/id" ]; then
    exit 0
fi
images=$(image/name.sh)
id=$(docker image inspect --format '{{.Id}}' "$images-tools:$1" 2>/dev/null) || { echo "run make image-parts first" >&2; exit 1; }
[ "$(cat "$to/id" 2>/dev/null)" != "$id" ] || exit 0
rm -rf "$to"
mkdir -p "$to"
box=$(docker create "$images-tools:$1" none)
trap 'docker rm "$box" >/dev/null' EXIT
docker cp -q "$box:/parts/." "$to"
echo "$id" >"$to/id"
