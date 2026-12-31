.DEFAULT_GOAL := help
.PHONY: help docs lint test arm arm64 mips mips32 mips32el image-parts image-test router lab labs checks-image advisories coverage fuzz

help: ## List the targets
	@awk 'BEGIN {FS = ":.*## "} /^[a-z-]+:.*## / {printf "%-11s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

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
# The smallest room for an image is 6 MB.
LIMIT = 5750000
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
	@image/parts.sh virt
	$(ARM_WITH) cargo build --locked --release --target armv7-unknown-linux-musleabihf -p dot1os --features hostapd
	cargo build --locked --release --target armv7-unknown-linux-musleabihf -p dot1os-stage1
	@size=$$(wc -c < $(ARM)); echo "$(ARM): $$size bytes of $(LIMIT)"; test $$size -le $(LIMIT)
	@s1=$$(wc -c < $(STAGE1)); echo "$(STAGE1): $$s1 bytes of $(STAGE1_LIMIT)"; test $$s1 -le $(STAGE1_LIMIT)

# 6350000 was needed after the local TR-369 UDS manager and dot1oscli operator tool (6273856 bytes after #219).
# 6450000 was needed for EasyMesh onboarding (6424864 bytes, +132 KB vs 6293360).
# 6960000 was needed for EasyMesh 4-address WDS wireless backhaul and trimmed embedded wpa_supplicant (6941896 bytes, +517032 B / +505 KB vs 6424864).
LIMIT_ARM64 = 6960000
STAGE1_LIMIT_ARM64 = 450000
ARM64 = target/aarch64-unknown-linux-musl/release/dot1os
STAGE1_ARM64 = target/aarch64-unknown-linux-musl/release/dot1os-stage1
ARM64_PARTS = $(CURDIR)/target/parts/filogic
ARM64_WITH = HOSTAPD_PARTS=$(ARM64_PARTS) AARCH64_UNKNOWN_LINUX_MUSL_OPENSSL_DIR=$(ARM64_PARTS) \
    AARCH64_UNKNOWN_LINUX_MUSL_OPENSSL_STATIC=1 CC_aarch64_unknown_linux_musl=cc CRATE_CC_NO_DEFAULTS=1

arm64: ## Build the program for a 64-bit ARM router, and check its size. Needs `make image-parts CHIPS=filogic` once
	@image/parts.sh filogic
	$(ARM64_WITH) cargo build --locked --release --target aarch64-unknown-linux-musl -p dot1os --features hostapd
	cargo build --locked --release --target aarch64-unknown-linux-musl -p dot1os-stage1
	@size=$$(wc -c < $(ARM64)); echo "$(ARM64): $$size bytes of $(LIMIT_ARM64)"; test $$size -le $(LIMIT_ARM64)
	@s1=$$(wc -c < $(STAGE1_ARM64)); echo "$(STAGE1_ARM64): $$s1 bytes of $(STAGE1_LIMIT_ARM64)"; test $$s1 -le $(STAGE1_LIMIT_ARM64)

mips: ## Build the program for a 64-bit MIPS bench router, and run the unit tests as MIPS code
	docker build -q -t $(IMAGES)-program:octeon -f image/program/Dockerfile .
	@image/parts.sh octeon
	@mkdir -p target/$(MIPS)/release # or Docker makes them, as root
	docker run --rm -v $(IMAGES)-mips:/src/target -v $(CURDIR)/target:/out -v $(CURDIR)/target/parts/octeon:/parts:ro \
	    -e MIPS64_UNKNOWN_LINUX_GNUABI64_OPENSSL_DIR=/parts -e MIPS64_UNKNOWN_LINUX_GNUABI64_OPENSSL_STATIC=1 $(IMAGES)-program:octeon sh -euc ' \
	    cargo test -q --locked -Zbuild-std=std,panic_abort,test --target $(MIPS) --workspace --lib; \
	    cargo build -q --locked --release -Zbuild-std=std,panic_abort --target $(MIPS) -p dot1os 2>/dev/null; \
	    install -D -o $(shell id -u) -g $(shell id -g) target/$(MIPS)/release/dot1os /out/$(MIPS)/release/dot1os'

mips32: ## Build dot1os and stage1 for a 32-bit big-endian MIPS router (EcoNet EN751627)
	docker build -q -t $(IMAGES)-program:octeon -f image/program/Dockerfile .
	@image/parts.sh econet
	@mkdir -p target/$(MIPS32)/release # or Docker makes them, as root
	docker run --rm -v $(IMAGES)-mips32:/src/target -v $(CURDIR)/target:/out -v $(CURDIR)/target/parts/econet:/parts:ro \
	    -e HOSTAPD_PARTS=/parts \
	    -e MIPS_UNKNOWN_LINUX_GNU_OPENSSL_DIR=/parts \
	    -e MIPS_UNKNOWN_LINUX_GNU_OPENSSL_STATIC=1 \
	    -e CARGO_TARGET_MIPS_UNKNOWN_LINUX_GNU_LINKER=mips-linux-gnu-gcc \
	    -e CARGO_TARGET_MIPS_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C target-feature=+crt-static -C link-arg=-latomic" \
	    -e CC_mips_unknown_linux_gnu=mips-linux-gnu-gcc \
	    $(IMAGES)-program:octeon sh -euc ' \
	    cargo build --locked --release -Zbuild-std=std,panic_abort --target $(MIPS32) -p dot1os --features hostapd; \
	    cargo build --locked --release -Zbuild-std=std,panic_abort --target $(MIPS32) -p dot1os-stage1; \
	    install -D -o $(shell id -u) -g $(shell id -g) target/$(MIPS32)/release/dot1os /out/$(MIPS32)/release/dot1os; \
	    install -D -o $(shell id -u) -g $(shell id -g) target/$(MIPS32)/release/dot1os-stage1 /out/$(MIPS32)/release/dot1os-stage1'
	@echo "$(MIPS32)/dot1os: $$(wc -c < target/$(MIPS32)/release/dot1os) bytes"
	@echo "$(MIPS32)/dot1os-stage1: $$(wc -c < target/$(MIPS32)/release/dot1os-stage1) bytes"

mips32el: ## Build dot1os and stage1 for a 32-bit little-endian MIPS router (MediaTek MT7621)
	docker build -q -t $(IMAGES)-program:octeon -f image/program/Dockerfile .
	@image/parts.sh mt7621
	@mkdir -p target/$(MIPS32EL)/release # or Docker makes them, as root
	docker run --rm -v $(IMAGES)-mips32el:/src/target -v $(CURDIR)/target:/out -v $(CURDIR)/target/parts/mt7621:/parts:ro \
	    -e HOSTAPD_PARTS=/parts \
	    -e MIPSEL_UNKNOWN_LINUX_GNU_OPENSSL_DIR=/parts \
	    -e MIPSEL_UNKNOWN_LINUX_GNU_OPENSSL_STATIC=1 \
	    -e CARGO_TARGET_MIPSEL_UNKNOWN_LINUX_GNU_LINKER=mipsel-linux-gnu-gcc \
	    -e CARGO_TARGET_MIPSEL_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C target-feature=+crt-static -C link-arg=-latomic" \
	    -e CC_mipsel_unknown_linux_gnu=mipsel-linux-gnu-gcc \
	    $(IMAGES)-program:octeon sh -euc ' \
	    cargo build --locked --release -Zbuild-std=std,panic_abort --target $(MIPS32EL) -p dot1os --features hostapd; \
	    cargo build --locked --release -Zbuild-std=std,panic_abort --target $(MIPS32EL) -p dot1os-stage1; \
	    install -D -o $(shell id -u) -g $(shell id -g) target/$(MIPS32EL)/release/dot1os /out/$(MIPS32EL)/release/dot1os; \
	    install -D -o $(shell id -u) -g $(shell id -g) target/$(MIPS32EL)/release/dot1os-stage1 /out/$(MIPS32EL)/release/dot1os-stage1'
	@echo "$(MIPS32EL)/dot1os: $$(wc -c < target/$(MIPS32EL)/release/dot1os) bytes"
	@echo "$(MIPS32EL)/dot1os-stage1: $$(wc -c < target/$(MIPS32EL)/release/dot1os-stage1) bytes"

CHIPS ?= $(notdir $(wildcard image/chips/*))

image-parts: ## Build kernels, tools and emulator in parallel. Use CHIPS=virt to rebuild one chip
	@image/build-parts.sh $(CHIPS)

image-gone: ## Take away the images that were built from this tree, such as before a worktree is removed
	docker images --format '{{.Repository}}:{{.Tag}}' | grep -E '^$(IMAGES)-(kernel|tools|emulator|router|checks|program):' | xargs -r docker image rm
	docker volume rm -f $(IMAGES)-mips $(IMAGES)-mips32 $(IMAGES)-mips32el >/dev/null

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
