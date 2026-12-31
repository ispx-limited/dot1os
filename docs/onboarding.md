# Onboarding a new chipset or router

This guide is the repeatable workflow for bringing a new chipset family, vendor, or router model onto dot1os. Any developer or AI tool should follow these steps in order before writing manager code or flashing hardware. For agents, the same workflow lives as a reusable skill in [`.agents/skills/onboard-hardware/SKILL.md`](../.agents/skills/onboard-hardware/SKILL.md).

## 1. Study the hardware and kernel reference first

dot1os builds Linux kernels, out-of-tree `mac80211` backports, wireless drivers, and device trees from [dot1os-linux](https://github.com/ispx-limited/dot1os-linux). It replaces the vendor userspace control plane with dot1os Rust managers.

Source SoC support in order of preference: mainline Linux first, OpenWrt as a reference when it already covers the board, and a vendor BSP or standalone GPL driver when neither does. Always confirm against the real board's UART boot log and read-only inspection (PCIe/USB IDs, switch/PHY, flash layout, and factory MAC cells), because hardware revisions often differ from wiki specs.

Before building or editing a manager for a new hardware class, check:

- **Kernel and DTS:** mainline or vendor/OpenWrt `.dts` and `.dtsi`, switch/PHY drivers, SPI-NOR/SPI-NAND bad-block management, and partition table. When adding or replacing a shared `.dtsi` under `arch/*/boot/dts/<vendor>/`, check that directory's `Makefile` so unrelated mainline `.dts` targets referencing removed or renamed labels do not break `dtbs`.
- **Image format and bootloader limits:** FIT compression (stock U-Boot builds often reject LZMA streams with an EOS marker and require `FIT_COMP=gzip`), legacy uncompressed uImage wrapping self-decompressing `vmlinuz.bin` plus appended DTB, load address, max kernel slot bytes, and sysupgrade layout.
- **Networking:** DSA conduits (a shared CPU port with `/sys/class/net/<port>/dsa` must be brought up before its user ports), VLAN-aware bridges, and PHY link modes.
- **Firewall offload:** `nftables` flowtables must list leaf Ethernet or DSA user ports (not bridge or VLAN parents) so both upload and download bind in hardware offload engines.
- **LEDs:** whether LEDs are PHY-driven or `gpio-leds` in DTS.

## 2. Back up and verify recovery before flashing

- Never write to a real router or restart it without explicit human approval.
- Take read-only backups of bootloader, environment, calibration, and factory partitions (`mtd0..`) and store them **outside git**. Never commit serial numbers, MAC addresses, credentials, or lab IPs.
- Verify the board's recovery path (TFTP, write-protected recovery flash, or 3.3 V UART) before the first flash write.
- Keep `mtd0..` bootloader partitions untouched. Write only the OS kernel and system volumes.

## 3. Boot the lightweight diagnostic image

Use `pack.sh` in `diag` mode to build an image with SSH, serial console, `/bin/diag-capture`, and `/bin/diag-leds` using the board's real chip, device tree, kernel, and radio firmware:

```sh
image/pack.sh <model> <settings-folder> <output-file> diag
```

`diag` mode requires `authorized_keys` in `<settings-folder>`, enables `DOT1OS_SSH=yes`, `DOT1OS_CONSOLE=yes`, and `DOT1OS_LOCAL_USP=yes` automatically, and adds `/bin/diag-capture` and `/bin/diag-leds` without adding anything to production images. Every image also includes `/bin/dot1oscli` (a symlink to `/init`) exposing `get`, `instances`, `set`, `add`, `del`, `operate`, `events`, `parts`, `slot`, `leds probe`, `capture`, and `netconsole` over `/run/dot1os/local.sock`.

When diagnosing a kernel panic, hardware offload table, or driver fault without a UART cable, temporarily append `image/kernel/diag.config` (`CONFIG_NETCONSOLE=y`, `CONFIG_NETCONSOLE_DYNAMIC=y`, `CONFIG_CONFIGFS_FS=y`, `CONFIG_DEBUG_FS=y`) to `image/chips/<chip>/kernel.config`, rebuild with `make image-parts CHIPS=<chip>`, stream UDP `netconsole` logs to the bench host, and revert `kernel.config` before opening a PR.

Once the board boots, capture its full hardware state in one command:

```sh
ssh root@<router> /bin/diag-capture > board-capture.txt
```

`/bin/diag-capture` records DT model and compatible strings, `mtd`/`ubi` layout and free eraseblocks, `/init parts`, all network interfaces (DSA flags, `lower_*`/`upper_*`, PHY links), wireless PHYs and loaded modules, LEDs, thermal zones, watchdog status, conntrack offload flags, debugfs PPE bind entries (when mounted), interrupts, processes, `dmesg`, and `pstore`.

Use the `[ports]`, `[radios]`, and `[leds]` sections from `/init parts` to create `image/routers/<model>/router.toml`. To map each sysfs LED name to its physical icon on the case, run `/bin/diag-leds` (turns all LEDs off, lights one at a time, prompts for its label and optional default trigger, restores saved states on exit, and prints a `[leds]` block; pass `--auto 3` to walk automatically):

```sh
ssh -t root@<router> /bin/diag-leds
```

Then verify the model file with:

```sh
python3 image/model.py image/routers/<model> --check
```

## 4. Check known bring-up pitfalls

- **`DOT1OS_SSH=yes` mismatch:** if `first.json` defines `Device.SSH.Server.` rows without `DOT1OS_SSH=yes`, `Store::first()` waits forever for the `ssh` manager. `pack.sh` rejects this mismatch.
- **`reboot -f` under `/init`:** BusyBox `reboot` without `-f` does not trigger a reset under dot1os `/init`. Use `reboot -f` during bench testing.
- **`/tmp` is mounted `noexec`:** if you need to run a one-off helper binary during bring-up, mount a small executable `tmpfs` directory first.
- **Minimal BusyBox:** only the applets listed in `image/tools/busybox.config` are present (no `tar`, `chmod`, `tr`, `uname`, `lsmod`, `nft`, or fractional `sleep`).
- **Leftover OpenWrt `rootfs_data`:** migrating from OpenWrt can leave `avail_eraseblocks = 0` on `ubi0`. dot1os does not mount `rootfs_data`; remove it before atomic `UBI_IOCRNVOL` staging.
- **Stock U-Boot FIT compression:** if stock U-Boot hangs immediately after loading the FIT image, test `FIT_COMP=gzip` in `image/chips/<chip>/chip.conf`.
- **No-FPU MIPS cores (`CONFIG_MIPS_FP_SUPPORT=y`):** Rust `mips-unknown-linux-gnu` and `mipsel-unknown-linux-gnu` hard-float (`FPXX`) userland binaries emit floating-point instructions, so kernels for no-FPU CPUs such as MIPS 1004Kc must enable `CONFIG_MIPS_FP_SUPPORT=y` or PID 1 exits with `SIGILL` at boot.
- **Firmware symlinks and load paths:** copy firmware blobs into `dot1os-linux` with `cp -L` (dereferencing symlinks so `git archive` packages real binaries), and set `MT76_FIRMWARE_DIR="."` in `chip.conf` when a driver requests blobs directly under `/lib/firmware/` instead of `/lib/firmware/mediatek/`. `image/kernel/Dockerfile` verifies every staged firmware file against module `.modinfo` `firmware=` entries.
- **Endian-aware architecture checks:** when adding a new CPU endianness (such as `mipsel`), gate `AUDIT_ARCH` in `crates/jail/src/seccomp.rs` and platform arch names in `crates/apps/src/registry.rs` on both `target_arch` and `target_endian`.
- **Legacy U-Boot `vmlinuz.bin` load address:** do not assume `0x80001000` for self-decompressing MIPS `vmlinuz.bin`. `image/pack.sh` extracts the real ELF entry point from `vmlinuz` so the compressed payload sits above the decompressed kernel and below the relocated bootloader.
- **TFTP bench host drops IP on reboot:** bare `ip addr` gets wiped by NetworkManager whenever a router reboots and drops Ethernet link. Use `.agents/skills/onboard-hardware/scripts/tftp-bench.sh` (`nmcli` with `ipv4.gateway ""` and `ipv4.never-default yes`, plus `dnsmasq --port=0 --enable-tftp --bind-dynamic`).
- **Blank factory WAN MAC cells:** inspect every MAC offset referenced by the device tree (LAN, WAN, and radios). A blank (all `0xff`) WAN cell causes the kernel to generate a random MAC every reboot, breaking IPoE/DHCP lease stability.
- **Secondary PCIe PERST# reset GPIO and pinmux:** if a secondary PCIe endpoint keeps a non-zero `BAR 0` across reboot in the kernel boot log while the primary slot resets to `0x00000000`, its `PERST#` GPIO is likely missing from `reset-gpios` or not muxed to `gpio`. On dual-radio boards this can let firmware download succeed while every response-waiting MCU command times out. Check `/sys/kernel/debug/gpio` and `pinmux-pins` (for example, `gpio 8` shared with `uart3` on MT7621).

## 5. Verify throughput and hardware offload

Measure wired NAT and firewall forwarding with `iperf3` across 1-stream upload, 1-stream download, 8-stream upload, 8-stream download, and 8-stream bidirectional runs while sampling `/proc/stat`, `/proc/interrupts`, and `/proc/net/nf_conntrack`.

Confirm:

- Both directions mark flows `[HW_OFFLOAD]` (when supported) or fall back cleanly to software flowtables.
- When `debugfs` is enabled on hardware-offload chips, both ingress PPE directions populate bind entries, router CPU stays low, and Ethernet IRQs drop sharply once flows bind.
- When WAN and LAN links are 2.5G or faster, test with enough clients to saturate the link and note any link-speed cap honestly.

### Wi-Fi smoke check and dataplane latency

Before starting Mesh or extended soak work on a board, run a quick wireless check:

- Verify both radios register with the expected regulatory domain and country TX power limits (in UK/ETSI `GB`, UNII-1 channels 36 to 48 allow 200 mW while SRD channels 149 to 165 are capped at 25 mW).
- Join one 2.4 GHz and one 5 GHz SSID, run a speed test, and check `/sys/class/net/<iface>/statistics/*_dropped` plus loaded ping and jitter.
- Inspect `/proc/interrupts` and `/sys/class/net/*/queues/rx-*/rps_cpus`: confirm Ethernet and Wi-Fi hardware IRQs do not all pile onto CPU 0, and verify `rps_cpus` on dynamically created `wifi*` interfaces as well as boot-time Ethernet ports.

## 6. Verify control-plane traffic is never starved

Saturated forwarding must never starve SSH, local DNS, web/UI endpoints, or TR-369 USP management sessions. Run `scripts/check-control-plane.sh` concurrently with an `iperf3` upload, download, and bidirectional load:

```sh
scripts/check-control-plane.sh --host 192.168.1.1 --dns-name example.test --tcp-port <broker-ip>:<port>
```

The script samples ICMP RTT, UDP/53 DNS latency, SSH round-trip time, and optional TCP endpoints (such as the USP broker), printing median and worst-case latency and failing if any probe drops or exceeds its threshold.

If control-plane probes stall or spike under load, fix the root cause rather than raising timeouts:

- Confirm forwarding is actually offloaded in both directions (un-offloaded download traffic saturating a single CPU core is the most common cause of SSH/DNS/USP starvation).
- Confirm interrupts and threaded NAPI are not pinning a single core while user-space managers wait.
- Confirm no manager blocks its event loop on network I/O ([architecture.md](architecture.md)).

## 7. Close out cleanly

1. Revert any temporary `image/kernel/diag.config` flags from `image/chips/<chip>/kernel.config`.
2. Rebuild and flash the clean production image (no `netconsole`, no `debugfs`, no temporary diagnostic files on flash or host).
3. Re-run `iperf3` throughput and `scripts/check-control-plane.sh` on the clean production image.
4. Record measured numbers and honest gaps in [goals.md](goals.md#measured) and [routers.md](routers.md).
5. Run `make lint test`, `make arm` (plus `make arm64` for 64-bit ARM chips), `make image-test`, and `make labs` before opening the PR.

## Planned build improvements

Three follow-up improvements were identified during the `mt7621` bring-up to keep onboarding source-agnostic and fast as more chipsets arrive:

1. **Parameterized cross-build target in `Makefile`:** replace repeated per-architecture Docker build blocks (`mips`, `mips32`, `mips32el`) with one target parameterized from `chip.conf` so new architectures add config instead of duplicated rules.
2. **Fast single-DTB preflight check:** compile only the target board's `.dtb` (`make <board>.dtb`) before starting a full `make image-parts` Docker kernel build so `.dtsi` label mismatches fail in seconds rather than minutes.
3. **Vendor-neutral firmware staging in `image/kernel/Dockerfile`:** generalize `MT76_FIRMWARE` and `MT76_FIRMWARE_DIR` to `CHIP_FIRMWARE` and `CHIP_FIRMWARE_DIR` so non-`mt76` and vendor-BSP wireless drivers use the same staging and `.modinfo` verification path.
