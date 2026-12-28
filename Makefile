.DEFAULT_GOAL := help
.PHONY: help docs lint test arm image-parts image-test

help: ## List the targets
	@awk 'BEGIN {FS = ":.*## "} /^[a-z]+:.*## / {printf "%-8s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

docs: ## Write the generated parts of the documents
	@UPDATE_DOCS=1 cargo test -q --locked -p dot1os --test docs >/dev/null
	@python3 scripts/check.py --write

lint: ## Check the documents, the format and the code
	@python3 scripts/check.py
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings

test: ## Run every test
	cargo test --locked

# The largest the program may be on a router, in bytes. See decision 0013.
LIMIT = 1000000
ARM = target/armv7-unknown-linux-musleabihf/release/dot1os

arm: ## Build the program for a 32-bit ARM router, and check its size
	cargo build --locked --release --target armv7-unknown-linux-musleabihf -p dot1os
	@size=$$(wc -c < $(ARM)); echo "$(ARM): $$size bytes of $(LIMIT)"; test $$size -le $(LIMIT)

image-parts: ## Build the kernels, the tools and the emulator. Once, and then only when they change
	docker build -q --build-arg CHIP=ipq40xx --build-arg MACHINE=whw03v2 -t dot1os-kernel:whw03v2 image/kernel
	docker build -q --build-arg CHIP=armsr --build-arg MACHINE=virt -t dot1os-kernel:virt image/kernel
	docker build -q -t dot1os-tools image/tools
	docker build -q -t dot1os-emulator image/emulator

image-test: arm ## Start whole images in an emulated router
	cargo test --locked -p dot1os --test image -- --ignored
