#!/bin/sh
# A provider with PPPoE: CHAP, full packets of 1500 bytes, on VLAN 101. IPv6 with a prefix, and a web page.
set -e
# Something to reach: a page, and it answers pings.
ip link add web type dummy && ip link set web up
ip address add 198.51.100.80/32 dev web && ip address add 2001:db8:80::80/128 dev web nodad
mkdir -p /www && echo online >/www/index.html && busybox httpd -h /www -p 80

ip link set eth1 mtu 1508
ip link add link eth1 name line type vlan id 101 && ip link set line mtu 1508 up
echo '* * secret *' >/etc/ppp/chap-secrets
printf 'auth\nrequire-chap\nlcp-echo-interval 10\nlcp-echo-failure 3\nms-dns 198.51.100.80\nlogfile /tmp/pppd.log\n' >/tmp/options
install -m 755 /isp/ipv6-up.sh /etc/ppp/ipv6-up.d/lab
mkdir -p /var/run/pppd/lock
pppoe-server -k -g /usr/lib/pppd/2.5.2/rp-pppoe.so -I line -C isp -L 203.0.113.1 -R 203.0.113.9 -N 50 -O /tmp/options
