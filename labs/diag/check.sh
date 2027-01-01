# Diagnostics checks: diag capabilities, IPv4+IPv6 ping/traceroute/DNS/HTTP speed tests,
# VendorLogFile redaction + Upload(), and least privilege (CAP_NET_RAW only).
until_so cpe 'grep -q "^CapEff:.*0000000000002000$" /proc/$(ps | grep "[/]dot1os diag" | sed "s/^ *//; s/ .*//")/status' "diag runs with CAP_NET_RAW only"
on isp 'touch /tmp/diag.go'
until_so isp 'test -f /tmp/diag.done' "diagnostics controller finished"
on isp 'cat /tmp/diag.log && test "$(cat /tmp/diag.done)" = 0' || {
    echo "NO: diagnostics controller checks failed" >&2
    exit 1
}
until_so away 'test -s /tmp/uploaded.log' "away received uploaded VendorLogFile"
until_so away 'test -s /tmp/captured.pcap' "away received captured pcap"
on away 'python3 -c "d=open(\"/tmp/captured.pcap\",\"rb\").read(); assert d[:4]==b\"\xd4\xc3\xb2\xa1\", d[:4]; assert b\"LAB_SECRET_MARKER_999\" not in d, \"secret leaked into pcap\"; print(\"ok: pcap magic valid and secret payload redacted\", len(d), \"bytes\")"' || {
    echo "NO: captured pcap check failed" >&2
    exit 1
}
