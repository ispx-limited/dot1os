#!/usr/bin/env python3
"""Minimal authoritative DNS responder for lab checks (UDP + TCP)."""

import socket
import struct
import sys
import threading

BIG_TXT = b"x" * 200
BIG_PARTS = [BIG_TXT] * 8  # > 1600 bytes total


def parse_qname(data, offset=12):
    labels = []
    while offset < len(data):
        length = data[offset]
        if length == 0:
            return ".".join(labels).lower(), offset + 1
        offset += 1
        labels.append(data[offset : offset + length].decode("ascii", "replace"))
        offset += length
    return "", len(data)


def answer_for(query):
    if len(query) < 12:
        return None
    txid, flags, qdcount, _, _, _ = struct.unpack("!HHHHHH", query[:12])
    if flags & 0x8000 or qdcount != 1:
        return None
    name, end = parse_qname(query, 12)
    if end + 4 > len(query):
        return None
    qtype, qclass = struct.unpack("!HH", query[end : end + 4])
    question = query[12 : end + 4]
    resp_flags = 0x8180 | (flags & 0x0100)

    rrs = []
    if name in ("web.test", "failover.test", "second.test"):
        if qtype == 1:
            rrs.append((1, socket.inet_aton("198.51.100.80")))
        elif qtype == 28:
            rrs.append((28, socket.inet_pton(socket.AF_INET6, "2001:db8:80::80")))
    elif name == "rebind.test" and qtype == 1:
        rrs.append((1, socket.inet_aton("192.168.1.1")))
    elif name == "big.test" and qtype == 16:
        rdata = b"".join(bytes([len(p)]) + p for p in BIG_PARTS)
        rrs.append((16, rdata))
    elif qtype == 65534:
        rrs.append((65534, b"\xde\xad\xbe\xef"))
    else:
        resp_flags |= 3  # NXDOMAIN

    header = struct.pack("!HHHHHH", txid, resp_flags, 1, len(rrs), 0, 0)
    body = bytearray()
    for rtype, rdata in rrs:
        body += b"\xc0\x0c" + struct.pack("!HHIH", rtype, qclass, 60, len(rdata)) + rdata
    return header + question + bytes(body)


def serve_udp(ip, family):
    sock = socket.socket(family, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind((ip, 53))
    while True:
        data, peer = sock.recvfrom(4096)
        resp = answer_for(data)
        if resp is not None:
            sock.sendto(resp, peer)


def serve_tcp(ip, family):
    sock = socket.socket(family, socket.SOCK_STREAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind((ip, 53))
    sock.listen(16)
    while True:
        conn, _ = sock.accept()
        threading.Thread(target=handle_tcp, args=(conn,), daemon=True).start()


def handle_tcp(conn):
    with conn:
        while True:
            hdr = recv_exact(conn, 2)
            if not hdr:
                return
            length = struct.unpack("!H", hdr)[0]
            data = recv_exact(conn, length)
            if not data:
                return
            resp = answer_for(data)
            if resp is not None:
                conn.sendall(struct.pack("!H", len(resp)) + resp)


def recv_exact(conn, count):
    out = bytearray()
    while len(out) < count:
        chunk = conn.recv(count - len(out))
        if not chunk:
            return None
        out.extend(chunk)
    return bytes(out)


def main():
    ip = sys.argv[1]
    family = socket.AF_INET6 if ":" in ip else socket.AF_INET
    t1 = threading.Thread(target=serve_udp, args=(ip, family), daemon=True)
    t2 = threading.Thread(target=serve_tcp, args=(ip, family), daemon=True)
    t1.start()
    t2.start()
    t1.join()


if __name__ == "__main__":
    main()
