#!/bin/sh
# Builds the parts of OpenSSL that dot1os and hostapd use, as libraries to link: openssl.sh <folder to put them in>
# Everything that has an image uses this one file: the chips in image/chips, and the router in a container.
#
#   PRE          what the names of the compiler and its tools begin with
#   OPENSSL_FOR  what OpenSSL calls the processor
#
# Only what is used is built, because all of it is 5 MB.
set -eu
OPENSSL=3.5.10
OPENSSL_SHA256=809c73022dfbda5dc7c6c6908cb838d59cbbace61c02f4e6b5cbf0b3c456ca03
to=$1
# It is built to be small. By itself it is built to be fast, which is 285 KB more in the program, and no faster in anything that
# we could measure: what takes time in it is written in assembler.
try() { "$@" >log 2>&1 || { grep -m 12 -A4 -iE 'error|undefined' log; tail -15 log; exit 1; }; }

curl -fsSLO "https://github.com/openssl/openssl/releases/download/openssl-$OPENSSL/openssl-$OPENSSL.tar.gz"
echo "$OPENSSL_SHA256  openssl-$OPENSSL.tar.gz" | sha256sum -c - >/dev/null
tar xzf "openssl-$OPENSSL.tar.gz"
cd "openssl-$OPENSSL"
without=
for part in apps argon2 aria async autoload-config bf blake2 camellia cast chacha cmp cms comp ct dgram dh docs dsa dso dtls ec2m \
    engine err gost http idea legacy mdc2 ml-dsa ml-kem module multiblock ocb ocsp padlockeng poly1305 psk quic rc2 rc4 rc5 rfc3779 \
    rmd160 scrypt seed shared siphash siv slh-dsa sm2 sm3 sm4 sock srp srtp ssl3 ssl-trace static-engine tests tls1 tls1_1 ts \
    ui-console whirlpool; do without="$without no-$part"; done
# shellcheck disable=SC2086
CC="$PRE-gcc" AR="$PRE-ar" RANLIB="$PRE-ranlib" try ./Configure "$OPENSSL_FOR" $without --prefix="$to" --libdir=lib \
    -Os -ffunction-sections -fdata-sections
try make -s -j"$(nproc)" build_libs
try make -s install_dev
cd ..
rm -rf "openssl-$OPENSSL" "openssl-$OPENSSL.tar.gz"
# On 32-bit MIPS, OpenSSL needs GCC's real libatomic.a for 64-bit atomics.
# On 32-bit ARM, the openssl crate asks for libatomic.a and Rust provides the symbols.
if [ "$OPENSSL_FOR" = linux-mips32 ]; then
    cp "$("$PRE-gcc" -print-file-name=libatomic.a)" "$to/lib/libatomic.a"
else
    "$PRE-ar" rc "$to/lib/libatomic.a"
fi
