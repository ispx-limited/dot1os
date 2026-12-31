#!/usr/bin/env python3
"""Virtual mac80211_hwsim radio and air medium controller for dot1os labs.

Creates isolated mac80211_hwsim radios inside a private network namespace (one
hwsim netgroup per lab), moves each radio into its target container netns via
NL80211_CMD_SET_WIPHY_NETNS, and forwards 802.11 frames over HWSIM generic
netlink with live per-pair signal strength (dBm) control over a Unix socket.

Standard library only. Requires root to load mac80211_hwsim and manage radios.
"""

import ctypes
import json
import os
import select
import signal
import socket
import struct
import subprocess
import sys
import time
from pathlib import Path

# Generic netlink constants.
NETLINK_GENERIC = 16
GENL_ID_CTRL = 0x10
NLM_F_REQUEST = 0x01
NLM_F_ROOT = 0x100
NLM_F_MATCH = 0x200
NLM_F_DUMP = NLM_F_ROOT | NLM_F_MATCH
NLM_F_ACK = 0x04
NLMSG_ERROR = 2
NLMSG_DONE = 3
CTRL_CMD_GETFAMILY = 3
CTRL_ATTR_FAMILY_ID = 1
CTRL_ATTR_FAMILY_NAME = 2

# nl80211 constants (verified against /usr/include/linux/nl80211.h).
NL80211_CMD_GET_WIPHY = 1
NL80211_CMD_GET_INTERFACE = 5
NL80211_CMD_SET_WIPHY_NETNS = 49
NL80211_ATTR_WIPHY = 1
NL80211_ATTR_WIPHY_NAME = 2
NL80211_ATTR_IFNAME = 4
NL80211_ATTR_NETNS_FD = 219

# mac80211_hwsim constants (verified against mac80211_hwsim.h).
HWSIM_CMD_REGISTER = 1
HWSIM_CMD_FRAME = 2
HWSIM_CMD_TX_INFO_FRAME = 3
HWSIM_CMD_NEW_RADIO = 4
HWSIM_CMD_DEL_RADIO = 5

HWSIM_ATTR_ADDR_RECEIVER = 1
HWSIM_ATTR_ADDR_TRANSMITTER = 2
HWSIM_ATTR_FRAME = 3
HWSIM_ATTR_FLAGS = 4
HWSIM_ATTR_RX_RATE = 5
HWSIM_ATTR_SIGNAL = 6
HWSIM_ATTR_TX_INFO = 7
HWSIM_ATTR_COOKIE = 8
HWSIM_ATTR_CHANNELS = 9
HWSIM_ATTR_RADIO_ID = 10
HWSIM_ATTR_DESTROY_RADIO_ON_CLOSE = 16
HWSIM_ATTR_RADIO_NAME = 17
HWSIM_ATTR_NO_VIF = 18
HWSIM_ATTR_FREQ = 19
HWSIM_ATTR_PERM_ADDR = 22

HWSIM_TX_CTL_NO_ACK = 1 << 1
HWSIM_TX_STAT_ACK = 1 << 2

# Linux unshare(2) flag.
CLONE_NEWNET = 0x40000000

DEFAULT_SIGNAL_DBM = -45
MIN_SIGNAL_DBM = -95
TX_INFO_OK = struct.pack("BBBBBBBB", 0, 1, 255, 0, 255, 0, 255, 0)


def align4(n):
    return (n + 3) & ~3


def nla(kind, payload=b""):
    length = 4 + len(payload)
    return struct.pack("HH", length, kind) + payload + b"\x00" * (align4(length) - length)


def nla_u32(kind, value):
    return nla(kind, struct.pack("I", value & 0xFFFFFFFF))


def nla_i32(kind, value):
    return nla(kind, struct.pack("i", int(value)))


def nla_u64(kind, value):
    return nla(kind, struct.pack("Q", value & 0xFFFFFFFFFFFFFFFF))


def nla_str(kind, text):
    return nla(kind, text.encode() + b"\x00")


def parse_attrs(data):
    out = {}
    off = 0
    while off + 4 <= len(data):
        length, kind = struct.unpack_from("HH", data, off)
        if length < 4 or off + length > len(data):
            break
        out[kind & 0x3FFF] = data[off + 4 : off + length]
        off += align4(length)
    return out


def genl_msg(family_id, cmd, attrs=b"", flags=NLM_F_REQUEST, seq=1, version=1):
    genl = struct.pack("BBH", cmd, version, 0)
    payload = genl + attrs
    nlh = struct.pack("IHHII", 16 + len(payload), family_id, flags, seq, 0)
    return nlh + payload


def parse_nlmsgs(buf):
    msgs = []
    off = 0
    while off + 16 <= len(buf):
        length, kind, flags, seq, pid = struct.unpack_from("IHHII", buf, off)
        if length < 16 or off + length > len(buf):
            break
        msgs.append((kind, flags, seq, buf[off + 16 : off + length]))
        off += align4(length)
    return msgs


def mac_bytes(text):
    parts = text.split(":")
    if len(parts) != 6:
        raise ValueError(f"invalid MAC address: {text}")
    return bytes(int(p, 16) for p in parts)


def mac_str(raw):
    return ":".join(f"{b:02x}" for b in raw[:6])


def hwsim_addr1(perm_addr, explicit_perm=True):
    """Return mac80211_hwsim's addresses[1] for a radio.

    With HWSIM_ATTR_PERM_ADDR, mac80211_hwsim copies perm_addr verbatim to
    addresses[1]. Without it, mac80211_hwsim sets bit 0x40 on byte 0.
    """
    if explicit_perm:
        return perm_addr[:6]
    return bytes([perm_addr[0] | 0x40]) + perm_addr[1:6]


def frame_addrs(frame):
    """Return (da, sa, is_group) from an 802.11 MAC header."""
    if len(frame) < 16:
        return None, None, True
    da = frame[4:10]
    sa = frame[10:16] if len(frame) >= 16 else None
    is_group = bool(da[0] & 1)
    return da, sa, is_group


class SignalTable:
    """Symmetric per-pair signal strength table (dBm or None for blocked)."""

    def __init__(self, default_dbm=DEFAULT_SIGNAL_DBM):
        self.default_dbm = default_dbm
        self.pairs = {}

    def key(self, a, b):
        return (a, b) if a <= b else (b, a)

    def set(self, a, b, value):
        k = self.key(a, b)
        if value == "off":
            self.pairs[k] = None
        else:
            self.pairs[k] = int(value)

    def get(self, a, b):
        if a == b:
            return None
        val = self.pairs.get(self.key(a, b), self.default_dbm)
        if val is None or val <= MIN_SIGNAL_DBM:
            return None
        return val

    def dump(self):
        return {f"{a}:{b}": ("off" if v is None else v) for (a, b), v in sorted(self.pairs.items())}


class FrameRouter:
    """Routes hwsim frames by radio addr1 and learned BSS/VIF MACs."""

    def __init__(self, radios, signals):
        # Map name -> {"addr1": bytes, "perm": bytes, ...}
        self.radios = radios
        self.signals = signals
        self.by_addr1 = {r["addr1"]: r["name"] for r in radios.values()}
        self.mac_owner = {}
        for r in radios.values():
            self.mac_owner[r["perm"]] = r["name"]

    def route(self, src_addr1, frame, tx_flags):
        src = self.by_addr1.get(src_addr1)
        if not src:
            return [], False
        da, sa, is_group = frame_addrs(frame)
        if sa is not None and not (sa[0] & 1):
            self.mac_owner[sa] = src
        delivered = []
        if not is_group and da in self.mac_owner:
            dst = self.mac_owner[da]
            sig = self.signals.get(src, dst)
            if sig is not None:
                delivered.append((self.radios[dst]["addr1"], sig))
        else:
            for dst in self.radios:
                sig = self.signals.get(src, dst)
                if sig is not None:
                    delivered.append((self.radios[dst]["addr1"], sig))
        acked = (not is_group) and (not (tx_flags & HWSIM_TX_CTL_NO_ACK)) and bool(delivered)
        return delivered, acked


class GenlSocket:
    def __init__(self):
        self.sock = socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, NETLINK_GENERIC)
        try:
            self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 * 1024 * 1024)
        except OSError:
            pass
        self.sock.bind((0, 0))
        self.seq = 0
        self.pending = []

    def fileno(self):
        return self.sock.fileno()

    def close(self):
        self.sock.close()

    def next_seq(self):
        self.seq += 1
        return self.seq

    def call(self, family_id, cmd, attrs=b"", flags=NLM_F_REQUEST | NLM_F_ACK):
        seq = self.next_seq()
        self.sock.send(genl_msg(family_id, cmd, attrs, flags=flags, seq=seq))
        reply = None
        while True:
            data = self.sock.recv(65536)
            for kind, mflags, mseq, payload in parse_nlmsgs(data):
                if mseq != seq:
                    # Preserve asynchronous frames that arrived while waiting for a reply.
                    if kind == family_id:
                        self.pending.append((kind, mflags, mseq, payload))
                    continue
                if kind == NLMSG_ERROR:
                    err = struct.unpack_from("i", payload, 0)[0]
                    if err < 0:
                        raise OSError(-err, os.strerror(-err))
                    # HWSIM_CMD_NEW_RADIO returns the non-negative radio ID in nlmsgerr.error.
                    return reply if reply is not None else err
                reply = payload

    def dump(self, family_id, cmd, attrs=b""):
        seq = self.next_seq()
        self.sock.send(genl_msg(family_id, cmd, attrs, flags=NLM_F_REQUEST | NLM_F_DUMP, seq=seq))
        items = []
        while True:
            data = self.sock.recv(65536)
            for kind, mflags, mseq, payload in parse_nlmsgs(data):
                if mseq != seq:
                    if kind == family_id:
                        self.pending.append((kind, mflags, mseq, payload))
                    continue
                if kind == NLMSG_DONE:
                    return items
                if kind == NLMSG_ERROR:
                    err = struct.unpack_from("i", payload, 0)[0]
                    if err < 0:
                        raise OSError(-err, os.strerror(-err))
                    return items
                if kind == family_id:
                    items.append(payload)

    def send_nowait(self, family_id, cmd, attrs=b""):
        seq = self.next_seq()
        self.sock.send(genl_msg(family_id, cmd, attrs, flags=NLM_F_REQUEST, seq=seq))

    def family_id(self, name):
        payload = self.call(GENL_ID_CTRL, CTRL_CMD_GETFAMILY, nla_str(CTRL_ATTR_FAMILY_NAME, name))
        attrs = parse_attrs(payload[4:])
        return struct.unpack("H", attrs[CTRL_ATTR_FAMILY_ID])[0]

    def drain(self):
        out = self.pending
        self.pending = []
        while True:
            try:
                data = self.sock.recv(65536, socket.MSG_DONTWAIT)
            except BlockingIOError:
                return out
            except OSError as err:
                if err.errno == 105:  # ENOBUFS: kernel dropped a frame under burst load, keep running.
                    continue
                raise
            out.extend(parse_nlmsgs(data))


def require_root():
    if os.geteuid() != 0:
        sys.stderr.write("error: root privileges are required to load mac80211_hwsim and manage virtual radios\n")
        sys.exit(1)


def ensure_hwsim_module():
    if Path("/sys/module/mac80211_hwsim").exists():
        return
    res = subprocess.run(["modprobe", "mac80211_hwsim", "radios=0"], capture_output=True, text=True)
    if res.returncode != 0:
        sys.stderr.write(f"error: failed to load mac80211_hwsim: {res.stderr.strip()}\n")
        sys.exit(1)


def enter_private_netns():
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.unshare(CLONE_NEWNET) != 0:
        err = ctypes.get_errno()
        raise OSError(err, f"unshare(CLONE_NEWNET): {os.strerror(err)}")


def list_wiphys(cfg_nl, nl80211_id):
    out = {}
    for payload in cfg_nl.dump(nl80211_id, NL80211_CMD_GET_WIPHY):
        attrs = parse_attrs(payload[4:])
        if NL80211_ATTR_WIPHY in attrs:
            wiphy = struct.unpack("I", attrs[NL80211_ATTR_WIPHY])[0]
            phy = attrs.get(NL80211_ATTR_WIPHY_NAME, b"").rstrip(b"\x00").decode()
            out[wiphy] = phy
    return out


def list_ifaces_by_wiphy(cfg_nl, nl80211_id):
    out = {}
    for payload in cfg_nl.dump(nl80211_id, NL80211_CMD_GET_INTERFACE):
        attrs = parse_attrs(payload[4:])
        if NL80211_ATTR_WIPHY in attrs and NL80211_ATTR_IFNAME in attrs:
            wiphy = struct.unpack("I", attrs[NL80211_ATTR_WIPHY])[0]
            ifname = attrs[NL80211_ATTR_IFNAME].rstrip(b"\x00").decode()
            out.setdefault(wiphy, []).append(ifname)
    return out


def daemon_main(state_dir, spec_file):
    require_root()
    ensure_hwsim_module()
    state = Path(state_dir)
    state.mkdir(parents=True, exist_ok=True)
    spec = json.loads(Path(spec_file).read_text())

    # Isolate all radios created for this lab into a fresh netgroup.
    enter_private_netns()

    hwsim_nl = GenlSocket()
    cfg_nl = GenlSocket()
    hwsim_id = hwsim_nl.family_id("MAC80211_HWSIM")
    nl80211_id = cfg_nl.family_id("nl80211")

    radios = {}
    meta = {}
    known_wiphys = set(list_wiphys(cfg_nl, nl80211_id).keys())
    for idx, item in enumerate(spec["radios"]):
        name = item["name"]
        node = item["node"]
        no_vif = bool(item.get("no_vif", False))
        perm = mac_bytes(item.get("mac", f"02:d1:05:00:{idx + 1:02x}:00"))
        addr1 = hwsim_addr1(perm, explicit_perm=True)
        attrs = (
            nla_u32(HWSIM_ATTR_CHANNELS, 1)
            + nla(HWSIM_ATTR_PERM_ADDR, perm)
            + nla(HWSIM_ATTR_DESTROY_RADIO_ON_CLOSE, b"")
        )
        if no_vif:
            attrs += nla(HWSIM_ATTR_NO_VIF, b"")
        radio_id = hwsim_nl.call(hwsim_id, HWSIM_CMD_NEW_RADIO, attrs)
        if not isinstance(radio_id, int) or radio_id < 0:
            raise RuntimeError(f"HWSIM_CMD_NEW_RADIO failed for {name}: {radio_id}")
        wiphys = list_wiphys(cfg_nl, nl80211_id)
        added = [w for w in wiphys if w not in known_wiphys]
        if len(added) != 1:
            raise RuntimeError(f"expected 1 new wiphy for {name}, found {added}")
        wiphy = added[0]
        known_wiphys.add(wiphy)
        phy = wiphys[wiphy]
        ifaces = list_ifaces_by_wiphy(cfg_nl, nl80211_id).get(wiphy, [])
        info = {
            "id": radio_id,
            "node": node,
            "phy": phy,
            "wiphy": wiphy,
            "place": f"hwsim{radio_id}",
            "perm": perm,
            "addr1": addr1,
            "iface": ifaces[0] if ifaces else None,
            "name": name,
        }
        radios[name] = info
        meta[name] = {
            "id": info["id"],
            "node": node,
            "phy": info["phy"],
            "wiphy": info["wiphy"],
            "place": info["place"],
            "mac": mac_str(info["perm"]),
            "addr1": mac_str(info["addr1"]),
            "iface": info["iface"],
        }

    signals = SignalTable(spec.get("default_signal_dbm", DEFAULT_SIGNAL_DBM))
    for pair in spec.get("signals", []):
        signals.set(pair["a"], pair["b"], pair["dbm"])
    router = FrameRouter(radios, signals)

    # Register as the frame medium handler for this netgroup.
    hwsim_nl.call(hwsim_id, HWSIM_CMD_REGISTER, b"")

    (state / "radios.json").write_text(json.dumps({"radios": meta}, indent=2) + "\n")
    (state / "hwsim.pid").write_text(f"{os.getpid()}\n")

    sock_path = state / "air.sock"
    if sock_path.exists():
        sock_path.unlink()
    ctl = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    ctl.bind(str(sock_path))
    os.chmod(sock_path, 0o666)
    ctl.listen(8)

    (state / "ready").write_text("ready\n")

    running = True

    def handle_stop(_signum, _frame):
        nonlocal running
        running = False

    signal.signal(signal.SIGTERM, handle_stop)
    signal.signal(signal.SIGINT, handle_stop)

    try:
        while running:
            rlist, _, _ = select.select([hwsim_nl, ctl], [], [], 0.5)
            if hwsim_nl in rlist:
                for kind, _mflags, _mseq, payload in hwsim_nl.drain():
                    if kind != hwsim_id or len(payload) < 4:
                        continue
                    cmd = payload[0]
                    if cmd != HWSIM_CMD_FRAME:
                        continue
                    attrs = parse_attrs(payload[4:])
                    tx_addr = attrs.get(HWSIM_ATTR_ADDR_TRANSMITTER)
                    frame = attrs.get(HWSIM_ATTR_FRAME)
                    cookie_raw = attrs.get(HWSIM_ATTR_COOKIE)
                    if not tx_addr or not frame or not cookie_raw:
                        continue
                    tx_flags = struct.unpack("I", attrs[HWSIM_ATTR_FLAGS])[0] if HWSIM_ATTR_FLAGS in attrs else 0
                    freq = struct.unpack("I", attrs[HWSIM_ATTR_FREQ])[0] if HWSIM_ATTR_FREQ in attrs else None
                    cookie = struct.unpack("Q", cookie_raw)[0]
                    delivered, acked = router.route(tx_addr[:6], frame, tx_flags)
                    for dst_addr1, sig_dbm in delivered:
                        fwd = (
                            nla(HWSIM_ATTR_ADDR_RECEIVER, dst_addr1)
                            + nla(HWSIM_ATTR_FRAME, frame)
                            + nla_u32(HWSIM_ATTR_RX_RATE, 0)
                            + nla_i32(HWSIM_ATTR_SIGNAL, sig_dbm)
                        )
                        if freq is not None:
                            fwd += nla_u32(HWSIM_ATTR_FREQ, freq)
                        try:
                            hwsim_nl.send_nowait(hwsim_id, HWSIM_CMD_FRAME, fwd)
                        except OSError:
                            pass
                    out_flags = tx_flags | (HWSIM_TX_STAT_ACK if acked else 0)
                    best_sig = max((s for _, s in delivered), default=DEFAULT_SIGNAL_DBM)
                    tx_info = (
                        nla(HWSIM_ATTR_ADDR_TRANSMITTER, tx_addr[:6])
                        + nla_u32(HWSIM_ATTR_FLAGS, out_flags)
                        + nla_u64(HWSIM_ATTR_COOKIE, cookie)
                        + nla_i32(HWSIM_ATTR_SIGNAL, best_sig)
                        + nla(HWSIM_ATTR_TX_INFO, TX_INFO_OK)
                    )
                    try:
                        hwsim_nl.send_nowait(hwsim_id, HWSIM_CMD_TX_INFO_FRAME, tx_info)
                    except OSError:
                        pass
            if ctl in rlist:
                conn, _ = ctl.accept()
                try:
                    raw = conn.recv(4096).decode().strip()
                    parts = raw.split()
                    if not parts:
                        conn.sendall(b"error: empty command\n")
                        continue
                    op = parts[0]
                    if op == "move" and len(parts) == 3:
                        rname, pid = parts[1], int(parts[2])
                        if rname not in radios:
                            conn.sendall(f"error: unknown radio {rname}\n".encode())
                            continue
                        ns_fd = os.open(f"/proc/{pid}/ns/net", os.O_RDONLY)
                        try:
                            attrs = nla_u32(NL80211_ATTR_WIPHY, radios[rname]["wiphy"]) + nla_u32(
                                NL80211_ATTR_NETNS_FD, ns_fd
                            )
                            cfg_nl.call(nl80211_id, NL80211_CMD_SET_WIPHY_NETNS, attrs)
                        finally:
                            os.close(ns_fd)
                        conn.sendall(b"ok\n")
                    elif op == "set" and len(parts) == 4:
                        a, b, val = parts[1], parts[2], parts[3]
                        if a not in radios or b not in radios:
                            conn.sendall(f"error: unknown radio pair {a} {b}\n".encode())
                            continue
                        signals.set(a, b, val)
                        conn.sendall(b"ok\n")
                    elif op == "get":
                        out = {"radios": meta, "signals": signals.dump()}
                        conn.sendall((json.dumps(out) + "\n").encode())
                    elif op == "stop":
                        conn.sendall(b"ok\n")
                        running = False
                    else:
                        conn.sendall(f"error: bad command: {raw}\n".encode())
                except Exception as exc:
                    conn.sendall(f"error: {exc}\n".encode())
                finally:
                    conn.close()
    finally:
        ctl.close()
        if sock_path.exists():
            sock_path.unlink()
        for f in ("ready", "hwsim.pid"):
            p = state / f
            if p.exists():
                p.unlink()
        cfg_nl.close()
        # Closing hwsim_nl triggers HWSIM_ATTR_DESTROY_RADIO_ON_CLOSE for all radios.
        hwsim_nl.close()


def send_cmd(state_dir, cmd):
    sock_path = Path(state_dir) / "air.sock"
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(10)
        s.connect(str(sock_path))
        s.sendall((cmd + "\n").encode())
        reply = s.recv(65536).decode().strip()
    if reply.startswith("error:"):
        sys.stderr.write(reply + "\n")
        sys.exit(1)
    return reply


def main():
    if len(sys.argv) < 3:
        sys.stderr.write("usage: hwsim.py <start|move|set|get|stop> <state_dir> [args...]\n")
        sys.exit(2)
    cmd, state_dir = sys.argv[1], sys.argv[2]
    if cmd == "start":
        if len(sys.argv) != 4:
            sys.stderr.write("usage: hwsim.py start <state_dir> <spec_file>\n")
            sys.exit(2)
        daemon_main(state_dir, sys.argv[3])
    elif cmd == "move":
        if len(sys.argv) != 5:
            sys.stderr.write("usage: hwsim.py move <state_dir> <radio> <pid>\n")
            sys.exit(2)
        print(send_cmd(state_dir, f"move {sys.argv[3]} {sys.argv[4]}"))
    elif cmd == "set":
        if len(sys.argv) != 6:
            sys.stderr.write("usage: hwsim.py set <state_dir> <radio_a> <radio_b> <dbm|off>\n")
            sys.exit(2)
        print(send_cmd(state_dir, f"set {sys.argv[3]} {sys.argv[4]} {sys.argv[5]}"))
    elif cmd == "get":
        print(send_cmd(state_dir, "get"))
    elif cmd == "stop":
        state = Path(state_dir)
        pid_file = state / "hwsim.pid"
        if (state / "air.sock").exists():
            try:
                send_cmd(state_dir, "stop")
            except OSError:
                pass
        if pid_file.exists():
            try:
                pid = int(pid_file.read_text().strip())
                os.kill(pid, signal.SIGTERM)
                for _ in range(40):
                    try:
                        os.kill(pid, 0)
                    except ProcessLookupError:
                        break
                    time.sleep(0.05)
            except (ValueError, ProcessLookupError):
                pass
        for f in ("air.sock", "ready", "hwsim.pid"):
            p = state / f
            if p.exists():
                p.unlink()
    else:
        sys.stderr.write(f"unknown command: {cmd}\n")
        sys.exit(2)


if __name__ == "__main__":
    main()
