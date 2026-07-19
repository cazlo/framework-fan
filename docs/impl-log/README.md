# Implementation log

Status: planning

This directory turns the phases in `docs/design.md` into executable,
test-driven work. It is both the implementation checklist and the durable log
of what was validated. Update it as implementation proceeds; checked boxes must
correspond to code, tests, or recorded evidence in the repository history.

## Working rules

- Work in red-green-refactor slices and commit coherent green checkpoints.
- Default tests are entirely hardware-independent.
- Target 100% line and branch coverage for nontrivial hardware-independent
  library code.
- Explain every accepted coverage gap by exact boundary and test it as far as a
  fake or seam can reach.
- Keep read-only and write-capable hardware tests ignored, separate, and
  explicitly named.
- Obtain fresh permission from Drew immediately before any command capable of a
  hardware write. The environment acknowledgement is an additional guard, not
  permission.
- Prefer the standard library and a small local ioctl adapter. Record and
  justify any external Cargo dependency before adding it.
- Preserve the design's allowlist: thermal GET/SET and automatic fan control
  only. Never add manual RPM/PWM or generic raw EC commands.

## Phase index

| Phase | Checklist | Status | Hardware authority reached |
|---|---|---|---|
| 1. Protocol and inspection | [phase-1-protocol-and-inspection.md](phase-1-protocol-and-inspection.md) | Complete | Read-only only |
| 2. Safe profile transactions | [phase-2-safe-profile-transactions.md](phase-2-safe-profile-transactions.md) | In progress | Write-capable code; gated tests |
| 3. Observability and replay | [phase-3-observability-and-replay.md](phase-3-observability-and-replay.md) | Not started | Read-only/observe only |
| 4. Policy daemon | [phase-4-policy-daemon.md](phase-4-policy-daemon.md) | Not started | Writes only after explicit review and permission |
| 5. Hardened deployment | [phase-5-hardened-deployment.md](phase-5-hardened-deployment.md) | Not started | Deployment-specific approval |

Allowed status values are `Not started`, `In progress`, `Blocked`, and
`Complete`. When status changes, update both this table and the corresponding
phase document.

## Global definition of done

- [ ] The shipped behavior matches `docs/design.md`, or an explicit design
  amendment explains the difference.
- [ ] Every production module has focused success, boundary, and error tests.
- [ ] All hardware-independent tests pass without opening real device or host
  telemetry paths.
- [ ] `cargo fmt --check` passes.
- [ ] `cargo clippy --all-targets --all-features -- -D warnings` passes.
- [ ] `cargo test --all-targets --all-features` passes without ignored hardware
  tests being selected.
- [ ] Line coverage is 100% for nontrivial hardware-independent library code,
  or each remaining line is listed in the coverage exceptions table below.
- [ ] Branch coverage is inspected and all meaningful hardware-independent
  branches are exercised.
- [ ] Mutation testing has been applied to stable safety/policy code, with
  surviving meaningful mutants addressed or explained.
- [ ] Unsafe code is confined to the Linux transport boundary, locally
  justified, and surrounded by tested safe code.
- [ ] Machine-readable schemas are versioned and compatibility behavior is
  tested.
- [ ] No runtime Cargo dependency lacks a recorded rationale and license check.
- [ ] Public/adapted source retains required attribution.
- [ ] User-facing failure modes have structured error categories and stable exit
  code mapping.
- [ ] Hardware-write behavior was never exercised without explicit permission,
  exact platform checks, readback verification, and an applicable recovery
  path.
- [ ] Documentation covers installation, permissions, recovery, BIOS updates,
  and the boundary between read-only, observe, and write modes.

## Coverage exceptions

Keep this table empty unless a gap cannot be covered without a real kernel,
hardware, or process boundary. An exception names exact functions/branches,
not an entire file.

| Code location | Uncovered behavior | Why a fake is insufficient | Validation substitute | Tracking issue |
|---|---|---|---|---|
| `ec::linux::LinuxSyscalls::{open, ioctl, close}` | The three real libc calls and their kernel-return branches | The injected seam proves all safe inputs and outcomes but cannot prove that the running kernel accepts the request or that a real device returns the expected ABI | Compile and lint the non-test implementation; exercise every safe pre/post-boundary path through `TestSyscalls`; defer the real read-only command to Slice 1.7's ignored `hardware_readonly` target | Phase 1 Slice 1.7 |
| `ec::linux::LinuxEcTransport<LinuxSyscalls>::open_default_device` | Resolution and opening of the production `/dev/cros_ec` path | The constructor is deliberately absent under `cfg(test)` so an ordinary test cannot resolve or open the real device | Non-test all-target/MSRV compile checks plus explicit injected-path open tests; defer real-path use to Slice 1.7 | Phase 1 Slice 1.7 |
| `host::read_default_platform_identity` | Canonical opening and live layout of `/sys/class/dmi/id` and `/sys/class/chromeos/cros_ec` | The default constructor is deliberately absent under `cfg(test)`; fixtures prove root confinement and parsing but cannot prove the running kernel exposes the production class paths | Non-test all-target/MSRV compile checks plus explicit `SecureRoot` fixture tests; verify both live paths only in Slice 1.7's ignored `hardware_readonly` target | Phase 1 Slice 1.7 |
| `hwmon::discover_default_cros_ec` | Canonical opening of `/sys/class/hwmon` and confinement of its kernel-managed links below `/sys/devices` | The default constructor is deliberately absent under `cfg(test)`; fixtures prove strict and explicitly allowed canonical targets but cannot prove the live sysfs link topology | Non-test all-target/MSRV compile checks plus root/symlink fixture tests; verify the live class link only in Slice 1.7's ignored `hardware_readonly` target | Phase 1 Slice 1.7 |
| `status::LinuxStatusHost::{read_identity, read_telemetry}` | Thin composition over the preceding production sysfs constructors | Ordinary tests deliberately cannot resolve live host roots; every decision immediately after this wiring is exercised through `StatusHost` fakes | Non-test all-target/MSRV compile checks, exact fixture-backed host tests, and Slice 1.7's ignored read-only target | Phase 1 Slice 1.7 |
| `status::tests` generic early-return helpers | LLVM 21-line accounting gap from deliberately uncalled test-only opener closures and macro/generic instantiations; no production function is uncovered | Executing those bodies would violate the assertions that invalid/failed paths never open the device | All 101 tests pass, production functions report 100% function coverage, the named no-open assertions pass, and `make mutation-status` has no survivors | Compiler instrumentation artifact |
| `config::tests::never_read` and `config::run_cli`/`write_all_or_exit`/`write_profiles`'s generic instantiations | The panic body of a test-only injected `read_config` closure that must never be called (2 lines, listed by `--show-missing-lines`), plus a further LLVM per-monomorphization accounting gap from `run_cli`'s `A`/`S`/`R`/`W` type parameters (and the `impl Write` parameters on the small helpers it calls) being instantiated once per distinct argument-collection/closure/writer type across the CLI test suite; this shows up both as a summary line-count gap (`config.rs`'s reported total exceeds its `--show-missing-lines` list by 19) and as five reported "missed branches" that all resolve to guard/condition lines inside those same generic functions -- the same phenomenon as the `status::tests` row above, now compounded by a second generic `run_cli` | Executing the panic body would violate `argument_validation_completes_before_any_filesystem_access`'s assertion that invalid CLI arguments never reach the injected reader; the per-instantiation gap is inherent to source-based coverage merging distinct monomorphized function bodies, not a missing test, and `config::run_cli` reports 100% function coverage in the merged view | The merged `--show-missing-lines` view confirms only the two never-called lines are genuinely unexecuted; every argument shape, reader outcome, and writer outcome is otherwise exercised (including both directions of every real production branch in `config.rs`, verified against the merged per-branch text report), and `make mutation-config` has no survivors; `COVERAGE_MIN_LINES` moved from 99.4 to 99.3 to accommodate this file's aggregate contribution, mirroring how 99.4 already sat below status.rs's own 99.49% measured floor | Compiler instrumentation artifact |

## Dependency and development-tooling decisions

The default is no external Cargo dependency. Add a row before changing
`Cargo.toml`.

| Capability | Candidate | Std/local alternative considered | Decision and rationale | License reviewed |
|---|---|---|---|---|
| Minimum supported Rust validation | Rust 1.85.0 toolchain | Checking only with the default installed compiler would not detect accidental MSRV drift | Approved pinned development toolchain outside the crate; `make msrv` runs `cargo +1.85.0 check --all-targets --all-features`, and the canonical `make check` includes it | Apache-2.0 OR MIT |
| Development coverage reporting | `cargo-llvm-cov` 0.8.7 with pinned nightly LLVM tools | Direct `llvm-cov` scripting would duplicate target discovery/report wiring | Approved development-only tool installed outside the crate; adds no runtime or `Cargo.toml` dependency | Apache-2.0 OR MIT |
| Development mutation testing | `cargo-mutants` 27.1.0 | Hand-editing mutations would be incomplete and difficult to reproduce | Approved development-only tool installed outside the crate; `make mutation-ec` targets protocol, restricted transport, fake, and safe Linux boundary logic; `make mutation-discovery` targets platform identity and hwmon (including Slice 2.1's `EndpointBounds`/`ProfilePolicy` additions); `make mutation-status` targets status policy and its GET-only transport path; `make mutation-profile` targets the pure profile domain and aggressiveness ordering added in Slice 2.1; `make mutation-config` targets Slice 2.2's TOML-subset parser, semantic validator, and CLI dispatch in `config.rs`; `make mutation-thermal` targets Slice 2.3's pure thermal safety validator and candidate construction in `thermal.rs`. Targets exclude only compile-guarded real OS boundaries and review equivalent/unviable mutants rather than weakening tests. They default to eight mutant workers under cargo-mutants' shared CPU jobserver after an unchanged discovery run improved from 47 to 14.9 seconds; override with `MUTANTS_JOBS=N` when needed | MIT OR Apache-2.0 |
| Status JSON encoding | No new crate; compact local encoder | A general JSON dependency would add a larger dependency and audit surface for one fixed, encode-only schema | Approved local encoder with golden field-order, raw-number, and control-character escaping tests; revisit when Phase 3 adds decoding and a broader JSON Lines schema | N/A |
| Configuration parsing (design §15 TOML) | A TOML crate (e.g. `toml`/`toml_edit`) vs. a compact local parser for the exact supported subset | An external TOML crate would add a sizeable dependency (plus its own transitive `serde`-family surface for full-featured crates) to parse a deliberately small, fixed subset: comments, bare `key = value`, dotted `[table.headers]`, signed decimal integers/simple floats, and double-quoted strings with five escapes -- no arrays, inline tables, array-of-tables, dates, or numeric underscores/exponents are needed by the current or near-term (Phase 4 `[policy]`) schema | Approved local parser in `src/config.rs`, mirroring the established local-implementation precedent (status JSON row above): strict rejection of anything outside the subset (unknown syntax is a `SyntaxError`, never silently accepted or skipped), syntax errors carry a 1-based source line and are a type wholly separate from semantic validation's `SemanticViolations`, and every syntax/semantic branch is exercised by focused tests plus `make mutation-config`. Revisit and reconsider an external crate only if a future phase needs a materially larger subset (arrays, dates, inline tables) that would make continued hand-maintenance unsafe or unclear | N/A |

## Hardware-write approval record

This table documents approvals after they are granted; it never grants them.
Approval must still be obtained in the active conversation immediately before
the command is run.

| Date/time | Exact command | Intended writes | Safety/recovery summary | Approval reference | Result |
|---|---|---|---|---|---|
| _None_ | | | | | |

## Commit checkpoint template

Use this at the end of each slice:

- [ ] The new test was observed failing for the expected reason.
- [ ] The smallest implementation makes the focused test pass.
- [ ] Refactoring preserved behavior.
- [ ] Applicable formatting, lint, unit, and coverage checks are green.
- [ ] No hardware-write command was run; or current explicit approval and its
  result are recorded above.
- [ ] Design and implementation-log documents are current.
- [ ] Diff contains one coherent change and no secrets/generated noise.
- [ ] SSH signing key is available and the checkpoint commit is signed.

## Planning checkpoint validation

Validated on 2026-07-18 before the initial implementation-plan commit:

- `cargo fmt --check`: passed.
- `cargo clippy --all-targets --all-features -- -D warnings`: passed.
- `cargo test --all-targets --all-features`: passed (the initial scaffold has
  zero tests).
- `git diff --check`: passed.
- `cargo llvm-cov`: not run because the tool is not installed yet; installing
  and verifying coverage tooling is an explicit Phase 1 entry task.
- Hardware access: none.
