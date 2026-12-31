#!/usr/bin/env python3
"""Minimal multi-client MQTT 3.1.1 + TR-369 USP controller for labs/mesh.

Accepts concurrent dial-out MQTT USP sessions from both `cpe` and `extender`,
sends a USP Get(Device.DeviceInfo.SerialNumber) to each connected EndpointID,
and writes verified serials to /tmp/usp-clients.json.
"""

import json
import os
import socket
import struct
import sys
import threading
import time


def varint(v):
    out = bytearray()
    while v >= 0x80:
        out.append((v & 0x7F) | 0x80)
        v >>= 7
    out.append(v)
    return bytes(out)


def f_varint(num, v):
    return varint((num << 3) | 0) + varint(v) if v else b""


def f_bytes(num, data):
    return varint((num << 3) | 2) + varint(len(data)) + data if data else b""


def f_str(num, text):
    return f_bytes(num, text.encode("utf-8"))


def parse_varint(buf, pos):
    v = 0
    shift = 0
    while True:
        b = buf[pos]
        pos += 1
        v |= (b & 0x7F) << shift
        if not (b & 0x80):
            return v, pos
        shift += 7


def parse_fields(buf):
    out = []
    pos = 0
    while pos < len(buf):
        key, pos = parse_varint(buf, pos)
        num, wt = key >> 3, key & 7
        if wt == 0:
            val, pos = parse_varint(buf, pos)
        elif wt == 1:
            val = struct.unpack("<Q", buf[pos : pos + 8])[0]
            pos += 8
        elif wt == 2:
            n, pos = parse_varint(buf, pos)
            val = buf[pos : pos + n]
            pos += n
        elif wt == 5:
            val = struct.unpack("<I", buf[pos : pos + 4])[0]
            pos += 4
        else:
            raise ValueError(f"bad wire type {wt}")
        out.append((num, val))
    return out


def first(fs, num, default=None):
    for n, v in fs:
        if n == num:
            return v
    return default


def mqtt_read_pkt(sock):
    def recv_exact(n):
        buf = bytearray()
        while len(buf) < n:
            chunk = sock.recv(n - len(buf))
            if not chunk:
                raise ConnectionError("eof")
            buf.extend(chunk)
        return bytes(buf)

    kind = recv_exact(1)[0]
    length = 0
    shift = 0
    while True:
        b = recv_exact(1)[0]
        length |= (b & 0x7F) << shift
        if not (b & 0x80):
            break
        shift += 7
    return kind, recv_exact(length)


def mqtt_publish(sock, topic, payload):
    tb = topic.encode("utf-8")
    body = struct.pack("!H", len(tb)) + tb + payload
    sock.sendall(b"\x30" + varint(len(body)) + body)


STATUS_FILE = "/tmp/usp-clients.json"
ME = "self::lab"
lock = threading.Lock()
clients = {}


def write_status():
    tmp = STATUS_FILE + ".tmp"
    with open(tmp, "w") as f:
        json.dump(clients, f, indent=2)
    os.replace(tmp, STATUS_FILE)


def handle_client(conn, addr):
    endpoint = None
    try:
        conn.settimeout(30)
        kind, _ = mqtt_read_pkt(conn)
        if kind != 0x10:
            return
        conn.sendall(b"\x20\x02\x00\x00")
        kind, _ = mqtt_read_pkt(conn)
        if kind != 0x82:
            return
        conn.sendall(b"\x90\x03\x00\x01\x00")

        sent_get = False
        mid = f"mesh-{int(time.time() * 1000)}"
        while True:
            kind, body = mqtt_read_pkt(conn)
            if kind == 0xC0:
                conn.sendall(b"\xd0\x00")
                continue
            if (kind & 0xF0) != 0x30:
                continue
            tlen = struct.unpack("!H", body[:2])[0]
            rec = parse_fields(body[2 + tlen :])
            from_id = first(rec, 3, b"").decode("utf-8", "ignore")
            if from_id and endpoint is None:
                endpoint = from_id
            if endpoint and not sent_get:
                hdr = f_str(1, mid) + f_varint(2, 1)  # GET
                mbody = f_bytes(1, f_bytes(1, f_str(1, "Device.DeviceInfo.SerialNumber")))
                msg = f_bytes(1, hdr) + f_bytes(2, mbody)
                out = f_str(1, "1.3") + f_str(2, endpoint) + f_str(3, ME) + f_bytes(7, f_bytes(2, msg))
                topic = f"usp/v1/agent/{endpoint}/reply-to=usp%2Fv1%2Fcontroller%2F{endpoint}"
                mqtt_publish(conn, topic, out)
                sent_get = True

            nsc = parse_fields(first(rec, 7, b""))
            msg = parse_fields(first(nsc, 2, b""))
            hdr = parse_fields(first(msg, 1, b""))
            msg_id = first(hdr, 1, b"").decode("utf-8", "ignore")
            msg_type = first(hdr, 2, 0)
            if msg_type == 2 and msg_id == mid and endpoint:
                raw_text = first(msg, 2, b"").decode("utf-8", "ignore")
                serial = ""
                for candidate in ("cpe-mesh-1", "ext-mesh-1"):
                    if candidate in raw_text:
                        serial = candidate
                        break
                with lock:
                    clients[endpoint] = {"addr": f"{addr[0]}:{addr[1]}", "serial": serial or raw_text}
                    write_status()
                print(f"controller: verified USP Get on {endpoint} serial={serial}", flush=True)
    except (ConnectionError, OSError, ValueError):
        pass
    finally:
        conn.close()


def main():
    bind_addr = sys.argv[1] if len(sys.argv) > 1 else "203.0.113.1"
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 1883
    with lock:
        write_status()
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind((bind_addr, port))
    srv.listen(16)
    print(f"controller: listening on {bind_addr}:{port}", flush=True)
    while True:
        conn, addr = srv.accept()
        threading.Thread(target=handle_client, args=(conn, addr), daemon=True).start()


if __name__ == "__main__":
    main()
