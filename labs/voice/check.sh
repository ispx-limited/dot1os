# Voice (TR-104 + Asterisk PJSIP) checks:
# 1. Provision VoiceService.1 with two SIP.Network (UDP/TCP), two SIP.Client (1001/1002),
#    two Contact (PingInterval=5), and two CallControl.Line rows over USP.
# 2. Verify both clients register (Up), lines are Idle, and Asterisk shows both contacts Avail.
# 3. Break 1002 password, confirm Error_Registration while 1001 stays Up.
# 4. Restore 1002 password, confirm recovery to Up and Avail.
# 5. Disable 1001, confirm clean deregistration removes 1001 contact from Asterisk.
on isp 'touch /tmp/voice.go'
for _ in $(seq 100); do
    ! on isp 'test -f /tmp/voice.registered' >/dev/null || { echo "ok: both SIP clients registered over UDP and TCP"; break; }
    sleep 0.4
done
if ! on isp 'test -f /tmp/voice.registered' >/dev/null; then
    echo "NO: both SIP clients registered over UDP and TCP" >&2
    echo "=== /tmp/voice.log ===" >&2
    on isp 'cat /tmp/voice.log' >&2 || true
    echo "=== pbx asterisk ===" >&2
    on pbx 'cat /tmp/ast.log 2>/dev/null; ls -la /var/run/asterisk; asterisk -rx "pjsip show transports"; asterisk -rx "pjsip show endpoints"; asterisk -rx "pjsip show contacts"' >&2 || true
    echo "=== cpe voice ===" >&2
    on cpe 'ps; cat /tmp/* 2>/dev/null || true' >&2 || true
    exit 1
fi
until_so pbx 'asterisk -rx "pjsip show contacts" | grep -E "1001/.*Avail" && asterisk -rx "pjsip show contacts" | grep -E "1002/.*Avail"' "Asterisk PJSIP sees both contacts Avail"
on pbx 'asterisk -rx "pjsip show contacts"'
on isp 'touch /tmp/voice.fault_go'
until_so isp 'test -f /tmp/voice.faulted' "bad password caused Error_Registration on 1002 while 1001 stayed Up"
on isp 'touch /tmp/voice.recover_go'
until_so isp 'test -f /tmp/voice.recovered' "1002 recovered to Up after restoring password"
until_so pbx 'asterisk -rx "pjsip show contacts" | grep -E "1002/.*Avail"' "Asterisk PJSIP sees recovered 1002 Avail"
on isp 'touch /tmp/voice.dereg_go'
until_so isp 'test -f /tmp/voice.done' "voice controller finished"
until_so pbx '! asterisk -rx "pjsip show contacts" | grep -q "1001/"' "1001 deregistered cleanly from Asterisk"
on isp 'cat /tmp/voice.log && test "$(cat /tmp/voice.done)" = 0' || {
    echo "NO: voice controller checks failed" >&2
    exit 1
}
