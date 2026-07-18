CARGO ?= cargo
COVERAGE_TOOLCHAIN ?= nightly-2026-07-18
COVERAGE_MIN_LINES ?= 100
ARGS ?=

.DEFAULT_GOAL := help

.PHONY: help build fmt fmt-check lint test coverage-lines coverage coverage-html check run-fanctl run-fand-observe

help:
	@echo "framework-fan development targets"
	@echo "  make build              Build all targets and features"
	@echo "  make fmt                Format Rust sources"
	@echo "  make fmt-check          Check Rust formatting"
	@echo "  make lint               Run strict Clippy checks"
	@echo "  make test               Run hardware-independent tests"
	@echo "  make coverage-lines     Run stable line coverage"
	@echo "  make coverage           Run pinned-nightly line and branch coverage"
	@echo "  make coverage-html      Write an inspectable HTML coverage report"
	@echo "  make check              Run all green-checkpoint checks"
	@echo "  make run-fanctl ARGS=…  Run framework-fanctl"
	@echo "  make run-fand-observe   Run the daemon in write-free observe mode"

build:
	$(CARGO) build --all-targets --all-features

fmt:
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all --check

lint:
	$(CARGO) clippy --all-targets --all-features -- -D warnings

test:
	$(CARGO) test --all-targets --all-features

coverage-lines:
	$(CARGO) llvm-cov --lib --all-features --workspace \
		--show-missing-lines --fail-under-lines $(COVERAGE_MIN_LINES)

coverage:
	$(CARGO) +$(COVERAGE_TOOLCHAIN) llvm-cov --lib --all-features --workspace \
		--branch --show-missing-lines --fail-under-lines $(COVERAGE_MIN_LINES)

coverage-html:
	$(CARGO) +$(COVERAGE_TOOLCHAIN) llvm-cov --lib --all-features --workspace \
		--branch --html --output-dir target/llvm-cov/html

check: fmt-check lint test coverage

run-fanctl:
	$(CARGO) run --bin framework-fanctl -- $(ARGS)

run-fand-observe:
	$(CARGO) run --bin framework-fand -- --observe --foreground $(ARGS)
