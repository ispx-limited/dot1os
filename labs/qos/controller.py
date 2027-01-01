#!/usr/bin/env python3
"""Minimal MQTT 3.1.1 + TR-369 USP controller for labs/qos."""

import os
import socket
import struct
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


def f_bool(num, v):
    return f_varint(num, 1 if v else 0)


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


def all_of(fs, num):
    return [v for n, v in fs if n == num]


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


class LabController:
    def __init__(self, bind_addr="203.0.113.1", port=1883):
        srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind((bind_addr, port))
        srv.listen(1)
        srv.settimeout(40)
        self.conn, _ = srv.accept()
        srv.close()
        self.conn.settimeout(30)
        kind, _ = mqtt_read_pkt(self.conn)
        assert kind == 0x10
        self.conn.sendall(b"\x20\x02\x00\x00")
        kind, _ = mqtt_read_pkt(self.conn)
        assert kind == 0x82
        self.conn.sendall(b"\x90\x03\x00\x01\x00")
        self.me = "self::lab"
        self.gw = None
        self.seq = 0
        while self.gw is None:
            self.recv_msg()

    def recv_msg(self):
        while True:
            kind, body = mqtt_read_pkt(self.conn)
            if kind == 0xC0:
                self.conn.sendall(b"\xd0\x00")
                continue
            if (kind & 0xF0) != 0x30:
                continue
            tlen = struct.unpack("!H", body[:2])[0]
            rec = parse_fields(body[2 + tlen :])
            if self.gw is None:
                from_id = first(rec, 3, b"").decode("utf-8", "ignore")
                if from_id:
                    self.gw = from_id
            nsc = parse_fields(first(rec, 7, b""))
            msg = parse_fields(first(nsc, 2, b""))
            hdr = parse_fields(first(msg, 1, b""))
            msg_id = first(hdr, 1, b"").decode("utf-8", "ignore")
            msg_type = first(hdr, 2, 0)
            mbody = parse_fields(first(msg, 2, b""))
            return msg_id, msg_type, mbody

    def send_req(self, req_field, req_bytes, msg_type):
        self.seq += 1
        mid = f"qos-{self.seq}"
        hdr = f_str(1, mid) + f_varint(2, msg_type)
        mbody = f_bytes(1, f_bytes(req_field, req_bytes))
        msg = f_bytes(1, hdr) + f_bytes(2, mbody)
        rec = f_str(1, "1.3") + f_str(2, self.gw) + f_str(3, self.me) + f_bytes(7, f_bytes(2, msg))
        topic = f"usp/v1/agent/{self.gw}/reply-to=usp%2Fv1%2Fcontroller%2F{self.gw}"
        mqtt_publish(self.conn, topic, rec)
        while True:
            rid, rtype, rbody = self.recv_msg()
            if rid == mid:
                return rtype, rbody

    def get(self, paths):
        req = b"".join(f_str(1, p) for p in paths)
        rtype, rbody = self.send_req(1, req, 1)
        assert rtype == 2, f"get failed: {rtype} {rbody}"
        resp = parse_fields(first(parse_fields(first(rbody, 2, b"")), 1, b""))
        out = {}
        for rpr_b in all_of(resp, 1):
            rpr = parse_fields(rpr_b)
            for res_b in all_of(rpr, 4):
                res = parse_fields(res_b)
                path = first(res, 1, b"").decode()
                params = {}
                for ent_b in all_of(res, 2):
                    ent = parse_fields(ent_b)
                    params[first(ent, 1, b"").decode()] = first(ent, 2, b"").decode()
                out[path] = params
        return out

    def add_row(self, table, fields):
        obj = f_str(1, table) + b"".join(f_bytes(2, f_str(1, k) + f_str(2, v)) for k, v in fields.items())
        req = f_bool(1, True) + f_bytes(2, obj)
        rtype, body = self.send_req(5, req, 8)
        assert rtype == 9, f"add_row {table} failed: {rtype} {body}"

    def delete_row(self, path):
        req = f_bool(1, True) + f_str(2, path)
        rtype, body = self.send_req(6, req, 10)
        assert rtype == 11, f"delete_row {path} failed: {rtype} {body}"

    def set_params(self, path, fields):
        ps = b"".join(f_bytes(2, f_str(1, k) + f_str(2, v)) for k, v in fields.items())
        obj = f_str(1, path) + ps
        req = f_bool(1, True) + f_bytes(2, obj)
        rtype, body = self.send_req(4, req, 4)
        assert rtype == 5, f"set_params {path} failed: {rtype} {body}"


def wait_for_file(path, timeout=40):
    deadline = time.time() + timeout
    while not os.path.exists(path):
        assert time.time() < deadline, f"timed out waiting for {path}"
        time.sleep(0.2)


def main():
    c = LabController()
    wait_for_file("/tmp/qos.go")

    # Two shapers, two queues, two QueueStats rows, two classifications.
    c.add_row(
        "Device.QoS.Shaper.",
        {"Enable": "true", "Alias": "wan-shaper", "Interface": "Device.IP.Interface.1", "ShapingRate": "20000000"},
    )
    c.add_row(
        "Device.QoS.Shaper.",
        {"Enable": "true", "Alias": "lan-shaper", "Interface": "Device.IP.Interface.2", "ShapingRate": "40000000"},
    )
    c.add_row(
        "Device.QoS.Queue.",
        {
            "Enable": "true",
            "Alias": "voice",
            "Interface": "Device.IP.Interface.1",
            "Precedence": "1",
            "TrafficClasses": "10",
        },
    )
    c.add_row(
        "Device.QoS.Queue.",
        {
            "Enable": "true",
            "Alias": "bulk",
            "Interface": "Device.IP.Interface.1",
            "Precedence": "4",
            "TrafficClasses": "20",
        },
    )
    c.add_row("Device.QoS.QueueStats.", {"Enable": "true", "Alias": "voice-stats", "Queue": "Device.QoS.Queue.1"})
    c.add_row("Device.QoS.QueueStats.", {"Enable": "true", "Alias": "bulk-stats", "Queue": "Device.QoS.Queue.2"})
    c.add_row(
        "Device.QoS.Classification.",
        {
            "Enable": "true",
            "Alias": "voip",
            "Order": "1",
            "AllInterfaces": "true",
            "Protocol": "17",
            "DestPort": "5060",
            "DestPortRangeMax": "5070",
            "DSCPMark": "46",
            "TrafficClass": "10",
            "HardwareOffloadEnabled": "false",
            "StopProcessing": "true",
        },
    )
    c.add_row(
        "Device.QoS.Classification.",
        {
            "Enable": "true",
            "Alias": "bulk",
            "Order": "2",
            "AllInterfaces": "true",
            "Protocol": "17",
            "DestPort": "9000",
            "DSCPMark": "8",
            "TrafficClass": "20",
            "HardwareOffloadEnabled": "false",
            "StopProcessing": "true",
        },
    )

    rows = [
        "Device.QoS.Shaper.1.",
        "Device.QoS.Shaper.2.",
        "Device.QoS.Queue.1.",
        "Device.QoS.Queue.2.",
        "Device.QoS.QueueStats.1.",
        "Device.QoS.QueueStats.2.",
        "Device.QoS.Classification.1.",
        "Device.QoS.Classification.2.",
    ]
    deadline = time.time() + 20
    while True:
        snap = c.get(rows)
        if all(snap.get(r, {}).get("Status") == "Enabled" for r in rows):
            break
        assert time.time() < deadline, f"QoS rows did not enable: {snap}"
        time.sleep(0.3)
    print("ok: all 8 QoS rows Enabled", flush=True)

    with open("/tmp/qos.configured", "w") as f:
        f.write("1\n")

    wait_for_file("/tmp/qos.traffic_done", timeout=30)
    # Allow one stats poll cycle (2 s).
    time.sleep(2.5)
    stats = c.get(["Device.QoS.QueueStats.1.", "Device.QoS.QueueStats.2."])
    voice = stats.get("Device.QoS.QueueStats.1.", {})
    bulk = stats.get("Device.QoS.QueueStats.2.", {})
    print(f"stats voice={voice}", flush=True)
    print(f"stats bulk={bulk}", flush=True)
    assert int(voice.get("OutputPackets", "0")) > 0 and int(voice.get("OutputBytes", "0")) > 0, voice
    assert int(bulk.get("OutputPackets", "0")) > 0 and int(bulk.get("DroppedPackets", "0")) > 0, bulk
    print("ok: live QueueStats show voice traffic and bulk drops", flush=True)

    # Delete only Shaper.1. while Queue.1. and Queue.2. stay enabled to verify unlimited CAKE clears the rate.
    c.delete_row("Device.QoS.Shaper.1.")
    deadline = time.time() + 15
    while True:
        snap = c.get(["Device.QoS.", "Device.QoS.Queue.1.", "Device.QoS.Queue.2."])
        if (
            snap.get("Device.QoS.", {}).get("ShaperNumberOfEntries") == "1"
            and snap.get("Device.QoS.Queue.1.", {}).get("CurrentShapingRate") == "-1"
            and snap.get("Device.QoS.Queue.2.", {}).get("CurrentShapingRate") == "-1"
        ):
            break
        assert time.time() < deadline, f"Shaper.1. delete did not clear shaping rate: {snap}"
        time.sleep(0.3)
    print("ok: deleted Shaper.1., queues report CurrentShapingRate=-1", flush=True)

    with open("/tmp/qos.unshaped_go", "w") as f:
        f.write("1\n")
    wait_for_file("/tmp/qos.unshaped_done", timeout=30)

    for p in ("Device.QoS.Shaper.2.", "Device.QoS.Queue.1.", "Device.QoS.Queue.2."):
        c.set_params(p, {"Enable": "false"})
    deadline = time.time() + 15
    while True:
        snap = c.get(["Device.QoS.Shaper.2.", "Device.QoS.Queue.1.", "Device.QoS.Queue.2."])
        if all(snap.get(r, {}).get("Status") == "Disabled" for r in snap):
            break
        assert time.time() < deadline, f"QoS rows did not disable: {snap}"
        time.sleep(0.3)
    print("ok: disabled shapers and queues", flush=True)

    for p in reversed(rows[1:]):
        c.delete_row(p)
    deadline = time.time() + 15
    while True:
        summary = c.get(["Device.QoS."]).get("Device.QoS.", {})
        counts = (
            summary.get("ShaperNumberOfEntries"),
            summary.get("QueueNumberOfEntries"),
            summary.get("QueueStatsNumberOfEntries"),
            summary.get("ClassificationNumberOfEntries"),
        )
        if counts == ("0", "0", "0", "0"):
            break
        assert time.time() < deadline, f"Ghost QoS rows remained: {summary}"
        time.sleep(0.3)
    print("ok: deleted all QoS rows with zero ghost entries", flush=True)


if __name__ == "__main__":
    main()
