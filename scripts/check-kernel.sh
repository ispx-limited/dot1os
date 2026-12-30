#!/bin/sh
# Verifies that every chip branch and pinned KERNEL_COMMIT includes shared
# fixes from the base linux-<series> branch in dot1os-linux.
#
#   scripts/check-kernel.sh [--require] [dot1os-linux-dir]
#
# Always checks that every image/chips/*/chip.conf has KERNEL_REF and a
# 40-character KERNEL_COMMIT. When a dot1os-linux checkout is available
# (argument, DOT1OS_LINUX_DIR, ../dot1os-linux, or ~/.cache/dot1os-linux),
# it also checks ancestry against linux-<series>.
#
# A chip waiting on hardware proof may intentionally lag behind by setting:
#   KERNEL_HOLD_REASON="short reason why this chip pin is held"
set -eu

require=0
if [ "${1:-}" = "--require" ]; then
    require=1
    shift
fi

series="${PATCH_SERIES:-6.12}"
here=$(cd "$(dirname "$0")/.." && pwd)
repo="${1:-${DOT1OS_LINUX_DIR:-}}"
if [ -z "$repo" ]; then
    for candidate in \
        "$here/../dot1os-linux" \
        "${DOT1OS_LINUX_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/dot1os-linux}"; do
        if [ -d "$candidate/.git" ] || [ -f "$candidate/HEAD" ]; then
            repo="$candidate"
            break
        fi
    done
fi

errors=0

for conf in "$here"/image/chips/*/chip.conf; do
    chip=$(basename "$(dirname "$conf")")
    KERNEL_REF=
    KERNEL_COMMIT=
    KERNEL_HOLD_REASON=
    . "$conf"
    if [ -z "$KERNEL_REF" ]; then
        echo "check-kernel.sh: $chip: missing KERNEL_REF in chip.conf" >&2
        errors=1
    fi
    case "$KERNEL_COMMIT" in
        [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f])
            ;;
        *)
            echo "check-kernel.sh: $chip: KERNEL_COMMIT must be a 40-char hex SHA (got '$KERNEL_COMMIT')" >&2
            errors=1
            ;;
    esac
done

base="linux-$series"
if [ -z "$repo" ] || ! git -C "$repo" rev-parse --verify "$base^{commit}" >/dev/null 2>&1; then
    if [ "$require" -eq 1 ]; then
        echo "check-kernel.sh: dot1os-linux repo with branch $base not found" >&2
        exit 1
    fi
    if [ "$errors" -ne 0 ]; then
        exit 1
    fi
    echo "ok: chip.conf pins valid (skipped branch ancestry: $base not found locally)"
    exit 0
fi

branches=$(git -C "$repo" for-each-ref --format='%(refname:short)' "refs/heads/chip/*-$series" | sort)
for branch in $branches; do
    chip="${branch#chip/}"
    chip="${chip%-"$series"}"
    conf="$here/image/chips/$chip/chip.conf"
    KERNEL_HOLD_REASON=
    [ ! -e "$conf" ] || . "$conf"
    if ! git -C "$repo" merge-base --is-ancestor "$base" "$branch"; then
        if [ -n "$KERNEL_HOLD_REASON" ]; then
            echo "hold: $branch held behind $base ($KERNEL_HOLD_REASON)"
        else
            echo "check-kernel.sh: branch $branch is missing commits from $base:" >&2
            git -C "$repo" log --oneline "$branch..$base" >&2
            echo "  Fix: run scripts/merge-linux-to-chips.sh $repo" >&2
            errors=1
        fi
    fi
done

for conf in "$here"/image/chips/*/chip.conf; do
    chip=$(basename "$(dirname "$conf")")
    KERNEL_REF=
    KERNEL_COMMIT=
    KERNEL_HOLD_REASON=
    . "$conf"
    if ! git -C "$repo" cat-file -e "${KERNEL_COMMIT}^{commit}" 2>/dev/null; then
        echo "check-kernel.sh: $chip: KERNEL_COMMIT $KERNEL_COMMIT not found in $repo" >&2
        errors=1
        continue
    fi
    if ! git -C "$repo" merge-base --is-ancestor "$base" "$KERNEL_COMMIT"; then
        if [ -n "$KERNEL_HOLD_REASON" ]; then
            echo "hold: $chip pin $KERNEL_COMMIT held behind $base ($KERNEL_HOLD_REASON)"
        else
            echo "check-kernel.sh: $chip pin ($KERNEL_COMMIT) is missing commits from $base:" >&2
            git -C "$repo" log --oneline "$KERNEL_COMMIT..$base" >&2
            echo "  Fix: merge $base into chip/$chip-$series, push, and update chip.conf" >&2
            echo "  Or set KERNEL_HOLD_REASON=\"...\" in image/chips/$chip/chip.conf while waiting on hardware proof." >&2
            errors=1
        fi
    fi
done

if [ "$errors" -ne 0 ]; then
    exit 1
fi
echo "ok: all chip branches and chip.conf pins include $base"
