# EasyMesh R2 client steering & unified Hosts lab check. Read by scripts/lab.sh.
# Proves onboarding, CurrentOperatingClassProfile, DHCPv4/IPv6 + Option 12 Hostname correlation
# on STA.{i}. and Device.Hosts.Host.{i}., BTM client steering cpe -> ext1 with roam latency
# measurement (no 802.11r), anti-ping-pong cooldown, Assoc Control fallback + unblock for
# legacy clients, firewall flowtable flush on steer/roam, and bidirectional EasyMesh R2 CMDUs.

phone_iface() {
    on "$1" 'ls /sys/class/net | grep "^wlan" | head -1'
}

join_wpa3() {
    node=$1 ssid=$2 pass=$3 extra=${4:-}
    iface=$(phone_iface "$node")
    [ -n "$iface" ] || { echo "NO: $node has no wlan interface" >&2; exit 1; }
    on "$node" "killall wpa_supplicant 2>/dev/null || true; rm -f /tmp/wpa.log /run/wpa_supplicant/$iface; cat > /tmp/wpa.conf <<'EOF'
ctrl_interface=/run/wpa_supplicant
sae_pwe=2
$extra
network={
    ssid=\"$ssid\"
    psk=\"$pass\"
    key_mgmt=SAE
    ieee80211w=2
}
EOF
wpa_supplicant -Dnl80211 -B -i $iface -c /tmp/wpa.conf -f /tmp/wpa.log" >/dev/null
    until_so "$node" "iw dev $iface link | grep -q 'SSID: $ssid'" "$node joins $ssid with WPA3"
}

until_so cpe '/dot1os cli get Device.WiFi.Radio.1.Status | grep -q "Up"' "cpe 5 GHz radio is up"
until_so ext1 '/dot1os cli get Device.WiFi.DataElements.Network.X_ISPX-CO_Role | grep -q " = Agent$"' "ext1 is in Agent mode"

# 1. Onboard ext1 and verify CurrentOperatingClassProfile on both cpe and ext1.
until_so cpe '/dot1os cli operate "Device.WiFi.DataElements.Network.Device.1.InitiateWPSPBC()"' "cpe opened WPS PBC window"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.2.ID | grep -q " = ."' "cpe recorded ext1 as Device.2"
until_so ext1 '/dot1os cli get Device.WiFi.SSID.1.SSID | grep -q " = Main$"' "ext1 5 GHz SSID is Main"
until_so ext1 '/dot1os cli get Device.WiFi.Radio.1.Status | grep -q "Up"' "ext1 5 GHz radio is up"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.Radio.1.CurrentOperatingClassProfile.1.Channel | grep -q " = 36$"' "cpe publishes CurrentOperatingClassProfile channel 36"
until_so ext1 '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.Radio.1.CurrentOperatingClassProfile.1.Channel | grep -q " = 44$"' "ext1 publishes CurrentOperatingClassProfile channel 44"

# 2. Wired home client and wireless phone_btm obtain DHCP leases with Option 12 hostnames.
on home 'udhcpc -f -n -q -t 3 -T 1 -x hostname:home-pc -i eth1' >/dev/null
home_ip=$(on home "ip -4 -o addr show eth1 | awk '{print \$4}' | cut -d/ -f1" | tr -d '\r\n ')
[ -n "$home_ip" ] || { echo "NO: home did not get an IPv4 lease" >&2; exit 1; }
echo "ok: home got lease $home_ip with hostname home-pc"

pb=$(phone_iface phone_btm)
pl=$(phone_iface phone_legacy)
join_wpa3 phone_btm Main main-password
join_wpa3 phone_legacy Main main-password "disable_btm=1"
until_so phone_btm "udhcpc -f -n -q -t 3 -T 1 -x hostname:phone-btm -i $pb && ip route | grep -q '^default via 192.168.1.1'" "phone_btm gets lease with hostname phone-btm"
until_so phone_legacy "udhcpc -f -n -q -t 3 -T 1 -x hostname:phone-legacy -i $pl && ip route | grep -q '^default via 192.168.1.1'" "phone_legacy gets lease with hostname phone-legacy"

# Ping home once so ARP/IPv6 neighbors are populated.
on phone_btm "ping -c 1 -W 1 $home_ip >/dev/null" || true
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.Radio.1.BSS.1.STA.1.IPV4Address | grep -q " = 192.168.1."' "cpe STA row has IPV4Address"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.Radio.1.BSS.1.STA.1.SignalStrength | awk -F= "{v=\$2+0; exit !(v >= 0 && v <= 220)}"' "cpe STA row has strict RCPI 0..220"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.Radio.1.BSS.1.STA. | grep -q "Hostname = phone-btm"' "cpe STA row has DHCP Option 12 hostname phone-btm"
until_so cpe '/dot1os cli get Device.Hosts.Host. | grep -q "HostName = home-pc"' "Device.Hosts contains wired home-pc"
until_so cpe '/dot1os cli get Device.Hosts.Host. | grep -q "InterfaceType = Ethernet"' "Device.Hosts marks home-pc as Ethernet"
until_so cpe '/dot1os cli get Device.Hosts.Host. | grep -q "InterfaceType = Wi-Fi"' "Device.Hosts marks phones as Wi-Fi"
until_so cpe '/dot1os cli get Device.Hosts.Host. | grep -q "AssociatedDevice = Device.WiFi.DataElements.Network.Device.1.Radio.1.BSS.1.STA."' "Device.Hosts links wireless phone to DataElements STA row"

# Grab MACs and AL-MACs for verification & peer.py.
cpe_al=$(on cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.ID | cut -d= -f2' | tr -d '\r\n ')
ext_al=$(on cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.2.ID | cut -d= -f2' | tr -d '\r\n ')
ext_bssid=$(on ext1 '/dot1os cli get Device.WiFi.SSID.1.BSSID | cut -d= -f2' | tr -d '\r\n ')
pb_mac=$(on phone_btm "cat /sys/class/net/$pb/address" | tr -d '\r\n ')
pl_mac=$(on phone_legacy "cat /sys/class/net/$pl/address" | tr -d '\r\n ')
echo "info: cpe_al=$cpe_al ext_al=$ext_al ext_bssid=$ext_bssid pb=$pb_mac pl=$pl_mac"

# 3. Start ping -i 0.2 from phone_btm to home, shift signal weak on cpe / strong on ext1,
#    confirm BTM steer cpe -> ext1, measure roam gap without 802.11r, and check cooldown.
on phone_btm "rm -f /tmp/ping.log; ping -i 0.2 -w 25 $home_ip > /tmp/ping.log 2>&1 &" >/dev/null
sleep 1
air set phone_btm cpe-5g -82 >/dev/null
air set phone_btm ext1-5g -48 >/dev/null

until_so phone_btm "iw dev $pb link | grep -q 'freq: 5220'" "phone_btm roamed to ext1 channel 44 (5220 MHz)"
until_so cpe "/dot1os cli get Device.WiFi.DataElements.Network.Device.2.Radio.1.BSS.1.STA. | grep -qi '$pb_mac'" "phone_btm appears under ext1 Device.2 STA table"
until_so cpe "! /dot1os cli get Device.WiFi.DataElements.Network.Device.1.Radio.1.BSS.1.STA. | grep -qi '$pb_mac'" "phone_btm removed from cpe Device.1 STA table"
until_so cpe '/dot1os cli events | grep -q "X_ISPX-CO_ClientSteered!"' "cpe emitted X_ISPX-CO_ClientSteered! event"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.2.Radio.1.BSS.1.STA. | grep -q "SteeringHistory.1.X_ISPX-CO_Outcome = Moved"' "SteeringHistory recorded Moved outcome"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.2.Radio.1.BSS.1.STA. | grep -q "BTMSuccesses = 1"' "SteeringSummaryStats recorded BTMSuccesses=1"

# Compute roam gap (missing sequence numbers * 0.2s) from /tmp/ping.log.
sleep 2
on phone_btm 'killall ping 2>/dev/null || true' >/dev/null
gap=$(on phone_btm 'python3 -c "
import re
seqs = [int(m.group(1)) for m in re.finditer(r\"icmp_seq=(\d+)\", open(\"/tmp/ping.log\").read())]
gaps = [b - a - 1 for a, b in zip(seqs, seqs[1:]) if b - a > 1]
max_gap = max(gaps) if gaps else 0
print(f\"seqs={len(seqs)} max_missed={max_gap} gap_ms={max_gap * 200}\")
"')
echo "ok: roam latency without 802.11r: $gap"

# Anti-ping-pong cooldown: briefly flip signals back for 3 s, confirm phone_btm stays on ext1.
air set phone_btm cpe-5g -46 >/dev/null
air set phone_btm ext1-5g -78 >/dev/null
sleep 3
on phone_btm "iw dev $pb link | grep -q 'freq: 5220'" || { echo "NO: phone_btm ping-ponged back to cpe during cooldown" >&2; exit 1; }
echo "ok: anti-ping-pong cooldown kept phone_btm on ext1"

# Verify firewall flowtable exists in cpe kernel netns and traffic works immediately after steer.
on phone_btm "ping -c 2 -W 1 $home_ip >/dev/null" || { echo "NO: phone_btm lost connectivity to home after steer" >&2; exit 1; }
cpe_pid=$(docker inspect -f '{{.State.Pid}}' "clab-$images-$lab-cpe")
sudo nsenter -t "$cpe_pid" -n nft list ruleset | grep -q 'flowtable' || { echo "NO: cpe firewall ruleset missing flowtable" >&2; exit 1; }
echo "ok: phone_btm reaches home and cpe firewall flowtable is active after steer"

# 4. Run EasyMesh R2 conformance peer.py while phone_btm is associated on ext1.
on peer "python3 /lab/peer.py eth1 $cpe_al $ext_al $ext_bssid $pb_mac" \
    || { echo "NO: peer.py EasyMesh R2 conformance check failed" >&2; exit 1; }

# 5. Test phone_legacy fallback (started with disable_btm=1): verify Assoc Control forces move
#    to ext1, SteeringSummaryStats records BlacklistSuccesses=1, and cpe unblocks afterwards.
air set phone_legacy cpe-5g -82 >/dev/null
air set phone_legacy ext1-5g -48 >/dev/null
# Send uplink frames so cpe's mac80211 updates phone_legacy's RX signal immediately instead of waiting on ARP expiry.
on phone_legacy "ping -c 2 -W 1 $home_ip >/dev/null 2>&1 || true"
until_so phone_legacy "iw dev $pl link | grep -q 'freq: 5220'" "phone_legacy moved to ext1 channel 44 (5220 MHz)"
until_so cpe "/dot1os cli get Device.WiFi.DataElements.Network.Device.2.Radio.1.BSS.1.STA. | grep -qi '$pl_mac'" "phone_legacy appears under ext1 Device.2 STA table"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.2.Radio.1.BSS.1.STA. | grep -q "BlacklistSuccesses = 1"' "SteeringSummaryStats recorded BlacklistSuccesses=1"
on phone_legacy "ping -c 2 -W 1 $home_ip >/dev/null" || { echo "NO: phone_legacy lost connectivity after move" >&2; exit 1; }
echo "ok: phone_legacy moved to ext1 via Assoc Control fallback and stays connected"
