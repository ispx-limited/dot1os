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

# Split WHW03 V2 alt_rootfs into read-only SquashFS system slots (0043), apps UBI (0039),
# and the last 8 MB configuration log at the same physical offset.
if [ "$1" = ipq40xx ]; then
    python3 -c '
p = "arch/arm/boot/dts/qcom/qcom-ipq4019-whw03v2.dts"
s = open(p).read()
old = """\t\t\tpartition@ae00000 {
\t\t\t\tlabel = "alt_rootfs";
\t\t\t\treg = <0xae00000 0x9b00000>;
\t\t\t};"""
new = """\t\t\tpartition@ae00000 {
\t\t\t\tlabel = "system";
\t\t\t\treg = <0xae00000 0x4000000>;
\t\t\t};

\t\t\tpartition@ee00000 {
\t\t\t\tlabel = "apps";
\t\t\t\treg = <0xee00000 0x5300000>;
\t\t\t};

\t\t\tpartition@14100000 {
\t\t\t\tlabel = "config";
\t\t\t\treg = <0x14100000 0x800000>;
\t\t\t};"""
assert old in s, "unexpected WHW03 V2 alt_rootfs partition definition"
s = s.replace(old, new, 1)
bootargs = "\t\tbootargs-append = \" root=/dev/ubiblock0_0 rootfstype=squashfs ro\";\n"
assert bootargs in s, "unexpected WHW03 V2 chosen bootargs-append"
s = s.replace(bootargs, "", 1)
open(p, "w").write(s)
'
fi
