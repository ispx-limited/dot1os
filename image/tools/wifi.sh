#!/bin/sh
# Builds hostapd for a chip whose chip.conf says WIFI=yes: `wifi.sh libraries`, and then
# `wifi.sh`. The result goes to /wifi, with the rules of each country and the firmware of
# the radios.
set -eu
mkdir -p /wifi
. "/chips/$CHIP/chip.conf"
[ -n "${WIFI:-}" ] || exit 0
. /pre
get() { curl -fsSLO "$1/$2" && echo "$3  $2" | sha256sum -c - >/dev/null; }
try() { "$@" >log 2>&1 || { grep -m 12 -A4 -iE 'error|undefined' log; tail -15 log; exit 1; }; }

if [ "${1:-}" = libraries ]; then
    get https://github.com/thom311/libnl/releases/download/libnl$(echo "$LIBNL" | tr . _) "libnl-$LIBNL.tar.gz" "$LIBNL_SHA256"
    tar xzf "libnl-$LIBNL.tar.gz"
    cd "libnl-$LIBNL"
    try ./configure --host="$HOST" CC="$PRE-gcc" AR="$PRE-ar" RANLIB="$PRE-ranlib" --prefix=/build/nl \
        --disable-shared --enable-static --disable-cli
    try make -s -j"$(nproc)" install
    cd ..

    # The cryptography that WPA3 needs. Only what hostapd asks for, because all of it is 5 MB.
    get "https://github.com/openssl/openssl/releases/download/openssl-$OPENSSL" "openssl-$OPENSSL.tar.gz" "$OPENSSL_SHA256"
    tar xzf "openssl-$OPENSSL.tar.gz"
    cd "openssl-$OPENSSL"
    without=
    for part in apps argon2 aria async autoload-config bf blake2 camellia cast chacha cmp cms comp ct dgram docs dsa dso dtls ec2m \
        engine gost http idea legacy mdc2 ml-dsa ml-kem module multiblock ocb ocsp padlockeng poly1305 psk quic rc2 rc4 rc5 rfc3779 \
        rmd160 scrypt seed shared siphash siv slh-dsa sm2 sm3 sm4 sock srp srtp ssl3 ssl-trace static-engine tests tls1 tls1_1 ts \
        ui-console whirlpool; do without="$without no-$part"; done
    # shellcheck disable=SC2086
    CC="$PRE-gcc" AR="$PRE-ar" RANLIB="$PRE-ranlib" try ./Configure "$OPENSSL_FOR" $without --prefix=/build/nl --libdir=lib \
        -ffunction-sections -fdata-sections
    try make -s -j"$(nproc)" build_libs
    try make -s install_dev
    cd ..
    exit
fi

# hostapd, and what connects to it in the tests: program, folder, configuration
export PKG_CONFIG_LIBDIR=/build/nl/lib/pkgconfig
wifi_program() {
    tar xzf "$1-$HOSTAPD.tar.gz"
    cp "$2" "$1-$HOSTAPD/$1/.config"
    cd "$1-$HOSTAPD/$1"
    try make -s -j"$(nproc)" CC="$PRE-gcc" EXTRA_CFLAGS="-ffunction-sections -fdata-sections -I/build/nl/include" \
        LDFLAGS="-L/build/nl/lib -Wl,--gc-sections" "$1"
    "$PRE-strip" -o "/wifi/$1" "$1"
    cd /build
}
get https://w1.fi/releases "hostapd-$HOSTAPD.tar.gz" "$HOSTAPD_SHA256"
wifi_program hostapd hostapd.config
if [ -n "${WIFI_CLIENT:-}" ]; then
    get https://w1.fi/releases "wpa_supplicant-$HOSTAPD.tar.gz" "$CLIENT_SHA256"
    wifi_program wpa_supplicant client.config
    # The shell once more, with a DHCP client, which the one for finding faults has not.
    cp -R "busybox-$BUSYBOX" client
    cd client
    sed -i '/CONFIG_UDHCPC /d; /CONFIG_UDHCPC=/d' .config
    echo CONFIG_UDHCPC=y >> .config
    yes '' 2>/dev/null | make -s oldconfig >/dev/null 2>&1 || true
    try make -s -j"$(nproc)" CROSS_COMPILE="$PRE-"
    cp busybox /wifi/busybox-client
    cd /build
fi

get https://www.kernel.org/pub/software/network/wireless-regdb "wireless-regdb-$REGDB.tar.xz" "$REGDB_SHA256"
tar xJf "wireless-regdb-$REGDB.tar.xz"
cp "wireless-regdb-$REGDB/regulatory.db" "wireless-regdb-$REGDB/regulatory.db.p7s" /wifi/

[ -n "${RADIO_FIRMWARE:-}" ] || exit 0
mkdir -p "/wifi/$RADIO_FIRMWARE"
cd "/wifi/$RADIO_FIRMWARE"
from=https://gitlab.com/kernel-firmware/linux-firmware/-/raw/$FIRMWARE/$RADIO_FIRMWARE
get "$from" firmware-5.bin "$FIRMWARE_SHA256"
get "$from" board-2.bin "$BOARD_SHA256"
