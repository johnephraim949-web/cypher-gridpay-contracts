default: build

all: test

test: build
	cargo test

# Refresh Soroban test snapshots after an SDK upgrade.
# Usage: make update-snapshots  (equivalent to UPDATE_SNAPSHOTS=1 cargo test)
update-snapshots:
	UPDATE_SNAPSHOTS=1 cargo test

build:
	stellar contract build
	@ls -l target/wasm32v1-none/release/*.wasm
	@$(MAKE) check-size

# Single source of truth for WASM size budgets: ../.github/wasm-size-budget.json
# (issue #561). This target previously enforced a contradictory hardcoded
# 256 KB limit while CI enforced the 64 KB budget in that JSON file; it now
# delegates to the same checker CI uses so local and CI verdicts cannot drift.
check-size:
	python3 ../scripts/check-wasm-size.py ../.github/wasm-size-budget.json target/wasm32v1-none/release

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

# CPU/memory/ledger-footprint budget regression gate (issues #252, #558,
# #559, #560): runs the payment, escrow, and refund suites, prints markdown
# tables, and fails if any benchmarked entry point exceeds its ceiling or a
# Soroban Mainnet cap. Suites append JSON Lines records to
# $$BUDGET_METRICS_OUT when set (consumed by
# ../scripts/compare-budget-bench.py), so remove any stale file first.
budget-bench:
	@if [ -n "$$BUDGET_METRICS_OUT" ]; then rm -f "$$BUDGET_METRICS_OUT"; fi
	cargo test -p payments -p escrow -p refund budget_bench -- --nocapture --test-threads=1

.PHONY: default all test build check-size fmt clippy check doc clean budget-bench