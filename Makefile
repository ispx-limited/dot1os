.DEFAULT_GOAL := help
.PHONY: help index lint test arm

help: ## List the targets
	@awk 'BEGIN {FS = ":.*## "} /^[a-z]+:.*## / {printf "%-8s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

index: ## Rebuild the index of decisions
	@python3 scripts/check.py --write

lint: ## Check the documents, the format and the code
	@python3 scripts/check.py
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings

test: ## Run every test
	cargo test --locked

arm: ## Build the program for a 32-bit ARM router
	cargo build --locked --release --target armv7-unknown-linux-musleabihf -p dot1os
	@ls -l target/armv7-unknown-linux-musleabihf/release/dot1os
