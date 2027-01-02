# Routers

Supported chipsets and hardware models that dot1os has booted on. A router appears here once dot1os has started on it.

## Chipsets

| Chip | Arch | Ethernet | Offload | Wi-Fi | Dual-slot | Remaining work |
|---|---|---|---|---|---|---|
| `ipq40xx` | 32-bit ARM | IPQ4019 EDMA (4 queues) | Software flowtable | `ath10k` (3 radios, signed) | Yes (UBI) | IPv6 PD, PPPoE |
| `filogic` | 64-bit ARM | MTK GMAC and MT7531 DSA | HW PPE + WED v2 (Wi-Fi) | `mt7915e` Wi-Fi 6 (signed) | No (single slot) | 2.5G multi-client |
| `econet` | 32-bit BE MIPS | `econet_eth` and MT7530 DSA | HW PPE (IPv4 HNAPT) | `mt7915e` Wi-Fi 6 (signed) | Yes (`reservearea` `eb5:4095:01`) | IPv6 HW offload (64B slot limit), Wi-Fi WED |
| `mt7621` | 32-bit LE MIPS | `mtk_soc_eth` and MT7530 DSA | HW PPE (bidirectional) | `mt76x2e` dual-radio Wi-Fi 5 (signed) | No (RAM boot only) | Multi-client Wi-Fi soak, optional persistent flash |
| `octeon` | 64-bit BE MIPS | Cavium Octeon GMAC | None (bench only) | None | No | Bench regression guard only |

## Routers

| Router | Chip | Boot | Idle RAM | NAT 8-stream (up / down) | Offload | Details |
|---|---|---|---|---|---|---|
| [Cudy WR3000H v1](routers/cudy-wr3000h-v1.md) | `filogic` | 5.74 s | 24.8% (181.7 MB free; 124 to 130 MiB free with WED) | 940 / 938 Mbps | HW PPE + WED v2 | 1.81 Gbps bidir wired; Wi-Fi CPU down 45 to 58% with WED |
| [Zyxel DX3301-T0](routers/zyxel-dx3301-t0.md) | `econet` | 29.5 s (with bootloader, 12.25 s kernel to proven) | 18.6% (199.1 MiB free) | 937 / 925 Mbps | HW PPE (8.2 to 8.7% CPU) | 1.73 Gbps bidir, signed OTA + QoS bypass verified |
| [SamKnows SK-WB8](routers/samknows-sk-wb8.md) | `mt7621` | RAM TFTP boot | 41.1% (69.3 MiB free, initramfs) | 939 / 936 Mbps | HW PPE (3.1% CPU) | 1.46 Gbps bidir, 350/108 Mbps 5 GHz, 54/37 Mbps 2.4 GHz |
| [Linksys WHW03 V2](routers/linksys-whw03v2.md) | `ipq40xx` | 8.5 to 9.8 s | 48 to 85 MB / 507 MB | 923 / 922 Mbps | Software | Legacy Wi-Fi 5 regression guard |
| [Ubiquiti UniFi Security Gateway](routers/ubiquiti-usg.md) | `octeon` | 8.6 s | 18 MB | - | None | Bench only |

It also runs [in a container](containers.md), for labs. Targets and emulated router benchmarks are on [the goals page](goals.md#measured).

## Make an image

```bash
make image-parts
make arm
image/pack.sh <model> <settings folder> <output file>
```

The model is a [folder](#describe-a-model), by its path, or by its name if it is in `image/routers`. The settings folder is for one gateway or
one lab. It holds `dot1os.conf`, with lines of `NAME=value` from [the reference](reference.md#settings). It may hold `authority.pem`, with the certificates of those who
may vouch for your broker, if it is not one of the public ones. It may hold a `router.toml` with
what is different from the model, such as the country, `password`, for the broker, and `authorized_keys`, which adds
SSH and a shell. Use `make program CHIP=<chip>` to build `dot1os` (and `dot1os-stage1`) for any chip configured in `image/chips/<chip>/chip.conf`, or the shorthand targets `make arm`, `make arm64`, `make mips`, `make mips32`, and `make mips32el`. Run `make check-dtb MODEL=<model>` to preflight a board DTS before rebuilding a kernel. Models using `trx = "be"` (such as `zyxel-dx3301-t0`) pack a split `tclinux.trx` image with `image/trx.py` and `mtd:` root backing in `dot1os-stage1`. Models using `uimage = "none"` (such as `samknows-sk-wb8`) wrap a self-decompressing `vmlinuz.bin` plus appended DTB in a legacy uncompressed U-Boot uImage.

Read [how not to break it](plan.md#it-must-not-be-bricked) before you write an image to a router, and [proving the way back](plan.md#proving-the-way-back) on any new dual-slot board. After the first install, a dual-slot router takes a new image from dot1os itself:

```bash
ssh root@<router> "cat > /tmp/image" < <output file>
ssh root@<router> "/init slot write /tmp/image && reboot -f"
```

## Describe a model

A model is a folder with one file, `router.toml`. The folder can be anywhere, so a maker keeps it in a repository of its own.

```toml
[router]
maker = "Somebody"          # A controller sees these two, as Manufacturer and ModelName
model = "Router 5"
chip = "ipq40xx"            # A folder in image/chips
device_tree = "qcom/some-router"
memory_mb = 512
country = "GB"              # If it is sold in one country. Without one the radios stay off

[ports]                     # The number in the data model, what is printed beside it, and where it is
1 = { label = "LAN", at = "c000000.switch-p4" }
5 = { label = "WAN", at = "c000000.switch-p5" }

[radios]
2 = { at = "a000000.wifi" }
5 = { at = "a800000.wifi", AutoChannelEnable = false, Channel = 36 }

[start]                     # What a new router starts with, in the names of TR-181
"IP.Interface.1" = { Alias = "internet", LowerLayers = "Ethernet.Interface.5" }
"DHCPv4.Client.1" = { Interface = "IP.Interface.1" }

[image]
most_bytes = 6291456
```

**PPPoE in the place of DHCP** is these lines, here on VLAN 101 of the socket with number 2. In a `router.toml` of the settings folder they are for one
gateway, and are laid over those of the model:

```toml
[start]
"Ethernet.VLANTermination.1" = { LowerLayers = "Ethernet.Interface.2", VLANID = 101 }
"PPP.Interface.1" = { LowerLayers = "Ethernet.VLANTermination.1", Username = "me@isp", Password = "secret" }
"IP.Interface.1" = { Alias = "internet", LowerLayers = "PPP.Interface.1" }
```

**IPv6** takes three rows: a client towards the provider, and for each network at home that it is a router there and answers over DHCPv6. The
models here have them.

```toml
"DHCPv6.Client.1" = { Interface = "IP.Interface.1" }
"RouterAdvertisement.InterfaceSetting.1" = { Interface = "IP.Interface.2" }
"DHCPv6.Server.Pool.1" = { Interface = "IP.Interface.2" }
```

**The time** comes from the servers that the provider names over DHCP. For a provider that names none, this names some:

```toml
"Time.Client.1" = { Servers = "ntp1.example,ntp2.example,ntp3.example", "X_ISPX-CO_AfterDHCP" = true }
```

**Who can log in over SSH** is in rows of `SSH.Server`, in an image that has SSH. It takes keys only. Without a row of your own it is the network called `home`, and nobody else: not the provider's side, not
guests, and not the internet over IPv6. This opens it for the office of a lab as well, in the `router.toml` of its settings folder:

```toml
[start."SSH.Server.2"]
Alias = "office"
Enable = true
AllowRootLogin = true                       # There is no other login
Interface = "IP.Interface.1"                # Nothing is every network
IPv4AllowedSourcePrefix = ["192.0.2.0/24"]  # Or AllowAllIPv4 = true
```

A controller can change it while the gateway runs, and `Device.SSH.Enable` turns all of it off. A row that lets nobody in, or that makes no sense, has the status `Error_Misconfigured`. `SSH.Server.1` is the one for
the home, and a model or a settings folder can say something else there.

**To begin one**, follow [the onboarding guide](onboarding.md): pack a diagnostic image with `image/pack.sh <model> <settings folder> <output file> diag`, boot it on the board, and run `/bin/diag-capture` (which includes `/init parts`). It writes `[ports]` and `[radios]` for you, and you put in the labels. The models in `image/routers` show the other sections: `[flash]` for a router that has two systems, and `[emulator]`.

**It is checked when an image is made.** Whatever is wrong is said with its line, such as a name that the data model does not
have, a value that does not fit, or a row that stands on one that is not there. To check without making an image:

```bash
python3 image/model.py <model> --check
```

**What is the same for all your gateways**, whatever their model, is in a profile. [How a provider ships its own defaults](profile.md)

**Limits for periodic telemetry** (`Device.BulkData.`) may be set per model or per profile:

```toml
[bulkdata]
max_profiles = 8                # -1 for unbounded
max_parameter_references = 128  # includes wildcard and partial-path expansion; -1 for unbounded
min_reporting_interval = 10     # seconds; 0 for no minimum
```

**About the numbers**

- They are the same on every unit and after every restart, and may have gaps.
- They say nothing. Which band a radio is in, and two may share one, is in `OperatingFrequencyBand`. Which part it is, is in
  `Alias`, which is made from the label. **A controller should not read anything into a number.**
- A part that the model does not know gets the lowest number that is free, and never one that the model keeps for another.
- A part of the model that is not there has the status `NotPresent`.
- A number that was given stays, also when a later model has another.

**Firmware for radios** is a list, with one of these for each file:

```toml
[[wifi.firmware]]
file = "maker/radio.bin"                # Where Linux looks for it, in /lib/firmware
from = "https://example.com/radio.bin"  # Or a file beside router.toml
sha256 = "..."                          # Another file than this one is refused
```

It is fetched once, and kept in `~/.cache/dot1os`. A file for ath10k radios has the data of hundreds of boards, and `board` keeps
that of one.

**Who made it** is in `[router]`. `maker` and `model` have to be there. `class`, `hardware` and `oui` can be, for the product
class, the hardware version and the maker's six hexadecimal digits. Without a class it is the model. A line in `dot1os.conf` takes the place of any of them.

**What the factory wrote about each unit** is read when the router starts, if it is lines of `NAME=value`. Two lines in `[flash]` say where the serial number is:

```toml
factory = "devinfo"               # The part of the flash
factory_serial = "serial_number"  # What it is called there
```

Nothing else in there is kept, because there are often passwords beside it. The addresses of the sockets and radios come from the kernel, whose device tree says where they are. A
`DOT1OS_SERIAL` in the settings folder takes the place of the serial number. If there is none to be read, the router starts, says so on its console, and is number 0.

**Where the read-only system, apps, and saved data live** is also configured in `[flash]`:

```toml
system = "ubi:system"      # UBI static volumes (system-1, system-2) or block:<slot1>,<slot2> (decision 0043)
apps = "ubi:apps"          # UBI static volumes on this MTD partition (or a folder path on containers)
erase_cycles = 100000      # Rated erase cycles, used to derive the daily flash write budget
```

When `system` is set, `pack.sh` builds a split image: a small kernel FIT (with `dot1os-stage1` and the `dm-verity` root hash) and a zstd SquashFS plus `dm-verity` hash tree capped by `[image]` `most_system_bytes` (default 32 MiB). Wireless drivers and radio firmware live in the read-only SquashFS root as signed `.ko` modules and load after `dm-verity` mounts SquashFS, keeping the kernel FIT small. Model-specific device tree edits live in `image/routers/<model>/board.dts` using `#include` on the chip DTS, and `CONFIG_CMDLINE_FORCE=y` prevents stock bootloader arguments from auto-attaching unrelated flash partitions.

Kernel sources come from [`ispx-limited/dot1os-linux`](https://github.com/ispx-limited/dot1os-linux) (GPL-2.0), which credits and preserves original licenses from [Linux](https://kernel.org/), [OpenWrt](https://openwrt.org/) ([`openwrt/openwrt`](https://github.com/openwrt/openwrt)), OpenWrt [`backports`](https://github.com/openwrt/backports), and [`mt76`](https://github.com/openwrt/mt76). `image/kernel/fetch.sh` fetches the pinned commit on the host into `~/.cache/dot1os-linux` (or reads `DOT1OS_LINUX_DIR` for a local checkout) and exports a `linux.tar.zst` archive into `docker build`, so no credentials ever enter a container. For fast single-chip kernel iteration, run `make image-parts CHIPS=<chip>`. Use `scripts/sync-openwrt.sh` to import updated upstream releases and record every applied OpenWrt patch in `dot1os/PATCHES.txt`. Shared fixes land on `linux-6.12` and propagate to each `chip/<chip>-6.12` branch with `scripts/merge-linux-to-chips.sh` (`git merge linux-6.12`, never rebase or force-push on shared branches). `make lint` runs `scripts/check-kernel.sh` to fail if any chip branch or `chip.conf` pin lags behind `linux-6.12`.

**What a radio can do is not in the file**, because the radio says it. Any setting of a socket or a radio can be beside `at`, in the
names of TR-181.

## Add one

A router with a chip that is already in `image/chips` needs a [model](#describe-a-model), a measurement of its speed, and a start on real hardware.

Second-model onboarding summary (`cudy-wr3000h-v1`, `filogic`, 64-bit ARM):

- **Time taken:** 49 minutes 42 seconds from zero `aarch64` support to green build, tests, images, and labs; 1 hour 50 minutes total including retail unlock, read-only MTD backup, TFTP recovery, and live boot.
- **Generalized changes outside its own folders:** `make arm64` and `image/build-program.sh` (`make program CHIP=<chip>`), `NFT_FLOWTABLE_HW_OFFLOAD` with bridge/VLAN-to-DSA leaf-port expansion, split UBI single-slot atomic OTA staging and swap, `Device.LEDs.`, `dot1os-linux` `chip/<chip>-6.12` branches, and `image/pack.sh` clearing `SINGLE_SLOT` and `UIMAGE` in emulated mode.
- **What the docs previously missed (now added):** [onboarding.md](onboarding.md) documents OpenWrt reference checks, `diag` images, `/bin/diag-capture`, `make check-dtb MODEL=<model>`, and `scripts/check-control-plane.sh`.

For upcoming FTTx reference hardware, the `aarch64` build plan, and the low-cost test kit, see [hardware.md](hardware.md).
