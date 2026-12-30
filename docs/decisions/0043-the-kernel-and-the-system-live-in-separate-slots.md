# 0043: The kernel and the system live in separate slots

Status: Accepted
Date: 2026-12-30

## Context

Today dot1os packs the whole operating system inside the kernel's `initramfs`: the `dot1os` binary,
`hostapd`, OpenSSL, radio firmware, and optional SSH and `busybox`. On the Linksys WHW03 V2 that
single FIT image reached 6,092,614 of 6,291,456 bytes (198 KB free), even with the third radio
firmware left out and before remote diagnostics, AI-operator primitives, or Mesh land.

Meanwhile, over 300 MB of NAND (`rootfs` and `alt_rootfs`) on the same board sits mostly unused.
Target 0.3.0 hardware ([hardware.md](../hardware.md)) also spans both raw NAND (OpenWrt One,
Zyxel EX5601-T0) and block storage (GL.iNet Flint 2 eMMC, Banana Pi BPI-R4 eMMC/NVMe, PC #117).

What corrupts on a power cut in OpenWrt and prplOS is a writable overlay (`jffs2`, `ubifs`, or
`ext4`), not read-only SquashFS.

## Decision

- **Two parts on flash, one signed upgrade file.** Boards that configure a rootfs store in
  `router.toml` under `[flash]` put only Linux, the device tree, and the `dm-verity` root hash in
  the small kernel FIT (about 3 MB) and put userspace (`dot1os`, `hostapd`, OpenSSL, all radio
  firmware, and optional SSH and `busybox`) in a read-only SquashFS image. Single-image boards
  without a rootfs store keep packing one FIT image unchanged.
- **One format across NAND and block storage.** The SquashFS image plus its `dm-verity` Merkle
  hash tree lives in `UBI_STATIC_VOLUME` volumes (`system-1` and `system-2`, mounted read-only via
  `ubiblock`) on raw NAND, and in A/B partitions (`system_1` and `system_2`) on eMMC, NVMe, or
  disk. Linux mounts the verified rootfs directly via `dm-init` and `dm-verity`, with no custom
  stage-1 loader binary.
- **Immutable OS, zero writable overlay.** Root stays strictly read-only with no `overlayfs` or
  writable `ubifs` or `ext4` on top. Runtime scratch stays in `tmpfs` (`/run`, `/tmp`), gateway
  configuration stays in the existing checksummed flash log, and apps stay in memory-backed
  `tmpfs` with atomic UBI or file saves ([0039](0039-an-app-is-a-row-and-its-container-is-ours.md)).
  A power cut cannot corrupt the operating system.
- **Per-block cryptographic verification (`dm-verity`).** Every 4 KB block read from SquashFS is
  verified by the kernel against the root hash baked into the signed kernel FIT. On corruption or
  tampering (`restart_on_corruption`), the kernel reboots immediately. After three failed starts
  the bootloader falls back to the untouched other slot.
- **One upgrade artifact and signature ([0038](0038-whoever-makes-an-image-signs-it.md)).**
  `pack.sh` produces one file containing the kernel FIT, the SquashFS image plus `dm-verity` tree,
  and the ECDSA P-256 signed label covering both (`size`, `sha256`, `kernel_size`, `system_size`,
  `system_sha256`). Both `/init slot write` and USP `Download()` and `Activate()` verify the
  signature over the full artifact, write the inactive system slot atomically first
  (`~system-<slot>` plus `UBI_IOCRNVOL` on NAND, or partition write on eMMC), write the kernel FIT
  and label to the inactive kernel slot, read back both, and only then flip `boot_part`.

The owner approved this direction on 30 December 2026.

## Consequences

- Stock 4 MB and 6 MB kernel slots easily hold the kernel FIT (about 3 MB), unlocking the WHW03 V2
  third radio and leaving tens to hundreds of MB for diagnostics, AI-operator primitives, Wi-Fi 7
  firmware, and Mesh.
- One uniform format across NAND (`ubiblock`) and eMMC, NVMe, or disk, with no custom stage-1
  loader binary to maintain across ARM32, ARM64, and MIPS64.
- Fast mount and demand-paged RAM: only executed 4 KB pages are loaded, and Linux can evict clean
  executable pages under memory pressure instead of pinning the whole uncompressed image (including
  large Wi-Fi 7 firmware or unused debug tools) in `tmpfs`.
- Adds the Linux block layer, `ubiblock` (on NAND chips), `squashfs`, `dm-verity`, and `dm-init`
  to split-image kernel configs (about 250 to 350 KB inside a 3 MB kernel with megabytes to spare).
- Size and boot-time limits ([0013](0013-an-image-holds-only-what-its-router-needs.md),
  [0016](0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md)) remain enforced
  separately for the kernel FIT and the SquashFS image.

## Alternatives

- **UBI static volume unpacked into RAM by a custom stage-1 loader.** Avoids SquashFS and the
  block layer, but only works on raw NAND (not eMMC or NVMe boards such as Flint 2 or BPI-R4),
  requires maintaining a custom cross-architecture stage-1 loader, and pins the entire uncompressed
  image in RAM forever.
- **Keep packing everything into one kernel FIT and raise per-board size limits.** Fails on
  routers whose stock bootloader strictly caps the kernel slot at 4 to 6 MB and leaves kernel and
  userspace coupled.
- **SquashFS with a writable `overlayfs` (`jffs2`, `ubifs`, or `ext4`), as in OpenWrt and
  prplOS.** Allows mutating OS files on flash, introducing filesystem corruption risk on power
  cuts and unmanaged flash wear.
