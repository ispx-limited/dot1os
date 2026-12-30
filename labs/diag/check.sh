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
