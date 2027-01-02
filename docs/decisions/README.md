# Decisions

Why dot1os is the way it is. [0001](0001-decisions-are-recorded-in-the-open.md) says
how these work.

A Proposed decision is where we are heading, and is open. An Accepted one is settled until
a new record replaces it.

<!-- index start -->
| No. | Decision | Status |
|---|---|---|
| 0001 | [Decisions are recorded in the open](0001-decisions-are-recorded-in-the-open.md) | Accepted |
| 0002 | [The control plane is new, and written in Rust](0002-the-control-plane-is-new-and-written-in-rust.md) | Accepted |
| 0003 | [The configuration is declarative, and changes are commits](0003-the-configuration-is-declarative-and-changes-are-commits.md) | Accepted |
| 0004 | [The control plane runs as an ordinary process](0004-the-control-plane-runs-as-an-ordinary-process.md) | Accepted |
| 0005 | [Linux and its drivers stay](0005-linux-and-its-drivers-stay.md) | Accepted |
| 0006 | [TR-181 is the data model](0006-tr-181-is-the-data-model.md) | Accepted |
| 0007 | [Provider and subscriber settings are separate layers](0007-provider-and-subscriber-settings-are-separate-layers.md) | Accepted |
| 0008 | [Separate managers, on one bus, in one executable](0008-separate-managers-on-one-bus-in-one-executable.md) | Accepted |
| 0009 | [The build stays small](0009-the-build-stays-small.md) | Accepted |
| 0010 | [Root is not locked behind a vendor](0010-root-is-not-locked-behind-a-vendor.md) | Accepted |
| 0011 | [Traffic is inspected only for a service the subscriber can see](0011-traffic-is-inspected-only-for-a-service-the-subscriber-can-see.md) | Accepted |
| 0012 | [Security is built in by rule](0012-security-is-built-in-by-rule.md) | Accepted |
| 0013 | [An image holds only what its router needs](0013-an-image-holds-only-what-its-router-needs.md) | Accepted |
| 0014 | [Documents change with the code](0014-documents-change-with-the-code.md) | Accepted |
| 0015 | [The kernel is OpenWrt's source in our own shape](0015-the-kernel-is-openwrts-source-in-our-own-shape.md) | Accepted |
| 0016 | [A kernel for each chip, and a small file for each router](0016-a-kernel-for-each-chip-and-a-small-file-for-each-router.md) | Accepted |
| 0017 | [Managers are domains](0017-managers-are-domains.md) | Accepted |
| 0018 | [USP is the only way to manage a gateway](0018-usp-is-the-only-way-to-manage-a-gateway.md) | Accepted |
| 0019 | [An old MIPS router is on the bench](0019-an-old-mips-router-is-on-the-bench.md) | Accepted |
| 0020 | [One image for every unit, and each proves who it is](0020-one-image-for-every-unit-and-each-proves-who-it-is.md) | Accepted |
| 0021 | [A radio says what it can do](0021-a-radio-says-what-it-can-do.md) | Accepted |
| 0022 | [A model is a description that its maker owns](0022-a-model-is-a-description-that-its-maker-owns.md) | Accepted |
| 0023 | [Every part of a network is a row in a table](0023-every-part-of-a-network-is-a-row.md) | Accepted |
| 0024 | [Whoever writes a manager describes it the same way](0024-whoever-writes-a-manager-describes-it-the-same-way.md) | Accepted |
| 0025 | [OpenSSL is the one cryptography library](0025-openssl-is-the-one-cryptography-library.md) | Accepted |
| 0026 | [Everything is built with the SDK that others get](0026-everything-is-built-with-the-sdk.md) | Accepted |
| 0027 | [Wi-Fi is for homes](0027-wi-fi-is-for-homes.md) | Accepted |
| 0028 | [A device is made to use the better radio](0028-a-device-is-made-to-use-the-better-radio.md) | Accepted |
| 0029 | [The way to the provider is ours, and follows the RFCs](0029-the-way-to-the-provider-is-ours-and-follows-the-rfcs.md) | Accepted |
| 0030 | [A container is a router like any other](0030-a-container-is-a-router-like-any-other.md) | Accepted |
| 0031 | [The gateway asks for the time with a client of its own](0031-the-gateway-asks-for-the-time-with-a-client-of-its-own.md) | Accepted |
| 0032 | [One program, one OpenSSL, and whose word counts](0032-one-program-one-openssl-and-whose-word-counts.md) | Accepted |
| 0033 | [A setting that nobody changed follows the image](0033-a-setting-that-nobody-changed-follows-the-image.md) | Accepted |
| 0034 | [Controllers and brokers are rows](0034-controllers-and-brokers-are-rows.md) | Accepted |
| 0035 | [What a controller may do is in its roles](0035-what-a-controller-may-do-is-in-its-roles.md) | Accepted |
| 0036 | [A provider has one profile for every model](0036-a-provider-has-one-profile-for-every-model.md) | Accepted |
| 0037 | [Each gateway gets a password of its own](0037-each-gateway-gets-a-password-of-its-own.md) | Accepted |
| 0038 | [Whoever makes an image signs it](0038-whoever-makes-an-image-signs-it.md) | Accepted |
| 0039 | [An app is a row, and its container is ours](0039-an-app-is-a-row-and-its-container-is-ours.md) | Accepted |
| 0040 | [The gateway is built for AI operators](0040-the-gateway-is-built-for-ai-operators.md) | Accepted |
| 0041 | [Secrets on flash are per-unit, without software-only encryption](0041-secrets-on-flash-are-per-unit.md) | Accepted |
| 0042 | [Subscriber settings are a USP role layer](0042-subscriber-settings-are-a-usp-role-layer.md) | Accepted |
| 0043 | [The kernel and the system live in separate slots](0043-the-kernel-and-the-system-live-in-separate-slots.md) | Accepted |
| 0044 | [An independent kernel tree and signed OpenWrt wireless modules](0044-independent-kernel-and-signed-openwrt-wifi-modules.md) | Accepted |
| 0045 | [A local operator CLI over a root-only TR-369 socket](0045-local-cli-over-usp.md) | Accepted |
| 0046 | [Central in-memory event replay over USP](0046-central-event-replay-over-usp.md) | Accepted |
| 0047 | [Post-quantum TLS and firmware signing](0047-post-quantum-tls-and-firmware-signing.md) | Accepted |
| 0048 | [Extenders speak EasyMesh and run the same image](0048-extenders-speak-easymesh-and-run-the-same-image.md) | Accepted |
| 0049 | [Voice signaling, optional build, and media offload boundary](0049-voice-signaling-and-media-boundary.md) | Accepted |
<!-- index end -->
