#!/bin/sh
# Puts dot1os and its settings inside a kernel, and leaves one file that starts.
#
#   pack.sh [--profile <isp.toml>] <model> <settings folder> <output file> [emulated|quick|split|diag]
#
# The profile is what a provider's gateways start with, whatever their model (see docs/profile.md).
# The model is a folder with a router.toml, anywhere, by its path, or the name of one in
# image/routers. It is checked first (see docs/routers.md). With `emulated` the image is for the
# emulated router that is as fast as that one. `quick` is the same in two files, the
# kernel as it was built and <output file>.files, because putting one inside the other
# links the kernel again and writes hundreds of megabytes to disk.
#
# <output file>.contents lists what is in it, with versions.
#
# The settings folder holds what belongs to one gateway or one lab, and never
# goes into the repository: dot1os.conf, and if they are used, password, authority.pem, with who may vouch for the broker,
# certificate.pem, with the gateway's own certificate and key, signing.pem, a key to sign the image with that is not put in it, authorized_keys,
# router.toml, with what is different from the model, first.json, all the rows to start with, for tests, and managers, a folder with the files of a maker's managers and their programs (see
# docs/managers.md). With authorized_keys the image gets SSH and a shell.
set -eu
profile=
if [ "$1" = --profile ]; then profile=$2; shift 2; fi
settings=$(cd "$2" && pwd) output=$3
here=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
python3 "$here/image/model.py" "$1" "$settings" "$work" ${profile:+"$profile"}
. "$work/model.sh"
model_dir=$([ -d "$1" ] && (cd "$1" && pwd) || echo "$here/image/routers/$1")
[ ! -e "$model_dir/board.dts" ] || cp "$model_dir/board.dts" "$work/board.dts"
mode=${4:-}
if [ -n "$mode" ] && [ "$mode" != diag ]; then
    # The emulated router takes a bare kernel, and has a pretend flash chip.
    CHIP=virt FIT= UIMAGE= DEVICE_TREE= SINGLE_SLOT= START_COUNT="NAND simulator partition 0" SLOT_SETTING="NAND simulator partition 1 boot_part"
    SLOTS="NAND simulator partition 2,NAND simulator partition 3"
    STATE="NAND simulator partition 4"
    [ -z "${APPS:-}" ] || APPS="ubi:NAND simulator partition 5"
    if [ "$mode" = split ]; then
        SYSTEM="${SYSTEM_STORE:-ubi:NAND simulator partition 6}"
        SYSTEM_ROOM="${SYSTEM_ROOM:-33554432}"
    else
        SYSTEM=
    fi
fi
if [ "$mode" = diag ] && [ ! -e "$settings/authorized_keys" ]; then
    echo "pack.sh: diag mode requires authorized_keys in $settings" >&2
    exit 1
fi
if [ "$mode" != emulated ] && [ "$mode" != quick ] \
    && [ -z "${DOT1OS_ALLOW_NO_PROFILE:-}" ] \
    && [ -z "$profile" ] \
    && [ ! -e "$settings/first.json" ] \
    && grep -q '^DOT1OS_PROVIDER=.\+' "$work/model.conf" "$settings/dot1os.conf" 2>/dev/null; then
    echo "pack.sh: DOT1OS_PROVIDER is set without --profile <isp.toml> or settings/first.json (set DOT1OS_ALLOW_NO_PROFILE=1 to override)" >&2
    exit 1
fi
. "$here/image/chips/$CHIP/chip.conf"
images=$("$here/image/name.sh")
tools=$(docker create "$images-tools:$CHIP" none)
trap 'docker rm "$tools" > /dev/null; rm -rf "$work"' EXIT
cp "$here/target/$RUST/release/dot1os" "$work/init"
# What the model says comes first, so that one gateway or one lab can say something else.
# When it was made comes before both. The clock starts there, and no server can say that it is earlier.
made=${SOURCE_DATE_EPOCH:-$(date +%s)}
{
    printf 'DOT1OS_BUILT=%s\n' "$made"
    cat "$work/model.conf"
    [ -z "${START_COUNT:-}" ] || printf '\nDOT1OS_START_COUNT=%s\n' "$START_COUNT"
    [ -z "${SLOT_SETTING:-}" ] || printf 'DOT1OS_SLOT_SETTING=%s\n' "$SLOT_SETTING"
    if [ -n "${STATE:-}" ]; then
        case "$STATE" in
            ubi:*|flash:*) printf 'DOT1OS_STATE=%s\n' "$STATE" ;;
            *) printf 'DOT1OS_STATE=flash:%s\n' "$STATE" ;;
        esac
    fi
    [ -z "${APPS:-}" ] || printf 'DOT1OS_APPS=%s\n' "$APPS"
    [ -z "${SLOTS:-}" ] || printf 'DOT1OS_SLOTS=%s\n' "$SLOTS"
    [ -z "${SINGLE_SLOT:-}" ] || printf 'DOT1OS_SINGLE_SLOT=%s\n' "$SINGLE_SLOT"
    [ -z "${SYSTEM:-}" ] || printf 'DOT1OS_SYSTEM_STORE=%s\n' "$SYSTEM"
    cat "$settings/dot1os.conf"
} > "$work/dot1os.conf"
if [ "$mode" = diag ]; then
    grep -q '^DOT1OS_SSH=' "$work/dot1os.conf" || printf '\nDOT1OS_SSH=yes\n' >> "$work/dot1os.conf"
    grep -q '^DOT1OS_CONSOLE=' "$work/dot1os.conf" || printf 'DOT1OS_CONSOLE=yes\n' >> "$work/dot1os.conf"
    grep -q '^DOT1OS_LOCAL_USP=' "$work/dot1os.conf" || printf 'DOT1OS_LOCAL_USP=yes\n' >> "$work/dot1os.conf"
fi
python3 "$here/image/users.py" "$here/crates/dot1os/managers" "$settings/managers" > "$work/passwd"
# The user and group of a manager. One that is not listed is root.
user() { awk -F: -v name="$1" '$1 == name { user = $3 " " $4 } END { print user ? user : "0 0" }' "$work/passwd"; }
printf 'root:*:0:0:99999:7:::\n' > "$work/shadow"
printf '/bin/sh\n' > "$work/shells"
{
    echo "dir / 755 0 0"
    for folder in /dev /proc /sys /run /tmp /etc /bin /var /var/lib; do echo "dir $folder 755 0 0"; done
    echo "nod /dev/console 600 0 0 c 5 1"
    echo "file /init /work/init 755 0 0"
    echo "slink /bin/dot1oscli /init 755 0 0"
    for file in passwd shells; do echo "file /etc/$file /work/$file 644 0 0"; done
    # Point mutable runtime files into tmpfs so read-only SquashFS root works identically (decision 0043).
    echo "slink /etc/resolv.conf /run/dot1os/resolv.conf 777 0 0"
    echo "file /etc/shadow /work/shadow 600 0 0"
    echo "file /etc/dot1os.conf /work/dot1os.conf 600 0 0"
    if [ -e "$settings/password" ]; then
        cp "$settings/password" "$work/"
        # Only the core may read it, which is root.
        echo "file /etc/usp.password /work/password 400 0 0"
    fi
    # Whom it believes that somebody is the broker, and what it shows of itself. Neither is needed.
    for file in authority certificate; do
        # The authority may be in the profile, and that of this one gateway takes its place.
        [ $file != authority ] || [ -z "${AUTHORITY:-}" ] || cp "$AUTHORITY" "$work/authority.pem"
        [ ! -e "$settings/$file.pem" ] || cp "$settings/$file.pem" "$work/"
        [ -e "$work/$file.pem" ] || continue
        # Whom it believes is no secret, and whoever fetches an upgrade needs it as well.
        echo "file /etc/usp.$file /work/$file.pem $([ $file = authority ] && echo 444 || echo 400) $(user usp)"
        printf 'DOT1OS_USP_%s=/etc/usp.%s\n' "$(echo $file | tr a-z A-Z)" "$file" >> "$work/dot1os.conf"
    done
    echo "dir /etc/dot1os 755 0 0"
    # What a new gateway starts with: of this one, or else of its model.
    [ ! -e "$settings/first.json" ] || cp "$settings/first.json" "$work/first.json"
    if grep -q '"Device\.SSH\.Server\."' "$work/first.json" 2>/dev/null && ! grep -q '^DOT1OS_SSH=yes$' "$work/dot1os.conf"; then
        echo "pack.sh: first.json defines Device.SSH.Server. rows, but DOT1OS_SSH=yes is not set in dot1os.conf" >&2
        exit 1
    fi
    if [ "$mode" != emulated ] && [ "$mode" != quick ] \
        && grep -q '^DOT1OS_PROOF=.*usp\.ControllerHeard' "$work/dot1os.conf" 2>/dev/null \
        && ! grep -q '^DOT1OS_USP_BROKER=.\+' "$work/dot1os.conf" 2>/dev/null \
        && ! grep -q '"Device\.LocalAgent\.Controller\."' "$work/first.json" 2>/dev/null; then
        echo "pack.sh: DOT1OS_PROOF requires usp.ControllerHeard, but neither DOT1OS_USP_BROKER nor Device.LocalAgent.Controller. is configured" >&2
        exit 1
    fi
    # There may be passwords in it. The core is root, and nobody else needs it.
    echo "file /etc/dot1os/first.json /work/first.json 600 0 0"
    if [ -d "$settings/managers" ]; then
        cp -R "$settings/managers" "$work/managers"
        echo "dir /etc/dot1os/managers 755 0 0"
        for file in "$work"/managers/*; do
            mode=755
            case "$file" in *.json) mode=644 ;; esac
            echo "file /etc/dot1os/managers/${file##*/} /work/managers/${file##*/} $mode 0 0"
        done
    fi
    if [ -n "${WIFI:-}" ]; then
        # The rules of each country, and what the radios of this router run. The access point is in the program.
        for file in regulatory.db regulatory.db.p7s; do docker cp -q "$tools:/$file" "$work/$file"; done
        echo "dir /lib 755 0 0"
        echo "dir /lib/firmware 755 0 0"
        for file in regulatory.db regulatory.db.p7s; do echo "file /lib/firmware/$file /work/$file 644 0 0"; done
        # The emulated radios have none.
        if [ -z "$mode" ] || [ "$mode" = diag ]; then
            python3 "$here/image/firmware.py" "$work/firmware.json" "$work/firmware"
        fi
        # Copy signed OpenWrt wireless modules built with this chip's kernel (decision 0044).
        if docker run --rm "$images-kernel:$CHIP" test -e /build/modules/modules.order; then
            mkdir -p "$work/modules"
            docker run --rm "$images-kernel:$CHIP" tar -C /build/modules -cf - . | tar -C "$work/modules" -xf -
            echo "dir /lib/modules 755 0 0"
            echo "file /lib/modules/modules.order /work/modules/modules.order 644 0 0"
            for ko in "$work"/modules/*.ko; do
                [ -e "$ko" ] || continue
                name=$(basename "$ko")
                echo "file /lib/modules/$name /work/modules/$name 644 0 0"
            done
        fi
        # Copy chip firmware staged in the kernel image.
        if docker run --rm "$images-kernel:$CHIP" test -d /build/firmware; then
            mkdir -p "$work/chip-firmware"
            docker run --rm "$images-kernel:$CHIP" tar -C /build/firmware -cf - . | tar -C "$work/chip-firmware" -xf -
            find "$work/chip-firmware" -mindepth 1 -type d | sort | while read -r dir; do
                echo "dir /lib/firmware/${dir#"$work/chip-firmware/"} 755 0 0"
            done
            find "$work/chip-firmware" -type f | sort | while read -r fw; do
                rel=${fw#"$work/chip-firmware/"}
                echo "file /lib/firmware/$rel /work/chip-firmware/$rel 644 0 0"
            done
        fi
    fi
    if [ -e "$settings/authorized_keys" ]; then
        cp "$settings/authorized_keys" "$work/"
        docker cp -q "$tools:/dropbear" "$work/dropbear"
        docker cp -q "$tools:/busybox" "$work/busybox"
        echo "slink /etc/dropbear /run/dropbear 777 0 0"
        echo "dir /root 700 0 0"
        echo "dir /root/.ssh 700 0 0"
        echo "file /root/.ssh/authorized_keys /work/authorized_keys 600 0 0"
        echo "file /bin/dropbear /work/dropbear 755 0 0"
        echo "file /bin/busybox /work/busybox 755 0 0"
        for name in $(sed -n 's/^#names //p' "$here/image/tools/busybox.config"); do
            echo "slink /bin/$name busybox 755 0 0"
        done
    fi
    if [ "$mode" = diag ]; then
        cp "$here/image/diag/capture.sh" "$work/diag-capture"
        echo "file /bin/diag-capture /work/diag-capture 755 0 0"
        cp "$here/image/diag/leds.sh" "$work/diag-leds"
        echo "file /bin/diag-leds /work/diag-leds 755 0 0"
    fi
} > "$work/files"
if [ "${4:-}" = quick ]; then
    docker run --rm -v "$work:/work" -u "$(id -u):$(id -g)" "$images-kernel:$CHIP" sh -eu -c "
        cd linux && cp $KERNEL /work/kernel && usr/gen_init_cpio /work/files > /work/kernel.files"
    mv "$work/kernel" "$output"
    mv "$work/kernel.files" "$output.files"
    exit
fi
if [ -n "${SYSTEM:-}" ]; then
    SYSTEM_ROOM="${SYSTEM_ROOM:-33554432}"
    cp "$here/target/$RUST/release/dot1os-stage1" "$work/stage1"
    python3 -c '
import os, shutil, sys
work = sys.argv[1]
root = os.path.join(work, "rootfs")
os.makedirs(root, exist_ok=True)
for raw in open(os.path.join(work, "files")):
    parts = raw.strip().split()
    if not parts:
        continue
    kind = parts[0]
    dst = os.path.join(root, parts[1].lstrip("/"))
    if kind == "dir":
        os.makedirs(dst, exist_ok=True)
        os.chmod(dst, int(parts[2], 8))
    elif kind == "file":
        src = os.path.join(work, parts[2][len("/work/"):]) if parts[2].startswith("/work/") else parts[2]
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        shutil.copyfile(src, dst)
        os.chmod(dst, int(parts[3], 8))
    elif kind == "slink":
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        if os.path.lexists(dst):
            os.unlink(dst)
        os.symlink(parts[2], dst)
' "$work"
    salt=$(python3 -c 'import hashlib, sys; print(hashlib.sha256(sys.argv[1].encode()).hexdigest())' "$made:$MODEL")
    docker run --rm -v "$work:/work" -u 0 -e ARCH="$ARCH" -e CROSS_COMPILE="$CROSS" \
        -e SYSTEM_STORE="$SYSTEM" -e SLOT_SETTING="${SLOT_SETTING:-}" -e SALT="$salt" -e MADE="$made" \
        "$images-kernel:$CHIP" sh -eu -c "
        mksquashfs /work/rootfs /work/system.squashfs -comp zstd -b 131072 -all-root -noappend -no-xattrs -mkfs-time \"\$MADE\" -quiet
        sz=\$(stat -c %s /work/system.squashfs)
        pad=\$((( (sz + 4095) / 4096 ) * 4096))
        truncate -s \"\$pad\" /work/system.squashfs
        data_blocks=\$((pad / 4096))
        root_hash=\$(veritysetup format --no-superblock --data-block-size=4096 --hash-block-size=4096 --hash=sha256 --salt=\"\$SALT\" \
            /work/system.squashfs /work/verity.hash | awk '/^Root hash:/ { print \$3 }')
        cat /work/system.squashfs /work/verity.hash > /work/system.bin
        printf 'SYSTEM_STORE=%s\nSLOT_SETTING=%s\nDATA_BLOCK_SIZE=4096\nHASH_BLOCK_SIZE=4096\nDATA_BLOCKS=%s\nHASH_START_BLOCK=%s\nSALT=%s\nROOT_HASH=%s\n' \
            \"\$SYSTEM_STORE\" \"\$SLOT_SETTING\" \"\$data_blocks\" \"\$data_blocks\" \"\$SALT\" \"\$root_hash\" > /work/verity.conf
        {
            echo 'dir / 755 0 0'
            for d in /dev /proc /sys /etc /newroot; do echo \"dir \$d 755 0 0\"; done
            echo 'nod /dev/console 600 0 0 c 5 1'
            echo 'file /init /work/stage1 755 0 0'
            echo 'file /etc/dot1os.verity /work/verity.conf 644 0 0'
        } > /work/stage1.files
        cd linux
        sed -i 's|^CONFIG_INITRAMFS_SOURCE=.*|CONFIG_INITRAMFS_SOURCE=\"/work/stage1.files\"\nCONFIG_INITRAMFS_COMPRESSION_ZSTD=y|' .config
        make -s olddefconfig
        make -s -j\$(nproc) $(basename "$KERNEL")
        cp $KERNEL /work/kernel
        if [ -n '${DEVICE_TREE:-}' ]; then
            if [ -e /work/board.dts ]; then
                ${CROSS}cpp -nostdinc -I arch/$ARCH/boot/dts -I arch/$ARCH/boot/dts/\$(dirname '${DEVICE_TREE:-}') -I include -undef -x assembler-with-cpp /work/board.dts /tmp/board.dts.pp
                scripts/dtc/dtc -I dts -O dtb -o /tmp/board.dtb /tmp/board.dts.pp
                dtb=/tmp/board.dtb
            else
                make -s '${DEVICE_TREE:-}.dtb'
                dtb=\$PWD/arch/$ARCH/boot/dts/${DEVICE_TREE:-}.dtb
            fi
        fi
        if [ -n '${FIT:-}' ]; then
            . dot1os/VERSIONS
            fit_k="\$PWD/$KERNEL"
            fit_c="${FIT_COMP:-none}"
            case "\$fit_c" in
                gzip) gzip -9 -c "\$fit_k" > /tmp/kernel.gz; fit_k=/tmp/kernel.gz ;;
            esac
            sh dot1os/scripts/mkits.sh -A '$ARCH' -C "\$fit_c" -a ${LOAD:-0} -e ${LOAD:-0} -c '${FIT:-}' -v \"\$LINUX\" -D '$MODEL' \
                -k "\$fit_k" -d \$dtb -o /tmp/its
            mkimage -f /tmp/its /work/kernel > /dev/null
        elif [ -n '${TRX:-}' ]; then
            cat "\$PWD/$KERNEL" "\$dtb" > /work/kernel
        elif [ $KERNEL = vmlinux ]; then
            ${CROSS}objcopy --update-section .appended_dtb=\$dtb /work/kernel
            ${CROSS}strip -R .notes /work/kernel
        fi
        chown $(id -u):$(id -g) /work/kernel /work/system.bin"
    if [ -n "${TRX:-}" ]; then
        about() { sed -n "s/^$1=//p" "$work/dot1os.conf" | tail -1; }
        version=$(about DOT1OS_VERSION)
        system_size=$(wc -c < "$work/system.bin")
        echo "$output (system): $system_size bytes of $SYSTEM_ROOM"
        test "$system_size" -le "$SYSTEM_ROOM"
        python3 "$here/image/trx.py" \
            --kernel-raw "$work/kernel" \
            --rootfs "$work/system.bin" \
            --version "${version:-0.0.0}" \
            --endian "$TRX" \
            --model "$MODEL" \
            --loadaddr "${LOAD:-0x80020000}" \
            --rootfs-offset "$ROOM" \
            --output "$output"
        if [ -n "${SLOTS:-}" ]; then
            python3 "$here/image/sign.py" --label "$made" "${version:-0.0.0}" "$(about DOT1OS_PROVIDER)" "$output"
            [ ! -e "$settings/signing.pem" ] || python3 "$here/image/sign.py" "$output" "$settings/signing.pem"
            [ "$KEYS" != 0 ] || echo "warning: this image knows no key, so no controller can upgrade a gateway that has it. See docs/profile.md" >&2
        fi
        total_size=$(wc -c < "$output")
        max_total=$((ROOM + SYSTEM_ROOM))
        echo "$output (total): $total_size bytes of $max_total"
        test "$total_size" -le "$max_total"
    else
        cp "$work/kernel" "$output"
        kernel_size=$(wc -c < "$output")
        system_size=$(wc -c < "$work/system.bin")
        echo "$output (kernel): $kernel_size bytes of $ROOM"
        echo "$output (system): $system_size bytes of $SYSTEM_ROOM"
        test "$kernel_size" -le "$ROOM"
        test "$system_size" -le "$SYSTEM_ROOM"
        if [ "${4:-}" = split ] || [ -z "${SLOTS:-}" ]; then
            cp "$work/system.bin" "$output.system"
            if [ "${4:-}" != split ] && [ -n "${SINGLE_SLOT:-}" ] && [ -n "${FIT:-}" ]; then
                about() { sed -n "s/^$1=//p" "$work/dot1os.conf" | tail -1; }
                version=$(about DOT1OS_VERSION)
                cp "$work/kernel" "$output.ota"
                python3 "$here/image/sign.py" --label "$made" "${version:-0.0.0}" "$(about DOT1OS_PROVIDER)" --system "$work/system.bin" "$output.ota"
                [ ! -e "$settings/signing.pem" ] || python3 "$here/image/sign.py" "$output.ota" "$settings/signing.pem"
                [ "$KEYS" != 0 ] || echo "warning: this image knows no key, so no controller can upgrade a gateway that has it. See docs/profile.md" >&2
            fi
        elif [ -n "${SLOTS:-}" ] && [ -n "${FIT:-}" ]; then
            about() { sed -n "s/^$1=//p" "$work/dot1os.conf" | tail -1; }
            version=$(about DOT1OS_VERSION)
            python3 "$here/image/sign.py" --label "$made" "${version:-0.0.0}" "$(about DOT1OS_PROVIDER)" --system "$work/system.bin" "$output"
            [ ! -e "$settings/signing.pem" ] || python3 "$here/image/sign.py" "$output" "$settings/signing.pem"
            [ "$KEYS" != 0 ] || echo "warning: this image knows no key, so no controller can upgrade a gateway that has it. See docs/profile.md" >&2
        fi
    fi
else
# The kernel is linked again with these inside it. Its build tree is in the image.
docker run --rm -v "$work:/work" -u 0 -e ARCH="$ARCH" -e CROSS_COMPILE="$CROSS" "$images-kernel:$CHIP" sh -eu -c "
    cd linux
    sed -i 's|^CONFIG_INITRAMFS_SOURCE=.*|CONFIG_INITRAMFS_SOURCE=\"/work/files\"\nCONFIG_INITRAMFS_COMPRESSION_ZSTD=y|' .config
    make -s olddefconfig
    make -s -j\$(nproc) $(basename "$KERNEL")
    cp $KERNEL /work/kernel
    if [ -n '${DEVICE_TREE:-}' ]; then
        if [ -e /work/board.dts ]; then
            ${CROSS}cpp -nostdinc -I arch/$ARCH/boot/dts -I arch/$ARCH/boot/dts/\$(dirname '${DEVICE_TREE:-}') -I include -undef -x assembler-with-cpp /work/board.dts /tmp/board.dts.pp
            scripts/dtc/dtc -I dts -O dtb -o /tmp/board.dtb /tmp/board.dts.pp
            dtb=/tmp/board.dtb
        else
            make -s '${DEVICE_TREE:-}.dtb'
            dtb=\$PWD/arch/$ARCH/boot/dts/${DEVICE_TREE:-}.dtb
        fi
    fi
    if [ -n '${FIT:-}' ]; then
        . dot1os/VERSIONS
        fit_k="\$PWD/$KERNEL"
        fit_c="${FIT_COMP:-none}"
        case "\$fit_c" in
            gzip) gzip -9 -c "\$fit_k" > /tmp/kernel.gz; fit_k=/tmp/kernel.gz ;;
        esac
        sh dot1os/scripts/mkits.sh -A '$ARCH' -C "\$fit_c" -a ${LOAD:-0} -e ${LOAD:-0} -c '${FIT:-}' -v \"\$LINUX\" -D '$MODEL' \
            -k "\$fit_k" -d \$dtb -o /tmp/its
        mkimage -f /tmp/its /work/kernel > /dev/null
    elif [ -n '${UIMAGE:-}' ]; then
        cat "\$PWD/$KERNEL" "\$dtb" > /tmp/kernel.dtb
        entry=
        for elf in vmlinuz arch/$ARCH/boot/compressed/vmlinuz; do
            if [ -f "\$elf" ]; then
                entry=\$(${CROSS}readelf -h "\$elf" 2>/dev/null | awk '/Entry point address:/ {print \$4}')
                [ -z "\$entry" ] || break
            fi
        done
        if [ -z "\$entry" ]; then
            case '$KERNEL' in
                *vmlinuz.bin) echo \"pack.sh: could not read entry point from vmlinuz ELF\" >&2; exit 1 ;;
                *) entry=${LOAD:-0x80001000} ;;
            esac
        fi
        case \"\$entry\" in
            0x[0-9a-fA-F]*) ;;
            *) echo \"pack.sh: invalid uImage entry address: \$entry\" >&2; exit 1 ;;
        esac
        mkimage -A '$ARCH' -O linux -T kernel -C '${UIMAGE:-}' -a "\$entry" -e "\$entry" -n '$MODEL' -d /tmp/kernel.dtb /work/kernel > /dev/null
    elif [ $KERNEL = vmlinux ]; then
        # The bootloader takes the bare program, without the notes that old ones trip over.
        ${CROSS}objcopy --update-section .appended_dtb=\$dtb /work/kernel
        ${CROSS}strip -R .notes /work/kernel
    fi
    chown $(id -u):$(id -g) /work/kernel"
cp "$work/kernel" "$output"
if [ -n "${SLOTS:-}" ] && [ -n "${FIT:-}" ]; then
    # What it is, so that a controller can bring it to a gateway, and the signature if the key is here.
    about() { sed -n "s/^$1=//p" "$work/dot1os.conf" | tail -1; }
    version=$(about DOT1OS_VERSION)
    python3 "$here/image/sign.py" --label "$made" "${version:-0.0.0}" "$(about DOT1OS_PROVIDER)" "$output"
    [ ! -e "$settings/signing.pem" ] || python3 "$here/image/sign.py" "$output" "$settings/signing.pem"
    [ "$KEYS" != 0 ] || echo "warning: this image knows no key, so no controller can upgrade a gateway that has it. See docs/profile.md" >&2
fi
fi
# What is in it, so that an advisory can be matched to an image.
{
    docker run --rm "$images-kernel:$CHIP" sh -c 'awk -F= "{print tolower(\$1), \$2}" /build/linux/dot1os/VERSIONS 2>/dev/null || true'
    sed -n 's/^OPENSSL=/openssl /p' "$here/image/tools/openssl.sh"
    # Whom it believes. Those of a provider take the place of the public ones.
    [ -e "$work/authority.pem" ] || sed -n '/^# SHA-256/!s/^# \(.*\)/\1/p' "$here/crates/tls/src/public.pem" | sed '1,3d; s/^/authority /'
    [ -z "${WIFI:-}" ] || for part in HOSTAPD LIBNL REGDB; do
        sed -n "s/.*[ ]$part=\\([0-9.]*\\) .*/$(echo $part | tr A-Z a-z) \\1/p" "$here/image/tools/Dockerfile"; done
    [ ! -d "$work/firmware" ] || python3 -c 'import json, sys
for one in json.load(open(sys.argv[1])): print("firmware", one["file"], one["from"], one["sha256"])' "$work/firmware.json"
    [ ! -d "$work/chip-firmware" ] || (cd "$work/chip-firmware" && find . -type f | sort | while read -r f; do
        printf 'firmware-chip %s %s\n' "${f#./}" "$(sha256sum "$f" | awk '{print $1}')"
    done)
    [ ! -e "$work/dropbear" ] || sed -n 's/.*\(DROPBEAR\)=\([0-9.]*\) .*/dropbear \2/p; s/.*\(BUSYBOX\)=\([0-9.]*\) .*/busybox \2/p' "$here/image/tools/Dockerfile"
    awk -F'"' '/^name/ { name = $2 } /^version/ { print name, $2 }' "$here/Cargo.lock"
} > "$output.contents"
if [ -z "${SYSTEM:-}" ]; then
    size=$(wc -c < "$output")
    echo "$output: $size bytes of $ROOM"
    test "$size" -le "$ROOM"
fi
