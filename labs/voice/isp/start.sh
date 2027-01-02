#!/bin/sh
# ISP router for the Voice (TR-104 / Asterisk PJSIP) lab.
set -e
ip address add 203.0.113.1/24 dev eth1 && ip address add 2001:db8:f::1/64 dev eth1 nodad
ip address add 198.51.100.1/24 dev eth2 && ip address add 2001:db8:80::1/64 dev eth2 nodad
ip address add 198.51.100.99/32 dev lo
python3 /lab/dns.py 203.0.113.1 >/tmp/dns1.log 2>&1 &
python3 /lab/dns.py 2001:db8:f::1 >/tmp/dns6.log 2>&1 &
until ip -6 address show dev eth1 scope link -tentative | grep -q inet6; do sleep 0.1; done
mkdir -p /var/lib/kea
export KEA_LOCKFILE_DIR=none KEA_PIDFILE_DIR=/tmp
sed 's/198.51.100.80, 198.51.100.81/203.0.113.1/; s/"ntp-servers", "data": "198.51.100.80"/"ntp-servers", "data": "203.0.113.1"/' /isp/kea4.json >/tmp/kea4.json
sed 's/2001:db8:80::80/2001:db8:f::1/' /isp/kea6.json >/tmp/kea6.json
kea-dhcp4 -c /tmp/kea4.json >/tmp/kea4.log 2>&1 &
kea-dhcp6 -c /tmp/kea6.json >/tmp/kea6.log 2>&1 &
radvd -C /isp/radvd.conf -p /tmp/radvd.pid
printf 'local stratum 3\nallow\n' >/tmp/chrony.conf && chronyd -x -u root -f /tmp/chrony.conf
ip -6 route add 2001:db8:100::/48 via 2001:db8:f::9
sh -c 'python3 /lab/controller.py >/tmp/voice.log 2>&1; echo $? >/tmp/voice.done' &
