#!/bin/sh
# Fetches a pinned dot1os-linux chip commit on the host and exports a clean tarball
# for `docker build` so no GitHub credentials ever enter a container (decision 0044).
#
#   image/kernel/fetch.sh <chip> <dest.tar>
#
# Environment overrides:
#   DOT1OS_LINUX_DIR    Path to a local dot1os-linux checkout (skips remote fetch).
#   DOT1OS_LINUX_CACHE  Host bare-repo cache path (default: $HOME/.cache/dot1os-linux).
#   DOT1OS_LINUX_REPO   Remote URL (defaults to GitHub HTTPS, falls back to SSH).
set -eu

chip="$1"
dest="$2"
here=$(cd "$(dirname "$0")/../.." && pwd)
. "$here/image/chips/$chip/chip.conf"

cache="${DOT1OS_LINUX_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/dot1os-linux}"
archives="$cache/archives"
archived="$archives/${KERNEL_COMMIT}.tar.zst"

# Fast path: reuse cached compressed archive across rebuilds and worktrees.
case "$dest" in
    *.zst)
        if [ -f "$archived" ]; then
            ln -f "$archived" "$dest" 2>/dev/null || cp "$archived" "$dest"
            exit 0
        fi
        ;;
esac

if [ -n "${DOT1OS_LINUX_DIR:-}" ]; then
    repo="$DOT1OS_LINUX_DIR"
    if ! git -C "$repo" cat-file -e "${KERNEL_COMMIT}^{commit}" 2>/dev/null; then
        echo "fetch.sh: commit ${KERNEL_COMMIT} not found in DOT1OS_LINUX_DIR=$repo" >&2
        exit 1
    fi
else
    if [ ! -d "$cache" ]; then
        mkdir -p "$(dirname "$cache")"
        git init --bare -q "$cache"
    fi
    if ! git -C "$cache" cat-file -e "${KERNEL_COMMIT}^{commit}" 2>/dev/null; then
        https_url="${DOT1OS_LINUX_REPO:-https://github.com/ispx-limited/dot1os-linux.git}"
        ssh_url="git@github.com:ispx-limited/dot1os-linux.git"
        echo "Fetching ${KERNEL_REF} (${KERNEL_COMMIT}) from dot1os-linux..." >&2
        if ! git -C "$cache" fetch --depth 1 "$https_url" "refs/tags/${KERNEL_REF}:refs/tags/${KERNEL_REF}" 2>/dev/null \
            && ! git -C "$cache" fetch --depth 1 "$https_url" "$KERNEL_COMMIT" 2>/dev/null; then
            if [ -n "${DOT1OS_LINUX_REPO:-}" ]; then
                echo "fetch.sh: failed to fetch ${KERNEL_REF} from ${https_url}" >&2
                exit 1
            fi
            git -C "$cache" fetch --depth 1 "$ssh_url" "refs/tags/${KERNEL_REF}:refs/tags/${KERNEL_REF}" \
                || git -C "$cache" fetch --depth 1 "$ssh_url" "$KERNEL_COMMIT"
        fi
    fi
    repo="$cache"
fi

actual=$(git -C "$repo" rev-parse "${KERNEL_COMMIT}^{commit}")
if [ "$actual" != "$KERNEL_COMMIT" ]; then
    echo "fetch.sh: expected ${KERNEL_COMMIT}, got ${actual}" >&2
    exit 1
fi

case "$dest" in
    *.zst)
        mkdir -p "$archives"
        tmp="$archived.tmp.$$"
        git -C "$repo" archive --format=tar "$KERNEL_COMMIT" | zstd -1 -T0 -q > "$tmp"
        mv -f "$tmp" "$archived"
        ln -f "$archived" "$dest" 2>/dev/null || cp "$archived" "$dest"
        ;;
    *) git -C "$repo" archive --format=tar "$KERNEL_COMMIT" > "$dest" ;;
esac
