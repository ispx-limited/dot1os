# Per-app networking checks: NAT out, blocked without AccessInterfaces, DNS, unprivileged ping,
# app-to-app isolation, home PortMapping, and non-root ShareParentNetwork.
until_so home 'busybox wget -q -T 2 -O - http://192.168.1.1:8080/ | grep -q "WEB=online"' "app with AccessInterfaces reaches ISP over NAT via home PortMapping"
until_so home 'busybox wget -q -T 2 -O - http://192.168.1.1:8080/ | grep -q "DNS=198.51.100.80"' "app resolves names through gateway DNS"
until_so home 'busybox wget -q -T 2 -O - http://192.168.1.1:8080/ | grep -q "PING=ok"' "app sends ICMP ping with zero capabilities"
until_so home 'busybox wget -q -T 2 -O - http://192.168.1.1:8080/ | grep -q "ISOLATED=ok"' "two apps cannot reach each other"
until_so home 'busybox wget -q -T 2 -O - http://192.168.1.1:8082/ | grep -q "OUT=blocked"' "app without AccessInterfaces cannot leave"
until_so cpe 'true' "wait for hostnet log"
for _ in $(seq 40); do
    if docker logs "clab-$images-$lab-cpe" 2>&1 | grep -q "HOSTNET=ok UID=65534 CAPEFF=0000000000000000"; then
        echo "ok: ShareParentNetwork app sees gateway ports as non-root with zero capabilities"
        break
    fi
    sleep 0.5
done
docker logs "clab-$images-$lab-cpe" 2>&1 | grep -q "HOSTNET=ok UID=65534 CAPEFF=0000000000000000" || {
    echo "NO: ShareParentNetwork app did not report expected state" >&2
    exit 1
}
until_so home 'busybox wget -q -T 2 -O - http://192.168.1.1:8084/ | grep -q "My connection"' "cpecontainers portal sample serves its page to home"
until_so home 'busybox wget -q -T 2 -O - http://192.168.1.1:8084/status.json | grep -q "Container"' "portal reads gateway ModelName over USP Broker"
until_so home 'busybox wget -q -T 2 -O - http://192.168.1.1:8084/status.json | grep -q "eth1"' "portal reads gateway interfaces over USP Broker"

# USP Service checks: unmodified usp-metrics and lmap via lab MQTT controller.
on isp 'python3 /lab/controller.py' || {
    echo "NO: USP Service controller checks failed" >&2
    exit 1
}
for _ in $(seq 40); do
    if docker logs "clab-$images-$lab-cpe" 2>&1 | grep -q "registration of Device.X_CPECONTAINERS-IO_Metrics. refused"; then
        echo "ok: untrusted app registration outside RegisterTrustPaths was refused"
        break
    fi
    sleep 0.5
done
docker logs "clab-$images-$lab-cpe" 2>&1 | grep -q "registration of Device.X_CPECONTAINERS-IO_Metrics. refused" || {
    echo "NO: usp-metrics-denied was not refused" >&2
    exit 1
}
