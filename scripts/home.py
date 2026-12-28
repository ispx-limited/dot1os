#!/usr/bin/env python3
"""Use the internet as a home does, watch the gateway do it, and lay the two side by side.

home.py use     run on a computer behind the gateway: pings, names, pages, speed tests
home.py watch   run anywhere that can log in to the gateway: its load, memory and counters
home.py report  read what both wrote, and say where each fault was

Each writes a line of JSON for everything it sees, with the time. The clocks of the two machines
have to agree to a few seconds. Standard library only.
"""

import argparse
import http.client
import json
import re
import socket
import statistics
import struct
import subprocess
import sys
import threading
import time

NAMES = ["example.com", "wikipedia.org", "bbc.co.uk", "github.com"]
SPEED = "speed.cloudflare.com"
PIECE = 25_000_000
lock = threading.Lock()


def say(out, kind, **what):
    with lock:
        out.write(json.dumps({"t": round(time.time(), 2), "kind": kind, **what}) + "\n")
        out.flush()


def every(seconds, work, until):
    """Runs `work` on time, however long the last one took."""
    due = time.time()
    while time.time() < until:
        work()
        due = max(due + seconds, time.time())
        time.sleep(max(0, min(due, until) - time.time()))


# What a home does


def default_router():
    for line in open("/proc/net/route").readlines()[1:]:
        port, to, via = line.split()[:3]
        if to == "00000000":
            return socket.inet_ntoa(struct.pack("<L", int(via, 16)))
    return None


def resolver():
    return next((line.split()[1] for line in open("/etc/resolv.conf") if line.startswith("nameserver")), None)


def ping(to):
    said = subprocess.run(["ping", "-c", "1", "-W", "2", to], capture_output=True, text=True).stdout
    took = re.search(r"time=([\d.]+)", said)
    return float(took[1]) if took else None


def look_up(name, server):
    """Asks for the address of a name, without any cache on this computer."""
    number = int(time.time() * 1000) & 0xFFFF
    asked = b"".join(bytes([len(part)]) + part.encode() for part in name.split("."))
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as link:
        link.settimeout(3)
        started = time.time()
        link.sendto(struct.pack(">6H", number, 0x100, 1, 0, 0, 0) + asked + b"\0\0\1\0\1", (server, 53))
        answer = link.recv(1500)
    found, flags, _, answers = struct.unpack(">4H", answer[:8])
    if found != number or flags & 0xF or not answers:
        raise OSError("no address in the answer")
    return (time.time() - started) * 1000


def page(name):
    started = time.time()
    link = http.client.HTTPSConnection(name, timeout=10)
    link.request("GET", "/", headers={"User-Agent": "home.py"})
    link.getresponse().read()
    link.close()
    return (time.time() - started) * 1000


def speed(size, up):
    """Megabits a second, over one connection, in the pieces that the far end allows."""
    link = http.client.HTTPSConnection(SPEED, timeout=60)
    link.connect()
    started, moved = time.time(), 0
    while moved < size:
        piece = min(PIECE, size - moved)
        if up:
            link.request("POST", "/__up", body=bytes(piece), headers={"User-Agent": "home.py"})
        else:
            link.request("GET", f"/__down?bytes={piece}", headers={"User-Agent": "home.py"})
        answer = link.getresponse()
        got = 0
        while part := answer.read(1 << 16):
            got += len(part)
        if answer.status != 200 or not up and got != piece:
            raise OSError(f"the far end said {answer.status} after {moved / 1e6:.0f} MB")
        moved += piece
    link.close()
    return size * 8 / (time.time() - started) / 1e6


def use(options, out):
    until = time.time() + options.minutes * 60
    turn = {"name": 0, "page": 0}

    def tried(kind, work, **what):
        try:
            say(out, kind, **what, **work())
        except Exception as error:
            say(out, kind, **what, error=str(error) or type(error).__name__)

    def pings():
        places = {"gateway": default_router(), "provider": options.provider, "internet": options.internet}
        for place, address in places.items():
            if address or place == "gateway":
                threading.Thread(target=lambda p=place, a=address: say(out, "ping", to=p, ms=ping(a) if a else None)).start()

    def next_of(kind):
        turn[kind] += 1
        return NAMES[turn[kind] % len(NAMES)]

    def names():
        name = next_of("name")
        tried("name", lambda: {"ms": round(look_up(name, resolver()), 1)}, of=name)

    def pages():
        name = next_of("page")
        tried("page", lambda: {"ms": round(page(name), 1)}, of=name)

    def speeds():
        for way in ["down", "up"]:
            size = options.megabytes * 1_000_000 // (1 if way == "down" else 4)
            started = round(time.time(), 2)
            tried("speed", lambda: {"mbps": round(speed(size, way == "up"), 1)}, way=way, started=started)

    work = [(5, pings), (15, names), (30, pages)]
    if options.speed:
        work.append((options.speed * 60, speeds))
    threads = [threading.Thread(target=every, args=(seconds, do, until)) for seconds, do in work]
    say(out, "start", router=default_router(), resolver=resolver())
    [thread.start() for thread in threads]
    [thread.join() for thread in threads]


# What the gateway sees

LOOK = """while :; do echo "=up"; cat /proc/uptime; echo "=cpu"; grep ^cpu /proc/stat; echo "=memory"; cat /proc/meminfo
echo "=ports"; cat /proc/net/dev; echo "=connections"; cat /proc/sys/net/netfilter/nf_conntrack_count; echo "=end"; sleep %d; done"""


def read_look(text):
    """One look at the gateway, from the files it printed."""
    parts = dict(part.split("\n", 1) for part in text.split("=")[1:] if "\n" in part)
    memory = {line.split(":")[0]: int(line.split()[1]) for line in parts["memory"].splitlines() if ":" in line}
    ports = {}
    for line in parts["ports"].splitlines():
        if ":" in line:
            name, counted = line.split(":")
            n = [int(number) for number in counted.split()]
            ports[name.strip()] = {"received": n[0], "sent": n[8], "errors": n[2] + n[10], "dropped": n[3] + n[11]}
    # All cores together, and then each one.
    cpu = [[int(number) for number in line.split()[1:9]] for line in parts["cpu"].splitlines()]
    return {
        "up": float(parts["up"].split()[0]),
        "cpu": cpu,
        "used_mb": round((memory["MemTotal"] - memory["MemAvailable"]) / 1024, 1),
        "connections": int(parts["connections"] or 0),
        "ports": ports,
    }


def share(now, then):
    """How much of the time was not idle, and not waiting for a disk."""
    spent = [a - b for a, b in zip(now, then)]
    total = sum(spent) or 1
    return round(100 * (total - spent[3] - spent[4]) / total, 1)


def watch(options, out):
    until = time.time() + options.minutes * 60
    command = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "-o", "ServerAliveInterval=5"]
    command += [part for option in options.ssh for part in ("-o", option)] + [options.gateway, LOOK % options.every]
    while time.time() < until:
        link = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, stdin=subprocess.DEVNULL, text=True)
        stop = threading.Timer(until - time.time(), link.terminate)
        stop.start()
        text, before = "", None
        for line in link.stdout:
            text += line
            if line == "=end\n":
                look = read_look(text)
                cpu, text = look.pop("cpu"), ""
                if before:
                    busy = [share(now, then) for now, then in zip(cpu, before)]
                    look["busy"], look["core"] = busy[0], max(busy)
                before = cpu
                say(out, "gateway", **look)
        stop.cancel()
        if time.time() < until:
            say(out, "silent", why=(link.stderr.read().strip().splitlines() or ["the connection ended"])[-1])
            time.sleep(2)


# The two together


def faults(lines):
    """Where something went wrong, by the minute."""
    minutes = {}
    up = None
    for line in sorted(lines, key=lambda line: line["t"]):
        now = minutes.setdefault(int(line["t"] // 60), {"lost": {}, "failed": [], "restarted": False, "errors": 0})
        if line["kind"] == "ping" and line["ms"] is None:
            now["lost"][line["to"]] = now["lost"].get(line["to"], 0) + 1
        elif line["kind"] in ("name", "page", "speed") and "error" in line:
            now["failed"].append(f"{line['kind']} {line.get('of') or line.get('way')}: {line['error']}")
        elif line["kind"] == "gateway":
            now["restarted"] |= up is not None and line["up"] < up
            up = line["up"]
    found = []
    for minute, now in sorted(minutes.items()):
        if now["restarted"]:
            where = "the gateway restarted"
        elif "gateway" in now["lost"]:
            where = "between the computer and the gateway"
        elif "provider" in now["lost"]:
            where = "in the gateway, or on its way to the provider"
        elif "internet" in now["lost"]:
            where = "beyond the provider's router"
        elif now["failed"]:
            where = "every ping came back, so it is names or the far end"
        else:
            continue
        found.append((minute * 60, where, now["lost"], now["failed"]))
    return found


def report(options):
    lines = [json.loads(line) for name in options.files for line in open(name) if line.strip()]
    of = lambda kind: [line for line in lines if line["kind"] == kind]
    clock = lambda t: time.strftime("%d %b %H:%M", time.localtime(t))

    def row(name, some):
        good = sorted(line["ms"] for line in some if line.get("ms") is not None)
        if some:
            middle, worst = (statistics.median(good), good[int(len(good) * 0.99)]) if good else (0, 0)
            lost = 100 * (len(some) - len(good)) / len(some)
            print(f"{name:<18}{len(some):>7}{lost:>8.2f}%{middle:>9.1f}{worst:>9.1f}")

    if not lines:
        sys.exit("nothing was written")
    times = [line["t"] for line in lines]
    print(f"{clock(min(times))} to {clock(max(times))}, {(max(times) - min(times)) / 3600:.1f} hours\n")
    print(f"{'':<18}{'tried':>7}{'failed':>9}{'half ms':>9}{'99% ms':>9}")
    for place in ["gateway", "provider", "internet"]:
        row(f"ping {place}", [line for line in of("ping") if line["to"] == place])
    row("name", of("name"))
    row("page", of("page"))

    looks = of("gateway")
    if of("speed"):
        print("\nSpeed, with the gateway at that time")
    for line in of("speed"):
        during = [look for look in looks if line["started"] < look["t"] <= line["t"] + 1 and "busy" in look]
        most = lambda key: max(look[key] for look in during)
        load = f"busy {most('busy')}%, its busiest core {most('core')}%" if during else "not seen"
        print(f"  {clock(line['t'])}  {line['way']:<5}{line.get('mbps', line.get('error'))!s:>8} Mbps   {load}")
    if looks:
        first, last = looks[0], looks[-1]
        restarts = sum(now["up"] < then["up"] for then, now in zip(looks, looks[1:]))
        print(f"\nGateway: {len(looks)} looks, {len(of('silent'))} times silent, {restarts} restarts")
        print(f"  memory {first['used_mb']} MB at first, {last['used_mb']} MB at last, {max(l['used_mb'] for l in looks)} MB at most")
        print(f"  connections {max(look['connections'] for look in looks)} at most, busy {max(l.get('busy', 0) for l in looks)}% at most")
        if not restarts:
            for name in last["ports"]:
                new = {key: last["ports"][name][key] - first["ports"].get(name, {}).get(key, 0) for key in last["ports"][name]}
                if name != "lo" and new["received"] + new["sent"]:
                    moved = f"{new['received'] / 1e6:.0f} MB in, {new['sent'] / 1e6:.0f} MB out"
                    print(f"  {name}: {moved}, {new['errors']} errors, {new['dropped']} dropped")
    found = faults(lines)
    print(f"\nMinutes with a fault: {len(found)}")
    for at, where, lost, failed in found[:50]:
        print(f"  {clock(at)}  {where}. Pings lost: {lost or 'none'}. {'; '.join(failed[:3])}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    jobs = parser.add_subparsers(dest="job", required=True)
    job = jobs.add_parser("use")
    job.add_argument("--provider", help="the provider's router, the first one after the gateway")
    job.add_argument("--internet", default="1.1.1.1", help="an address that answers pings")
    job.add_argument("--speed", type=float, default=30, help="minutes between speed tests, 0 for none")
    job.add_argument("--megabytes", type=int, default=100, help="size of a download, and four times that of an upload")
    job = jobs.add_parser("watch")
    job.add_argument("gateway", help="such as root@192.168.1.1")
    job.add_argument("--every", type=int, default=10, help="seconds between looks")
    job.add_argument("--ssh", action="append", default=[], help="an option for ssh, such as ProxyJump=laptop")
    for name in ["use", "watch"]:
        jobs.choices[name].add_argument("--minutes", type=float, default=60 * 24)
        jobs.choices[name].add_argument("--out", type=argparse.FileType("a"), default=sys.stdout)
    jobs.add_parser("report").add_argument("files", nargs="+")
    options = parser.parse_args()
    if options.job == "report":
        report(options)
    else:
        {"use": use, "watch": watch}[options.job](options, options.out)


if __name__ == "__main__":
    main()
