# framework-fan agent guide

## Scope and design authority

This repository implements a Rust userspace fan-policy controller for the
Framework Laptop 13 AMD Ryzen 7040 Series. Read `docs/design.md` before changing
behavior. Treat its safety invariants, allowlisted EC commands, module
boundaries, and implementation phases as requirements. If implementation work
reveals a conflict, update or explicitly amend the design rather than silently
departing from it.

The embedded controller (EC) must remain responsible for automatic fan
control. Do not add manual RPM, manual PWM/duty, generic raw-command, flash,
GPIO, reboot, or unrelated EC operations.

## Implementation log

Detailed work tracking lives in `docs/impl-log/`. Start with its `README.md`,
then use the checklist for the active phase. Keep checkboxes and phase status
current in the same change that completes work. Record material design choices,
validation evidence, coverage exceptions, and deferred work there.

Do not mark a slice complete until its tests and acceptance checks pass. Do not
mark a phase complete while it has unexplained coverage gaps or unfinished
safety requirements.

## Piecewise test-driven development

Develop in small, reviewable slices using red-green-refactor:

1. Add or change a focused test that expresses the next behavior and confirm it
   fails for the expected reason.
2. Implement the smallest production change that makes the test pass.
3. Refactor only with the relevant tests green.
4. Run the slice's focused checks, then the repository quality checks.
5. Update the implementation log and commit the coherent green checkpoint.

A test that passes before the intended implementation change does not establish
the red step. Tighten the test or document why the change is test-only.

Prefer deterministic unit, table, golden-byte, property/invariant, and fixture
tests. Production capabilities must be injected through narrow traits or
explicit parameters. Keep policy, protocol codecs, parsers, validators, and
orchestration independent of global paths, real clocks, sleeping, processes,
and hardware.

Bug fixes begin with a regression test. Boundary conditions and every error
variant require tests, not only the successful path.

## Coverage standard

Target 100% line and branch coverage for nontrivial hardware-independent
library code. Near-total coverage is acceptable only when the remaining line or
branch is demonstrably hardware-, kernel-, or process-bound and is called out
in the implementation log and coverage report.

Coverage exclusions must be narrow and reviewed. Do not exclude a whole module
because one function crosses an OS boundary. Mocked syscalls do not count as
proof that a real kernel ioctl path works.

The ordinary test and coverage suites must not open `/dev/cros_ec`, inspect the
host's real hwmon/DMI/proc/power-supply trees, send signals to unrelated
processes, or otherwise depend on the developer's machine. Use fake transports,
fake clocks, fake executors, and temporary fixture trees.

Use `make check` as the canonical green-checkpoint command. It expands to the
format, lint, test, and pinned-nightly coverage checks below:

```text
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --all-features
cargo +nightly-2026-07-18 llvm-cov --lib --all-features --workspace \
  --branch --show-missing-lines --fail-under-lines 100
```

During early slices, run every check currently supported by the scaffold and
record why any future gate is not available yet.

## Hardware authority and approval gate

Tests are separated into these authority levels:

1. Hardware-independent tests are the default and must never touch real
   hardware.
2. Read-only hardware tests are ignored by default and live in an explicitly
   named `hardware_readonly` target. Invoke them narrowly; never use a broad
   `--ignored` command that could also select write tests.
3. Hardware-write tests are ignored by default, live in a separately named
   `hardware_write` target, and require both an acknowledgement guard and an
   exact supported-platform match.

Before running any test or command capable of changing an EC value or other
hardware state, stop and ask Drew Paettie for explicit permission in the current
conversation. State the exact command, expected writes, safety checks, and
recovery behavior. An environment variable, previous permission, design
approval, or the existence of a test does not itself grant permission.

Treat these as writes for the approval gate even when they appear restorative
or benign:

- thermal SET commands;
- automatic-fan-control commands;
- apply, restore, or daemon non-observe modes;
- write-capable integration tests;
- any new ioctl or hardware operation whose mutability is uncertain.

Do not combine read-only and write-capable hardware tests in one invocation.
Never change throttle, warning, high, halt, or release temperatures. Never run
hardware-write tests without verified capture, readback, and restoration logic.

## Dependencies and unsafe code

Prefer the Rust standard library and a small local ioctl adapter. Avoid external
Cargo dependencies when a compact, auditable local implementation is reasonable.
Before adding a dependency, document the capability it provides, why a local or
standard-library implementation is not preferable, runtime/transitive impact,
and licensing. Keep development-only tooling out of runtime dependencies.

Confine unsafe or FFI code to the Linux transport boundary. Protocol and policy
code must remain safe Rust. Serialize EC payloads explicitly; do not transmute
Rust structs or rely on compiler padding. Every unsafe block needs a local
safety explanation and focused tests around all safe pre/post-boundary logic.

Adapted Framework code must retain required attribution and compatible license
notices. The project itself is MIT licensed.

## Commit discipline

Commit at coherent feature checkpoints with tests green. Keep commits small
enough to review but complete enough that the repository is not deliberately
broken. Do not mix unrelated cleanup with a behavior slice.

Before committing, inspect the diff and run the applicable green-checkpoint
commands. Commits authored for Drew must use Drew's configured SSH signing key.
Verify the key is available before committing; never disable signing or create
an unsigned commit as a workaround.

Never commit secrets, machine-specific telemetry without privacy review,
coverage/build output, or runtime baseline snapshots.
