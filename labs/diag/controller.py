#!/usr/bin/env python3
"""Minimal MQTT 3.1.1 + TR-369 USP controller for labs/diag."""

import os
import socket
import struct
import sys
import threading
import time

SECRET = "LabDiagSecretPw77"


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
        mid = f"diag-{self.seq}"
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
        _, rbody = self.send_req(1, req, 1)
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

    def add_sub(self, sub_id, notif_type, ref):
        self.add_row(
            "Device.LocalAgent.Subscription.",
            {"ID": sub_id, "NotifType": notif_type, "ReferenceList": ref, "Enable": "true"},
        )

    def operate_raw(self, cmd, key, args):
        req = f_str(1, cmd) + f_str(2, key) + f_bool(3, True) + b"".join(f_entry(4, k, v) for k, v in args.items())
        return self.send_req(7, req, 6)

    def operate(self, cmd, key, args, sub_id):
        req = f_str(1, cmd) + f_str(2, key) + f_bool(3, True) + b"".join(f_entry(4, k, v) for k, v in args.items())
        rtype, body = self.send_req(7, req, 6)
        assert rtype == 7, f"operate {cmd} failed: {rtype} {body}"
        while True:
            _, mtype, mbody = self.recv_msg()
            if mtype != 3:  # Notify
                continue
            notify = parse_fields(first(parse_fields(first(mbody, 1, b"")), 8, b""))
            if first(notify, 1, b"").decode() != sub_id:
                continue
            oc = parse_fields(first(notify, 7, b""))
            fail = first(oc, 5, b"")
            if fail:
                err = parse_fields(fail)
                raise AssertionError(f"{cmd} failed: {first(err, 2, b'').decode()}")
            out = {}
            for ent_b in all_of(parse_fields(first(oc, 4, b"")), 1):
                ent = parse_fields(ent_b)
                out[first(ent, 1, b"").decode()] = first(ent, 2, b"").decode()
            return out


def main():
    c = LabController()
    c.add_sub("ping", "OperationComplete", "Device.IP.Diagnostics.IPPing()")
    c.add_sub("trace", "OperationComplete", "Device.IP.Diagnostics.TraceRoute()")
    c.add_sub("ns", "OperationComplete", "Device.DNS.Diagnostics.NSLookupDiagnostics()")
    c.add_sub("dl", "OperationComplete", "Device.IP.Diagnostics.DownloadDiagnostics()")
    c.add_sub("ul", "OperationComplete", "Device.IP.Diagnostics.UploadDiagnostics()")
    c.add_sub("cap471", "OperationComplete", "Device.IP.Diagnostics.IPLayerCapacity()")
    c.add_sub("st", "OperationComplete", "Device.SelfTestDiagnostics()")
    c.add_sub("pcap", "OperationComplete", "Device.PacketCaptureDiagnostics()")
    c.add_sub("logup", "OperationComplete", "Device.DeviceInfo.VendorLogFile.*.Upload()")

    # Wait until check.sh confirms the IPv4/IPv6 lab path is fully up.
    deadline = time.time() + 40
    while not os.path.exists("/tmp/diag.go"):
        assert time.time() < deadline, "timed out waiting for /tmp/diag.go"
        time.sleep(0.2)

    for proto, host in [("IPv4", "198.51.100.80"), ("IPv6", "2001:db8:80::80")]:
        res = c.operate("Device.IP.Diagnostics.IPPing()", f"p-{proto}", {"Host": host, "ProtocolVersion": proto, "NumberOfRepetitions": "2"}, "ping")
        assert res.get("Status") == "Complete" and int(res.get("SuccessCount", "0")) >= 2, (proto, res)
        print(f"ok: IPPing {proto} -> {res}", flush=True)

        res = c.operate("Device.IP.Diagnostics.TraceRoute()", f"t-{proto}", {"Host": host, "ProtocolVersion": proto, "MaxHopCount": "5", "NumberOfTries": "1"}, "trace")
        assert res.get("Status") == "Complete", (proto, res)
        assert res.get("RouteHops.1.HostAddress") in ("203.0.113.1", "2001:db8:f::1"), (proto, res)
        assert res.get("RouteHops.2.HostAddress") == host, (proto, res)
        print(f"ok: TraceRoute {proto} -> hop1={res.get('RouteHops.1.HostAddress')} hop2={res.get('RouteHops.2.HostAddress')}", flush=True)

    for dns_ip in ("203.0.113.1", "2001:db8:f::1"):
        res = c.operate("Device.DNS.Diagnostics.NSLookupDiagnostics()", f"ns-{dns_ip}", {"HostName": "web.test", "DNSServer": dns_ip, "NumberOfRepetitions": "1"}, "ns")
        assert res.get("Status") == "Complete" and "198.51.100.80" in res.get("Result.1.IPAddresses", "") and "2001:db8:80::80" in res.get("Result.1.IPAddresses", ""), (dns_ip, res)
        print(f"ok: NSLookup {dns_ip} -> {res.get('Result.1.IPAddresses')}", flush=True)

    for proto, base in [("IPv4", "http://198.51.100.80"), ("IPv6", "http://[2001:db8:80::80]")]:
        res = c.operate("Device.IP.Diagnostics.DownloadDiagnostics()", f"dl-{proto}", {"DownloadURL": f"{base}/dl", "ProtocolVersion": proto}, "dl")
        assert res.get("Status") == "Complete" and int(res.get("TestBytesReceived", "0")) == 262144, (proto, res)
        print(f"ok: DownloadDiagnostics {proto} -> {res.get('TestBytesReceived')} bytes", flush=True)

        res = c.operate("Device.IP.Diagnostics.UploadDiagnostics()", f"ul-{proto}", {"UploadURL": f"{base}/ul", "TestFileLength": "131072", "ProtocolVersion": proto}, "ul")
        assert res.get("Status") == "Complete" and int(res.get("TestBytesSent", "0")) == 131072, (proto, res)
        print(f"ok: UploadDiagnostics {proto} -> {res.get('TestBytesSent')} bytes", flush=True)

    for proto, host in [("IPv4", "198.51.100.80"), ("IPv6", "2001:db8:80::80")]:
        for role in ("Receiver", "Sender"):
            res = c.operate(
                "Device.IP.Diagnostics.IPLayerCapacity()",
                f"tr471-{proto}-{role}",
                {
                    "Host": host,
                    "ProtocolVersion": proto,
                    "Role": role,
                    "NumberTestSubIntervals": "1",
                    "TestSubInterval": "200",
                    "UDPPayloadMax": "200",
                },
                "cap471",
            )
            assert res.get("Status") == "Complete", (proto, role, res)
            assert float(res.get("MaxIPLayerCapacity", "0")) > 0.0, (proto, role, res)
            print(f"ok: IPLayerCapacity {proto} {role} -> {res.get('MaxIPLayerCapacity')} Mbps", flush=True)

    st = c.operate("Device.SelfTestDiagnostics()", "st1", {}, "st")
    assert st.get("Status") == "Complete" and "memory" in st.get("Results", ""), st
    print(f"ok: SelfTestDiagnostics -> {st.get('Results')}", flush=True)

    # PacketCaptureDiagnostics() must be denied until explicitly permitted.
    _, denied_body = c.operate_raw(
        "Device.PacketCaptureDiagnostics()",
        "pcap-deny",
        {"Interface": "Device.IP.Interface.1", "FileTarget": "http://198.51.100.80/cap", "Duration": "2"},
    )
    assert any(
        isinstance(v, (bytes, bytearray)) and b"Device.PacketCaptureDiagnostics()" in v for _, v in denied_body
    ), f"expected explicit role denial, got {denied_body!r}"
    print("ok: PacketCaptureDiagnostics denied under wildcard role", flush=True)

    c.add_row(
        "Device.LocalAgent.ControllerTrust.Role.1.Permission.",
        {
            "Enable": "true",
            "Order": "100",
            "Targets": "Device.PacketCaptureDiagnostics()",
            "Param": "----",
            "Obj": "----",
            "InstantiatedObj": "----",
            "CommandEvent": "r-xn",
        },
    )

    cpe_ip = "203.0.113.9"
    for row in ("Device.DHCPv4.Client.1.", "Device.IP.Interface.1.IPv4Address."):
        addrs = c.get([row])
        for params in addrs.values():
            if params.get("IPAddress"):
                cpe_ip = params["IPAddress"]
                break
        if cpe_ip != "203.0.113.9":
            break

    def send_secret_udp():
        time.sleep(0.3)
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        for _ in range(5):
            sock.sendto(b"LAB_SECRET_MARKER_999", (cpe_ip, 9999))
            time.sleep(0.2)
        sock.close()

    threading.Thread(target=send_secret_udp, daemon=True).start()
    cap = c.operate(
        "Device.PacketCaptureDiagnostics()",
        "pcap-ok",
        {
            "Interface": "Device.IP.Interface.1",
            "Format": "libpcap",
            "Duration": "2",
            "PacketCount": "50",
            "ByteCount": "32768",
            "FilterExpression": "udp and port 9999",
            "FileTarget": "http://198.51.100.80/cap",
        },
        "pcap",
    )
    assert cap.get("Status") == "Complete", cap
    assert int(cap.get("PacketCaptureResult.1.Count", "0")) >= 1, cap
    print(f"ok: PacketCaptureDiagnostics -> {cap.get('PacketCaptureResult.1.Count')} redacted packets", flush=True)

    deadline = time.time() + 5
    logs = {}
    while time.time() < deadline:
        logs = c.get(["Device.DeviceInfo.VendorLogFile."])
        if logs:
            break
        time.sleep(0.5)
    assert logs, "VendorLogFile must have at least one entry"
    for row, params in logs.items():
        content = params.get("X_ISPX-CO_Content", "")
        assert SECRET not in content, f"secret leaked in {row}"
    first_row = sorted(logs.keys())[0]
    c.operate(f"{first_row}Upload()", "logup1", {"URL": "http://198.51.100.80/log"}, "logup")
    print(f"ok: VendorLogFile ({len(logs)} files) clean and uploaded {first_row}")


if __name__ == "__main__":
    main()
