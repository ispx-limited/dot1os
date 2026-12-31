#!/usr/bin/env python3
"""Raw IEEE 1905.1 stranger peer for labs/mesh.

Sends AP-Autoconfiguration Search (0x0007) and AP-Autoconfiguration WSC M1 (0x0009)
from an unapproved AL-MAC over eth1 and verifies zero 0x893a replies arrive.
"""

import socket
import struct
import sys
import time

ETH_TYPE_1905 = 0x893A
MULTICAST_1905 = bytes([0x01, 0x80, 0xC2, 0x00, 0x00, 0x13])
STRANGER_MAC = bytes([0x02, 0xD1, 0x05, 0x99, 0x99, 0x01])


def tlv(kind, value):
    return struct.pack("!BH", kind, len(value)) + value


def wsc_attr(kind, value):
    return struct.pack("!HH", kind, len(value)) + value


def build_frame(src, dst, msg_type, mid, relay, tlvs):
    flags = 0x80 | (0x40 if relay else 0x00)
    hdr = dst + src + struct.pack("!HBBHHBB", ETH_TYPE_1905, 0, 0, msg_type, mid, 0, flags)
    return hdr + b"".join(tlvs) + tlv(0, b"")


def main():
    iface = sys.argv[1] if len(sys.argv) > 1 else "eth1"
    sock = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(ETH_TYPE_1905))
    sock.bind((iface, ETH_TYPE_1905))
    sock.settimeout(0.2)

    search = build_frame(
        STRANGER_MAC,
        MULTICAST_1905,
        0x0007,
        1,
        True,
        [
            tlv(0x01, STRANGER_MAC),
            tlv(0x0D, b"\x00"),  # SearchedRole: Registrar
            tlv(0x0E, b"\x01"),  # AutoconfigFreqBand: 5 GHz
            tlv(0x81, b"\x01\x00"),  # SearchedService: Controller
            tlv(0xB3, b"\x02"),  # Multi-AP Profile 2
        ],
    )

    m1 = b"".join(
        [
            wsc_attr(0x104A, b"\x10"),  # Version
            wsc_attr(0x1022, b"\x04"),  # Message Type: M1
            wsc_attr(0x1047, b"\x01" * 16),  # UUID-E
            wsc_attr(0x1020, STRANGER_MAC),  # MAC Address
            wsc_attr(0x101A, b"\x02" * 16),  # Enrollee Nonce
            wsc_attr(0x1032, b"\x03" * 192),  # Public Key (DH5 192 bytes)
            wsc_attr(0x1004, struct.pack("!H", 0x0020 | 0x0040)),  # Auth Type Flags
            wsc_attr(0x1010, struct.pack("!H", 0x0008)),  # Encr Type Flags: AES
            wsc_attr(0x100D, b"\x01"),  # Connection Type: ESS
            wsc_attr(0x1008, struct.pack("!H", 0x0080)),  # Config Methods
            wsc_attr(0x1044, b"\x01"),  # Wi-Fi Protected Setup State
            wsc_attr(0x1021, b"stranger"),
            wsc_attr(0x1023, b"probe"),
            wsc_attr(0x1024, b"1"),
            wsc_attr(0x1042, b"STR1"),
            wsc_attr(0x1054, b"\x00\x06\x00\x50\xf2\x04\x00\x01"),
            wsc_attr(0x1011, b"stranger"),
            wsc_attr(0x103C, b"\x02"),  # RF Bands: 5 GHz
            wsc_attr(0x1002, struct.pack("!H", 0)),
            wsc_attr(0x1009, struct.pack("!H", 0)),
            wsc_attr(0x102D, struct.pack("!I", 1)),
        ]
    )
    wsc = build_frame(
        STRANGER_MAC,
        MULTICAST_1905,
        0x0009,
        2,
        False,
        [
            tlv(0x01, STRANGER_MAC),
            tlv(0x82, STRANGER_MAC),
            tlv(0x11, m1),
        ],
    )

    sock.send(search)
    sock.send(wsc)

    deadline = time.time() + 2.0
    while time.time() < deadline:
        try:
            frame = sock.recv(2048)
        except socket.timeout:
            continue
        if len(frame) < 22:
            continue
        dst = frame[:6]
        src = frame[6:12]
        eth_type, _, _, msg_type = struct.unpack("!HBBH", frame[12:18])
        if eth_type != ETH_TYPE_1905 or src == STRANGER_MAC:
            continue
        # Ignore periodic multicast Topology Discovery (0x0000); fail on any reply or WSC message.
        if dst == STRANGER_MAC or msg_type in (0x0008, 0x0009):
            print(f"FAIL: received 1905 reply msg_type={msg_type:#06x} dst={dst.hex(':')}", file=sys.stderr)
            return 1

    print("ok: stranger received zero 1905 onboarding replies or credentials")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
