#!/bin/sh
# Builds dot1os (and dot1os-stage1 for Wi-Fi targets) for any chip configured in image/chips/<chip>/chip.conf.
#
#   image/build-program.sh <chip>
#
# Optional environment variables:
#   DOT1OS_LIMIT  Maximum allowed size in bytes for dot1os.
#   STAGE1_LIMIT  Maximum allowed size in bytes for dot1os-stage1.
#
# Set RUST_BUILD_STD=yes in chip.conf for targets that build Rust's standard
# library inside image/program/Dockerfile. Set RUST_LINK_ATOMIC=yes when the
# target needs -latomic, and RUST_TEST_LIB=yes to run workspace library unit
# tests under QEMU user emulation before building the release binary.
set -eu

chip="${1:-}"
if [ -z "$chip" ]; then
    echo "usage: $0 <chip>" >&2
    exit 2
fi

here=$(cd "$(dirname "$0")/.." && pwd)
conf="$here/image/chips/$chip/chip.conf"
if [ ! -f "$conf" ]; then
    echo "build-program.sh: unknown chip '$chip' (missing $conf)" >&2
    exit 1
fi

RUST=
CROSS=
WIFI=
VOICE=
RUST_BUILD_STD=
RUST_LINK_ATOMIC=
RUST_TEST_LIB=
. "$conf"

if [ -z "$RUST" ]; then
    echo "build-program.sh: $chip: missing RUST target in chip.conf" >&2
    exit 1
fi

cd "$here"
image/parts.sh "$chip"

triple_upper=$(printf '%s' "$RUST" | tr 'a-z-' 'A-Z_')
triple_lower=$(printf '%s' "$RUST" | tr '-' '_')
dot1os_bin="target/$RUST/release/dot1os"
stage1_bin="target/$RUST/release/dot1os-stage1"
features="--no-default-features"
feat_list=""
[ -z "$WIFI" ] || feat_list="${feat_list:+$feat_list,}hostapd"
[ -z "${VOICE:-}${DOT1OS_VOICE:-}" ] || feat_list="${feat_list:+$feat_list,}voice"
[ -z "$feat_list" ] || features="$features --features $feat_list"

check_size() {
    label="$1"
    path="$2"
    limit="$3"
    size=$(wc -c < "$path" | tr -d ' ')
    if [ -n "$limit" ]; then
        echo "$label: $size bytes of $limit"
        if [ "$size" -gt "$limit" ]; then
            echo "build-program.sh: $label exceeds limit ($size > $limit)" >&2
            exit 1
        fi
    else
        echo "$label: $size bytes"
    fi
}

if [ -z "$RUST_BUILD_STD" ]; then
    parts="$here/target/parts/$chip"
    env \
        HOSTAPD_PARTS="$parts" \
        "${triple_upper}_OPENSSL_DIR=$parts" \
        "${triple_upper}_OPENSSL_STATIC=1" \
        "CC_${triple_lower}=cc" \
        CRATE_CC_NO_DEFAULTS=1 \
        cargo build --locked --release --target "$RUST" -p dot1os $features
    cargo build --locked --release --target "$RUST" -p dot1os-stage1
    check_size "$dot1os_bin" "$dot1os_bin" "${DOT1OS_LIMIT:-}"
    check_size "$stage1_bin" "$stage1_bin" "${STAGE1_LIMIT:-}"
else
    images=$(image/name.sh)
    docker build -q -t "$images-program:octeon" -f image/program/Dockerfile .
    mkdir -p "target/$RUST/release"
    rustflags="-C target-feature=+crt-static"
    [ -z "$RUST_LINK_ATOMIC" ] || rustflags="$rustflags -C link-arg=-latomic"
    uid=$(id -u)
    gid=$(id -g)
    build_cmd=""
    if [ -n "$RUST_TEST_LIB" ]; then
        build_cmd="cargo test -q --locked -Zbuild-std=std,panic_abort,test --target $RUST --workspace --lib; "
    fi
    build_cmd="${build_cmd}cargo build --locked --release -Zbuild-std=std,panic_abort --target $RUST -p dot1os $features; "
    if [ -n "$WIFI" ]; then
        build_cmd="${build_cmd}cargo build --locked --release -Zbuild-std=std,panic_abort --target $RUST -p dot1os-stage1; "
    fi
    build_cmd="${build_cmd}install -D -o $uid -g $gid target/$RUST/release/dot1os /out/$RUST/release/dot1os"
    if [ -n "$WIFI" ]; then
        build_cmd="${build_cmd}; install -D -o $uid -g $gid target/$RUST/release/dot1os-stage1 /out/$RUST/release/dot1os-stage1"
    fi

    docker run --rm \
        -v "$images-prog-$chip:/src/target" \
        -v "$here/target:/out" \
        -v "$here/target/parts/$chip:/parts:ro" \
        -e HOSTAPD_PARTS=/parts \
        -e "${triple_upper}_OPENSSL_DIR=/parts" \
        -e "${triple_upper}_OPENSSL_STATIC=1" \
        -e "CARGO_TARGET_${triple_upper}_LINKER=${CROSS}gcc" \
        -e "CARGO_TARGET_${triple_upper}_RUSTFLAGS=$rustflags" \
        -e "CC_${triple_lower}=${CROSS}gcc" \
        "$images-program:octeon" sh -euc "$build_cmd"

    check_size "$RUST/dot1os" "$dot1os_bin" "${DOT1OS_LIMIT:-}"
    if [ -n "$WIFI" ]; then
        check_size "$RUST/dot1os-stage1" "$stage1_bin" "${STAGE1_LIMIT:-}"
    fi
fi
