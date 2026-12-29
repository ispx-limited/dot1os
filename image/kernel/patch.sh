#!/bin/sh
# Applies OpenWrt's changes in the order that OpenWrt does.
set -eu
from=openwrt/target/linux
for files in "$from/generic/files" "$from/generic/files-6.12" "$from/$1/files" "$from/$1/files-6.12"; do
    [ ! -d "$files" ] || cp -a "$files/." linux/
done
cd linux
for folder in generic/backport generic/pending generic/hack "$1/patches"; do
    for patch in "../$from/$folder-6.12"/*.patch; do
        [ -e "$patch" ] || continue
        # These need modules, or a file system on flash. Our kernels have neither.
        case "$patch" in
            */204-module_strip.patch|*/205-backtrace_module_info.patch|*/402-mtd-blktrans-call-add-disks*) continue ;;
        esac
        patch -s -p1 --no-backup-if-mismatch < "$patch" || { echo "does not apply: $patch"; exit 1; }
    done
done

# The kernel is built to be small, and what unpacks our system in it to be fast. It is 12 KB more, and on a router with one
# core the whole start waits for it.
printf '\nccflags-y += -O2\n' >> lib/zstd/Makefile
