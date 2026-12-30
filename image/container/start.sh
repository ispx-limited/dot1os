#!/bin/sh
# Starts dot1os in a container, as `init` does on a router. All that is special about a container
# is here, and dot1os knows nothing of it (decision 0030). See docs/containers.md.

no() { echo "dot1os: $1" >&2; }

# The DHCP servers have no rights, and need these ports.
echo 0 2>/dev/null >/proc/sys/net/ipv4/ip_unprivileged_port_start || {
    no "the network of this container cannot be changed. Start it with --privileged"
    exit 1
}
echo "0 2147483647" 2>/dev/null >/proc/sys/net/ipv4/ping_group_range || true
# A machine with Docker sends what goes from one port of a switch to another through the firewall. The ports
# of the home are such a switch, and no router does that.
for which in iptables ip6tables arptables; do echo 0 2>/dev/null >/proc/sys/net/bridge/bridge-nf-call-$which; done
# Docker turns IPv6 off where it gives no address itself.
for which in all default; do echo 0 >/proc/sys/net/ipv6/conf/$which/disable_ipv6; done
# The way out that the container came with is not the way of the home. Its own network is still reached.
while ip route del default 2>/dev/null; do :; done
while ip -6 route del default 2>/dev/null; do :; done
# For PPPoE. The kernel itself lets only those use it who may change the network.
[ -e /dev/ppp ] || mknod /dev/ppp c 108 0 || no "there is no /dev/ppp, so there is no PPPoE"
chmod 666 /dev/ppp
# The network manager writes the DNS servers of the provider here.
chown "$(sed -n 's/^network:x:\([0-9]*\):.*/\1/p' /etc/passwd)" /etc/resolv.conf

# The clock is that of the machine below, which is not ours to set, even where --privileged would allow it.
export DOT1OS_CLOCK=no
# Several of them are not the same one.
export DOT1OS_SERIAL="${DOT1OS_SERIAL:-$(hostname)}" DOT1OS_MACHINE=yes
# What the provider's profile says. A variable of this container takes its place.
while IFS='=' read -r name value; do
    printenv "$name" >/dev/null || export "$name=$value"
done </etc/dot1os.conf
while :; do
    /dot1os core </dev/null
    no "it stopped, and is started again"
    sleep 0.2
done
