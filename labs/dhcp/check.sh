# The time. Read by scripts/lab.sh. A container has the clock of this machine, which is not ours to set.
until_so isp 'chronyc -n clients | grep -q "^203.0.113.9 "' "the router asks the provider's server what time it is"
never isp 'chronyc -n clients | grep -q "^172.31"' "and only from the address that the provider gave it"
until_so cpe 'grep -q "^CapEff:.*0000000000000000$" /proc/$(ps | grep "[/]dot1os time" | sed "s/^ *//; s/ .*//")/status' "and has no right to set the clock"

# DNS relay: local names, IPv4/IPv6, UDP/TCP, large answers, unknown types, rebinding, failover, WAN closed.
until_so home 'udhcpc -f -n -q -t 2 -T 1 -x hostname:laptop -i eth1 && grep -q "^nameserver 192.168.1.1$" /etc/resolv.conf' "the home gets the gateway as its IPv4 DNS server"
until_so home 'dig +short +time=2 +tries=1 @192.168.1.1 laptop.lan A | grep -q "^192.168.1."' "local DHCP option 12 hostname resolves under .lan"
until_so home 'dig +time=2 +tries=1 @192.168.1.1 nope.lan A | grep -q "status: NXDOMAIN"' "unknown .lan name returns NXDOMAIN"
until_so home 'dig +short +time=2 +tries=1 @192.168.1.1 web.test A | grep -q "^198.51.100.80$"' "IPv4 A resolves over UDP"
until_so home 'dig +short +time=2 +tries=1 @2001:db8:100:2::1 web.test AAAA | grep -q "^2001:db8:80::80$"' "IPv6 AAAA resolves via gateway IPv6 address"
until_so home 'dig +short +tcp +time=2 +tries=1 @192.168.1.1 big.test TXT | wc -c | awk "{exit !(\$1 > 1500)}"' "large answer passes over TCP"
until_so home 'dig +bufsize=4096 +short +time=2 +tries=1 @192.168.1.1 big.test TXT | wc -c | awk "{exit !(\$1 > 1500)}"' "large answer passes over EDNS0 UDP"
until_so home 'dig +short +time=2 +tries=1 @192.168.1.1 unk.test TYPE65534 | grep -qi "DEADBEEF"' "unknown RR type passes untouched"
until_so home 'out=$(dig +time=2 +tries=1 @192.168.1.1 rebind.test A); echo "$out" | grep -q "status: NOERROR" && echo "$out" | grep -q "ANSWER: 0"' "rebinding address is stripped"
never isp 'dig +short +time=1 +tries=1 @203.0.113.9 web.test A | grep -q "^198.51.100.80$"' "port 53 is closed on WAN"
on isp 'kill $(cat /tmp/dns1.pid) && rm -f /tmp/dns1.pid'
until_so home 'dig +short +time=3 +tries=1 @192.168.1.1 failover.test A | grep -q "^198.51.100.80$"' "failover answers when first upstream stops"
until_so home 'dig +short +time=1 +tries=1 @192.168.1.1 second.test A | grep -q "^198.51.100.80$"' "second fresh name uses healthy upstream without waiting twice"

# Port forwarding (IPv4 DNAT + hairpin) and MAC-tracked IPv6 pinholes.
on home 'busybox httpd -h /etc -p 8080; busybox httpd -h /etc -p 8091' >/dev/null
until_so isp 'busybox wget -q -T 2 -O /dev/null http://203.0.113.9:8080/hostname' "IPv4 single port mapping reaches home"
until_so isp 'busybox wget -q -T 2 -O /dev/null http://203.0.113.9:8091/hostname' "IPv4 port range mapping reaches home"
never isp 'busybox wget -q -T 2 -O /dev/null http://203.0.113.9:80/hostname' "unmapped IPv4 port stays closed"
until_so home 'busybox wget -q -T 2 -O /dev/null http://203.0.113.9:8080/hostname' "hairpin NAT works from home using WAN address"
until_so isp "busybox wget -q -T 2 -O /dev/null 'http://[$address]:8080/hostname'" "IPv6 MAC-tracked pinhole reaches home"
until_so isp "busybox wget -q -T 2 -O /dev/null 'http://[$address]:8091/hostname'" "IPv6 MAC-tracked pinhole port range reaches home"
never isp "busybox wget -q -T 2 -O /dev/null 'http://[$address]:80/hostname'" "unmapped IPv6 port stays closed"
