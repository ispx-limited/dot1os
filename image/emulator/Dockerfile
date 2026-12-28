# A 32-bit ARM machine to start images in, and what a computer beside it needs: a cable
# (socat), an ordinary DHCP client and SSH.
FROM debian:trixie-slim
RUN apt-get update -qq && apt-get install -qqy --no-install-recommends \
    qemu-system-arm openssh-client socat iproute2 busybox udhcpc >/dev/null
