#!/bin/sh
# Starts an image in an emulated router that is as fast, and has as much memory,
# as a real one.
#
#   start.sh <model> <image> <name> [more for QEMU]
#
# The folder of the image is /lab in there, for sockets that stand for cables.
#
# QEMU counts instructions and makes each one take the same time, so the result
# does not depend on the machine it runs on. It knows nothing of the speed of
# memory or flash. Only a router does.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
model=$(python3 "$here/model.py" "$1" --shell)
eval "$model"
image=$2 name=$3
shift 3
folder=$(cd "$(dirname "$image")" && pwd)
[ ! -e "$image.files" ] || set -- "$@" -initrd "/lab/$(basename "$image").files"
# The pretend flash chip has pages of 2 KB, and its first two parts are as large as the
# ones where a WHW03 V2 counts starts and keeps its settings. Two for the systems and one for the
# configuration follow.
# The first two words stand for what real bootloaders say to other systems.
# RADIOS is how many pretend radios it has. They hear each other, and none if it is not set.
# Its clock starts in 1970, as that of a router without a battery. QEMU would give it the right time.
# FACTORY is a file with what its factory would have written, in the folder of the image. It is the part of the flash
# called devinfo, as on a WHW03 V2. The machine wants a chip of 64 MB for it, which is mostly a hole.
# With -no-reboot the emulator ends when the router restarts.
factory=
if [ -n "${FACTORY:-}" ]; then
    truncate -s 64M "$folder/$FACTORY"
    set -- "$@" -drive "if=pflash,unit=1,format=raw,readonly=on,file=/lab/$FACTORY"
    factory="phram.phram=devinfo,0x4000000,0x40000"
fi
sysblk=
if [ -n "${SYSTEM_BLOCK:-}" ]; then
    set -- "$@" -drive "if=none,id=sys0,format=raw,readonly=on,file=/lab/$SYSTEM_BLOCK" -device virtio-blk-device,drive=sys0
    sysblk="dot1os.slot=1"
fi
docker run -d --network host --name "$name" -v "$folder:/lab" "$("$(dirname "$0")/../name.sh")-emulator" qemu-system-arm -M virt -cpu cortex-a7 \
    -m "$MEMORY" -icount "shift=$SPEED,sleep=on" -rtc base=1970-01-01 -nographic -no-reboot -kernel "/lab/$(basename "$image")" \
    -append "numcores rootdelay=1 nandsim.id_bytes=0x20,0xa2,0x00,0x15 nandsim.parts=2,4,64,64,64,64,128 mac80211_hwsim.radios=${RADIOS:-0} $factory $sysblk" "$@"
