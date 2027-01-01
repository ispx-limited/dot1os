# QoS checks: configure 2 shapers, 2 queues, 2 QueueStats, and 2 classifications over USP,
# saturate WAN with bulk UDP alongside VoIP UDP, confirm shaping/DSCP/live drops,
# delete only Shaper.1. with queues still enabled to confirm unlimited CAKE clears the rate,
# and clear qdiscs on disable.
on isp 'touch /tmp/qos.go'
until_so isp 'test -f /tmp/qos.configured' "QoS rows enabled over USP"
on home 'python3 /lab/traffic.py' || {
    echo "NO: QoS traffic test failed" >&2
    exit 1
}
on isp 'touch /tmp/qos.traffic_done'
until_so isp 'test -f /tmp/qos.unshaped_go' "Shaper.1. deleted with queues still enabled"
on home 'python3 /lab/traffic.py unshaped' || {
    echo "NO: QoS unshaped CAKE regression test failed" >&2
    exit 1
}
on isp 'touch /tmp/qos.unshaped_done'
until_so isp 'test -f /tmp/qos.done' "QoS controller finished"
on isp 'cat /tmp/qos.log && test "$(cat /tmp/qos.done)" = 0' || {
    echo "NO: QoS controller checks failed" >&2
    exit 1
}
