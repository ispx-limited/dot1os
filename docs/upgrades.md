# Upgrades

How a new system gets on a gateway, who may bring it, and what happens when it does not work.

**In short.** Whoever makes an image signs it. The provider's controller says when it is installed. The gateway writes it beside the system that runs, tries it, and goes back by itself if it
does not work.

On split-image routers, `pack.sh` still outputs one signed file (`[kernel FIT][label][SquashFS + dm-verity]`). The label carries and signs both `sha256` (kernel FIT) and `system_sha256` (system payload). The gateway writes `system-<slot>` atomically first (`~system-<slot>` plus `UBI_IOCRNVOL` on NAND, or partition write on block storage), writes the kernel FIT and label to the inactive kernel slot, reads back both, and only then flips `boot_part`.

## What happens

```mermaid
sequenceDiagram
    participant C as Controller
    participant G as Gateway
    participant F as File server
    participant B as Bootloader
    C->>G: Download() with the address of the file
    G->>F: asks for the file, over HTTPS or HTTP
    F-->>G: the image, with its label and signature
    Note over G: Is it signed by somebody it knows?<br/>Is it whole? Is it for this router and this provider?
    G->>G: writes it to the slot that does not run, and reads it back
    G-->>C: OperationComplete!
    C->>G: Activate(), now or at a time (or AutoActivate)
    G->>B: the other slot is next
    Note over G,B: restarts
    B->>G: starts the new system
    G-->>C: Boot!, with the new version
    Note over G: firewall, SSH and controller are there: it is good
```

Until `Activate()` nothing changes for the home. After it, the gateway is away for as long as [a start](goals.md#measured) takes.

## What is checked, and when

Nothing is written before all of this is right. The first thing that is wrong ends it, and the controller reads why.

```mermaid
flowchart TD
    file[the file] --> sum{is it what the controller<br/>said, by its checksum?}
    sum -->|yes, or none was given| sign{signed by a key<br/>that this router knows?}
    sign -->|yes| whole{size and SHA-256<br/>as in the label?}
    whole -->|yes| isp{for this provider, and<br/>not older than allowed?}
    isp -->|yes| router{each part whole, and<br/>for this model?}
    router -->|yes| write[written to the other slot,<br/>and each block read back]
    write --> ready[Available]
    sum -->|no| bad[ValidationFailed]
    sign -->|no| bad
    whole -->|no| bad
    isp -->|no| bad
    router -->|no| not[InstallationFailed]
```

The file is fetched by a process that has no rights. What has them looks at nothing in the file but the few lines of the label until the signature is right.

## If it does not work

```mermaid
stateDiagram-v2
    [*] --> Available: written
    Available --> Trying: Activate()
    Trying --> Active: proven good
    Trying --> Trying: not proven in time, restarts
    Trying --> ActivationFailed: three times
    ActivationFailed --> Available: another Download()
    note right of ActivationFailed
        The router runs the old system again,
        and says so to the controller
    end note
```

A start is proven good when the firewall is in place, SSH answers and the controller was reached ([how that works](architecture.md#a-new-image)). So a system that cannot reach its controller does not stay. A power cut at
any moment leaves a system that starts, because the one that runs is never written to.

## For a provider

| What | Where |
|---|---|
| The slots, as many as the model has | `Device.DeviceInfo.FirmwareImage.{i}.`, with `Status`, `Version` and `BootFailureLog`, which says why |
| Which one runs | `Device.DeviceInfo.ActiveFirmwareImage` |
| Install | `Device.DeviceInfo.FirmwareImage.{i}.Download()` on the slot that does not run, with `URL`. `CheckSum`, `Username`, `Password` and `AutoActivate` are as in TR-181 |
| Start with it | `Device.DeviceInfo.FirmwareImage.{i}.Activate()`, at once, or with `TimeWindow.1.Start` in seconds from now |
| Whose images are taken | `Device.DeviceInfo.X_ISPX-CO_ImageKey.{i}.` |

- **When it is done**, whoever subscribed to it hears `OperationComplete!`, with the key of the command, as USP has it. A controller that wants that makes a row of `Device.LocalAgent.Subscription.` with
  `NotifType` `OperationComplete` and `ReferenceList` `Device.DeviceInfo.FirmwareImage.*.Download()`, or a [profile](profile.md) has it. The first `Boot!` of another system has `FirmwareUpdated` true.
- **The system that runs is not written a second time**, if a controller sends it again. The answer is that it is done, and the way back stays. TR-181 wants each download to be done, and this one is
  fetched and checked, but not written. It is the same if the SHA-256 in its label is that of what is in the slot.
- **At night** is `Activate()` with a `Start` of so many seconds. It is answered at once, and a restart before that time forgets it. `AnyTime` and `Immediately` do the same, and the other modes are refused.
- **A bad release is taken back** with `Activate()` on the other slot, as long as nothing else was written there. That is the system from before.
- **Which slot** is another one after each upgrade, and the one that runs is never written to. `Device.DeviceInfo.FirmwareImage.[Status!="Active"].Download()` is always the right one on a router with two.
- **Dual-slot TRX boards** (such as `zyxel-dx3301-t0`) store each system as a signed TRX bundle (`[256-byte TRX header + kernel + 4 MiB padded SquashFS/dm-verity][label]`). `dot1os` verifies the ML-DSA-65 or P-384 signature, provider, age, JAMCRC32, and model name, writes the inactive `tclinux` slot, reads it back, and flips the single ASCII boot flag byte inside the otherwise erased eraseblock (`eb<idx>:<off>:01`). Without a bootloader start counter, the watchdog rolls the flag back to the previous intact slot if the new start is not proven in time.
- **Single-slot UBI boards** (such as `cudy-wr3000h-v1`) have no second boot slot. `pack.sh` emits a signed `<output>.ota` bundle alongside the raw `<output>` and `<output>.system` files. Remote upgrades are refused until `Device.DeviceInfo.X_ISPX-CO_AllowSingleSlotUpgrade` is set to `true`. When enabled, `FirmwareImage.2.Download()` checks free UBI headroom, stages `~kernel` and `~rootfs` static volumes, and verifies SHA-256 readback before `Activate()` swaps both volumes atomically in one `UBI_IOCRNVOL` (leaving `!kernel` and `!rootfs` to be cleaned on the next boot). Because single-slot hardware has no A/B fallback, a kernel that fails before userspace starts requires recovery.
- **Herder integration:** Set `[images]` (`keys = ["ours.pem.pub"]`, `provider = "myisp"`, `version = "1.2.0"`) in `isp.toml` ([0038](decisions/0038-whoever-makes-an-image-signs-it.md)). Herder maps `canonical.firmware.download` to `Device.DeviceInfo.FirmwareImage.{i}.Download()` and tracks completion via `OperationComplete` subscriptions on `Device.DeviceInfo.FirmwareImage.*.Download()` and `Activate()`.

## Who signs

**Whoever makes the image.** The key that signs stays with them, and an image has the public half of it. There can be several.

```mermaid
flowchart LR
    maker[makes and signs images<br/>one key] -->|image| files[file server]
    files --> a[gateways of provider A]
    files --> b[gateways of provider B]
    ca[controller of A] -->|says when| a
    cb[controller of B] -->|says when| b
```

A signature only allows an image. It installs nothing. So whoever has the key cannot do anything to a gateway without its controller.

1. Make a key, once: `image/sign.py --key ours.pem` (creates a FIPS 204 ML-DSA-65 keypair; ECDSA P-384 keys are also accepted for compatibility). **Keep a copy where nobody else can read it.** Gateways that know only this key can never be upgraded by a controller without it.
2. Say so in [the profile](profile.md), with the name of the provider and a version:

   ```toml
   [images]
   keys = ["ours.pem.pub"]
   provider = "isp-a"
   version = "1.2.0"
   ```

3. Make the image, and sign it: `image/sign.py <image> ours.pem`. That can be done on another machine, so that the key need not be where images are made. With several keys it is signed by each.

**An integrator** has one key for all its providers, and names each provider in its profile. A gateway of one provider refuses the image of another, also with the right signature.

**To images of your own**, from those of somebody else, no help of theirs is needed:

```mermaid
flowchart LR
    one[your controller adds your key:<br/>X_ISPX-CO_ImageKey] --> two[your controller brings<br/>your own image] --> three[your key is in it,<br/>and theirs can go]
```

A gateway never gives up its last key. Who may change the keys is in [the roles](architecture.md#the-link-to-the-controller), like everything else: whoever may add one can bring any system, so a
provider can keep that from the controller that it uses every day.

**Going back to an old image** is allowed, because a release can be bad. If one had a hole that is mended now, say in the new one which is the oldest that may replace it, by the day it was made:
`oldest = "2027-01-31"` in `[images]`.

## For a developer

Nothing here is in the way of trying things:

- Root on the router installs any image that is whole and for this router, signed or not: `/init slot write FILE`. [How](routers.md#make-an-image).
- A key called `signing.pem` in a settings folder is all that a lab needs. Its images are signed, and its gateways know the key.
- An image without any key can be made and works. `pack.sh` warns, and a controller cannot upgrade a gateway that has it.
