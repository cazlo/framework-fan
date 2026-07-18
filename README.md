# framework-fan

`framework-fan` is a planned Rust fan-policy controller for Framework laptops.
It will use the official Framework EC host-command interface while leaving the
embedded controller in automatic fan-control mode.

The repository is currently at the design/scaffolding stage. See
[docs/design.md](docs/design.md) for the architecture, safety model, testing
strategy, and implementation plan.

Planned executables:

- `framework-fanctl`: inspection, profile management, tracing, and replay.
- `framework-fand`: the long-running policy daemon.

Development follows the test-first, hardware-gated checklists in
[`docs/impl-log/`](docs/impl-log/README.md). The project is licensed under the
[MIT License](LICENSE).
