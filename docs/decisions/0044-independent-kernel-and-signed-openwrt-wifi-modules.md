# 0044: An independent kernel tree and signed OpenWrt wireless modules

Status: Accepted
Date: 2026-12-30

## Context

Under [0015](0015-the-kernel-is-openwrts-source-in-our-own-shape.md), dot1os downloaded Linux and
sparse-checked out OpenWrt directly from `github.com/openwrt/openwrt` using OpenWrt's directory
layout. That worked for bringing up the first routers, but it left two gaps:

1. **Dependence on OpenWrt's live repository and layout.** A directory rename or patch-series shift
   upstream breaks our kernel builds. Model-specific device tree edits also crept into the shared
   `patch.sh` script.
2. **Missing OpenWrt wireless drivers.** OpenWrt does not use mainline LTS in-tree Wi-Fi drivers. It
   builds `cfg80211`, `mac80211`, and the Qualcomm drivers from `package/kernel/mac80211` (Linux
   `backports` plus over a hundred OpenWrt patches for airtime fairness, DFS, crash recovery, and
   mesh), and builds MediaTek drivers (`mt7915`, `mt7986`, `mt7996`, and WED offload) from
   `package/kernel/mt76`.

On split read-only SquashFS images
([0043](0043-the-kernel-and-the-system-live-in-separate-slots.md)), built-in Wi-Fi drivers also
probe before `dot1os-stage1` mounts SquashFS, forcing radio firmware back into the small kernel FIT
slot.

## Decision

- **Own `ispx-limited/dot1os-linux` (GPL-2.0) with one branch per chip.** Maintain a dedicated git
  repository forked from Linux LTS with a common base branch (`linux-6.12`, carrying OpenWrt's
  generic files and patches plus patched `dot1os/wifi/backports` and `dot1os/wifi/mt76` trees) and
  one branch per chip family (`chip/ipq40xx-6.12`, `chip/octeon-6.12`, `chip/virt-6.12`, and future
  chipsets such as `filogic`). This layout is designed for AI coding agents and security auditing:
  every line of C that compiles for a chip lives directly in git (no stacked `.patch` files),
  shared fixes land once on `linux-6.12` and propagate to chip branches with
  `git merge linux-6.12` (never rebase or force-push on shared branches), every previously pinned
  SHA stays permanently reachable for reproducible releases and GPL-2.0 source history, and a
  conflict on one chip never blocks a security update on another. A repeatable
  `scripts/sync-openwrt.sh` importer refreshes upstream releases on our schedule. `dot1os` stays
  Apache-2.0 and pins exact `dot1os-linux` tags and commit hashes in `image/chips/<chip>/chip.conf`.
- **Credit OpenWrt and preserve all original licenses.** `dot1os-linux` ships a top-level
  `README.md`, `NOTICE`, `dot1os/LICENSES/OPENWRT-COPYING`, `dot1os/LICENSES/OPENWRT-GPL-2.0`,
  `dot1os/PATCHES.txt` (every applied OpenWrt patch path relative to `openwrt/openwrt`), original
  Linux `COPYING`, `dot1os/wifi/backports/COPYING`, and `dot1os/wifi/mt76/LICENSE`, plus upstream
  URLs and license references in every import commit message.
- **Keep both repositories aligned on visibility.** `dot1os-linux` stays private while `dot1os` is
  private, and both become public together so contributors can build full images end to end and
  GPL-2.0 source obligations are always met.
- **Host git cache, zero tokens in Docker.** `image/kernel/fetch.sh` fetches the pinned commit on
  the host (or reads `DOT1OS_LINUX_DIR` for local kernel work), verifies the SHA, and passes a clean
  source archive into `docker build`. No GitHub credentials ever enter a container.
- **Signed-only kernel modules in `dm-verity` SquashFS.** Supersede the `No modules` clause of
  [0015](0015-the-kernel-is-openwrts-source-in-our-own-shape.md) with `CONFIG_MODULES=y`,
  `CONFIG_MODULE_UNLOAD=n`, `CONFIG_MODULE_SIG=y`, `CONFIG_MODULE_SIG_ALL=y`, and
  `CONFIG_MODULE_SIG_FORCE=y` (SHA-256). Each kernel build generates an ephemeral signing key, signs
  every `.ko`, and deletes the private key immediately before committing the image. Unsigned or
  tampered modules cannot load at runtime, verified by an automated test in `make image-test`.
- **Boot path built in, wireless stack as signed modules.** SoC, console, watchdog, flash/UBI/block,
  `squashfs`, `dm-verity`, Ethernet/DSA, and `nftables`/NAT/flowtable remain built into the kernel.
  The full OpenWrt wireless stack (`cfg80211`, `mac80211`, chip radio drivers, and `mac80211_hwsim`
  on `virt`) builds as signed `.ko` modules inside `/lib/modules` on the read-only SquashFS root.
  Radio firmware stays solely in SquashFS, keeping the kernel FIT small.
- **Native Rust module loader.** `dot1os-init` loads `/lib/modules/modules.order` in topological
  order via Linux `finit_module` with parameters parsed from `/proc/cmdline`, without bundling
  `kmod` or a shell.
- **Per-router `board.dts` overrides.** Model-specific device tree changes (such as flash partition
  splits and `chosen` properties) live in `image/routers/<model>/board.dts` using `#include` on the
  chip DTS. Shared build scripts carry zero model-specific branches.
- **Per-router firmware declarations.** `[[wifi.firmware]]` stays in `router.toml` pinned by
  SHA-256. Non-mainline calibration blobs (such as `ipq-wifi` `board-2.bin` files) belong in a
  separate firmware repository or release asset rather than inside `dot1os-linux` git history.
- **Chipset scope for 1.0.0.** Keep the chipset and board pipeline plug-and-play for contributors,
  and ship 1.0.0 with two to three deeply soak-tested reference chipsets.

The owner approved all decisions on 30 December 2026.

## Consequences

- `dot1os` builds no longer depend on OpenWrt's live repository or directory layout.
- All supported chipsets receive OpenWrt's tested `mac80211`, `ath*`, and `mt76` patches and newer
  wireless code, and our own kernel fixes live in ordinary git history.
- Because Wi-Fi drivers load as signed modules after `dm-verity` mounts SquashFS, early radio
  firmware leaves the stage-1 initramfs. On a real Linksys WHW03 V2, the kernel FIT dropped from
  3.88 MB to 3.10 MB (3,096,952 bytes of 6,291,456), and the zstd SquashFS plus `dm-verity` system
  image (with stripped signed `backports-6.18.67` and `ath10k` modules, 1.4 MB, plus two radios'
  firmware) is 3.75 MB (3,751,936 bytes of 33,554,432).
- `scripts/merge-linux-to-chips.sh` merges shared `linux-6.12` fixes into every chip branch without
  rewriting history, `scripts/check-kernel.sh` (run by `make lint`) detects any lagging chip branch
  or `chip.conf` pin (unless explicitly held with `KERNEL_HOLD_REASON`), and
  `make image-parts CHIPS=<chip>` avoids rebuilding untouched chips.
- Verified on real Linksys WHW03 V2 hardware (Slot 1, Slot 2 kept as rollback) on 30 December 2026:
  all six signed `backports-6.18.67` modules loaded at 3.89 s, both 2.4 GHz and 5 GHz radios and
  four SSIDs came up over USP TLS, boot proved good in 14.50 s, and a tampered `ath10k_pci.ko` was
  rejected by `CONFIG_MODULE_SIG_FORCE=y`.
- Kernel builds take an extra step to compile and sign out-of-tree `backports` modules, and
  `dot1os-init` gains a small `unsafe` wrapper around `finit_module`.
- `dot1os-linux` must be kept ready for public release alongside `dot1os` so public image builds
  work out of the box.

## Alternatives

- **Keep fetching OpenWrt directly during `docker build`.** Simpler short term, but breaks when
  upstream reorganizes folders or moves refs, and misses OpenWrt's out-of-tree Wi-Fi stack.
- **Vendor all OpenWrt patches inside `dot1os`.** Removes the second repository, but mixes hundreds
  of GPL-2.0 patch files into the Apache-2.0 repository and slows clones and rebasing.
- **Keep `CONFIG_MODULES=n` and merge `backports`/`mt76` into Linux in-tree.** Avoids module
  loading, but requires maintaining custom Kconfig/Makefile glue on every kernel bump and forces
  large Wi-Fi 6E/7 firmware into the kernel FIT slot for early built-in driver probes.
