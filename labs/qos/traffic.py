#!/usr/bin/env python3
"""Simultaneous VoIP + bulk UDP traffic generator and DSCP/throughput receiver for labs/qos."""

import http.server
import json
import socket
import sys
import threading
import time

DEST_IP = "198.51.100.80"
VOIP_PORT = 5060
BULK_PORT = 9000
CTRL_PORT = 9001


class OnlineHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"online\n"
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, fmt, *args):
        pass


class OnlineV6Server(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET6

    def server_bind(self):
        self.socket.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        super().server_bind()


def run_server():
    s4 = http.server.ThreadingHTTPServer(("0.0.0.0", 80), OnlineHandler)
    s6 = OnlineV6Server(("::", 80), OnlineHandler)
    threading.Thread(target=s4.serve_forever, daemon=True).start()
    threading.Thread(target=s6.serve_forever, daemon=True).start()

    voip = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    voip.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    voip.setsockopt(socket.IPPROTO_IP, socket.IP_RECVTOS, 1)
    voip.bind(("0.0.0.0", VOIP_PORT))
    voip.settimeout(0.2)

    bulk = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    bulk.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    bulk.setsockopt(socket.IPPROTO_IP, socket.IP_RECVTOS, 1)
    bulk.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 * 1024 * 1024)
    bulk.bind(("0.0.0.0", BULK_PORT))
    bulk.settimeout(0.2)

    stats = {"voip_pkts": 0, "voip_dscp46": 0, "bulk_pkts": 0, "bulk_bytes": 0, "bulk_dscp8": 0}
    lock = threading.Lock()
    stop = threading.Event()

    def recv_loop(sock, is_voip):
        while not stop.is_set():
            try:
                data, ancdata, _, _ = sock.recvmsg(2048, 256)
            except TimeoutError:
                continue
            tos = 0
            for level, kind, val in ancdata:
                if level == socket.IPPROTO_IP and kind == socket.IP_TOS and val:
                    tos = val[0]
            dscp = tos >> 2
            with lock:
                if is_voip:
                    stats["voip_pkts"] += 1
                    if dscp == 46:
                        stats["voip_dscp46"] += 1
                else:
                    stats["bulk_pkts"] += 1
                    stats["bulk_bytes"] += len(data)
                    if dscp == 8:
                        stats["bulk_dscp8"] += 1

    t1 = threading.Thread(target=recv_loop, args=(voip, True), daemon=True)
    t2 = threading.Thread(target=recv_loop, args=(bulk, False), daemon=True)
    t1.start()
    t2.start()

    ctrl = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    ctrl.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    ctrl.bind(("0.0.0.0", CTRL_PORT))
    ctrl.listen(2)
    while True:
        conn, _ = ctrl.accept()
        cmd = conn.recv(64).decode().strip()
        with lock:
            if cmd == "reset":
                for k in stats:
                    stats[k] = 0
                conn.sendall(b"ok\n")
            elif cmd == "stats":
                conn.sendall((json.dumps(stats) + "\n").encode())
        conn.close()


def ctrl_cmd(cmd):
    s = socket.create_connection((DEST_IP, CTRL_PORT), timeout=5)
    s.sendall((cmd + "\n").encode())
    data = s.recv(4096).decode().strip()
    s.close()
    return data


def run_client(duration=3.0):
    ctrl_cmd("reset")
    voip_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    bulk_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    voip_payload = b"V" * 160
    bulk_payload = b"B" * 1200

    voip_sent = 0
    bulk_sent = 0
    end = time.monotonic() + duration

    def send_voip():
        nonlocal voip_sent
        nxt = time.monotonic()
        while nxt < end:
            voip_sock.sendto(voip_payload, (DEST_IP, VOIP_PORT))
            voip_sent += 1
            nxt += 0.020  # 50 pps G.711-style voice stream
            sl = nxt - time.monotonic()
            if sl > 0:
                time.sleep(sl)

    def send_bulk():
        nonlocal bulk_sent
        # Target ~60 Mbps (6250 pkt/s at 1200 B payload = 60 Mbps) to saturate 20 Mbps shaper.
        batch = 10
        interval = batch * 1200 * 8 / 60_000_000.0
        nxt = time.monotonic()
        while nxt < end:
            for _ in range(batch):
                bulk_sock.sendto(bulk_payload, (DEST_IP, BULK_PORT))
                bulk_sent += 1
            nxt += interval
            sl = nxt - time.monotonic()
            if sl > 0:
                time.sleep(sl)

    tv = threading.Thread(target=send_voip)
    tb = threading.Thread(target=send_bulk)
    start = time.monotonic()
    tv.start()
    tb.start()
    tv.join()
    tb.join()
    elapsed = time.monotonic() - start
    time.sleep(0.3)

    res = json.loads(ctrl_cmd("stats"))
    res["voip_sent"] = voip_sent
    res["bulk_sent"] = bulk_sent
    res["duration_s"] = round(elapsed, 3)
    res["bulk_mbps"] = round(res["bulk_bytes"] * 8 / (elapsed * 1_000_000), 2)
    print(json.dumps(res), flush=True)

    delivery = res["voip_pkts"] / max(voip_sent, 1)
    assert res["bulk_mbps"] <= 26.0, f"bulk not shaped to ~20 Mbps: {res}"
    assert res["bulk_mbps"] >= 5.0, f"bulk throughput unexpectedly low: {res}"
    assert delivery >= 0.95, f"voip delivery below 95%: {res}"
    assert res["voip_dscp46"] == res["voip_pkts"], f"voip DSCP 46 mismatch: {res}"
    assert res["bulk_dscp8"] == res["bulk_pkts"], f"bulk DSCP 8 mismatch: {res}"


def run_unshaped_client(duration=2.0):
    ctrl_cmd("reset")
    bulk_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    bulk_payload = b"B" * 1200
    bulk_sent = 0
    end = time.monotonic() + duration
    batch = 10
    interval = batch * 1200 * 8 / 60_000_000.0
    start = time.monotonic()
    nxt = start
    while nxt < end:
        for _ in range(batch):
            bulk_sock.sendto(bulk_payload, (DEST_IP, BULK_PORT))
            bulk_sent += 1
        nxt += interval
        sl = nxt - time.monotonic()
        if sl > 0:
            time.sleep(sl)
    elapsed = time.monotonic() - start
    time.sleep(0.3)

    res = json.loads(ctrl_cmd("stats"))
    res["bulk_sent"] = bulk_sent
    res["duration_s"] = round(elapsed, 3)
    res["bulk_mbps"] = round(res["bulk_bytes"] * 8 / (elapsed * 1_000_000), 2)
    print(json.dumps(res), flush=True)

    assert res["bulk_mbps"] >= 35.0, f"bulk still capped after deleting Shaper.1.: {res}"
    assert res["bulk_dscp8"] == res["bulk_pkts"], f"bulk DSCP 8 mismatch: {res}"


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "server":
        run_server()
    elif len(sys.argv) > 1 and sys.argv[1] == "unshaped":
        run_unshaped_client()
    else:
        run_client()
