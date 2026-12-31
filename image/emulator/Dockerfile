# A 32-bit ARM machine to start images in, and what is beside it: a cable (socat), an ordinary
# computer with a DHCP client and SSH, and a provider with the servers that real ones use.
FROM debian:trixie-slim
RUN apt-get update -qq && apt-get install -qqy --no-install-recommends \
    qemu-system-arm openssh-client socat iproute2 busybox udhcpc tcpdump bind9-dnsutils python3 \
    kea-dhcp4-server kea-dhcp6-server ppp pppoe iperf3 iputils-ping procps radvd isc-dhcp-client wide-dhcpv6-server chrony \
    wpasupplicant iw >/dev/null
