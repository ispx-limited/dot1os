# EasyMesh onboarding lab check. Read by scripts/lab.sh.
# Proves Agent mode stops router-only managers, unapproved stranger receives no credentials,
# both cpe and extender dial out direct MQTT USP sessions, InitiateWPSPBC() onboards both
# radios, phone2 reaches the internet through extender, passphrase rotation propagates via
# AP-Autoconfiguration Renew, and pairing + credentials survive core restarts.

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
wpa_supplicant -B -i $iface -c /tmp/wpa.conf -f /tmp/wpa.log" >/dev/null
    until_so "$node" "iw dev $iface link | grep -q 'SSID: $ssid'" "$node joins $ssid with WPA3"
}

# Start multi-client MQTT USP controller on isp.
on isp 'python3 /lab/controller.py 203.0.113.1 1883 >/tmp/usp.log 2>&1 &' >/dev/null

until_so cpe '/dot1os cli get Device.WiFi.Radio.1.Status | grep -q "Up"' "cpe 2.4 GHz radio is up"
until_so cpe '/dot1os cli get Device.WiFi.Radio.2.Status | grep -q "Up"' "cpe 5 GHz radio is up"
until_so extender '/dot1os cli get Device.WiFi.DataElements.Network.X_ISPX-CO_Role | grep -q " = Agent$"' "extender is in Agent mode"

# Agent mode stops router-only managers (dhcp-server and firewall).
sleep 1
never extender 'ps w | grep -v grep | grep -q "/dot1os dhcp-server"' "extender stopped dhcp-server in Agent mode"
never extender 'ps w | grep -v grep | grep -q "/dot1os firewall"' "extender stopped firewall in Agent mode"

# Extender obtains a LAN lease on br1 from cpe and both nodes open direct dial-out MQTT USP sessions.
until_so extender 'ip -4 addr show dev br1 | grep -q "192.168.1."' "extender got a 192.168.1.x lease on br1"
until_so extender 'ip route | grep -q "^default via 192.168.1.1"' "extender has default route via cpe"
until_so isp 'grep -q "cpe-mesh-1" /tmp/usp-clients.json' "cpe opened direct dial-out MQTT USP session"
until_so isp 'grep -q "ext-mesh-1" /tmp/usp-clients.json' "extender opened direct dial-out MQTT USP session"

# Before approval, extender keeps its APs disabled and does not broadcast Main.
until_so extender '/dot1os cli get Device.WiFi.AccessPoint.1.Enable | grep -q " = false$"' "extender AP 1 disabled before approval"
until_so extender '/dot1os cli get Device.WiFi.AccessPoint.2.Enable | grep -q " = false$"' "extender AP 2 disabled before approval"

# Unapproved stranger receives zero 1905 replies/credentials and cpe records OnboardingFault!.
on stranger 'python3 /lab/stranger.py eth1' | grep -q "ok: stranger received zero 1905 onboarding replies" \
    || { echo "NO: stranger got an unexpected 1905 reply" >&2; exit 1; }
echo "ok: stranger received zero 1905 onboarding replies or credentials"
until_so cpe '/dot1os cli events | grep -q "X_ISPX-CO_OnboardingFault!"' "cpe recorded X_ISPX-CO_OnboardingFault!"

# Open WPS PBC window on cpe to onboard extender.
until_so cpe '/dot1os cli operate "Device.WiFi.DataElements.Network.Device.1.InitiateWPSPBC()"' "cpe opened WPS PBC window"
until_so cpe '/dot1os cli events | grep -q "AgentOnboard!"' "cpe emitted AgentOnboard!"
until_so cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.2.ID | grep -q " = ."' "cpe recorded extender as Device.2"

# Extender enables both radios with Main WPA3 profile.
until_so extender '/dot1os cli get Device.WiFi.SSID.1.SSID | grep -q " = Main$"' "extender 2.4 GHz SSID is Main"
until_so extender '/dot1os cli get Device.WiFi.SSID.2.SSID | grep -q " = Main$"' "extender 5 GHz SSID is Main"
until_so extender '/dot1os cli get Device.WiFi.AccessPoint.1.Enable | grep -q " = true$"' "extender AP 1 enabled"
until_so extender '/dot1os cli get Device.WiFi.AccessPoint.2.Enable | grep -q " = true$"' "extender AP 2 enabled"
until_so extender '/dot1os cli get Device.WiFi.Radio.1.Status | grep -q "Up"' "extender 2.4 GHz radio is up"
until_so extender '/dot1os cli get Device.WiFi.Radio.2.Status | grep -q "Up"' "extender 5 GHz radio is up"

p1=$(phone_iface phone1)
p2=$(phone_iface phone2)
join_wpa3 phone1 Main main-password
join_wpa3 phone2 Main main-password
until_so phone1 "udhcpc -f -n -q -t 2 -T 1 -i $p1 && ip route | grep -q '^default via 192.168.1.1'" "phone1 gets a lease from cpe"
until_so phone1 "busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phone1 is online via cpe"
until_so phone2 "udhcpc -f -n -q -t 2 -T 1 -i $p2 && ip route | grep -q '^default via 192.168.1.1'" "phone2 gets a lease from cpe via extender"
until_so phone2 "busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phone2 is online via extender"

# Rotate passphrase on cpe and verify Renew updates extender.
on cpe '/dot1os cli set Device.WiFi.AccessPoint.1.Security.SAEPassphrase=rotated-pass Device.WiFi.AccessPoint.2.Security.SAEPassphrase=rotated-pass' >/dev/null
join_wpa3 phone2 Main rotated-pass
until_so phone2 "udhcpc -f -n -q -t 2 -T 1 -i $p2 && ip route | grep -q '^default via 192.168.1.1'" "phone2 renews lease after passphrase rotation"
until_so phone2 "busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phone2 stays online with rotated passphrase"

# Restart core on both cpe and extender and verify pairing + credentials survive without InitiateWPSPBC().
ext_id=$(on cpe '/dot1os cli get Device.WiFi.DataElements.Network.Device.2.ID | cut -d= -f2' | tr -d '\r\n ')
on cpe 'kill $(ps w | grep "[/]dot1os core" | awk "{print \$1}")' >/dev/null
on extender 'kill $(ps w | grep "[/]dot1os core" | awk "{print \$1}")' >/dev/null
until_so cpe "/dot1os cli get Device.WiFi.DataElements.Network.Device.2.ID | grep -q ' = $ext_id$'" "cpe kept extender pairing after restart"
until_so extender '/dot1os cli get Device.WiFi.SSID.2.SSID | grep -q " = Main$"' "extender kept Main SSID after restart"
until_so extender '/dot1os cli get Device.WiFi.Radio.2.Status | grep -q "Up"' "extender 5 GHz radio is up after restart"
join_wpa3 phone2 Main rotated-pass
until_so phone2 "udhcpc -f -n -q -t 2 -T 1 -i $p2 && busybox wget -q -T 2 -O - http://198.51.100.80 | grep -q online" "phone2 stays online after restart with rotated passphrase"
