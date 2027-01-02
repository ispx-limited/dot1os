.DEFAULT_GOAL := help
.PHONY: help docs lint test arm arm64 mips mips32 mips32el program check-dtb image-parts image-test router lab labs checks-image advisories coverage fuzz

help: ## List the targets
	@awk 'BEGIN {FS = ":.*## "} /^[a-z0-9-]+:.*## / {printf "%-11s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

docs: ## Write the generated parts of the documents
	@UPDATE_DOCS=1 cargo test -q --locked -p dot1os --test docs >/dev/null
	@python3 scripts/check.py --write

lint: ## Check the documents, kernel branch parity, the format and the code
	@python3 scripts/check.py
	@sh scripts/check-kernel.sh
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings

test: ## Run every test
	cargo test --locked
	python3 scripts/home_test.py
	python3 scripts/hwsim_test.py
	python3 image/model_test.py
	python3 image/cache_test.py
	python3 image/build_test.py

MIPS = mips64-unknown-linux-gnuabi64
MIPS32 = mips-unknown-linux-gnu
MIPS32EL = mipsel-unknown-linux-gnu

# The largest the program may be on a router, in bytes. See decision 0013. It was 1000000 until the
# firewall came, 1500000 until Wi-Fi did, 1600000 until PPPoE and IPv6, and 1800000 until TLS. Since then hostapd is in
# it, which was 2170000 of its own. 4425000 was needed for
# signed upgrades, until OpenSSL was built to be small. 4250000 was needed for apps.
# 4300000 was needed for apps and registry fetching.
# 4400000 was needed for the container runner and OCI unpacker.
# 4450000 was needed for the local DNS relay, cache, and rebind protection.
# 4500000 was needed for IPv4 port forwarding and MAC-tracked IPv6 pinholes.
# 4550000 was needed for per-app veth networking, policies, and port mappings.
# 4620000 was needed for the USP Broker client sockets, budgets, provenance, and rollback.
# 4750000 was needed for the USP Broker service sockets and dynamic service proxying.
# 4830000 was needed for ApplicationData persistence, UBI storage, flash budget, and wear telemetry.
# 4920000 was needed for remote TR-181 diagnostics and bounded in-memory logs.
# 4970000 was needed for the TR-181 LED manager (Device.LEDs.).
# 4990000 was needed for preflight dry-run commit validation (X_ISPX-CO_Validate).
# 5000000 was needed for causal WAN, IPv6, and DNS fault state and events.
# 5030000 was needed for central in-memory event replay over USP (X_ISPX-CO_ReplayEvents).
# 5040000 was needed for TR-181 Wi-Fi Associated! and Disassociated! events.
# 5100000 was needed for post-quantum ML-KEM TLS 1.3 and ML-DSA-65 firmware signature verification (+67 KB).
# 5120000 was needed for dual-slot TRX, eraseblock boot flags, and single-slot atomic UBI OTA (+14 KB).
# 5240000 was needed for the local TR-369 UDS manager and unified dot1oscli operator tool (+107 KB).
# 5270000 was needed for core runtime state and RFC 9096 IPv6 prefix persistence (+30 KB).
# 5400000 was needed for EasyMesh onboarding (crates/easymesh, crates/mesh, agent_off, and mesh LED triggers; 5391556 bytes, +138 KB vs 5253492).
# 5750000 was needed for EasyMesh 4-address WDS wireless backhaul, trimmed embedded wpa_supplicant (libwpasupplicant.a), VLAN separation, and anti-flapping (5725404 bytes, +333848 B / +326 KB vs 5391556).
# 5880000 was needed for EasyMesh R2 AP/STA/unassociated/beacon metrics, ClientSteerer, and unified Device.Hosts correlation (5853044 bytes, +127640 B / +125 KB vs 5725404).
# 5900000 was needed for automatic single-bridge Agent mode networking and multi-VLAN bridge FDB Controller verification (5892140 bytes, +15048 B / +15 KB vs 5877092).
# 6200000 was needed for EasyMesh upstream audit fixes: hostapd CONFIG_MBO=y and CONFIG_WPS=y, libwpasupplicant.a CONFIG_WPS=y and CONFIG_CTRL_IFACE=y, and mesh steering/resilience fixes (6170764 bytes, +278624 B / +272 KB vs 5892140).
# 6230000 was needed for USP Broker Operate/direct_notify, app Subscription isolation, and dot1oscli supported (6219420 bytes, +27672 B / +27 KB vs 6191748).
# 6260000 was needed for native TR-181 2.22 Wi-Fi, EndPoint/SSID, and EasyMesh DataElements objects (Default8021Q, SSIDtoVIDMapping, Network.SSID, STABlock, SetTrafficSeparation, SetSSID, ClientSteer, MeasurementReport) and wifi. internal bus hooks (6252476 bytes, +33056 B vs 6219420).
# 6275000 was needed for native TR-181 2.22 DNS, DHCPv4/v6, Routing, PPP, and SoftwareModules compliance (DNS.Relay.Stats, DHCPv4/v6 Stats and ReqOption/ReceivedOption, Routing.Router IPv4/IPv6Forwarding) and internal bus prefixes (6267500 bytes, +15024 B vs 6252476).
# 6320000 was needed for AIOps interface, radio, CPU, temperature, routing, and stack telemetry (#256: 6312892 bytes, +45392 B vs 6267500).
# 6340000 was needed for app registry allowlist and ML-DSA-65/P-384 image signature verification (X_ISPX-CO_AllowedRegistries, X_ISPX-CO_RequireSignature, X_ISPX-CO_Signature; 6329860 bytes, +16968 B vs 6312892).
# 6375000 was needed for TR-471 IPLayerCapacity(), bounded header-only PacketCaptureDiagnostics(), SelfTestDiagnostics(), and explicit role gating (#257: 6366852 bytes, +53960 B vs 6312892).
# 6405000 was needed for synchronous USP OperateResp handling (6397844 bytes, +2844 B over 6395000).
# 6455000 was needed for TR-181 2.22 Device.BulkData. periodic telemetry push over USPEventNotif with configurable limits (#258: 6446604 bytes, +48760 B vs 6397844).
# 6550000 was needed for TR-181 2.22 Device.QoS. queue stats, classification, shaping, and Linux tc netlink support (#259: 6535420 bytes local / 6540364 bytes CI, +87536 B local vs 6447884).
# 6590000 was needed for provider/subscriber config layers, role layer resolution, ResetSubscriberSettings(), FactoryReset(), and deleted-row status cleanup (6569692 bytes local, +34272 B vs 6535420).
# 6610000 was needed for the shared dot1os-usp TR-369 UDS client crate with typed SupportedObject and buffered Notify handling (#262: 6593308 bytes local, +4480 B vs 6588828).
# Uncompressed 32-bit ARM ELF size guard (router most_bytes = 6291456 bounds the compressed squashfs image).
LIMIT = 6610000
STAGE1_LIMIT = 400000
# The first part of the name of every image: dot1os, or in a worktree one of its own. See image/name.sh.
IMAGES := $(shell image/name.sh)
ARM = target/armv7-unknown-linux-musleabihf/release/dot1os
STAGE1 = target/armv7-unknown-linux-musleabihf/release/dot1os-stage1
# OpenSSL and hostapd, which are linked into it (decision 0032). They are the same for every chip of this kind. Of the C
# compiler of this machine only the part that reads headers is used, so it need not know ARM.
ARM_PARTS = $(CURDIR)/target/parts/virt
ARM_WITH = HOSTAPD_PARTS=$(ARM_PARTS) ARMV7_UNKNOWN_LINUX_MUSLEABIHF_OPENSSL_DIR=$(ARM_PARTS) \
    ARMV7_UNKNOWN_LINUX_MUSLEABIHF_OPENSSL_STATIC=1 CC_armv7_unknown_linux_musleabihf=cc CRATE_CC_NO_DEFAULTS=1

arm: ## Build the program for a 32-bit ARM router, and check its size. Needs `make image-parts` once
	@DOT1OS_LIMIT=$(LIMIT) STAGE1_LIMIT=$(STAGE1_LIMIT) image/build-program.sh virt

# 6350000 was needed after the local TR-369 UDS manager and dot1oscli operator tool (6273856 bytes after #219).
# 6450000 was needed for EasyMesh onboarding (6424864 bytes, +132 KB vs 6293360).
# 6960000 was needed for EasyMesh 4-address WDS wireless backhaul and trimmed embedded wpa_supplicant (6941896 bytes, +517032 B / +505 KB vs 6424864).
# 7080000 was needed for EasyMesh R2 AP/STA/unassociated/beacon metrics, ClientSteerer, and unified Device.Hosts correlation (7057800 bytes, +115904 B / +113 KB vs 6941896).
# 7100000 was needed for automatic single-bridge Agent mode networking and multi-VLAN bridge FDB Controller verification (7093320 bytes, +14032 B / +14 KB vs 7079288).
# 7520000 was needed for EasyMesh upstream audit fixes: hostapd CONFIG_MBO=y and CONFIG_WPS=y, libwpasupplicant.a CONFIG_WPS=y and CONFIG_CTRL_IFACE=y, and mesh steering/resilience fixes (7506936 bytes, +413616 B / +404 KB vs 7093320).
# 7540000 was needed for deferring local band steering to mesh, 5/6 GHz unmeasured fallback preference, and ping-pong cooldown backoff (7520776 bytes, +3328 B vs 7517448).
# 7770000 was needed after ML-DSA-65 app signing, synchronous USP commands, BulkData push, scoped UBI temp cleanup, and upgrade reachability guards (7754248 bytes, +233472 B vs 7520776).
# 7875000 was needed after Device.QoS. (#275) plus provider/subscriber config layers and reset commands (7851912 bytes local, +97664 B vs 7754248).
# 7895000 was needed after the shared dot1os-usp TR-369 UDS client crate (#262, #288: 7877176 bytes local, +25264 B vs 7851912).
LIMIT_ARM64 = 7895000
STAGE1_LIMIT_ARM64 = 450000

arm64: ## Build the program for a 64-bit ARM router, and check its size. Needs `make image-parts CHIPS=filogic` once
	@DOT1OS_LIMIT=$(LIMIT_ARM64) STAGE1_LIMIT=$(STAGE1_LIMIT_ARM64) image/build-program.sh filogic

mips: ## Build the program for a 64-bit MIPS bench router, and run the unit tests as MIPS code
	@image/build-program.sh octeon

mips32: ## Build dot1os and stage1 for a 32-bit big-endian MIPS router (EcoNet EN751627)
	@image/build-program.sh econet

mips32el: ## Build dot1os and stage1 for a 32-bit little-endian MIPS router (MediaTek MT7621)
	@image/build-program.sh mt7621

program: ## Build dot1os (and stage1) for any chip: make program CHIP=mt7621
	@test -n "$(CHIP)" || { echo "usage: make program CHIP=<chip>" >&2; exit 2; }
	@image/build-program.sh "$(CHIP)"

check-dtb: ## Preflight a board DTS before building a kernel: make check-dtb MODEL=samknows-sk-wb8
	@image/kernel/check-dtb.sh "$(or $(MODEL),--all)"

CHIPS ?= $(notdir $(wildcard image/chips/*))

image-parts: ## Build kernels, tools and emulator in parallel. Use CHIPS=virt to rebuild one chip
	@image/build-parts.sh $(CHIPS)

image-gone: ## Take away the images that were built from this tree, such as before a worktree is removed
	docker images --format '{{.Repository}}:{{.Tag}}' | grep -E '^$(IMAGES)-(kernel|tools|emulator|router|checks|program):' | xargs -r docker image rm
	docker volume ls --format '{{.Name}}' | grep -E '^$(IMAGES)-(mips|mips32|mips32el|prog-)' | xargs -r docker volume rm -f >/dev/null

image-test: arm ## Start whole images in emulated routers, as fast as real ones
	cargo test --locked -p dot1os --test image -- --ignored --nocapture

router: ## Build dot1os as a router in a container
	@docker build -q -t $(IMAGES)-router --target router .

LAB = pppoe

lab: router ## Start a provider, a router and a home in containerlab: LAB=dhcp or LAB=pppoe
	scripts/lab.sh $(LAB) up

labs: router ## Try what a home does in each lab (in parallel)
	@scripts/labs.sh

# In a container that has the tools, as whoever runs this.
CHECKS = docker run --rm --init -u $(shell id -u):$(shell id -g) -v $(CURDIR):/work $(IMAGES)-checks
# How long `make fuzz` tries each thing.
SECONDS = 20

checks-image:
	@docker build -q -t $(IMAGES)-checks -f image/checks/Dockerfile . >/dev/null
	@mkdir -p target/checks/cargo

advisories: checks-image ## Look for known flaws, other licences and doubles in the code of others
	@$(CHECKS) cargo deny --locked check

coverage: checks-image ## Say how much of the code the tests of `make test` run
	@$(CHECKS) scripts/coverage.sh

fuzz: checks-image ## Try to break what reads from the network, for SECONDS=20 each
	@$(CHECKS) python3 scripts/fuzz.py $(SECONDS)
