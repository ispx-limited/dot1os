---
name: onboard-hardware
description: >-
  Use when onboarding a new chipset, vendor board, or router to dot1os: UART
  capture, kernel branch, router.toml, RAM TFTP boot, and USP check-in.
license: Apache-2.0
metadata:
  author: ISPX LIMITED
  version: "0.1.0"
  tags:
    - dot1os
    - hardware
    - onboarding
    - kernel
    - u-boot
    - tftp
---

# Onboarding Hardware to dot1os

## Purpose

This skill defines the repeatable, source-agnostic workflow for bringing a new
chipset family, vendor board, or router model onto dot1os. Prefer mainline
Linux first, use OpenWrt as a reference when it already covers the board, and
fall back to a vendor BSP or standalone GPL driver when neither does.

Always read [docs/onboarding.md](../../../docs/onboarding.md) for current
repository details. Never write to flash or reboot a real router without
explicit human approval for that step.

## Prerequisites

- 3.3 V USB-to-UART serial adapter connected to `GND`, `TX`, and `RX` only
  (leave `VCC` disconnected; power the board from its own DC supply).
- Bench host on the board's LAN segment with `nmcli` and `dnsmasq` for
  RAM-only TFTP booting (and root privileges only for binding UDP port 69 and
  configuring the temporary interface profile).
- Local checkout of `dot1os-linux` (referenced via `DOT1OS_LINUX_DIR`).
- Docker and Rust toolchain for building kernel parts and cross-compiled
  binaries.

## Instructions

Follow these seven stages in order.

### 1. Capture hardware truth over serial (read-only)

Start from the real board, not wiki specs, because hardware revisions often
change wireless chips, flash layout, or bootloaders.

1. Match the board's baud rate (commonly `115200` or `57600`, `8N1`, no flow
   control).
2. Open the serial port read-only and unbuffered **before** applying power so
   you capture byte 0 of BootROM and the bootloader without sending stray
   bytes.
3. Record SoC revision, CPU ISA, endianness, core/thread count, FPU support,
   RAM size, flash type/size, MTD or UBI layout, bootloader menu/CLI options,
   TFTP load address, PCIe/USB wireless IDs, Ethernet/switch drivers, and
   console tty.
4. If the stock console opens a shell, run read-only inspection only:
   `uname -a`, `/proc/mtd`, `/proc/cpuinfo`, `/proc/device-tree/model`,
   `/sys/bus/pci/devices/*` IDs, `/sys/class/leds`, `/sys/kernel/debug/gpio`,
   interface listing, switch port dump, `iw list`, `/lib/firmware`, and
   `fw_printenv`.

### 2. Back up protected partitions outside git

1. Back up bootloader, environment, and factory/calibration partitions
   (`mtd0..`) read-only to a directory **outside git**.
2. Verify byte sizes and checksums (`md5sum` or `sha256sum`) match the board
   bit-for-bit.
3. Inspect every MAC address cell referenced by the device tree (LAN, WAN, and
   each radio). A blank (all `0xff`) WAN MAC cell causes Linux to generate a
   random address on every reboot, breaking IPoE/DHCP lease stability. Record
   any missing cell so it can be derived deterministically.
4. Confirm a working recovery path (RAM-only TFTP boot, protected recovery
   partition, or serial loader) before planning any flash write.

Never commit serial numbers, MAC addresses, credentials, calibration dumps, or
lab IP addresses to git.

### 3. Build the kernel branch in `dot1os-linux`

Create `chip/<chip>-6.12` from `linux-6.12`:

1. Source SoC support in order: mainline Linux 6.12 first, OpenWrt target
   patches/`.dtsi`/`.dts`/`config-6.12` second, or vendor BSP/standalone
   driver last.
2. When adding or replacing a shared `.dtsi` under `arch/*/boot/dts/<vendor>/`,
   check that directory's `Makefile`. Unrelated mainline board `.dts` files may
   reference labels changed or removed by the new `.dtsi`; prune or isolate
   them in `Makefile` so `dtbs` builds cleanly.
3. Record every applied external patch and file in `dot1os/PATCHES.txt`.
4. Copy out-of-tree firmware blobs as regular files (`cp -L` to dereference
   symlinks so `git archive` packages real binaries).
5. Enable required config options: `CONFIG_MIPS_FP_SUPPORT=y` on FPU-less MIPS
   1004Kc cores, `CONFIG_NVMEM=y` and `CONFIG_NVMEM_LAYOUTS=y` for fixed-layout
   calibration cells, DSA/switch/PHY drivers, `CONFIG_LEDS_GPIO`, watchdog,
   `CONFIG_NETFILTER_EGRESS=y`, `CONFIG_NF_FLOW_TABLE=y`, and
   `CONFIG_NFT_FLOW_OFFLOAD=y`.
6. For legacy bootloaders with small LZMA buffers or no FIT support, use
   self-decompressing `vmlinuz.bin` plus appended DTB wrapped in an
   uncompressed legacy uImage.

### 4. Add architecture and board config in `dot1os`

Work in a dedicated git worktree branched from `origin/main`.

1. For a new CPU architecture or endianness, update:
   - `crates/jail/src/seccomp.rs` (`AUDIT_ARCH` gated on both `target_arch`
     and `target_endian`).
   - `crates/apps/src/registry.rs` (OCI platform arch name).
   - `image/kernel/Dockerfile`, `image/tools/Dockerfile`,
     `image/program/Dockerfile`, and `Makefile` (cross compiler, static C
     wrapper, `libatomic` where required, and build target).
2. Add `image/chips/<chip>/` with `chip.conf` (`KERNEL_REF`, 40-char
   `KERNEL_COMMIT`, `ARCH`, `TOOLS_ARCH`, `CROSS`, `KERNEL`, `RUST`,
   optional `RUST_BUILD_STD` / `RUST_LINK_ATOMIC` / `RUST_TEST_LIB`, `WIFI`,
   `MT76`, `CHIP_FIRMWARE`, `CHIP_FIRMWARE_SRC`, and `CHIP_FIRMWARE_DIR` set
   to `.` if a driver loads directly from `/lib/firmware/`), `kernel.config`,
   and `wifi.config`.
3. Add a provisional `image/routers/<model>/router.toml` matching the board's
   `[image]` format (`fit`, `trx`, or `uimage`). Omit `[flash]` until RAM boot
   is verified.
4. Validate with `python3 image/model.py image/routers/<model> --check` and
   preflight the board DTS with `DOT1OS_LINUX_DIR=<path> make check-dtb MODEL=<model>`.
5. Build with `DOT1OS_LINUX_DIR=<path> make image-parts CHIPS=<chip>`.
   `image/kernel/stage-firmware.py` checks that every staged firmware file is
   regular, non-empty, and matches a `firmware=` entry in module `.modinfo`.
6. Build `dot1os` and `dot1os-stage1` with `make program CHIP=<chip>`, then
   pack a `diag` image with `image/pack.sh`. Verify load and entry addresses
   with `mkimage -l`; for MIPS `vmlinuz.bin`, `pack.sh` extracts the real ELF
   entry point from `vmlinuz` rather than guessing a fixed address.

### 5. Boot the `diag` image in RAM only

Always validate in RAM first with zero flash writes and no `saveenv`.

1. Start the bench TFTP server using `scripts/tftp-bench.sh` (see the Scripts
   table below).
2. Obtain human approval before rebooting the board. Under dot1os `/init`, run
   `reboot -f`.
3. Interrupt the bootloader into its CLI, configure temporary `ipaddr` and
   `serverip` without saving, run `tftpboot <ram-addr> <filename>`, and run
   `bootm <ram-addr>`.
4. Capture the full boot log. Once booted, stop `dnsmasq` with
   `scripts/tftp-bench.sh stop --keep-ip` (or omit `--keep-ip` to restore the
   prior NetworkManager profile and remove the staging directory).

### 6. Inspect live hardware and verify USP

1. Run `/init parts` and `/bin/diag-capture` over SSH or the `diag` serial
   console and save output outside git.
2. Lock the exact `[ports]`, `[radios]`, and `[leds]` paths in
   `image/routers/<model>/router.toml` and re-run `image/model.py --check`.
3. Verify DSA conduit (`dsa=yes`) and user ports, signed wireless modules under
   `CONFIG_MODULE_SIG_FORCE=y`, firmware initialization with zero MCU timeouts,
   idle `MemAvailable`, WAN DHCP plus USP controller check-in, and WAN MAC
   persistence across reboots.

### 7. Document and run checks

1. Add `docs/routers/<model>.md` with measured image sizes, boot time, free
   RAM, verified ports/radios/LEDs, throughput (if measured), and honest gaps.
2. Add the row to `docs/routers.md` and fold any new generic pitfalls into
   `docs/onboarding.md`.
3. Run `make docs`, `make lint`, and `make test`.
4. Run `make image-gone` before removing the worktree.

## Scripts

| Script | Purpose | Key flags |
|---|---|---|
| [scripts/tftp-bench.sh](scripts/tftp-bench.sh) | Stage a boot image, configure a NetworkManager Ethernet profile without hijacking the default route, run TFTP-only `dnsmasq --port=0 --bind-dynamic`, and restore settings on stop | `start --iface <dev> --nm-con <profile> --server-cidr <ip/prefix> --image <path> --filename <name>`, `status`, `stop [--keep-ip]` |

## Examples

Validate a model file and pack a RAM-bootable `diag` image:

```sh
python3 image/model.py image/routers/<model> --check
DOT1OS_LINUX_DIR=../dot1os-linux make check-dtb MODEL=<model>
DOT1OS_LINUX_DIR=../dot1os-linux make image-parts CHIPS=<chip>
make program CHIP=<chip>
image/pack.sh <model> <settings-folder> <output-file> diag
```

Run the bench TFTP server for a RAM-only boot and clean up afterward:

```sh
sudo .agents/skills/onboard-hardware/scripts/tftp-bench.sh start \
  --iface <usb-eth-dev> \
  --nm-con "<NetworkManager profile>" \
  --server-cidr <server-ip>/24 \
  --image <diag-image> \
  --filename <boot-filename>
sudo .agents/skills/onboard-hardware/scripts/tftp-bench.sh status
sudo .agents/skills/onboard-hardware/scripts/tftp-bench.sh stop
```

Boot from the bootloader CLI without saving environment variables:

```sh
setenv ipaddr <board-ip>; setenv serverip <server-ip>
tftpboot <ram-addr> <boot-filename>
bootm <ram-addr>
```

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `dtbs` fails on unrelated board `.dts` | Replaced shared `.dtsi` removed or renamed a label | Update `arch/*/boot/dts/<vendor>/Makefile` to build only compatible targets |
| Module fails to load firmware silently | Symlink copied into git or wrong `/lib/firmware` subdir | Copy with `cp -L`, set `CHIP_FIRMWARE_DIR`, rely on `image/kernel/stage-firmware.py` `.modinfo` check |
| Static `mipsel` binary panics in seccomp | `AUDIT_ARCH` hardcoded to big-endian MIPS | Gate `AUDIT_ARCH` on both `target_arch` and `target_endian` |
| U-Boot hangs right after jumping to kernel | Wrong `vmlinuz.bin` load/entry address | Read entry point from `vmlinuz` ELF instead of assuming `0x80001000` |
| Bench host loses TFTP IP on router reboot | Bare `ip addr` wiped by NetworkManager on link flap | Use `scripts/tftp-bench.sh` (`nmcli` + `dnsmasq --bind-dynamic`) |
| `dnsmasq` fails to bind port 53 | Collision with `systemd-resolved` | Pass `--port=0` to disable DNS |
| Board gets a new WAN MAC every reboot | Factory EEPROM offset for WAN is blank (all `0xff`) | Document it and derive a stable MAC from the populated base MAC |
| Radio logs `MCU message ... timed out` | Missing secondary PCIe `reset-gpios`/pinmux, or firmware/EEPROM quirk | Check if `BAR 0` stayed non-zero at boot and inspect `debugfs` `gpio` and `pinmux-pins` (for example, `gpio 8` on `uart3` for MT7621 slot 1); compare firmware build only after confirming hardware reset |
| `reboot` hangs under dot1os `/init` | BusyBox `reboot` without `-f` waits for sysvinit | Use `reboot -f` on bench tests |

## Limitations

- `scripts/tftp-bench.sh` assumes Linux with NetworkManager (`nmcli`) and
  `dnsmasq`; other host setups require equivalent static IP and TFTP-only
  server configuration.
- This workflow covers RAM-only validation and initial board bring-up.
  Dual-slot flashing and OTA rollback must follow the recovery proof steps in
  `docs/plan.md`.
- Hardware throughput, PPE/WED offload, and long-term thermal/soak testing are
  separate verification steps after initial bring-up.
