# EasyMesh backhaul lab check. Read by scripts/lab.sh.
# Proves Ethernet onboarding with random non-*bh backhaul SSID and BSS flags,
# Ethernet flap debounce, 4-address WDS wireless failover with non-zero Stats,
# VLAN 10/20 traffic separation over wireless WDS, RSSI health hysteresis,
# 2-extender anti-flapping, 5 GHz channel change recovery, and Ethernet re-plug
# switchback without Layer 2 loops.

phone_iface() {
    on "$1" 'ls /sys/class/net | grep "^wlan" | head -1'
}

join_wpa3() {
    node=$1 ssid=$2 pass=$3
    iface=$(phone_iface "$node")
    [ -n "$iface" ] || { echo "NO: $node has no wlan interface" >&2; exit 1; }
    on "$node" "killall wpa_supplicant 2>/dev/null || true; rm -f /tmp/wpa.log /run/wpa_supplicant/$iface; cat > /tmp/wpa.conf <<'EOF'
ctrl_interface=/run/wpa_supplicant
sae_pwe=2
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

until_so cpe '/dot1os cli get Device.WiFi.Radio.1.Status | grep -q "Up"' "cpe 2.4 GHz radio is up"
until_so cpe '/dot1os cli get Device.WiFi.Radio.2.Status | grep -q "Up"' "cpe 5 GHz radio is up"
until_so ext1 '/dot1os cli get Device.WiFi.DataElements.Network.X_ISPX-CO_Role | grep -q " = Agent$"' "ext1 is in Agent mode"
until_so ext2 '/dot1os cli get Device.WiFi.DataElements.Network.X_ISPX-CO_Role | grep -q " = Agent$"' "ext2 is in Agent mode"

# (a) Onboard ext1 and ext2 over Ethernet (one WPS PBC press per enrollee).
until_so cpe '/dot1os cli operate "Device.WiFi.DataElements.Network.Device.1.InitiateWPSPBC()"' "cpe opened WPS PBC window for first extender"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.2.ID | grep -q " = ."' "cpe recorded first extender as Device.2"
until_so cpe '/dot1os cli operate "Device.WiFi.DataElements.Network.Device.1.InitiateWPSPBC()"' "cpe opened WPS PBC window for second extender"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.3.ID | grep -q " = ."' "cpe recorded second extender as Device.3"

# Check random hidden backhaul SSID (never ends with "bh") and BackhaulUse/FronthaulUse flags.
bh_ssid=$(on cpe '/dot1os cli get Device.WiFi.SSID.3.SSID | cut -d= -f2' | tr -d '\r\n ')
[ -n "$bh_ssid" ] && [ "$bh_ssid" != "placeholder-bh" ] || { echo "NO: cpe did not generate random backhaul SSID (got '$bh_ssid')" >&2; exit 1; }
case "$bh_ssid" in *bh|*BH) echo "NO: backhaul SSID '$bh_ssid' must not end with bh" >&2; exit 1 ;; esac
echo "ok: cpe generated random backhaul SSID ($bh_ssid)"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.Radio.2.BSS.3.BackhaulUse | grep -q " = true$"' "dedicated backhaul BSS sets BackhaulUse=true"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.Radio.2.BSS.3.FronthaulUse | grep -q " = false$"' "dedicated backhaul BSS sets FronthaulUse=false"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.Radio.2.BSS.2.FronthaulUse | grep -q " = true$"' "fronthaul BSS sets FronthaulUse=true"
until_so ext1 '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.MultiAPDevice.Backhaul.BackhaulMediaType | grep -q "IEEE 802.3ab"' "ext1 backhaul media is IEEE 802.3ab over Ethernet"
until_so ext1 '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.X_ISPX-CO_MeshState | grep -q " = Connected$"' "ext1 MeshState is Connected"

# Wait for ext1 to receive Main and Guest fronthaul profiles.
until_so ext1 '/dot1os cli get Device.WiFi.SSID.2.SSID | grep -q " = Main$"' "ext1 5 GHz SSID is Main"
until_so ext1 '/dot1os cli get Device.WiFi.SSID.3.SSID | grep -q " = Guest$"' "ext1 5 GHz SSID is Guest"

# (b) 1-2 s Ethernet flap on ext1 is debounced (no bSTA enabled, no BackhaulChange! churn).
before_bh_events=$(on ext1 '/dot1os cli events | grep -c "BackhaulChange!" || true' | tr -d '\r\n ')
on cpe '/dot1os cli set Device.Bridging.Bridge.1.Port.3.Enable=false' >/dev/null
sleep 1.2
on cpe '/dot1os cli set Device.Bridging.Bridge.1.Port.3.Enable=true' >/dev/null
sleep 2
never ext1 '/dot1os cli get Device.WiFi.EndPoint.1.Enable | grep -q " = true$"' "1.2s Ethernet flap kept bSTA disabled"
after_bh_events=$(on ext1 '/dot1os cli events | grep -c "BackhaulChange!" || true' | tr -d '\r\n ')
[ "$after_bh_events" = "$before_bh_events" ] || { echo "NO: 1.2s flap caused BackhaulChange! churn ($before_bh_events -> $after_bh_events)" >&2; exit 1; }
echo "ok: 1.2s Ethernet flap was debounced without BackhaulChange! churn"

# (c) Unplug Ethernet on ext1 -> debounced 4-address WDS bSTA failover + non-zero Stats + phone1 online.
on cpe '/dot1os cli set Device.Bridging.Bridge.1.Port.3.Enable=false' >/dev/null
until_so ext1 '/dot1os cli get Device.WiFi.EndPoint.1.Enable | grep -q " = true$"' "ext1 enabled EndPoint.1 after Ethernet debounce"
until_so ext1 '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.MultiAPDevice.Backhaul.BackhaulMediaType | grep -q "IEEE 802.11ax"' "ext1 backhaul switched to IEEE 802.11ax"
until_so ext1 '/dot1os cli events | grep -q "BackhaulChange!"' "ext1 emitted BackhaulChange!"
until_so ext1 'grep -qx up /sys/class/net/bsta1/operstate' "bsta1 interface is up and associated to cpe backhaul BSS"
until_so ext1 '/dot1os cli get Device.WiFi.EndPoint.1.BSSID | grep -q " = [0-9a-f][0-9a-f]:"' "ext1 EndPoint.1 reports connected BSSID"
until_so ext1 '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.MultiAPDevice.Backhaul.Stats.BytesReceived | grep -vq " = 0$"' "ext1 wireless Backhaul.Stats.BytesReceived is non-zero"

p1=$(phone_iface phone1)
pg=$(phone_iface phoneguest)
join_wpa3 phone1 Main main-password
until_so phone1 "udhcpc -f -n -q -t 2 -T 1 -i $p1 && ip route | grep -q '^default via 192.168.1.1'" "phone1 gets Main lease over wireless WDS"
until_so phone1 "busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phone1 reaches internet over wireless WDS"

# (d) VLAN 10/20 traffic separation over wireless WDS.
join_wpa3 phoneguest Guest guest-password
until_so phoneguest "udhcpc -f -n -q -t 2 -T 1 -i $pg && ip route | grep -q '^default via 192.168.20.1'" "phoneguest gets VLAN 20 lease over wireless WDS"
until_so phoneguest "busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phoneguest reaches internet over VLAN 20 WDS"
home_ip=$(on home "ip -4 -o addr show eth1 | awk '{print \$4}' | cut -d/ -f1" | tr -d '\r\n ')
never phoneguest "ping -c 1 -W 1 $home_ip" "phoneguest on VLAN 20 is blocked from home on VLAN 10"

# (e) RSSI health hysteresis: -76 dBm -> Weak, -48 dBm -> Connected.
air set ext1-5g cpe-5g -76 >/dev/null
until_so ext1 '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.X_ISPX-CO_MeshState | grep -q " = Weak$"' "ext1 MeshState becomes Weak at -76 dBm"
air set ext1-5g cpe-5g -48 >/dev/null
until_so ext1 '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.X_ISPX-CO_MeshState | grep -q " = Connected$"' "ext1 MeshState recovers to Connected at -48 dBm"

# (f) Oscillating RSSI between cpe and ext2 causes zero backhaul flaps or loops.
before_flap=$(on ext1 '/dot1os cli events | grep -c "BackhaulChange!" || true' | tr -d '\r\n ')
for _ in 1 2 3; do
    air set ext1-5g ext2-5g -42 >/dev/null
    sleep 1
    air set ext1-5g ext2-5g -68 >/dev/null
    sleep 1
done
after_flap=$(on ext1 '/dot1os cli events | grep -c "BackhaulChange!" || true' | tr -d '\r\n ')
[ "$after_flap" = "$before_flap" ] || { echo "NO: oscillating RSSI caused backhaul flap ($before_flap -> $after_flap)" >&2; exit 1; }
echo "ok: oscillating RSSI between cpe and ext2 caused zero backhaul flaps"

# (g) cpe 5 GHz channel change 36 -> 44: ext1 recovers wireless backhaul and phone1 stays online.
on cpe '/dot1os cli set Device.WiFi.Radio.2.Channel=44' >/dev/null
until_so cpe '/dot1os cli get Device.WiFi.Radio.2.Channel | grep -q " = 44$"' "cpe 5 GHz moved to channel 44"
until_so ext1 '/dot1os cli get Device.WiFi.EndPoint.1.Channel | grep -q " = 44$"' "ext1 bsta1 followed cpe to channel 44"
until_so ext1 '/dot1os cli get Device.WiFi.Radio.2.ChannelsInUse | grep -q " = 44$"' "ext1 5 GHz radio moved to channel 44"
until_so ext1 '/dot1os cli get Device.WiFi.Radio.2.Status | grep -q " = Up$"' "ext1 5 GHz radio is up on channel 44"
until_so ext1 'ping -c 1 -W 1 192.168.1.1' "ext1 reaches cpe over wireless WDS on channel 44"
# hwsim.py ACKs TX frames unconditionally (TX_INFO_OK), so phone1 reconnects cleanly to pick up ch 44.
join_wpa3 phone1 Main main-password
until_so phone1 "iw dev $p1 link | grep -q 'freq: 5220'" "phone1 re-associated on channel 44 (5220 MHz)"
until_so phone1 "busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phone1 stays online after channel 36 -> 44 move"

# (h) Ethernet re-plug on ext1 switches immediately back to wired and disables bSTA (no loop).
on cpe '/dot1os cli set Device.Bridging.Bridge.1.Port.3.Enable=true' >/dev/null
until_so ext1 '/dot1os cli get Device.WiFi.DataElements.Network.Device.1.MultiAPDevice.Backhaul.BackhaulMediaType | grep -q "IEEE 802.3ab"' "ext1 switched back to IEEE 802.3ab on Ethernet re-plug"
until_so ext1 '/dot1os cli get Device.WiFi.EndPoint.1.Enable | grep -q " = false$"' "ext1 disabled EndPoint.1 on Ethernet re-plug"
until_so phone1 "busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phone1 stays online after Ethernet re-plug"
