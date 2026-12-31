#!/bin/sh
# Takes away the old shared cache images of one chip or architecture.
#
#   image/drop-old-cache.sh dot1os-cache-kernel virt
#
# Each change to what a kernel is built from makes a new `<key>-<hash>` tag, some 4 GB for a
# kernel, and nothing else removes the one before it. Their layers also hold the build cache
# of Docker, which it cannot trim while a tag names them.
# Kept are the two newest, and any that another tag names: a tree still uses that one, and
# taking the cache tag off it would free nothing.
set -eu
repo="$1"
key="$2"
keep=2

docker image ls --no-trunc --format '{{.CreatedAt}}	{{.ID}}	{{.Tag}}' "$repo" |
    awk -F'\t' -v key="$key" 'index($3, key "-") == 1 && length($3) == length(key) + 17' |
    sort -r |
    tail -n +$((keep + 1)) |
    while IFS='	' read -r _ id tag; do
        [ "$(docker image inspect --format '{{len .RepoTags}}' "$id")" -le 1 ] || continue
        docker image rm "$repo:$tag" >/dev/null || continue
        echo "dropped old cache $repo:$tag"
    done
