#!/bin/sh
# Verifies gateway control-plane services (ICMP, SSH, DNS, optional TCP/USP port)
# stay responsive under idle or saturated forwarding load.
#
#   scripts/check-control-plane.sh --host <ip> [options]
#
# Options:
#   --host <ip>            Gateway IP address (required)
#   --ssh-user <user>      SSH user (default: root)
#   --ssh-jump <user@ip>   Optional SSH jump host (-J)
#   --dns-name <name>      Domain to query on gateway UDP/53 (default: localhost)
#   --skip-icmp            Skip ICMP ping probe
#   --skip-dns             Skip UDP/53 DNS latency probe
#   --skip-ssh             Skip SSH round-trip probe
#   --tcp-port <host:port> Optional TCP reachability probe (repeatable, e.g. USP broker)
#   --samples <n>          Number of probe rounds (default: 5)
#   --max-ping-ms <ms>     Max allowed ICMP RTT (default: 50)
#   --max-dns-ms <ms>      Max allowed DNS response time (default: 250)
#   --max-ssh-ms <ms>      Max allowed SSH command time (default: 3000)
#   --max-tcp-ms <ms>      Max allowed TCP connect time (default: 500)
set -eu

host=""
ssh_user="root"
ssh_jump=""
dns_name="localhost"
skip_icmp=0
skip_dns=0
skip_ssh=0
tcp_targets=""
samples=5
max_ping_ms=50
max_dns_ms=250
max_ssh_ms=3000
max_tcp_ms=500

while [ "$#" -gt 0 ]; do
    case "$1" in
        --host) host="$2"; shift 2 ;;
        --ssh-user) ssh_user="$2"; shift 2 ;;
        --ssh-jump) ssh_jump="$2"; shift 2 ;;
        --dns-name) dns_name="$2"; shift 2 ;;
        --skip-icmp) skip_icmp=1; shift ;;
        --skip-dns) skip_dns=1; shift ;;
        --skip-ssh) skip_ssh=1; shift ;;
        --tcp-port) tcp_targets="$tcp_targets $2"; shift 2 ;;
        --samples) samples="$2"; shift 2 ;;
        --max-ping-ms) max_ping_ms="$2"; shift 2 ;;
        --max-dns-ms) max_dns_ms="$2"; shift 2 ;;
        --max-ssh-ms) max_ssh_ms="$2"; shift 2 ;;
        --max-tcp-ms) max_tcp_ms="$2"; shift 2 ;;
        -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

if [ -z "$host" ]; then
    echo "usage: $0 --host <gateway-ip> [options]" >&2
    exit 2
fi

python3 - "$host" "$ssh_user" "$ssh_jump" "$dns_name" "$skip_icmp" "$skip_dns" "$skip_ssh" \
    "$tcp_targets" "$samples" "$max_ping_ms" "$max_dns_ms" "$max_ssh_ms" "$max_tcp_ms" <<'PY'
import re
import socket
import statistics
import struct
import subprocess
import sys
import time

(
    host,
    ssh_user,
    ssh_jump,
    dns_name,
    skip_icmp,
    skip_dns,
    skip_ssh,
    tcp_targets,
    samples,
    max_ping_ms,
    max_dns_ms,
    max_ssh_ms,
    max_tcp_ms,
) = sys.argv[1:]

skip_icmp = skip_icmp == "1"
skip_dns = skip_dns == "1"
skip_ssh = skip_ssh == "1"
samples = int(samples)
max_ping_ms = float(max_ping_ms)
max_dns_ms = float(max_dns_ms)
max_ssh_ms = float(max_ssh_ms)
max_tcp_ms = float(max_tcp_ms)
tcp_list = [t for t in tcp_targets.split() if t]

failures = []

def summarize(label, values, limit_ms, errs):
    if errs:
        failures.append(f"{label}: {errs} failed of {errs + len(values)}")
    if not values:
        print(f"FAIL {label}: no successful samples ({errs} failed)")
        return
    med = statistics.median(values)
    worst = max(values)
    status = "OK"
    if worst > limit_ms:
        status = "FAIL"
        failures.append(f"{label}: max {worst:.1f} ms exceeded limit {limit_ms:.1f} ms")
    elif errs:
        status = "FAIL"
    print(f"{status} {label}: median={med:.1f}ms max={worst:.1f}ms limit={limit_ms:.1f}ms ok={len(values)} fail={errs}")

def build_dns_query(name, qid):
    hdr = struct.pack("!HHHHHH", qid, 0x0100, 1, 0, 0, 0)
    labels = b"".join(bytes([len(p)]) + p.encode("ascii") for p in name.strip(".").split(".") if p)
    return hdr + labels + b"\x00" + struct.pack("!HH", 1, 1)

ping_ms, ping_err = [], 0
dns_ms, dns_err = [], 0
ssh_ms, ssh_err = [], 0
tcp_ms = {t: [] for t in tcp_list}
tcp_err = {t: 0 for t in tcp_list}

for i in range(samples):
    # ICMP ping
    if not skip_icmp:
        p = subprocess.run(["ping", "-c", "1", "-W", "2", host], capture_output=True, text=True)
        m = re.search(r"time=([0-9.]+)\s*ms", p.stdout)
        if p.returncode == 0 and m:
            ping_ms.append(float(m.group(1)))
        else:
            ping_err += 1

    # UDP DNS query to gateway port 53
    if not skip_dns:
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.settimeout(max(1.0, max_dns_ms / 1000.0 + 0.5))
        t0 = time.monotonic()
        try:
            sock.sendto(build_dns_query(dns_name, 0x1000 + i), (host, 53))
            data, _ = sock.recvfrom(1500)
            elapsed = (time.monotonic() - t0) * 1000.0
            if len(data) >= 12:
                dns_ms.append(elapsed)
            else:
                dns_err += 1
        except OSError:
            dns_err += 1
        finally:
            sock.close()

    # SSH command round trip
    if not skip_ssh:
        cmd = [
            "ssh",
            "-o", "BatchMode=yes",
            "-o", "ConnectTimeout=3",
            "-o", "StrictHostKeyChecking=no",
            "-o", "UserKnownHostsFile=/dev/null",
        ]
        if ssh_jump:
            cmd += ["-J", ssh_jump]
        cmd += [f"{ssh_user}@{host}", "true"]
        t0 = time.monotonic()
        r = subprocess.run(cmd, capture_output=True)
        elapsed = (time.monotonic() - t0) * 1000.0
        if r.returncode == 0:
            ssh_ms.append(elapsed)
        else:
            ssh_err += 1

    # Optional TCP/USP endpoints
    for target in tcp_list:
        thost, tport = target.rsplit(":", 1)
        t0 = time.monotonic()
        try:
            with socket.create_connection((thost, int(tport)), timeout=max(1.0, max_tcp_ms / 1000.0 + 0.5)):
                tcp_ms[target].append((time.monotonic() - t0) * 1000.0)
        except OSError:
            tcp_err[target] += 1

if not skip_icmp:
    summarize("icmp", ping_ms, max_ping_ms, ping_err)
if not skip_dns:
    summarize(f"dns({dns_name})", dns_ms, max_dns_ms, dns_err)
if not skip_ssh:
    summarize("ssh", ssh_ms, max_ssh_ms, ssh_err)
for target in tcp_list:
    summarize(f"tcp({target})", tcp_ms[target], max_tcp_ms, tcp_err[target])

if failures:
    print("CONTROL_PLANE_FAIL: " + "; ".join(failures), file=sys.stderr)
    sys.exit(1)
print("CONTROL_PLANE_OK")
PY
