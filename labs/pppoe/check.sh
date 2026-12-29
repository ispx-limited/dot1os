# What only PPPoE has. Read by scripts/lab.sh.
until_so home 'ping -c 1 -W 1 -M do -s 1472 198.51.100.80' "a full packet of 1500 bytes"
on isp 'busybox killall -9 pppoe-server pppd' >/dev/null
sleep 1
on isp 'pppoe-server -k -g /usr/lib/pppd/2.5.2/rp-pppoe.so -I line -C isp -L 203.0.113.1 -R 203.0.113.9 -N 50 -O /tmp/options' >/dev/null
until_so cpe '! ip route | grep -q "^default dev ppp1"' "the router notices that the provider is gone"
until_so home 'busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online' "and is online again by itself"
until_so home 'busybox wget -q -T 2 -O - "http://[2001:db8:80::80]" | grep -q online' "over IPv6 as well"
