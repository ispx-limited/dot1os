#!/bin/sh
# Fast single-DTB preflight check before running a full kernel Docker build.
#
#   image/kernel/check-dtb.sh <model|--all> [dot1os-linux-dir]
#
# Runs cpp and dtc on the target board's .dts (or image/routers/<model>/board.dts
# when present) using the local dot1os-linux working tree when available, or by
# extracting arch/<ARCH>/boot/dts and include from the pinned KERNEL_COMMIT.
# Falls back to cpp and dtc inside a local kernel Docker image when dtc is not
# installed on the host.
set -eu

target="${1:-}"
if [ -z "$target" ]; then
    echo "usage: $0 <model|--all> [dot1os-linux-dir]" >&2
    exit 2
fi

here=$(cd "$(dirname "$0")/../.." && pwd)
repo="${2:-${DOT1OS_LINUX_DIR:-}}"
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

if [ -z "$repo" ] || { [ ! -d "$repo/.git" ] && [ ! -f "$repo/HEAD" ]; }; then
    echo "check-dtb.sh: dot1os-linux repository not found (set DOT1OS_LINUX_DIR or pass path)" >&2
    exit 1
fi

is_worktree=0
if [ -d "$repo/.git" ] || [ -f "$repo/.git" ]; then
    if [ "$(git -C "$repo" rev-parse --is-bare-repository 2>/dev/null || echo true)" = "false" ]; then
        is_worktree=1
    fi
fi

kernel_image=""
find_kernel_image() {
    if [ -n "$kernel_image" ]; then
        return 0
    fi
    kernel_image=$(docker images --format '{{.Repository}}:{{.Tag}}' 2>/dev/null \
        | grep -E '^(dot1os-cache-kernel:|.*-kernel:)' | head -n 1 || true)
    [ -n "$kernel_image" ]
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

check_one() {
    model="$1"
    if [ -d "$model" ]; then
        model_dir=$(cd "$model" && pwd)
        model_name=$(basename "$model_dir")
    else
        model_dir="$here/image/routers/$model"
        model_name="$model"
    fi
    toml="$model_dir/router.toml"
    if [ ! -f "$toml" ]; then
        echo "check-dtb.sh: missing $toml" >&2
        return 1
    fi

    parsed=$(python3 - "$toml" <<'PY'
import sys, tomllib
data = tomllib.load(open(sys.argv[1], "rb"))
r = data.get("router", {})
print(r.get("chip", ""))
print(r.get("device_tree", ""))
PY
)
    chip=$(printf '%s\n' "$parsed" | sed -n '1p')
    device_tree=$(printf '%s\n' "$parsed" | sed -n '2p')
    if [ -z "$device_tree" ]; then
        echo "skip: $model_name has no device_tree"
        return 0
    fi

    conf="$here/image/chips/$chip/chip.conf"
    if [ ! -f "$conf" ]; then
        echo "check-dtb.sh: $model_name: missing $conf" >&2
        return 1
    fi
    ARCH=
    KERNEL_COMMIT=
    . "$conf"

    dt_rel="arch/$ARCH/boot/dts/${device_tree}.dts"
    if [ "$is_worktree" -eq 1 ] && [ -f "$repo/$dt_rel" ]; then
        src="$repo"
    else
        if ! git -C "$repo" cat-file -e "${KERNEL_COMMIT}^{commit}" 2>/dev/null; then
            echo "check-dtb.sh: $model_name: commit $KERNEL_COMMIT not found in $repo" >&2
            return 1
        fi
        src="$work/src-$model_name"
        mkdir -p "$src"
        git -C "$repo" archive --format=tar "$KERNEL_COMMIT" "arch/$ARCH/boot/dts" include | tar -xf - -C "$src"
    fi

    dt_dir=$(dirname "$device_tree")
    if [ -f "$model_dir/board.dts" ]; then
        dts="$model_dir/board.dts"
        dts_label="board.dts"
        use_board=1
    else
        dts="$src/$dt_rel"
        dts_label="$dt_rel"
        use_board=0
    fi

    if [ ! -f "$dts" ]; then
        echo "check-dtb.sh: $model_name: missing $dts_label" >&2
        return 1
    fi

    if command -v cpp >/dev/null 2>&1 && command -v dtc >/dev/null 2>&1; then
        cpp -nostdinc \
            -I "$src/arch/$ARCH/boot/dts" \
            -I "$src/arch/$ARCH/boot/dts/$dt_dir" \
            -I "$src/include" \
            -undef -x assembler-with-cpp "$dts" \
            | dtc -I dts -O dtb -o /dev/null -
    elif command -v docker >/dev/null 2>&1 && find_kernel_image; then
        if [ "$use_board" -eq 1 ]; then
            docker run --rm \
                -v "$src:/src:ro" \
                -v "$model_dir:/board:ro" \
                "$kernel_image" sh -eu -c \
                "cpp -nostdinc -I /src/arch/$ARCH/boot/dts -I /src/arch/$ARCH/boot/dts/$dt_dir -I /src/include -undef -x assembler-with-cpp /board/board.dts | dtc -I dts -O dtb -o /dev/null -"
        else
            docker run --rm \
                -v "$src:/src:ro" \
                "$kernel_image" sh -eu -c \
                "cpp -nostdinc -I /src/arch/$ARCH/boot/dts -I /src/arch/$ARCH/boot/dts/$dt_dir -I /src/include -undef -x assembler-with-cpp /src/$dt_rel | dtc -I dts -O dtb -o /dev/null -"
        fi
    else
        echo "check-dtb.sh: dtc not found on host and no local kernel Docker image available (install device-tree-compiler or run make image-parts)" >&2
        return 1
    fi

    echo "ok: $model_name (${device_tree}.dtb)"
}

if [ "$target" = "--all" ]; then
    rc=0
    for d in "$here"/image/routers/*; do
        [ -f "$d/router.toml" ] || continue
        if ! check_one "$d"; then
            rc=1
        fi
    done
    exit "$rc"
else
    check_one "$target"
fi
