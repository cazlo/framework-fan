CARGO ?= cargo
MSRV_TOOLCHAIN ?= 1.85.0
COVERAGE_TOOLCHAIN ?= nightly-2026-07-18
COVERAGE_MIN_LINES ?= 98.2
MUTANTS_VERSION ?= 27.1.0
MUTANTS_JOBS ?= 8
ARGS ?=
SYSTEM_CONFIG ?= $(CURDIR)/config/framework-fan.toml
SUDO ?= sudo

.DEFAULT_GOAL := help

.PHONY: help build fmt fmt-check lint test msrv coverage-lines coverage coverage-html mutation-ec mutation-discovery mutation-status mutation-profile mutation-config mutation-thermal mutation-snapshot mutation-lock mutation-transaction mutation-cpu mutation-sampler mutation-watch mutation-trace mutation-record mutation-replay mutation-explain mutation-policy mutation-action mutation-daemon mutation-probe mutation-signal hardware-readonly hardware-write check run-fanctl run-fand-observe install-systemd

help:
	@echo "framework-fan development targets"
	@echo "  make build              Build all targets and features"
	@echo "  make fmt                Format Rust sources"
	@echo "  make fmt-check          Check Rust formatting"
	@echo "  make lint               Run strict Clippy checks"
	@echo "  make test               Run hardware-independent tests"
	@echo "  make msrv               Check all targets with the pinned MSRV"
	@echo "  make coverage-lines     Run stable line coverage"
	@echo "  make coverage           Run pinned-nightly line and branch coverage"
	@echo "  make coverage-html      Write an inspectable HTML coverage report"
	@echo "  make mutation-ec        Mutation-test the stable EC modules"
	@echo "  make mutation-discovery Mutation-test platform and host discovery"
	@echo "  make mutation-status    Mutation-test status and its read-only EC path"
	@echo "  make mutation-profile   Mutation-test the profile domain and ordering"
	@echo "  make mutation-config    Mutation-test configuration parsing and validation"
	@echo "  make mutation-thermal   Mutation-test the thermal safety validator"
	@echo "  make mutation-snapshot  Mutation-test the boot-scoped snapshot codec"
	@echo "  make mutation-lock      Mutation-test the process-local mutation lock"
	@echo "  make mutation-transaction  Mutation-test the verified apply transaction"
	@echo "  make mutation-cpu       Mutation-test CPU parser and delta arithmetic"
	@echo "  make mutation-sampler   Mutation-test power and typed telemetry aggregation"
	@echo "  make mutation-watch     Mutation-test read-only telemetry watch orchestration"
	@echo "  make mutation-trace     Mutation-test the bounded telemetry trace codec"
	@echo "  make mutation-record    Mutation-test the observe-only atomic record path"
	@echo "  make mutation-replay    Mutation-test deterministic, no-hardware trace replay"
	@echo "  make mutation-explain   Mutation-test the shared live/replay explanation model"
	@echo "  make mutation-policy    Mutation-test the pure policy reducer state model"
	@echo "  make mutation-action    Mutation-test the action-planning and fake-execution layer"
	@echo "  make mutation-daemon    Mutation-test the deterministic foreground runtime loop"
	@echo "  make mutation-probe     Mutation-test the read-only component-isolation probe"
	@echo "  make mutation-signal    Mutation-test the signal-delivery and sleep-hook adapters"
	@echo "  make hardware-readonly  Run only the ignored read-only hardware test"
	@echo "  make hardware-write     Run only the ignored write-capable hardware test"
	@echo "                          (requires Drew's prior approval; you must supply"
	@echo "                          FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes yourself, e.g."
	@echo "                          'FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes make hardware-write';"
	@echo "                          this target never sets it)"
	@echo "  make check              Run all green-checkpoint checks"
	@echo "  make run-fanctl ARGS=…  Run framework-fanctl"
	@echo "  make run-fand-observe   Run the daemon in write-free observe mode"
	@echo "  make install-systemd    Build and manually install system-service assets"
	@echo "                          using config/framework-fan.toml by default"
	@echo "                          (override with SYSTEM_CONFIG=/absolute/config.toml)"
	@echo "                          with sudo; never enables or starts the service"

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

msrv:
	$(CARGO) +$(MSRV_TOOLCHAIN) check --all-targets --all-features

coverage-lines:
	$(CARGO) llvm-cov --lib --all-features --workspace \
		--show-missing-lines --fail-under-lines $(COVERAGE_MIN_LINES)

coverage:
	$(CARGO) +$(COVERAGE_TOOLCHAIN) llvm-cov --lib --all-features --workspace \
		--branch --show-missing-lines --fail-under-lines $(COVERAGE_MIN_LINES)

coverage-html:
	$(CARGO) +$(COVERAGE_TOOLCHAIN) llvm-cov --lib --all-features --workspace \
		--branch --html --output-dir target/llvm-cov/html

mutation-ec:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --features mutation-testing \
		--jobs $(MUTANTS_JOBS) \
		--file src/ec/protocol.rs \
		--file src/ec/transport.rs \
		--file src/ec/fake.rs \
		--file src/ec/linux.rs \
		--exclude-re 'LinuxSyscalls|open_default_device|OwnedThermalEc|open_default_thermal_writer' \
		--exclude-re 'ThermalGetRequest::command_version -> u32 with 1$$' \
		--exclude-re 'ThermalSetRequest::command_version -> u32 with 1$$' \
		--exclude-re 'AutomaticFanControlRequest::command_version -> u32 with 0$$'

mutation-discovery:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants \
		--jobs $(MUTANTS_JOBS) \
		--file src/platform.rs \
		--file src/host.rs \
		--file src/hwmon.rs \
		--exclude-re 'read_default_platform_identity|discover_default_cros_ec'

mutation-status:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --features mutation-testing \
		--jobs $(MUTANTS_JOBS) \
		--file src/status.rs \
		--file src/ec/transport.rs \
		--exclude-re 'LinuxStatusHost|open_default_thermal_reader|OwnedThermalEc'

mutation-profile:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants \
		--jobs $(MUTANTS_JOBS) \
		--file src/profile.rs

mutation-config:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants \
		--jobs $(MUTANTS_JOBS) \
		--file src/config.rs \
		--exclude-re 'Configuration::version -> u32 with 1$$'

mutation-thermal:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --features mutation-testing \
		--jobs $(MUTANTS_JOBS) \
		--file src/thermal.rs

mutation-snapshot:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants \
		--jobs $(MUTANTS_JOBS) \
		--file src/snapshot.rs \
		--exclude-re 'default_runtime_dir' \
		--exclude-re 'OriginalSnapshot::schema_version -> u32 with 1$$' \
		--exclude-re 'Cursor<.a>::bump'

mutation-lock:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --features mutation-testing \
		--jobs $(MUTANTS_JOBS) \
		--file src/lock.rs

mutation-transaction:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --features mutation-testing \
		--jobs $(MUTANTS_JOBS) \
		--file src/transaction.rs

mutation-cpu:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants \
		--jobs $(MUTANTS_JOBS) \
		--file src/cpu.rs

mutation-sampler:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants \
		--jobs $(MUTANTS_JOBS) \
		--file src/sampler.rs

mutation-watch:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --jobs $(MUTANTS_JOBS) \
		--file src/watch.rs \
		--exclude-re 'LiveWatchSource|LiveOpenError|ProductionTelemetryClock|ProductionScheduleClock|ProductionSleeper|ProcessCancellation|run_production_cli'

mutation-trace:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --jobs $(MUTANTS_JOBS) \
		--file src/trace.rs \
		--exclude-re 'replace \+= with \*= in Cursor.*::ws' \
		--exclude-re 'replace \+= with (-=|\*=) in Cursor.*::string' \
		--exclude-re 'replace \+= with \*= in Cursor.*::number_token' \
		--exclude-re 'replace \+= with \*= in valid_json_number'

mutation-record:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --jobs $(MUTANTS_JOBS) \
		--file src/record.rs \
		--exclude-re 'LiveRecordSource|LiveOpenError|ProductionTelemetryClock|ProductionScheduleClock|ProductionSleeper|ProcessCancellation|run_production_cli'

mutation-replay:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --jobs $(MUTANTS_JOBS) \
		--file src/replay.rs \
		--exclude-re 'run_production_cli'

mutation-explain:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --jobs $(MUTANTS_JOBS) \
		--file src/explain.rs \
		--exclude-re 'run_production_cli'

mutation-policy:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --jobs $(MUTANTS_JOBS) \
		--file src/policy.rs

mutation-action:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --features mutation-testing \
		--jobs $(MUTANTS_JOBS) \
		--file src/action.rs \
		--exclude-re 'LinuxActionExecutor'

mutation-daemon:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --features mutation-testing \
		--jobs $(MUTANTS_JOBS) \
		--file src/daemon.rs \
		--exclude-re 'replace ModeHooks::startup_extra_log -> Option<LogEvent> with None' \
		--exclude-re 'TraceSink>::flush' \
		--exclude-re 'TraceSink>::quiesce' \
		--exclude-re 'LiveDaemonTelemetrySource|LiveMutatingTelemetrySource|LiveOpenError|ProductionTelemetryClock|ProductionScheduleClock|ProductionSleeper|ProcessCancellation|StderrLogSink|run_production_cli'

mutation-probe:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --jobs $(MUTANTS_JOBS) \
		--file src/probe.rs \
		--exclude-re 'LiveProbeSource|record_open_error|ProductionScheduleClock|ProductionSleeper|ProcessCancellation|run_production_cli'

mutation-signal:
	@installed="$$($(CARGO) mutants --version)"; \
		test "$$installed" = "cargo-mutants $(MUTANTS_VERSION)" || { \
			echo "expected cargo-mutants $(MUTANTS_VERSION), found $$installed"; \
			exit 1; \
		}
	$(CARGO) mutants --jobs $(MUTANTS_JOBS) \
		--file src/signal.rs \
		--exclude-re 'install_default_handlers|on_signal|InstalledSignalSource'

hardware-readonly:
	$(CARGO) test --test hardware_readonly -- --ignored

# Deliberately does not set FRAMEWORK_FAN_ALLOW_WRITE_TESTS itself (design
# §19.5/AGENTS.md's hardware authority section): the human invoking this
# target must supply the acknowledgement in their own shell, exactly as if
# they had typed the full suggested command directly, e.g.
# `FRAMEWORK_FAN_ALLOW_WRITE_TESTS=yes make hardware-write`. Obtain Drew's
# explicit approval in the current conversation immediately before running
# this, every time -- the acknowledgement and the existence of this target
# are guards, not permission.
hardware-write:
	$(CARGO) test --test hardware_write -- --ignored

check: fmt-check lint test msrv coverage

run-fanctl:
	$(CARGO) run --bin framework-fanctl -- $(ARGS)

run-fand-observe:
	$(CARGO) run --bin framework-fand -- --observe --foreground $(ARGS)

# Explicit operator action only. This target builds the two binaries needed
# for service operation/recovery, then asks sudo to install the checked-in
# unit, sysusers rule, udev rule, and the shipped soak configuration (or a
# caller-selected override). The installer deliberately never enables or starts
# the mutating service.
install-systemd:
	@test -n "$(SYSTEM_CONFIG)" || { \
		echo "usage: make install-systemd SYSTEM_CONFIG=/absolute/path/config.toml" >&2; \
		exit 2; \
	}
	@test -f "$(SYSTEM_CONFIG)" && test ! -L "$(SYSTEM_CONFIG)" || { \
		echo "SYSTEM_CONFIG must be an existing regular, non-symlink file" >&2; \
		exit 2; \
	}
	@case "$(SYSTEM_CONFIG)" in \
		/*) ;; \
		*) echo "SYSTEM_CONFIG must be an absolute path" >&2; exit 2 ;; \
	esac
	$(CARGO) build --release --bins
	target/release/framework-fanctl validate --config "$(SYSTEM_CONFIG)"
	$(SUDO) ./packaging/install-systemd.sh \
		--fand target/release/framework-fand \
		--fanctl target/release/framework-fanctl \
		--config "$(SYSTEM_CONFIG)"
