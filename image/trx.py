#!/usr/bin/env python3
"""Packs a kernel LZMA blob and SquashFS/verity system image into a tclinux TRX file.

Matches OpenWrt's target/linux/econet/image/tclinux-trx.sh (256-byte header,
big-endian `2RDH` or little-endian `HDR2`, CRC-32/JAMCRC, and 0xff padding to
a 4 MiB rootfs offset to avoid the dual-slot EcoNet bootloader length bug).

  trx.py (--kernel <kernel.lzma> | --kernel-raw <vmlinuz+dtb>) --rootfs <system.bin>
         --version <ver> --output <out.trx> [--endian be|le] [--model <name>]
         [--loadaddr 0x80020000] [--rootfs-offset 4194304]
"""

import argparse
import lzma
import struct
import zlib
from pathlib import Path

HDRLEN = 256
DEFAULT_ROOTFS_OFFSET = 4 * 1024 * 1024


def jamcrc32(data: bytes) -> int:
    """CRC-32/JAMCRC (bitwise inverse of standard IEEE CRC-32)."""
    return zlib.crc32(data) ^ 0xFFFFFFFF


def compress_lzma(raw: bytes) -> bytes:
    """Compresses raw bytes with OpenWrt's EcoNet LZMA1 parameters (lc=1, lp=2, pb=2,
    8 MiB dictionary) and records the exact 64-bit little-endian uncompressed size so
    Zyxel zloader does not reject a streaming 0xffffffffffffffff header."""
    comp = lzma.compress(
        raw,
        format=lzma.FORMAT_ALONE,
        filters=[{"id": lzma.FILTER_LZMA1, "lc": 1, "lp": 2, "pb": 2, "dict_size": 8 * 1024 * 1024}],
    )
    return comp[:5] + struct.pack("<Q", len(raw)) + comp[13:]


def build_trx(
    kernel: bytes,
    rootfs: bytes,
    version: str,
    endian: str = "be",
    model: str = "",
    loadaddr: int = 0x80020000,
    rootfs_offset: int = DEFAULT_ROOTFS_OFFSET,
) -> bytes:
    if endian not in ("be", "le"):
        raise ValueError(f"endian must be 'be' or 'le', got {endian!r}")
    ver_b = version.encode("ascii")
    mod_b = model.encode("ascii")
    if len(ver_b) >= 32:
        raise ValueError(f"version too long ({len(ver_b)} bytes, max 31)")
    if len(mod_b) >= 32:
        raise ValueError(f"model too long ({len(mod_b)} bytes, max 31)")

    hdr_plus_kernel = HDRLEN + len(kernel)
    if hdr_plus_kernel > rootfs_offset:
        raise ValueError(
            f"TRX header + kernel ({hdr_plus_kernel} bytes) exceeds rootfs offset ({rootfs_offset} bytes)"
        )
    padding = b"\xff" * (rootfs_offset - hdr_plus_kernel)
    padded_rootfs_len = len(padding) + len(rootfs)
    total_len = hdr_plus_kernel + padded_rootfs_len
    crc = jamcrc32(kernel + padding + rootfs)

    fmt = ">I" if endian == "be" else "<I"
    magic = b"2RDH" if endian == "be" else b"HDR2"
    hdr = bytearray()
    hdr += magic
    hdr += struct.pack(fmt, HDRLEN)
    hdr += struct.pack(fmt, total_len)
    hdr += struct.pack(fmt, crc)
    hdr += ver_b.ljust(32, b"\x00")
    hdr += b"\x00" * 32  # customer version
    hdr += struct.pack(fmt, len(kernel))
    hdr += struct.pack(fmt, padded_rootfs_len)
    hdr += struct.pack(fmt, 0)  # romfile length
    hdr += mod_b.ljust(32, b"\x00")
    hdr += struct.pack(fmt, loadaddr)
    hdr += b"\x00" * 128  # reserved
    assert len(hdr) == HDRLEN
    return bytes(hdr) + kernel + padding + rootfs


def main() -> None:
    p = argparse.ArgumentParser()
    src = p.add_mutually_exclusive_group(required=True)
    src.add_argument("--kernel")
    src.add_argument("--kernel-raw")
    p.add_argument("--rootfs", required=True)
    p.add_argument("--version", required=True)
    p.add_argument("--output", required=True)
    p.add_argument("--endian", default="be", choices=["be", "le"])
    p.add_argument("--model", default="")
    p.add_argument("--loadaddr", default="0x80020000")
    p.add_argument("--rootfs-offset", type=int, default=DEFAULT_ROOTFS_OFFSET)
    args = p.parse_args()

    if args.kernel_raw:
        kernel = compress_lzma(Path(args.kernel_raw).read_bytes())
    else:
        kernel = Path(args.kernel).read_bytes()
    rootfs = Path(args.rootfs).read_bytes()
    blob = build_trx(
        kernel=kernel,
        rootfs=rootfs,
        version=args.version,
        endian=args.endian,
        model=args.model,
        loadaddr=int(args.loadaddr, 0),
        rootfs_offset=args.rootfs_offset,
    )
    Path(args.output).write_bytes(blob)
    print(f"{args.output} (header+kernel): {HDRLEN + len(kernel)} bytes of {args.rootfs_offset}")


if __name__ == "__main__":
    main()
