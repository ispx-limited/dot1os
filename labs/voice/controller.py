#!/usr/bin/env python3
"""Minimal MQTT 3.1.1 + TR-369 USP controller for labs/voice (Asterisk PJSIP)."""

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
        mid = f"voice-{self.seq}"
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
                out.setdefault(path, {}).update(params)
        return out

    def add_row(self, table, fields):
        obj = f_str(1, table) + b"".join(f_bytes(2, f_str(1, k) + f_str(2, v)) for k, v in fields.items())
        req = f_bool(1, True) + f_bytes(2, obj)
        rtype, body = self.send_req(5, req, 8)
        assert rtype == 9, f"add_row {table} failed: {rtype} {body}"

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


def wait_until(desc, fn, timeout=30):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        try:
            res = fn()
            if res:
                print(f"ok: {desc}")
                return res
        except Exception as exc:
            last = exc
        time.sleep(0.3)
    raise AssertionError(f"timed out waiting for {desc} (last={last})")


def main():
    c = LabController()
    wait_for_file("/tmp/voice.go")

    # Provision VoiceService.1 with 2 networks (UDP + TCP) using DNS SRV (port 0 -> voice.lab),
    # 2 SIP clients (1001, 1002), 2 Contacts (PingInterval=5), and 2 CallControl.Line rows.
    # Priority 10 SRV target (dead.voice.lab) has no listener; both clients fail over to
    # priority 20 (pbx.voice.lab / 198.51.100.80:5060).
    c.add_row("Device.Services.VoiceService.", {"Alias": "main"})
    c.add_row(
        "Device.Services.VoiceService.1.SIP.Network.",
        {
            "Alias": "net-udp",
            "Enable": "true",
            "RegistrarServer": "voice.lab",
            "RegistrarServerPort": "0",
            "RegistrarServerTransport": "UDP",
            "ServerDomain": "voice.lab",
            "Realm": "asterisk",
            "RegistrationPeriod": "60",
            "RegisterExpires": "120",
            "RegisterRetryInterval": "5",
            "TimerT1": "100",
            "TimerLoginRejected": "30",
            "DSCPMark": "24",
        },
    )
    c.add_row(
        "Device.Services.VoiceService.1.SIP.Network.",
        {
            "Alias": "net-tcp",
            "Enable": "true",
            "RegistrarServer": "voice.lab",
            "RegistrarServerPort": "0",
            "RegistrarServerTransport": "TCP",
            "ServerDomain": "voice.lab",
            "Realm": "asterisk",
            "RegistrationPeriod": "60",
            "RegisterExpires": "120",
            "RegisterRetryInterval": "5",
            "TimerT1": "100",
            "TimerLoginRejected": "30",
            "DSCPMark": "24",
        },
    )
    c.add_row(
        "Device.Services.VoiceService.1.SIP.Client.",
        {
            "Alias": "ext-1001",
            "Enable": "true",
            "RegisterMode": "RFC3261",
            "Network": "Device.Services.VoiceService.1.SIP.Network.1",
            "RegisterURI": "sip:1001@voice.lab",
            "AuthUserName": "1001",
            "AuthPassword": "lab-sip-pass-one",
        },
    )
    c.add_row(
        "Device.Services.VoiceService.1.SIP.Client.",
        {
            "Alias": "ext-1002",
            "Enable": "true",
            "RegisterMode": "RFC3261",
            "Network": "Device.Services.VoiceService.1.SIP.Network.2",
            "RegisterURI": "sip:1002@voice.lab",
            "AuthUserName": "1002",
            "AuthPassword": "lab-sip-pass-two",
        },
    )
    c.add_row(
        "Device.Services.VoiceService.1.SIP.Client.1.Contact.",
        {"Alias": "c1", "Enable": "true", "PingInterval": "5"},
    )
    c.add_row(
        "Device.Services.VoiceService.1.SIP.Client.2.Contact.",
        {"Alias": "c2", "Enable": "true", "PingInterval": "5"},
    )
    c.add_row(
        "Device.Services.VoiceService.1.CallControl.Line.",
        {
            "Alias": "line-1",
            "Enable": "true",
            "DirectoryNumber": "1001",
            "Provider": "Device.Services.VoiceService.1.SIP.Client.1",
        },
    )
    c.add_row(
        "Device.Services.VoiceService.1.CallControl.Line.",
        {
            "Alias": "line-2",
            "Enable": "true",
            "DirectoryNumber": "1002",
            "Provider": "Device.Services.VoiceService.1.SIP.Client.2",
        },
    )

    last_state = []

    def both_up():
        st = c.get(
            [
                "Device.Services.VoiceService.1.Capabilities.SIP.Client.URISchemes",
                "Device.Services.VoiceService.1.SIP.Network.1.ChosenIPAddress",
                "Device.Services.VoiceService.1.SIP.Network.2.ChosenIPAddress",
                "Device.Services.VoiceService.1.SIP.Client.1.Status",
                "Device.Services.VoiceService.1.SIP.Client.2.Status",
                "Device.Services.VoiceService.1.CallControl.Line.1.Status",
                "Device.Services.VoiceService.1.CallControl.Line.1.CallStatus",
                "Device.Services.VoiceService.1.CallControl.Line.2.Status",
                "Device.Services.VoiceService.1.CallControl.Line.2.CallStatus",
            ]
        )
        last_state[:] = [st]
        caps = st.get("Device.Services.VoiceService.1.Capabilities.SIP.Client.", {}).get("URISchemes", "")
        n1_ip = st.get("Device.Services.VoiceService.1.SIP.Network.1.", {}).get("ChosenIPAddress")
        n2_ip = st.get("Device.Services.VoiceService.1.SIP.Network.2.", {}).get("ChosenIPAddress")
        c1 = st.get("Device.Services.VoiceService.1.SIP.Client.1.", {}).get("Status")
        c2 = st.get("Device.Services.VoiceService.1.SIP.Client.2.", {}).get("Status")
        l1 = st.get("Device.Services.VoiceService.1.CallControl.Line.1.", {})
        l2 = st.get("Device.Services.VoiceService.1.CallControl.Line.2.", {})
        return (
            "sip" in caps
            and "sips" in caps
            and n1_ip == "198.51.100.80"
            and n2_ip == "198.51.100.80"
            and c1 == "Up"
            and c2 == "Up"
            and l1.get("Status") == "Up"
            and l1.get("CallStatus") == "Idle"
            and l2.get("Status") == "Up"
            and l2.get("CallStatus") == "Idle"
        )

    try:
        wait_until("both SIP clients Up and both lines Idle", both_up)
    except AssertionError:
        print(f"last both_up state: {last_state}", flush=True)
        raise
    open("/tmp/voice.registered", "w").write("ok\n")

    wait_for_file("/tmp/voice.fault_go")
    c.set_params("Device.Services.VoiceService.1.SIP.Client.2.", {"AuthPassword": "wrong-password"})

    def c2_faulted():
        st = c.get(
            [
                "Device.Services.VoiceService.1.SIP.Client.1.Status",
                "Device.Services.VoiceService.1.SIP.Client.2.Status",
                "Device.Services.VoiceService.1.CallControl.Line.2.Status",
            ]
        )
        return (
            st.get("Device.Services.VoiceService.1.SIP.Client.1.", {}).get("Status") == "Up"
            and st.get("Device.Services.VoiceService.1.SIP.Client.2.", {}).get("Status") == "Error_Registration"
            and st.get("Device.Services.VoiceService.1.CallControl.Line.2.", {}).get("Status") == "Error"
        )

    wait_until("1002 Error_Registration while 1001 stays Up", c2_faulted)
    open("/tmp/voice.faulted", "w").write("ok\n")

    wait_for_file("/tmp/voice.recover_go")
    c.set_params("Device.Services.VoiceService.1.SIP.Client.2.", {"AuthPassword": "lab-sip-pass-two"})
    wait_until("1002 recovered to Up", both_up)
    open("/tmp/voice.recovered", "w").write("ok\n")

    wait_for_file("/tmp/voice.dereg_go")
    c.set_params("Device.Services.VoiceService.1.SIP.Client.1.", {"Enable": "false"})

    def c1_disabled():
        st = c.get(
            [
                "Device.Services.VoiceService.1.SIP.Client.1.Status",
                "Device.Services.VoiceService.1.SIP.Client.2.Status",
            ]
        )
        return (
            st.get("Device.Services.VoiceService.1.SIP.Client.1.", {}).get("Status") == "Disabled"
            and st.get("Device.Services.VoiceService.1.SIP.Client.2.", {}).get("Status") == "Up"
        )

    wait_until("1001 Disabled while 1002 stays Up", c1_disabled)
    print("ok: all voice controller checks passed")


if __name__ == "__main__":
    main()
