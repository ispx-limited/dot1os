#!/usr/bin/env python3
"""Stage and validate vendor-neutral chip firmware blobs for kernel builds.

Usage:
    stage-firmware.py <linux-dir> <modules-dir> <firmware-out-dir>

Environment variables:
    CHIP_FIRMWARE      Space-separated firmware filenames to stage (fallback: MT76_FIRMWARE).
    CHIP_FIRMWARE_SRC  Source directory relative to <linux-dir> (default: dot1os/wifi/mt76/firmware).
    CHIP_FIRMWARE_DIR  Destination subdirectory under <firmware-out-dir> (fallback: MT76_FIRMWARE_DIR, default: .).
"""

import os
import pathlib
import shutil
import sys


def collect_declared(linux_dir: pathlib.Path, modules_dir: pathlib.Path) -> set[str]:
    declared: set[str] = set()
    builtin = linux_dir / "modules.builtin.modinfo"
    if builtin.is_file():
        for entry in builtin.read_bytes().split(b"\0"):
            _, sep, rest = entry.partition(b".firmware=")
            if sep and rest:
                declared.add(rest.decode("ascii", "ignore"))
    if not modules_dir.is_dir():
        return declared
    for ko in modules_dir.rglob("*.ko"):
        if ko.is_symlink() or not ko.is_file():
            continue
        for entry in ko.read_bytes().split(b"\0"):
            if entry.startswith(b"firmware="):
                declared.add(entry[9:].decode("ascii", "ignore"))
    return declared


def stage_and_verify(
    linux_dir: pathlib.Path,
    modules_dir: pathlib.Path,
    fw_out: pathlib.Path,
) -> int:
    fw_list = (os.environ.get("CHIP_FIRMWARE") or os.environ.get("MT76_FIRMWARE") or "").split()
    fw_src_rel = os.environ.get("CHIP_FIRMWARE_SRC") or "dot1os/wifi/mt76/firmware"
    fw_dst_rel = os.environ.get("CHIP_FIRMWARE_DIR")
    if fw_dst_rel is None or fw_dst_rel == "":
        fw_dst_rel = os.environ.get("MT76_FIRMWARE_DIR")
    if fw_dst_rel is None or fw_dst_rel == "":
        fw_dst_rel = "."

    if fw_list:
        src_dir = linux_dir / fw_src_rel
        dst_dir = fw_out if fw_dst_rel == "." else fw_out / fw_dst_rel
        dst_dir.mkdir(parents=True, exist_ok=True)
        for name in fw_list:
            src = src_dir / name
            if not src.exists() and not src.is_symlink():
                print(f"missing firmware source: {src}", file=sys.stderr)
                return 1
            dst = dst_dir / name
            if dst.exists() or dst.is_symlink():
                dst.unlink()
            # Preserve symlinks so validation rejects uncommitted symlinks loudly.
            shutil.copy2(src, dst, follow_symlinks=False)

    if not fw_out.exists():
        return 0

    declared = collect_declared(linux_dir, modules_dir)
    staged: set[str] = set()
    bad: list[str] = []
    for path in sorted(fw_out.rglob("*")):
        if path.is_symlink():
            bad.append(f"non-regular or empty: {path}")
        elif path.is_dir():
            continue
        elif not path.is_file() or path.stat().st_size == 0:
            bad.append(f"non-regular or empty: {path}")
        else:
            staged.add(path.relative_to(fw_out).as_posix())

    if declared:
        for rel in sorted(staged - declared):
            bad.append(f"staged firmware not declared in module .modinfo: {rel}")

    if bad:
        for line in bad:
            print(line, file=sys.stderr)
        return 1

    print(f"firmware check ok: {sorted(staged)}")
    return 0


def main() -> int:
    if len(sys.argv) != 4:
        print("usage: stage-firmware.py <linux-dir> <modules-dir> <firmware-out-dir>", file=sys.stderr)
        return 2
    return stage_and_verify(
        pathlib.Path(sys.argv[1]),
        pathlib.Path(sys.argv[2]),
        pathlib.Path(sys.argv[3]),
    )


if __name__ == "__main__":
    raise SystemExit(main())
