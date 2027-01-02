#!/usr/bin/env python3
"""Minimal authoritative DNS responder for labs/voice with RFC 2782 SRV failover."""

import socket
import struct
import sys
import threading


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


def encode_qname(name):
    out = bytearray()
    for label in name.strip(".").split("."):
        b = label.encode("ascii")
        out.append(len(b))
        out.extend(b)
    out.append(0)
    return bytes(out)


def srv_rdata(prio, weight, port, target):
    return struct.pack("!HHH", prio, weight, port) + encode_qname(target)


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
    if qtype == 33 and name in ("_sip._udp.voice.lab", "_sip._tcp.voice.lab"):
        # Priority 10 points to dead.voice.lab (no listener); priority 20 points to Asterisk.
        rrs.append((33, srv_rdata(10, 10, 5060, "dead.voice.lab")))
        rrs.append((33, srv_rdata(20, 10, 5060, "pbx.voice.lab")))
    elif qtype == 1 and name == "dead.voice.lab":
        rrs.append((1, socket.inet_aton("198.51.100.99")))
    elif qtype == 1 and name == "pbx.voice.lab":
        rrs.append((1, socket.inet_aton("198.51.100.80")))
    elif qtype == 28 and name == "pbx.voice.lab":
        rrs.append((28, socket.inet_pton(socket.AF_INET6, "2001:db8:80::80")))
    elif name == "web.test":
        if qtype == 1:
            rrs.append((1, socket.inet_aton("198.51.100.80")))
        elif qtype == 28:
            rrs.append((28, socket.inet_pton(socket.AF_INET6, "2001:db8:80::80")))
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
