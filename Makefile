# Copyright 2026 Debi Kurnia
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.
#
# Shortcuts, run from the repository's root. Cargo runs through scripts/cargo.sh, on the efficiency cores of a Mac.
.PHONY: setup check lint test run fmt

setup:
	@./scripts/setup.sh

check:
	@./scripts/cargo.sh check --workspace --all-targets

lint:
	@cargo fmt --all -- --check
	@./scripts/cargo.sh clippy --workspace --all-targets -- -D warnings

test:
	@./scripts/cargo.sh test --workspace

run:
	@./scripts/cargo.sh run -q -p xspace --

fmt:
	@cargo fmt --all
