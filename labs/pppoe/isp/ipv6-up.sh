#!/bin/sh
# A home is on the line. It hears that there is a router, and can ask for a prefix. pppd says who it is.
printf "interface $PPP_IFACE { AdvSendAdvert on; AdvManagedFlag on; MinRtrAdvInterval 3; MaxRtrAdvInterval 10; };\n" >/tmp/radvd.conf
printf "option domain-name-servers 2001:db8:80::80;\ninterface $PPP_IFACE { };\n\
host home { duid 00:03:00:01:$MACREMOTE; prefix 2001:db8:100::/56 1800 3600; };\n" >/tmp/dhcp6s.conf
busybox killall radvd dhcp6s 2>/dev/null
ip -6 route replace 2001:db8:100::/48 dev "$PPP_IFACE"
radvd -C /tmp/radvd.conf -p /tmp/radvd.pid
dhcp6s -c /tmp/dhcp6s.conf -P /tmp/dhcp6s.pid "$PPP_IFACE"
