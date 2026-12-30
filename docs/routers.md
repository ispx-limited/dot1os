# Routers

What dot1os runs on, and what works there. A router is on this page once dot1os has started on it.

| Router | For | Works | Missing or not tried |
|---|---|---|---|
| Linksys WHW03 V2, a Velop | Homes, once 1.0.0 is out | Both ports, several networks on VLANs, NAT, the firewall, IPv6 for the gateway itself, Wi-Fi on all three radios (2.4 GHz and both 5 GHz radios), a channel chosen by the neighbours, moving devices to the better radio, undoing a change that cuts it off, and the way back to the last system that worked | IPv6 for the home, and PPPoE |
| Cudy WR3000H v1 | 64-bit ARM and 2.5G FTTx | Start in 5.74 s over gzip FIT, `dot1os-stage1`, and hardware `sha256-ce` `dm-verity` read-only SquashFS on ESMT SPI-NAND with MediaTek NMBM; all four MT7531 DSA LAN ports bridged with DHCPv4 server and SSH; Motorcomm YT8821 2.5G WAN PHY probed; bidirectional hardware flow offload (`940 Mbps` upload, `938 Mbps` download, `1.81 Gbps` bidirectional NAT at under 1% CPU on 1 Gbps links); all six signed `mt7915e` Wi-Fi 6 modules and both 2.4 GHz and 5 GHz radios registered; 24.8% RAM used idle compared with 76% on stock firmware | Multi-client 2.5G WAN aggregate throughput, Wi-Fi client traffic, IPv6 PD, PPPoE, and single-slot remote upgrades |
| Zyxel DX3301-T0 | 32-bit big-endian MIPS and EcoNet | Start in 30 s (bootloader included) over split `tclinux.trx`, `dot1os-stage1`, and `dm-verity` read-only SquashFS on Winbond SPI-NAND; factory MAC read over NVMEM; all four MT7530 DSA LAN ports bridged with DHCPv4 server and SSH plus WAN port; all six signed `mt7915e` Wi-Fi 6 modules and both 2.4 GHz and 5 GHz radios registered with factory EEPROM; 23% RAM used idle (193 MB available of 250 MB) | Wired WAN NAT throughput, Wi-Fi client traffic, IPv6 PD, PPPoE, and in-place dual-slot upgrades |
| Ubiquiti UniFi Security Gateway | The bench only ([0019](decisions/0019-an-old-mips-router-is-on-the-bench.md)) | Start, management, the first LAN port | The second LAN port has not been tried. NAT is on, and nobody has used it |

It also runs [in a container](containers.md), for labs.

How fast each one is, is on [the goals page](goals.md#measured).

## Make an image

    make image-parts
    make arm
    image/pack.sh <model> <settings folder> <output file>

The model is a [folder](#describe-a-model), by its path, or by its name if it is in `image/routers`. The settings folder is for one gateway or
one lab. It holds `dot1os.conf`, with lines of `NAME=value` from [the reference](reference.md#settings). It may hold `authority.pem`, with the certificates of those who
may vouch for your broker, if it is not one of the public ones. It may hold a `router.toml` with
what is different from the model, such as the country, `password`, for the broker, and `authorized_keys`, which adds
SSH and a shell. Use `make arm64` for 64-bit ARM chips, `make mips` for the 64-bit MIPS bench router, and `make mips32` for 32-bit big-endian MIPS chips (`econet`). Models using `trx = "be"` (such as `zyxel-dx3301-t0`) pack a split `tclinux.trx` image with `image/trx.py` and `mtd:` root backing in `dot1os-stage1`.

Read [how not to break it](plan.md#it-must-not-be-bricked) before you write an image to a router. The way to do it the
first time on the WHW03 V2 is [in the plan](plan.md#proving-the-way-back). After that, a router with two slots takes a
new image from dot1os itself:

    ssh root@<router> "cat > /tmp/image" < <output file>
    ssh root@<router> "/init slot write /tmp/image && reboot -f"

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

    python3 image/model.py <model> --check

**What is the same for all your gateways**, whatever their model, is in a profile. [How a provider ships its own defaults](profile.md)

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

When `system` is set, `pack.sh` builds a split image: a small kernel FIT (with `dot1os-stage1` and the `dm-verity` root hash) and a zstd SquashFS plus `dm-verity` hash tree capped by `[image]` `most_system_bytes` (default 32 MiB). Wireless drivers and radio firmware stay in the read-only SquashFS root as signed `.ko` modules ([0044](decisions/0044-independent-kernel-and-signed-openwrt-wifi-modules.md)) and load after `dm-verity` mounts SquashFS, keeping the kernel FIT small. Model-specific device tree edits live in `image/routers/<model>/board.dts` using `#include` on the chip DTS. On the Linksys WHW03 V2, `board.dts` splits the 155 MiB `alt_rootfs` partition into a 64 MiB `system` partition, an 83 MiB `apps` partition, and an 8 MiB `config` partition at the end, keeping the configuration log at the exact same physical offset. The kernel enforces `CONFIG_CMDLINE_FORCE=y` so stock bootloader `ubi.mtd=...` arguments cannot auto-attach `config` or factory partitions.

Kernel sources come from [`ispx-limited/dot1os-linux`](https://github.com/ispx-limited/dot1os-linux) (GPL-2.0), which credits and preserves original licenses from [Linux](https://kernel.org/), [OpenWrt](https://openwrt.org/) ([`openwrt/openwrt`](https://github.com/openwrt/openwrt)), OpenWrt [`backports`](https://github.com/openwrt/backports), and [`mt76`](https://github.com/openwrt/mt76). `image/kernel/fetch.sh` fetches the pinned commit on the host into `~/.cache/dot1os-linux` (or reads `DOT1OS_LINUX_DIR` for a local checkout) and exports a `linux.tar.zst` archive into `docker build`, so no credentials ever enter a container. For fast single-chip kernel iteration, run `make image-parts CHIPS=<chip>`. Use `scripts/sync-openwrt.sh` to import updated upstream releases and record every applied OpenWrt patch in `dot1os/PATCHES.txt`. Shared fixes land on `linux-6.12` and propagate to each `chip/<chip>-6.12` branch with `scripts/merge-linux-to-chips.sh` (`git merge linux-6.12`, never rebase or force-push on shared branches). `make lint` runs `scripts/check-kernel.sh` to fail if any chip branch or `chip.conf` pin lags behind `linux-6.12`.

**What a radio can do is not in the file**, because the radio says it. Any setting of a socket or a radio can be beside `at`, in the
names of TR-181.

## Add one

A router with a chip that is already in `image/chips` needs a [model](#describe-a-model), a measurement of its speed, and a
start on the real thing ([0016](decisions/0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md)).

For upcoming FTTx reference hardware, the `aarch64` build plan, and the low-cost test kit, see [hardware.md](hardware.md).
