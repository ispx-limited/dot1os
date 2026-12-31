#!/bin/sh
# Builds hostapd and optional Wi-Fi client tools from environment args:
#   WIFI=yes          (required for libnl, hostapd, and regulatory.db)
#   WIFI_CLIENT=yes   (optional wpa_supplicant, busybox-client, and add-vif)
#
# Usage: wifi.sh libraries | hostapd | client
# `hostapd` links into dot1os via /parts (decision 0032); regulatory.db goes to /wifi.
set -eu
mkdir -p /wifi
[ -n "${WIFI:-}" ] || exit 0
. /pre
get() { curl -fsSLO "$1/$2" && echo "$3  $2" | sha256sum -c - >/dev/null; }
try() { "$@" >log 2>&1 || { grep -m 12 -A4 -iE 'error|undefined' log; tail -15 log; exit 1; }; }

stage="${1:-hostapd}"

if [ "$stage" = libraries ]; then
    get https://github.com/thom311/libnl/releases/download/libnl$(echo "$LIBNL" | tr . _) "libnl-$LIBNL.tar.gz" "$LIBNL_SHA256"
    tar xzf "libnl-$LIBNL.tar.gz"
    cd "libnl-$LIBNL"
    try ./configure --host="$HOST" CC="$PRE-gcc" AR="$PRE-ar" RANLIB="$PRE-ranlib" --prefix=/build/nl \
        --disable-shared --enable-static --disable-cli
    try make -s -j"$(nproc)" install
    exit 0
fi

export PKG_CONFIG_LIBDIR=/build/nl/lib/pkgconfig
wifi_program() {
    tar xzf "$1-$HOSTAPD.tar.gz"
    cp "$2" "$1-$HOSTAPD/$1/.config"
    cd "$1-$HOSTAPD/$1"
    try make V=1 -j"$(nproc)" CC="$PRE-gcc" EXTRA_CFLAGS="-ffunction-sections -fdata-sections -I/build/nl/include" \
        LDFLAGS="-L/build/nl/lib -Wl,--gc-sections" "$1"
}

if [ "$stage" = hostapd ]; then
    get https://w1.fi/releases "hostapd-$HOSTAPD.tar.gz" "$HOSTAPD_SHA256"
    wifi_program hostapd hostapd.config
    objects=$(grep -E -- ' -o hostapd ' log | tail -1 | tr ' ' '\n' | grep '\.o$')
    "$PRE-objcopy" --redefine-sym main=hostapd_main "$(echo "$objects" | grep -E '(^|/)main\.o$')"
    # shellcheck disable=SC2086
    "$PRE-ar" rc /parts/lib/libhostapd.a $objects
    cp /build/nl/lib/libnl-3.a /build/nl/lib/libnl-genl-3.a /build/nl/lib/libnl-route-3.a /parts/lib/
    cd /build
    # Build wpa_supplicant as a relocatable, symbol-localized archive for 4-address WDS backhaul (ADR 0032).
    if [ -n "${CLIENT_SHA256:-}" ] && [ -f /build/client.config ]; then
        get https://w1.fi/releases "wpa_supplicant-$HOSTAPD.tar.gz" "$CLIENT_SHA256"
        (
            wifi_program wpa_supplicant /build/client.config
            objects=$(grep -E -- ' -o wpa_supplicant ' log | tail -1 | tr ' ' '\n' | grep '\.o$')
            "$PRE-objcopy" --redefine-sym main=wpa_supplicant_main "$(echo "$objects" | grep -E '(^|/)main\.o$')"
            # shellcheck disable=SC2086
            "$PRE-gcc" -r -nostdlib -Wl,--gc-sections -Wl,-u,wpa_supplicant_main -o wpas_all.o $objects
            # Prefix defined globals instead of demoting them to STB_LOCAL: MIPS O32
            # R_MIPS_GOT16 relocations against local symbols require paired LO16 relocs.
            "$PRE-nm" --defined-only -g --format=posix wpas_all.o > wpas.nm
            while read -r sym _rest; do
                [ -n "$sym" ] && [ "$sym" != wpa_supplicant_main ] && printf '%s __wpas_%s\n' "$sym" "$sym"
            done < wpas.nm > wpas.syms
            [ -s wpas.syms ] || { echo "wifi.sh: wpas.syms is empty" >&2; exit 1; }
            "$PRE-objcopy" --redefine-syms=wpas.syms --strip-debug wpas_all.o
            rm -f /parts/lib/libwpasupplicant.a
            "$PRE-ar" rc /parts/lib/libwpasupplicant.a wpas_all.o
        )
        rm -rf "wpa_supplicant-$HOSTAPD"
    fi
    get https://www.kernel.org/pub/software/network/wireless-regdb "wireless-regdb-$REGDB.tar.xz" "$REGDB_SHA256"
    tar xJf "wireless-regdb-$REGDB.tar.xz"
    cp "wireless-regdb-$REGDB/regulatory.db" "wireless-regdb-$REGDB/regulatory.db.p7s" /wifi/
    exit 0
fi

if [ "$stage" = client ]; then
    [ -n "${WIFI_CLIENT:-}" ] || exit 0
    get https://w1.fi/releases "wpa_supplicant-$HOSTAPD.tar.gz" "$CLIENT_SHA256"
    wifi_program wpa_supplicant client.config
    "$PRE-strip" -o /wifi/wpa_supplicant wpa_supplicant
    cd /build
    # The shell once more, with a DHCP client, which the fault-finding shell omits.
    cp -R "busybox-$BUSYBOX" client
    cd client
    sed -i '/CONFIG_UDHCPC /d; /CONFIG_UDHCPC=/d' .config
    echo CONFIG_UDHCPC=y >> .config
    yes '' 2>/dev/null | make -s oldconfig >/dev/null 2>&1 || true
    try make -s -j"$(nproc)" CROSS_COMPILE="$PRE-"
    cp busybox /wifi/busybox-client
    cd /build
    "$PRE-gcc" -Os -I/build/nl/include/libnl3 -I/build/nl/include add-vif.c /build/nl/lib/libnl-genl-3.a /build/nl/lib/libnl-3.a -o /wifi/add-vif
    "$PRE-strip" /wifi/add-vif
    exit 0
fi

echo "wifi.sh: unknown stage $stage" >&2
exit 1
