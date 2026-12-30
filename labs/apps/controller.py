#!/usr/bin/env python3
"""Minimal MQTT 3.1.1 + TR-369 USP controller for labs/apps.

Verifies live unmodified cpecontainers usp-metrics and lmap USP Services:
1. usp-metrics: GetSupportedDM, Get, Set (valid and 7012 invalid), Event subscription (Sample!).
2. lmap: GetSupportedDM, Add (MeasurementAgent and Event), Get, GetInstances, Delete.
3. Stopping usp-metrics removes Device.X_CPECONTAINERS-IO_Metrics. from the data model (7026).
"""

import socket
import struct
import sys
import time


# --- Protobuf helpers ---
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


def f_fixed32(num, v):
    return varint((num << 3) | 5) + struct.pack("<I", v) if v else b""


def f_bytes(num, data):
    return varint((num << 3) | 2) + varint(len(data)) + data if data else b""


def f_str(num, text):
    return f_bytes(num, text.encode("utf-8"))


def f_entry(num, k, v):
    return f_bytes(num, f_str(1, k) + f_str(2, v))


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


# --- MQTT 3.1.1 helpers ---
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
        print("controller: waiting for gateway on", bind_addr, port, flush=True)
        self.conn, addr = srv.accept()
        srv.close()
        self.conn.settimeout(20)
        print("controller: accepted", addr, flush=True)
        kind, _ = mqtt_read_pkt(self.conn)
        assert kind == 0x10, f"expected CONNECT, got {kind:#x}"
        self.conn.sendall(b"\x20\x02\x00\x00")
        kind, _ = mqtt_read_pkt(self.conn)
        assert kind == 0x82, f"expected SUBSCRIBE, got {kind:#x}"
        self.conn.sendall(b"\x90\x03\x00\x01\x00")
        self.me = "self::lab"
        self.gw = None
        self.seq = 0
        # Wait for Connect notification to learn gateway EndpointID.
        while self.gw is None:
            self.recv_msg()
        print("controller: gateway endpoint is", self.gw, flush=True)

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
        mid = f"lab-{self.seq}"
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

    def get_supported_dm(self, path):
        req = f_str(1, path) + f_bool(3, True) + f_bool(4, True) + f_bool(5, True)
        return self.send_req(2, req, 12)

    def get(self, path):
        return self.send_req(1, f_str(1, path), 1)

    def get_instances(self, path):
        return self.send_req(3, f_str(1, path), 14)

    def set_param(self, obj_path, name, value):
        ps = f_str(1, name) + f_str(2, value)
        uo = f_str(1, obj_path) + f_bytes(2, ps)
        return self.send_req(4, f_bytes(2, uo), 4)

    def add(self, table, params):
        co = f_str(1, table)
        for k, v in params:
            co += f_bytes(2, f_str(1, k) + f_str(2, v))
        return self.send_req(5, f_bytes(2, co), 8)

    def delete(self, path):
        return self.send_req(6, f_str(2, path), 10)

    def operate(self, command, args):
        op = f_str(1, command) + f_str(2, "lab-cmd") + f_bool(3, True)
        for k, v in args:
            op += f_entry(4, k, v)
        return self.send_req(7, op, 6)


def main():
    c = LabController()

    # 1. Wait for usp-metrics to register Device.X_CPECONTAINERS-IO_Metrics.
    deadline = time.time() + 30
    while True:
        assert time.time() < deadline, "usp-metrics never registered"
        _, body = c.get_supported_dm("Device.X_CPECONTAINERS-IO_Metrics.")
        if b"Sample!" in str(body).encode():
            break
        time.sleep(0.5)
    print("ok: usp-metrics registered in GetSupportedDM", flush=True)

    # Read initial values.
    _, body = c.get("Device.X_CPECONTAINERS-IO_Metrics.")
    assert b"Interval" in str(body).encode() and b"MemoryTotal" in str(body).encode(), f"get metrics: {body}"
    print("ok: usp-metrics Get returned Interval and MemoryTotal", flush=True)

    # Set valid Interval=1 and verify.
    rtype, body = c.set_param("Device.X_CPECONTAINERS-IO_Metrics.", "Interval", "1")
    assert rtype == 5, f"set Interval=1 failed: {rtype} {body}"
    _, body = c.get("Device.X_CPECONTAINERS-IO_Metrics.Interval")
    assert b"\x08Interval\x12\x011" in body[0][1], f"expected Interval=1, got {body}"
    print("ok: usp-metrics Set Interval=1 took effect", flush=True)

    # Set invalid Interval=0 -> error 7012.
    rtype, body = c.set_param("Device.X_CPECONTAINERS-IO_Metrics.", "Interval", "0")
    err = parse_fields(first(body, 3, b""))
    assert rtype == 0 and first(err, 1) == 7012, f"expected 7012, got {rtype} {body}"
    print("ok: usp-metrics invalid Interval=0 refused with 7012", flush=True)

    # Subscribe to Sample! event and wait for it.
    rtype, body = c.add(
        "Device.LocalAgent.Subscription.",
        [
            ("ID", "metrics-sample"),
            ("Enable", "true"),
            ("NotifType", "Event"),
            ("ReferenceList", "Device.X_CPECONTAINERS-IO_Metrics.Sample!"),
        ],
    )
    assert rtype == 9, f"subscribe failed: {rtype} {body}"
    deadline = time.time() + 15
    while True:
        assert time.time() < deadline, "never received Sample! event"
        _, mtype, mbody = c.recv_msg()
        if mtype == 3 and b"Sample!" in str(mbody).encode() and b"MemoryFree" in str(mbody).encode():
            break
    print("ok: received live Sample! event from usp-metrics", flush=True)

    # 2. Wait for lmap to register Device.LMAP.
    deadline = time.time() + 30
    while True:
        assert time.time() < deadline, "lmap never registered"
        _, body = c.get_supported_dm("Device.LMAP.")
        if b"MeasurementAgent.{i}." in str(body).encode():
            break
        time.sleep(0.5)
    print("ok: lmap registered in GetSupportedDM", flush=True)

    rtype, body = c.add(
        "Device.LMAP.MeasurementAgent.",
        [("Alias", "ma1"), ("Enable", "true"), ("Identifier", "gw-1")],
    )
    assert rtype == 9 and b"Device.LMAP.MeasurementAgent.1." in str(body).encode(), f"add MA failed: {rtype} {body}"
    rtype, body = c.add(
        "Device.LMAP.Event.",
        [("Alias", "ev1"), ("Enable", "true"), ("Name", "hourly"), ("Type", "PeriodicTiming")],
    )
    assert rtype == 9 and b"Device.LMAP.Event.1." in str(body).encode(), f"add Event failed: {rtype} {body}"
    _, body = c.get("Device.LMAP.MeasurementAgent.1.")
    assert b"gw-1" in str(body).encode(), f"get MA failed: {body}"
    _, body = c.get_instances("Device.LMAP.")
    text = str(body)
    assert "Device.LMAP.MeasurementAgent.1." in text and "Device.LMAP.Event.1." in text, f"instances: {text}"
    rtype, body = c.delete("Device.LMAP.Event.1.")
    assert rtype == 11 and b"Device.LMAP.Event.1." in str(body).encode(), f"delete Event failed: {rtype} {body}"
    print("ok: lmap Add, Get, GetInstances, and Delete succeeded", flush=True)

    # 3. Stop usp-metrics and verify its objects disappear (7026).
    rtype, body = c.operate(
        "Device.SoftwareModules.ExecutionUnit.5.SetRequestedState()",
        [("RequestedState", "Idle")],
    )
    assert rtype != 0, f"stop usp-metrics failed: {rtype} {body}"
    err_7026 = struct.pack("<I", 7026)
    deadline = time.time() + 20
    while True:
        assert time.time() < deadline, "usp-metrics objects did not disappear after stop"
        _, body = c.get("Device.X_CPECONTAINERS-IO_Metrics.")
        if err_7026 in first(body, 2, b""):
            _, dm_body = c.get_supported_dm("Device.X_CPECONTAINERS-IO_Metrics.")
            if err_7026 in first(dm_body, 2, b""):
                break
        time.sleep(0.5)
    print("ok: usp-metrics objects removed from data model on stop (7026)", flush=True)


if __name__ == "__main__":
    main()
