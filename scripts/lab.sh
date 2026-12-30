#!/bin/sh
# A whole network on this machine: a provider, dot1os as the router, and a computer at home.
#
#   lab.sh <lab> up      starts it, and leaves it running
#   lab.sh <lab> down    takes it away
#   lab.sh <lab> check   starts it, tries what a home does, and takes it away
#
# A lab is a folder in labs. It needs containerlab, which needs root.
set -eu
cd "$(dirname "$0")/.."
lab=$1 what=${2:-check}
[ -d "labs/$lab" ] || { echo "there is no lab $lab, there are: $(ls labs | tr '\n' ' ')" >&2; exit 1; }
# The images and the names are those of this tree, so that several can run the same lab at once: see image/name.sh. A
# worktree takes a network that is free, and the others the one that is in the file of the lab.
images=$(image/name.sh)
subnet=
[ "$images" = dot1os ] || subnet=auto
clab() { sudo env DOT1OS_IMAGES="$images" ${subnet:+DOT1OS_SUBNET=$subnet} containerlab "$@" -t "labs/$lab/lab.clab.yml" >"target/labs/$lab/log" 2>&1 || { cat "target/labs/$lab/log" >&2; return 1; }; }
on() { node=$1; shift; docker exec "clab-$images-$lab-$node" sh -c "$*" 2>&1; }

mkdir -p "target/labs/$lab"
[ "$what" != down ] || { clab destroy --cleanup; exit; }
# What each router starts with.
for router in labs/"$lab"/*/router.toml; do
    router=$(basename "$(dirname "$router")")
    mkdir -p "target/labs/$lab/$router"
    python3 image/model.py container "labs/$lab/$router" "target/labs/$lab/$router"
done
[ ! -f "labs/$lab/prepare.sh" ] || sh "labs/$lab/prepare.sh" "$images"
clab deploy --reconfigure
[ "$what" != up ] || { echo "docker exec -it clab-$images-$lab-cpe sh"; exit; }

ended() {
    [ $? = 0 ] || for node in $(sed -n 's/^    \([a-z0-9]*\):$/\1/p' "labs/$lab/lab.clab.yml"); do echo "--- $node"; on $node 'ip address; ip route; ip -6 route'; docker logs "clab-$images-$lab-$node" 2>&1 | tail -20; done
    clab destroy --cleanup
}
trap ended EXIT
# Tries it for 40 s.
until_so() {
    for _ in $(seq 100); do ! on "$1" "$2" >/dev/null || { echo "ok: $3"; return; }; sleep 0.4; done
    echo "NO: $3" >&2; exit 1
}
never() { ! on "$1" "$2" >/dev/null || { echo "NO: $3" >&2; exit 1; }; echo "ok: $3"; }

# The first lease is short while there is no internet yet, so it asks as long as that takes.
until_so home 'udhcpc -f -n -q -t 2 -T 1 -i eth1 && ip route | grep -q "^default via 192.168.1.1"' "the router gives an address, and is the way out"
until_so home 'busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online' "a page over IPv4"
until_so home 'ip -6 address show eth1 | grep -q "2001:db8:100:.*global"' "an address of the provider's prefix"
until_so home 'busybox wget -q -T 2 -O - "http://[2001:db8:80::80]" | grep -q online' "a page over IPv6"
on isp 'busybox netstat -tn' | grep -q 192.168.1. && { echo "NO: the address of the home is hidden" >&2; exit 1; }
address=$(on home "ip -6 -o address show eth1 scope global | grep -o '2001:[^/]*' | head -1")
on home 'busybox httpd -h /etc -p 80; busybox wget -q -O /dev/null http://127.0.0.1/hostname' >/dev/null
never isp "busybox wget -q -T 2 -O /dev/null 'http://[$address]/hostname'" "nobody gets in from outside"
never isp "ping -c 1 -W 1 $address" "and nobody knows that there is a computer"
[ ! -f "labs/$lab/check.sh" ] || . "labs/$lab/check.sh"
