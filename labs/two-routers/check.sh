# What a second router at home and DHCPv6 with addresses have. Read by scripts/lab.sh.
until_so home 'timeout 15 dhclient -6 -1 -N -sf /usr/bin/env -d eth1 | grep -q "new_ip6_address=2001:db8:100:.*::"' "an address over DHCPv6, for who asks"
until_so behind 'udhcpc -f -n -q -t 2 -T 1 -i eth1 && ip -6 address show eth1 | grep -q "2001:db8:100:.*global"' "the second router has a prefix for its own home"
until_so behind 'busybox wget -q -T 2 -O - "http://[2001:db8:80::80]" | grep -q online' "and that home is online over IPv6"
far=$(on behind "ip -6 -o address show eth1 scope global | grep -o '2001:[^/]*' | head -1")
until_so home "ping -c 1 -W 1 $far" "the two homes reach each other through the gateway"
on behind 'mkdir -p /www; echo second >/www/index.html; busybox httpd -h /www -p 80' >/dev/null
until_so home "busybox wget -q -T 2 -O - 'http://[$far]' | grep -q second" "also a page of the second home, which its own firewall allows"
never isp "ping -c 1 -W 1 $far" "and nobody from outside reaches the second one"
