#!/bin/sh
# Starts an image in an emulated router that is as fast, and has as much memory,
# as a real one.
#
#   start.sh <router> <image> <name> [more for QEMU]
#
# QEMU counts instructions and makes each one take the same time, so the result
# does not depend on the machine it runs on. It knows nothing of the speed of
# memory or flash. Only a router does.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
. "$here/routers/$1.conf"
image=$2 name=$3
shift 3
folder=$(cd "$(dirname "$image")" && pwd)
# With -no-reboot the emulator ends when the router restarts.
docker run -d --network host --name "$name" -v "$folder:/lab:ro" dot1os-emulator qemu-system-arm -M virt -cpu cortex-a7 \
    -m "$MEMORY" -icount "shift=$SPEED,sleep=on" -nographic -no-reboot -kernel "/lab/$(basename "$image")" "$@"
