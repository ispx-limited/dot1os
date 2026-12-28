.DEFAULT_GOAL := help
.PHONY: help index lint

help: ## List the targets
	@awk 'BEGIN {FS = ":.*## "} /^[a-z]+:.*## / {printf "%-8s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

index: ## Rebuild the index of decisions
	@python3 scripts/check.py --write

lint: ## Check the links and the index of decisions
	@python3 scripts/check.py
