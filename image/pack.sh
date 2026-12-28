#!/bin/sh
# Puts dot1os and its settings inside a kernel, and leaves one file that starts.
#
#   pack.sh <router> <settings folder> <output file> [emulated|quick]
#
# The router is a file in image/routers. With `emulated` the image is for the
# emulated router that is as fast as that one. `quick` is the same in two files, the
# kernel as it was built and <output file>.files, because putting one inside the other
# links the kernel again and writes hundreds of megabytes to disk.
#
# <output file>.contents lists what is in it, with versions.
#
# The settings folder holds what belongs to one gateway or one lab, and never
# goes into the repository: dot1os.conf, and if they are used, password, authorized_keys,
# first.json, the rows to start with in place of those of the model, and managers, a folder with the files of a maker's managers and their programs (see
# docs/managers.md). With authorized_keys the image gets SSH and a shell.
set -eu
settings=$(cd "$2" && pwd) output=$3
here=$(cd "$(dirname "$0")/.." && pwd)
. "$here/image/routers/$1.conf"
if [ -n "${4:-}" ]; then
    # The emulated router takes a bare kernel, and has a pretend flash chip.
    CHIP=virt FIT= DEVICE_TREE= START_COUNT="NAND simulator partition 0" SLOT_SETTING="NAND simulator partition 1 boot_part"
    SLOTS="NAND simulator partition 2,NAND simulator partition 3"
    STATE="NAND simulator partition 4"
fi
. "$here/image/chips/$CHIP/chip.conf"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$here/target/$RUST/release/dot1os" "$work/init"
cp "$settings/dot1os.conf" "$work/"
[ -z "${START_COUNT:-}" ] || printf '\nDOT1OS_START_COUNT=%s\n' "$START_COUNT" >> "$work/dot1os.conf"
[ -z "${SLOT_SETTING:-}" ] || printf 'DOT1OS_SLOT_SETTING=%s\n' "$SLOT_SETTING" >> "$work/dot1os.conf"
[ -z "${STATE:-}" ] || printf 'DOT1OS_STATE=flash:%s\n' "$STATE" >> "$work/dot1os.conf"
[ -z "${SLOTS:-}" ] || printf 'DOT1OS_SLOTS=%s\n' "$SLOTS" >> "$work/dot1os.conf"
printf '%s\n' 'root:x:0:0:root:/root:/bin/sh' 'device:x:101:101::/:' 'usp:x:102:102::/:' 'dhcp:x:103:103::/:' 'dhcpd:x:104:104::/:' \
    'network:x:106:106::/:' 'firewall:x:108:108::/:' > "$work/passwd"
printf 'root:*:0:0:99999:7:::\n' > "$work/shadow"
printf '/bin/sh\n' > "$work/shells"
{
    echo "dir / 755 0 0"
    for folder in /dev /proc /sys /run /tmp /etc /bin /var /var/lib; do echo "dir $folder 755 0 0"; done
    echo "nod /dev/console 600 0 0 c 5 1"
    echo "file /init /work/init 755 0 0"
    for file in passwd shells; do echo "file /etc/$file /work/$file 644 0 0"; done
    : > "$work/resolv.conf"
    # The network manager writes the provider's DNS servers here.
    echo "file /etc/resolv.conf /work/resolv.conf 644 106 106"
    echo "file /etc/shadow /work/shadow 600 0 0"
    echo "file /etc/dot1os.conf /work/dot1os.conf 600 0 0"
    if [ -e "$settings/password" ]; then
        cp "$settings/password" "$work/"
        # Only the USP manager may read it.
        echo "file /etc/usp.password /work/password 400 102 102"
    fi
    echo "dir /etc/dot1os 755 0 0"
    # What a new gateway starts with: of this one, or else of its model.
    for file in "$settings/first.json" "$here/image/routers/$1.first.json"; do
        [ -e "$file" ] || continue
        cp "$file" "$work/first.json"
        echo "file /etc/dot1os/first.json /work/first.json 644 0 0"
        break
    done
    if [ -d "$settings/managers" ]; then
        cp -R "$settings/managers" "$work/managers"
        echo "dir /etc/dot1os/managers 755 0 0"
        for file in "$work"/managers/*; do
            mode=755
            case "$file" in *.json) mode=644 ;; esac
            echo "file /etc/dot1os/managers/${file##*/} /work/managers/${file##*/} $mode 0 0"
        done
    fi
    if [ -e "$settings/authorized_keys" ]; then
        cp "$settings/authorized_keys" "$work/"
        tools=$(docker create "dot1os-tools:$CHIP" none)
        docker cp -q "$tools:/dropbear" "$work/dropbear"
        docker cp -q "$tools:/busybox" "$work/busybox"
        docker rm "$tools" > /dev/null
        echo "dir /etc/dropbear 700 0 0"
        echo "dir /root 700 0 0"
        echo "dir /root/.ssh 700 0 0"
        echo "file /root/.ssh/authorized_keys /work/authorized_keys 600 0 0"
        echo "file /bin/dropbear /work/dropbear 755 0 0"
        echo "file /bin/busybox /work/busybox 755 0 0"
        for name in $(sed -n 's/^#names //p' "$here/image/tools/busybox.config"); do
            echo "slink /bin/$name busybox 755 0 0"
        done
    fi
} > "$work/files"
if [ "${4:-}" = quick ]; then
    docker run --rm -v "$work:/work" -u "$(id -u):$(id -g)" "dot1os-kernel:$CHIP" sh -eu -c "
        cd linux && cp $KERNEL /work/kernel && usr/gen_init_cpio /work/files > /work/kernel.files"
    mv "$work/kernel" "$output"
    mv "$work/kernel.files" "$output.files"
    exit
fi
# The kernel is linked again with these inside it. Its build tree is in the image.
docker run --rm -v "$work:/work" -u 0 -e ARCH="$ARCH" -e CROSS_COMPILE="$CROSS" "dot1os-kernel:$CHIP" sh -eu -c "
    cd linux
    sed -i 's|^CONFIG_INITRAMFS_SOURCE=.*|CONFIG_INITRAMFS_SOURCE=\"/work/files\"\nCONFIG_INITRAMFS_COMPRESSION_XZ=y|' .config
    make -s olddefconfig
    make -s -j\$(nproc) $(basename "$KERNEL")
    cp $KERNEL /work/kernel
    [ -z '${DEVICE_TREE:-}' ] || make -s '${DEVICE_TREE:-}.dtb'
    if [ -n '${FIT:-}' ]; then
        sh ../openwrt/scripts/mkits.sh -A arm -C none -a ${LOAD:-0} -e ${LOAD:-0} -c '${FIT:-}' -v \$LINUX -D '$1' \
            -k \$PWD/$KERNEL -d \$PWD/arch/arm/boot/dts/${DEVICE_TREE:-}.dtb -o /tmp/its
        mkimage -f /tmp/its /work/kernel > /dev/null
    elif [ $KERNEL = vmlinux ]; then
        # The bootloader takes the bare program, without the notes that old ones trip over.
        ${CROSS}objcopy --update-section .appended_dtb=arch/$ARCH/boot/dts/${DEVICE_TREE:-}.dtb /work/kernel
        ${CROSS}strip -R .notes /work/kernel
    fi
    chown $(id -u):$(id -g) /work/kernel"
cp "$work/kernel" "$output"
# What is in it, so that an advisory can be matched to an image.
{
    docker run --rm "dot1os-kernel:$CHIP" sh -c 'echo "linux $LINUX"; echo "openwrt-patches $OPENWRT"'
    [ ! -e "$work/dropbear" ] || sed -n 's/.*\(DROPBEAR\)=\([0-9.]*\) .*/dropbear \2/p; s/.*\(BUSYBOX\)=\([0-9.]*\) .*/busybox \2/p' "$here/image/tools/Dockerfile"
    awk -F'"' '/^name/ { name = $2 } /^version/ { print name, $2 }' "$here/Cargo.lock"
} > "$output.contents"
size=$(wc -c < "$output")
echo "$output: $size bytes of $ROOM"
test "$size" -le "$ROOM"
