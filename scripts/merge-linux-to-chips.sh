#!/bin/sh
# Merges the shared Linux base branch into every chip branch in dot1os-linux.
#
#   scripts/merge-linux-to-chips.sh [dot1os-linux-dir]
#
# Never rebases or force-pushes shared branches, so every previously pinned
# KERNEL_COMMIT stays permanently reachable for reproducible builds and
# GPL-2.0 source history. Stops on the first merge conflict so a human or
# coding agent can resolve it cleanly in C.
set -eu

series="${PATCH_SERIES:-6.12}"
repo="${1:-${DOT1OS_LINUX_DIR:-}}"
if [ -z "$repo" ]; then
    here=$(cd "$(dirname "$0")/.." && pwd)
    if [ -d "$here/../dot1os-linux/.git" ]; then
        repo="$here/../dot1os-linux"
    else
        echo "usage: $0 <dot1os-linux-dir> (or set DOT1OS_LINUX_DIR)" >&2
        exit 1
    fi
fi

base="linux-$series"
if ! git -C "$repo" rev-parse --verify "$base^{commit}" >/dev/null 2>&1; then
    echo "merge-linux-to-chips.sh: branch $base not found in $repo" >&2
    exit 1
fi

if [ -n "$(git -C "$repo" status --porcelain)" ]; then
    echo "merge-linux-to-chips.sh: working tree in $repo is not clean" >&2
    exit 1
fi

branches=$(git -C "$repo" for-each-ref --format='%(refname:short)' "refs/heads/chip/*-$series" | sort)
if [ -z "$branches" ]; then
    echo "merge-linux-to-chips.sh: no chip/*-$series branches found in $repo" >&2
    exit 1
fi

for branch in $branches; do
    echo "=== Merging $base into $branch ==="
    git -C "$repo" checkout -q "$branch"
    if git -C "$repo" merge-base --is-ancestor "$base" "$branch"; then
        echo "$branch already contains $base"
    elif ! git -C "$repo" merge --no-edit "$base"; then
        echo "" >&2
        echo "CONFLICT while merging $base into $branch in $repo." >&2
        echo "Resolve the C conflict, run 'git -C $repo commit', then rerun this script." >&2
        exit 1
    fi
done

git -C "$repo" checkout -q "$base"

echo ""
echo "=== Updated KERNEL_COMMIT values ==="
for branch in $branches; do
    chip="${branch#chip/}"
    chip="${chip%-"$series"}"
    sha=$(git -C "$repo" rev-parse "$branch")
    printf '%s: KERNEL_COMMIT=%s\n' "$chip" "$sha"
done
echo ""
echo "Push with: git -C $repo push origin $base $(echo "$branches" | tr '\n' ' ')"
echo "Never use --force on shared branches."
