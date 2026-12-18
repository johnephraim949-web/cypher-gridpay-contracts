default: build

all: test

test: build
	cargo test

build:
	stellar contract build
	@ls -l target/wasm32v1-none/release/*.wasm

# Validate the built admin WASM against the shared size budget
# (.github/wasm-size-budget.json) using the repo size-check script.
check-size: build
	python3 ../scripts/check-wasm-size.py ../.github/wasm-size-budget.json target/wasm32v1-none/release/admin.wasm

# CPU/memory/footprint budget benchmarks for AdminContract (issue #577):
# prints a markdown table and fails if any entry point exceeds its ceiling.
budget-bench:
	cargo test -p admin budget_bench -- --nocapture --test-threads=1

fmt:
	cargo fmt --all

clippy:
	cargo clippy --all-targets -- -D warnings

check:
	cargo check

doc:
	cargo doc --no-deps

clean:
	cargo clean

.PHONY: default all test build check-size budget-bench fmt clippy check doc clean
