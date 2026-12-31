#!/bin/sh
# Builds kernel, tools, and emulator images with cross-worktree content-hash caching.
#
#   image/build-parts.sh [chip ...]
#
# Shared tags (`dot1os-cache-kernel:<chip>-<hash>` and `dot1os-cache-tools:<arch>-<hash>`)
# persist across worktrees when `make image-gone` removes worktree-specific tags.
# A new one takes the old ones of its chip or architecture away: see `image/drop-old-cache.sh`.
# Kernels build sequentially so each gets full `-j$(nproc)` without CPU/I/O thrashing,
# in parallel with `emulator` and per-ARCH `tools` chains (WIFI_CLIENT= before yes).
set -eu
cd "$(dirname "$0")/.."
images=$(image/name.sh)

if [ "$#" -gt 0 ]; then
    chips="$*"
else
    chips=$(ls image/chips)
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

pids=""
labels=""

start_job() {
    label="$1"
    shift
    log="$work/$label.log"
    ("$@") >"$log" 2>&1 &
    pids="$pids $!"
    labels="$labels $label"
}

kernel_hash() {
    chip="$1"
    {
        . "image/chips/$chip/chip.conf"
        echo "COMMIT=$KERNEL_COMMIT"
        sha256sum \
            image/kernel/Dockerfile \
            image/kernel/common.config \
            image/kernel/small.config \
            image/kernel/wifi-kernel.config \
            image/kernel/check.sh \
            image/kernel/order.py \
            image/kernel/stage-firmware.py \
            "image/chips/$chip/chip.conf" \
            "image/chips/$chip/kernel.config"
        [ ! -e "image/chips/$chip/wifi.config" ] || sha256sum "image/chips/$chip/wifi.config"
    } | sha256sum | cut -c1-16
}

tools_hash() {
    arch="$1" wifi="$2" wc="$3"
    {
        echo "ARCH=$arch WIFI=$wifi WIFI_CLIENT=$wc"
        sha256sum \
            image/tools/Dockerfile \
            image/tools/busybox.config \
            image/tools/dropbear.h \
            image/tools/openssl.sh \
            image/tools/wifi.sh \
            image/tools/hostapd.config \
            image/tools/client.config \
            image/tools/add-vif.c
    } | sha256sum | cut -c1-16
}

build_all_kernels() {
    for chip in $chips; do
        khash=$(kernel_hash "$chip")
        cache_tag="dot1os-cache-kernel:${chip}-${khash}"
        if docker image inspect "$cache_tag" >/dev/null 2>&1; then
            docker tag "$cache_tag" "$images-kernel:$chip"
            echo "cached kernel $chip ($cache_tag)"
            continue
        fi
        ctx="$work/ctx-$chip"
        mkdir -p "$ctx"
        image/kernel/fetch.sh "$chip" "$ctx/linux.tar.zst"
        cp image/kernel/common.config image/kernel/small.config image/kernel/wifi-kernel.config \
           image/kernel/check.sh image/kernel/order.py image/kernel/stage-firmware.py \
           "image/chips/$chip/chip.conf" "image/chips/$chip/kernel.config" "$ctx/"
        [ ! -e "image/chips/$chip/wifi.config" ] || cp "image/chips/$chip/wifi.config" "$ctx/"
        docker build -q --build-arg CHIP="$chip" -t "$cache_tag" -f image/kernel/Dockerfile "$ctx"
        docker tag "$cache_tag" "$images-kernel:$chip"
        image/drop-old-cache.sh dot1os-cache-kernel "$chip"
        rm -rf "$ctx"
    done
}

build_tools_arch() {
    arch="$1"
    # Order non-client chips before WIFI_CLIENT chips so the shared layer warms first.
    no_client=""
    with_client=""
    for chip in $chips; do
        a=$(. "image/chips/$chip/chip.conf"; echo "${TOOLS_ARCH:-$ARCH}")
        [ "$a" = "$arch" ] || continue
        wc=$(. "image/chips/$chip/chip.conf"; echo "${WIFI_CLIENT:-}")
        if [ -n "$wc" ]; then
            with_client="$with_client $chip"
        else
            no_client="$no_client $chip"
        fi
    done
    for chip in $no_client $with_client; do
        wifi=$(. "image/chips/$chip/chip.conf"; echo "${WIFI:-}")
        wc=$(. "image/chips/$chip/chip.conf"; echo "${WIFI_CLIENT:-}")
        thash=$(tools_hash "$arch" "$wifi" "$wc")
        cache_tag="dot1os-cache-tools:${arch}-${thash}"
        if docker image inspect "$cache_tag" >/dev/null 2>&1; then
            docker tag "$cache_tag" "$images-tools:$chip"
            echo "cached tools $chip ($cache_tag)"
            continue
        fi
        docker build -q \
            --build-arg ARCH="$arch" \
            --build-arg WIFI="$wifi" \
            --build-arg WIFI_CLIENT="$wc" \
            -t "$cache_tag" \
            -f image/tools/Dockerfile image
        docker tag "$cache_tag" "$images-tools:$chip"
        image/drop-old-cache.sh dot1os-cache-tools "$arch"
    done
}

start_job "emulator" docker build -q -t "$images-emulator" image/emulator
start_job "kernels" build_all_kernels

arches=""
for chip in $chips; do
    a=$(. "image/chips/$chip/chip.conf"; echo "${TOOLS_ARCH:-$ARCH}")
    case " $arches " in
    *" $a "*) ;;
    *) arches="$arches $a" ;;
    esac
done
for arch in $arches; do
    start_job "tools-$arch" build_tools_arch "$arch"
done

failed=0
set -- $labels
for pid in $pids; do
    label="$1"
    shift
    if ! wait "$pid"; then
        echo "=== FAILED: $label ===" >&2
        cat "$work/$label.log" >&2
        failed=1
    else
        cat "$work/$label.log"
    fi
done
exit "$failed"
