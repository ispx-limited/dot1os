# Virtual Wi-Fi lab check. Read by scripts/lab.sh.
# Proves WPA3 association, online traffic, live signal attenuation, band steering from 5 GHz to
# 2.4 GHz, and two dot1os routers with three phones in one containerlab topology.

phone_iface() {
    on "$1" 'ls /sys/class/net | grep "^wlan" | head -1'
}

join_wpa3() {
    node=$1 ssid=$2 pass=$3
    iface=$(phone_iface "$node")
    [ -n "$iface" ] || { echo "NO: $node has no wlan interface" >&2; exit 1; }
    on "$node" "cat > /tmp/wpa.conf <<'EOF'
ctrl_interface=/run/wpa_supplicant
sae_pwe=2
network={
    ssid=\"$ssid\"
    psk=\"$pass\"
    key_mgmt=SAE
    ieee80211w=2
}
EOF
wpa_supplicant -B -i $iface -c /tmp/wpa.conf -f /tmp/wpa.log" >/dev/null
    until_so "$node" "iw dev $iface link | grep -q 'SSID: $ssid'" "$node joins $ssid with WPA3"
}

until_so cpe '/dot1os cli get Device.WiFi.Radio.1.Status | grep -q "Up"' "cpe 2.4 GHz radio is up"
until_so cpe '/dot1os cli get Device.WiFi.Radio.2.Status | grep -q "Up"' "cpe 5 GHz radio is up"
until_so second '/dot1os cli get Device.WiFi.Radio.1.Status | grep -q "Up"' "second 2.4 GHz radio is up"
until_so second '/dot1os cli get Device.WiFi.Radio.2.Status | grep -q "Up"' "second 5 GHz radio is up"

p1=$(phone_iface phone1)
p2=$(phone_iface phone2)
join_wpa3 phone1 Main main-password
join_wpa3 phone2 Second second-password
join_wpa3 phone3 Main main-password

until_so phone1 "udhcpc -f -n -q -t 2 -T 1 -i $p1 && ip route | grep -q '^default via 192.168.1.1'" "phone1 gets an address from cpe over Wi-Fi"
until_so phone1 "busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phone1 is online over Wi-Fi"
until_so phone2 "udhcpc -f -n -q -t 2 -T 1 -i $p2 && ip route | grep -q '^default via 192.168.2.1'" "phone2 gets an address from second over Wi-Fi"
until_so phone2 "busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phone2 is online behind second over Wi-Fi"

until_so cpe '/dot1os cli get Device.WiFi.AccessPoint.2.AssociatedDeviceNumberOfEntries | grep -q "1$"' "phone1 is associated on cpe 5 GHz"
until_so cpe '/dot1os cli get Device.WiFi.AccessPoint.1.AssociatedDeviceNumberOfEntries | grep -q "1$"' "phone3 is associated on cpe 2.4 GHz"
until_so cpe '/dot1os cli get Device.WiFi.AccessPoint.2.AssociatedDevice.1.SignalStrength | awk -F= "{v=\$2+0; exit !(v <= -40 && v >= -52)}"' "cpe sees strong phone1 signal on 5 GHz"

# Walk phone1 away from 5 GHz and closer to 2.4 GHz.
air set phone1 cpe-5g -80 >/dev/null
air set phone1 cpe-2g -58 >/dev/null

# Verify dot1os sees the signal change and steers phone1 to 2.4 GHz.
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BTMSuccesses | awk -F= "{exit !(\$2+0 >= 1)}"' "cpe steers phone1 via BTM after signal drops"
until_so cpe '/dot1os cli get Device.WiFi.AccessPoint.2.AssociatedDeviceNumberOfEntries | grep -q "0$"' "phone1 left cpe 5 GHz"
until_so cpe '/dot1os cli get Device.WiFi.AccessPoint.1.AssociatedDeviceNumberOfEntries | grep -q "2$"' "phone1 and phone3 are both on cpe 2.4 GHz"
until_so phone1 "busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phone1 stays online after moving to 2.4 GHz"
