#!/usr/bin/env python3
"""Dual-stack HTTP server on the `away` node for TR-143 diagnostics and log uploads."""

import http.server
import socket
import struct
import threading
import time

PAYLOAD = b"x" * (256 * 1024)
SETUP_MAGIC = 0xACE1
LOAD_MAGIC = 0xDEAD
FEEDBACK_MAGIC = 0xBEEF
TR471_PORT = 25000


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/dl":
            self.send_response(200)
            self.send_header("Content-Length", str(len(PAYLOAD)))
            self.end_headers()
            self.wfile.write(PAYLOAD)
        else:
            body = b"online\n"
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    def do_PUT(self):
        length = int(self.headers.get("Content-Length", "0"))
        data = self.rfile.read(length)
        if self.path == "/log":
            with open("/tmp/uploaded.log", "wb") as f:
                f.write(data)
        elif self.path == "/cap":
            with open("/tmp/captured.pcap", "wb") as f:
                f.write(data)
        self.send_response(201)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, fmt, *args):
        pass


class V6Server(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET6

    def server_bind(self):
        self.socket.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        super().server_bind()


def tr471_handle(sock, data, peer):
    if len(data) < 32 or struct.unpack("!H", data[:2])[0] != SETUP_MAGIC:
        return
    role = data[2]
    resp = bytearray(data[:32])
    struct.pack_into("!H", resp, 16, TR471_PORT)
    sock.sendto(bytes(resp), peer)
    if role == 0:
        # Receiver (download): emit Load PDUs to peer.
        for seq in range(30):
            pkt = bytearray(200)
            struct.pack_into("!HBxIQQ", pkt, 0, LOAD_MAGIC, 0, seq, int(time.monotonic() * 1e6), 0)
            sock.sendto(bytes(pkt), peer)
        deadline = time.monotonic() + 1.5
        sock.settimeout(0.1)
        while time.monotonic() < deadline:
            try:
                rx, _ = sock.recvfrom(2048)
                if len(rx) >= 48 and struct.unpack("!H", rx[:2])[0] == FEEDBACK_MAGIC and rx[2] == 1:
                    break
            except socket.timeout:
                pass
    else:
        # Sender (upload): count incoming Load PDUs and send Feedback PDUs.
        pkts = 0
        total = 0
        deadline = time.monotonic() + 2.0
        sock.settimeout(0.1)
        while time.monotonic() < deadline:
            try:
                rx, p = sock.recvfrom(2048)
                if len(rx) >= 24 and struct.unpack("!H", rx[:2])[0] == LOAD_MAGIC:
                    if rx[2] == 1:
                        break
                    pkts += 1
                    total += len(rx)
                    fb = bytearray(48)
                    struct.pack_into("!HBxHHIQIIIIII", fb, 0, FEEDBACK_MAGIC, 0, 0, 0, pkts, total, 0, 0, 0, 0, 0, 0)
                    sock.sendto(bytes(fb), p)
            except socket.timeout:
                pass
    sock.settimeout(None)


def tr471_server(family, bind_addr):
    sock = socket.socket(family, socket.SOCK_DGRAM)
    if family == socket.AF_INET6:
        sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
    sock.bind((bind_addr, TR471_PORT))
    while True:
        data, peer = sock.recvfrom(2048)
        if len(data) >= 32 and struct.unpack("!H", data[:2])[0] == SETUP_MAGIC:
            tr471_handle(sock, data, peer)


def main():
    threading.Thread(target=tr471_server, args=(socket.AF_INET, "0.0.0.0"), daemon=True).start()
    threading.Thread(target=tr471_server, args=(socket.AF_INET6, "::"), daemon=True).start()
    s4 = http.server.ThreadingHTTPServer(("0.0.0.0", 80), Handler)
    s6 = V6Server(("::", 80), Handler)
    threading.Thread(target=s4.serve_forever, daemon=True).start()
    s6.serve_forever()


if __name__ == "__main__":
    main()
