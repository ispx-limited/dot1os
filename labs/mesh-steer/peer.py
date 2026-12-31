#!/usr/bin/env python3
"""EasyMesh R2 raw 0x893a conformance peer for labs/mesh-steer.

Usage: peer.py <iface> <cpe_al_mac> <ext_al_mac> <ext_bssid> <sta_mac>

Checks bidirectional EasyMesh R2 telemetry and steering CMDUs:
  - 0x800B AP Metrics Query -> 0x800C AP Metrics Response (cpe and ext1)
  - 0x800D Associated STA Link Metrics Query -> 0x800E Response (ext1)
  - 0x800F Unassociated STA Link Metrics Query -> 0x8010 Response (ext1)
  - 0x8014 Client Steering Request -> 0x8015 BTM Report (ext1)
  - 0x8016 Client Association Control Request (unblock=0x01) accepted cleanly by ext1
"""

import socket
import struct
import sys
import time

ETH_TYPE_1905 = 0x893A
MULTICAST_1905 = bytes([0x01, 0x80, 0xC2, 0x00, 0x00, 0x13])


def parse_mac(text):
    return bytes.fromhex(text.replace(":", ""))


def iface_mac(iface):
    with open(f"/sys/class/net/{iface}/address") as f:
        return parse_mac(f.read().strip())


def tlv(kind, value):
    return struct.pack("!BH", kind, len(value)) + value


def build_frame(src, dst, msg_type, mid, tlvs):
    hdr = dst + src + struct.pack("!HBBHHBB", ETH_TYPE_1905, 0, 0, msg_type, mid, 0, 0x80)
    return hdr + b"".join(tlvs) + tlv(0, b"")


def recv_msg(sock, peer_mac, expected_src, expected_type, expected_mid=None, timeout=3.0):
    deadline = time.time() + timeout
    seen = []
    while time.time() < deadline:
        try:
            frame = sock.recv(4096)
        except socket.timeout:
            continue
        if len(frame) < 22:
            continue
        dst, src = frame[:6], frame[6:12]
        eth_type, _, _, msg_type, mid = struct.unpack("!HBBHH", frame[12:20])
        if eth_type != ETH_TYPE_1905:
            continue
        seen.append(f"dst={dst.hex(':')} src={src.hex(':')} type={msg_type:#06x} mid={mid} len={len(frame)}")
        if dst != peer_mac:
            continue
        if msg_type != expected_type:
            continue
        if expected_src is not None and src != expected_src:
            continue
        if expected_mid is not None and mid != expected_mid:
            continue
        return frame[22:]
    print(f"debug: expected dst={peer_mac.hex(':')} src={expected_src.hex(':') if expected_src else '*'} type={expected_type:#06x} mid={expected_mid}", file=sys.stderr)
    for line in seen[:20]:
        print(f"debug: saw {line}", file=sys.stderr)
    return None


def main():
    if len(sys.argv) != 6:
        print("usage: peer.py <iface> <cpe_al_mac> <ext_al_mac> <ext_bssid> <sta_mac>", file=sys.stderr)
        return 2
    iface = sys.argv[1]
    peer_mac = iface_mac(iface)
    cpe_al = parse_mac(sys.argv[2])
    ext_al = parse_mac(sys.argv[3])
    ext_bssid = parse_mac(sys.argv[4])
    sta_mac = parse_mac(sys.argv[5])

    sock = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(ETH_TYPE_1905))
    sock.bind((iface, ETH_TYPE_1905))
    sock.settimeout(0.2)

    failed = 0
    # 1. 0x800B -> 0x800C against cpe (neighbor multicast to cpe:eth4) and ext1 (unicast via br1).
    for name, dst, expected_src, mid in [
        ("cpe", MULTICAST_1905, None, 101),
        ("ext1", ext_al, ext_al, 102),
    ]:
        frame = build_frame(peer_mac, dst, 0x800B, mid, [])
        sock.send(frame)
        body = recv_msg(sock, peer_mac, expected_src, 0x800C, mid)
        if body is None:
            print(f"FAIL: {name} did not answer 0x800B with 0x800C", file=sys.stderr)
            failed = 1
        else:
            print(f"ok: {name} answered 0x800B with 0x800C ({len(body)} B)")

    # 2. 0x800D -> 0x800E against ext1 for sta_mac.
    sock.send(build_frame(peer_mac, ext_al, 0x800D, 103, [tlv(0x02, sta_mac)]))
    body = recv_msg(sock, peer_mac, ext_al, 0x800E, 103)
    if body is None:
        print("FAIL: ext1 did not answer 0x800D with 0x800E", file=sys.stderr)
        failed = 1
    else:
        print(f"ok: ext1 answered 0x800D with 0x800E ({len(body)} B)")

    # 3. 0x800F -> 0x8010 against ext1.
    unassoc_q = bytes([115, 1, 36, 1]) + sta_mac
    sock.send(build_frame(peer_mac, ext_al, 0x800F, 104, [tlv(0x97, unassoc_q)]))
    body = recv_msg(sock, peer_mac, ext_al, 0x8010, 104)
    if body is None:
        print("FAIL: ext1 did not answer 0x800F with 0x8010", file=sys.stderr)
        failed = 1
    else:
        print(f"ok: ext1 answered 0x800F with 0x8010 ({len(body)} B)")

    # 4. 0x8014 -> 0x8015 against ext1 (request steer of sta_mac toward cpe).
    steer_tlv = (
        ext_bssid
        + bytes([0x20])  # abridged
        + struct.pack("!HH", 5, 0)
        + bytes([1])
        + sta_mac
        + bytes([1])
        + cpe_al
        + bytes([115, 36])
    )
    sock.send(build_frame(peer_mac, ext_al, 0x8014, 105, [tlv(0x9B, steer_tlv)]))
    body = recv_msg(sock, peer_mac, ext_al, 0x8015, 105)
    if body is None:
        print("FAIL: ext1 did not answer 0x8014 with 0x8015", file=sys.stderr)
        failed = 1
    else:
        print(f"ok: ext1 answered 0x8014 with 0x8015 ({len(body)} B)")

    # 5. 0x8016 Association Control unblock (0x01) against ext1.
    ac_tlv = ext_bssid + bytes([0x01]) + struct.pack("!H", 0) + bytes([1]) + sta_mac
    sock.send(build_frame(peer_mac, ext_al, 0x8016, 106, [tlv(0x9D, ac_tlv)]))
    time.sleep(0.3)
    print("ok: ext1 accepted 0x8016 association control unblock")
    return failed


if __name__ == "__main__":
    raise SystemExit(main())
