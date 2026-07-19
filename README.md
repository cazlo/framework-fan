# framework-fan

`framework-fan` is a planned Rust fan-policy controller for Framework laptops.
It will use the official Framework EC host-command interface while leaving the
embedded controller in automatic fan-control mode.

The repository is currently at the design/scaffolding stage. See
[docs/design.md](docs/design.md) for the architecture, safety model, testing
strategy, and implementation plan, and
[docs/operations.md](docs/operations.md) for the operator-facing summary of
what the mutating daemon writes, how to review its intent before enabling
it, and how to recover.

Planned executables:

- `framework-fanctl`: inspection, profile management, tracing, and replay.
- `framework-fand`: the long-running policy daemon.

Development follows the test-first, hardware-gated checklists in
[`docs/impl-log/`](docs/impl-log/README.md). The project is licensed under the
[MIT License](LICENSE).

## Development

The project uses a small `Makefile` as its repeatable local interface. Runtime
code currently has no external Cargo dependencies.

Coverage prerequisites are `cargo-llvm-cov` 0.8.7 and the pinned
`nightly-2026-07-18` toolchain with LLVM tools:

```text
cargo install cargo-llvm-cov --version 0.8.7 --locked
rustup toolchain install nightly-2026-07-18 --component llvm-tools-preview
```

Common commands:

```text
make build
make test
make coverage
make check
make run-fanctl ARGS="status"
make run-fand-observe ARGS="--config framework-fan.toml"
```

Phase 5's local system-service soak uses an explicitly manual installer:

```text
make install-systemd
```

It installs the checked-in Phase 5 soak configuration by default; pass
`SYSTEM_CONFIG=/absolute/path/to/config.toml` to select a different one. It
prompts through `sudo` but deliberately does not enable or start the
write-capable service. Read [docs/operations.md](docs/operations.md) before
using it; activation remains a separately reviewed hardware-write action.

`make coverage` prints line and branch coverage for the hardware-independent
library and fails if line coverage drops below 100%. Branch coverage is kept
visible in the report because the current `cargo-llvm-cov` release does not
provide a native branch-percentage failure threshold.
