#!/bin/sh
# A provider with DHCP: one address for each home, IPv6 with a prefix, and a web page.
set -e
# Something to reach: a page, and it answers pings.
ip link add web type dummy && ip link set web up
ip address add 198.51.100.80/32 dev web && ip address add 198.51.100.81/32 dev web && ip address add 2001:db8:80::80/128 dev web nodad
mkdir -p /www && echo online >/www/index.html && busybox httpd -h /www -p 80
python3 /isp/dns.py 198.51.100.80 >/tmp/dns1.log 2>&1 & echo $! >/tmp/dns1.pid
python3 /isp/dns.py 198.51.100.81 >/tmp/dns2.log 2>&1 & echo $! >/tmp/dns2.pid
python3 /isp/dns.py 2001:db8:80::80 >/tmp/dns6.log 2>&1 & echo $! >/tmp/dns6.pid

ip address add 203.0.113.1/24 dev eth1 && ip address add 2001:db8:f::1/64 dev eth1 nodad
# Kea listens only where a port has an address on the link, and Linux makes sure for a second that nobody else has it.
until ip -6 address show dev eth1 scope link -tentative | grep -q inet6; do sleep 0.1; done
mkdir -p /var/lib/kea
export KEA_LOCKFILE_DIR=none KEA_PIDFILE_DIR=/tmp
kea-dhcp4 -c /isp/kea4.json >/tmp/kea4.log 2>&1 &
kea-dhcp6 -c /isp/kea6.json >/tmp/kea6.log 2>&1 &
radvd -C /isp/radvd.conf -p /tmp/radvd.pid
# It knows the time, and does not set the clock of the machine that this runs on.
printf 'local stratum 3\nallow\n' >/tmp/chrony.conf && chronyd -x -u root -f /tmp/chrony.conf
# The way to the home's prefix is the address that the gateway gets.
ip -6 route add 2001:db8:100::/48 via 2001:db8:f::9
