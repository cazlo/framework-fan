# Trace fixture provenance (`idle.jsonl`, `transient-load.jsonl`, `sustained-load.jsonl`)

This document records where the three representative v1 trace fixtures came
from, exactly how they were minimized, and their privacy review, per
`docs/impl-log/phase-3-observability-and-replay.md` Slice 3.8. It does not
cover the other, hand-crafted fixtures in this directory
(`metadata.jsonl`, `sample.jsonl`, `decision.jsonl`, `proposed-action.jsonl`,
`completed-action.jsonl`, `error.jsonl`, `replay-small.jsonl`,
`synthetic-invalid-telemetry-recovery.jsonl`), which remain synthetic
golden-format fixtures unrelated to live capture. See "Synthetic Phase 4
fixture" below for the one entry in that list with its own dedicated
provenance write-up.

## Capture platform (public fingerprint only)

All three captures ran on the same supported Framework Laptop 13 AMD Ryzen
7040 Series unit, identified only by the public product/firmware identity
already embedded in every trace record and already checked into this
directory's other fixtures:

| Field | Value |
|---|---|
| `sys_vendor` | `Framework` |
| `product_name` | `Laptop 13 (AMD Ryzen 7040Series)` |
| `product_version` | `A7` |
| `board_vendor` | `Framework` |
| `board_name` | `FRANMDCP07` |
| `board_version` | `A7` |
| `bios_vendor` | `INSYDE Corp.` |
| `bios_version` | `03.20` |
| `ec_build` | `e0a4f2` |
| `ec_board_version` | `10` |

None of these fields identify an individual machine, owner, or location; they
are the same public model/firmware fingerprint fields the design (§13) and
every other checked-in trace fixture already carry.

## Capture method

Each raw capture used the project's read-only `record` subcommand, run to
completion under a fixed wall-clock timeout and terminated by `SIGTERM`
(never an internal stop condition), producing a metadata line followed by
one JSON Lines sample per tick:

```
timeout <N>s ./target/debug/framework-fanctl record <OUT>.jsonl --config <CONFIG>
```

The exact reachable capability of this command path (that it structurally
cannot issue an EC `SET` or `AUTO_FAN_CTRL` command -- no `/dev/cros_ec` open
exists anywhere on the `record` path) was reviewed before capture; that
review, and the three capture runs themselves, are recorded as the
orchestrator's own Slice 3.8 evidence entry in
`docs/impl-log/phase-3-observability-and-replay.md` (this document only
covers the minimization, fixture tests, and provenance write-up done from
the resulting raw files).

### Configuration used

All three captures used the identical minimal, valid six-line configuration
below (the documented "responsive" profile, design §15):

```toml
version = 1
baseline_profile = "responsive"

[profiles.responsive.apu]
fan_off_c = 55
fan_max_c = 85
```

Every metadata and sample record in all three raw captures records the
identical digest for this configuration: `configuration_digest` =
`fnv1a64:4a4f0cc5c17fd81d`. This was verified directly by inspecting every
raw capture's metadata line before selecting any fixture content.

## Scenario descriptions

| Fixture | Raw capture | Duration | Load-generation method | Shape |
|---|---|---|---|---|
| `idle.jsonl` | `idle.jsonl` (32 samples, 1 Hz) | ~32 s | None -- system left idle | Steady APU temperature (47.85 &deg;C, with one later ~1 &deg;C step), low CPU utilization (~4-5.5% aggregate) throughout |
| `transient-load.jsonl` | `transient.jsonl` (45 samples, 1 Hz) | ~45 s | ~15 s idle, then a 4-thread CPU busy-loop burst held for ~10 s, then the load was released and the system allowed to recover | Flat idle baseline, a sharp aggregate-CPU and APU-temperature rise during the burst (APU peaking at 97.85 &deg;C in the raw capture), then a declining recovery tail |
| `sustained-load.jsonl` | `sustained.jsonl` (75 samples, 1 Hz) | ~75 s | ~8 s idle, then an all-core (16-thread) CPU busy-loop held for ~55 s, then released | APU ramps from an idle baseline near 49.85-50.85 &deg;C, briefly overshoots to a peak of 87.85 &deg;C about 12-13 s into the load, settles onto a sustained plateau of roughly 76-81 &deg;C for most of the load duration, then falls in the tail after the load ends (the capture window ends before the system returns fully to its idle baseline) |

**Correction to an earlier informal description**: Slice 3.8's task briefing
described the sustained scenario's peak as "77.9 &deg;C". Direct inspection of
the raw capture shows the true instantaneous peak is 87.85 &deg;C (reached at
`monotonic_ns` 13001668537, `apu_rise.delta_millidegrees` +1000 over the
prior tick), immediately after the steepest part of the ramp; the ~76-81
&deg;C figure instead describes the long plateau the sensor settles onto for
most of the sustained run. `sustained-load.jsonl` intentionally keeps the
true 87850 millicelsius overshoot sample (not a plateau sample) so the
fixture's `sustained_load_fixture_preserves_the_exact_apu_temperature_ramp`
test asserts the real recorded peak rather than a rounded paraphrase.

All three raw captures show AC and battery power both continuously
`"present"` throughout, and every sample's `validity.valid` is `true` with
an empty `issues` array.

## Downsampling / minimization rule

Each fixture keeps the original metadata line plus a small, hand-selected
subset of sample lines from the matching raw capture, in original order,
copied **byte-for-byte** -- no value inside any selected line was edited,
reordered, or renumbered; only which lines to keep was chosen. This was
verified mechanically (not just by inspection): every selected fixture line
was diffed directly against the corresponding line of the original raw
capture file and found identical. The fixture tests in `src/replay.rs`
additionally prove this at the decoder level: each fixture round-trips
byte-for-byte through `trace::decode_json_lines` -> `trace::encode_json_lines`.

Because the kept samples are a non-contiguous subset of a ~1 Hz recording,
each selected sample's own `elapsed_ns`/`age_ns` fields still reflect the
**original** recorder cadence (approximately one second since the *previous
raw sample*, not since the previous *kept* sample) -- they were not
recomputed for the gaps introduced by downsampling. This is intentional and
does not violate any decode or replay invariant: both only require
`monotonic_ns` to be non-decreasing across the kept sequence, which
downsampling a monotonically increasing sequence always preserves. A reader
computing an inter-sample rate from `elapsed_ns` on these particular
fixtures would get a misleading answer; anyone needing accurate inter-sample
timing from a fixture should compute it from consecutive `monotonic_ns`
values instead.

Line counts selected per fixture (raw sample index is 1-based within the
capture, counting only sample records after the leading metadata line):

- `idle.jsonl`: metadata + 11 of 32 raw samples (indices 1, 4, 7, 10, 13, 16,
  19, 22, 25, 28, 31).
- `transient-load.jsonl`: metadata + 13 of 45 raw samples (indices 1, 5, 10,
  16, 17, 19, 21, 24, 26, 30, 35, 40, 44), chosen to keep pre-burst idle,
  the burst rise, its peak, and the recovery tail.
- `sustained-load.jsonl`: metadata + 14 of 75 raw samples (indices 1, 5, 8,
  9, 10, 14, 16, 20, 35, 50, 63, 64, 70, 74), chosen to keep pre-load idle,
  the ramp, the overshoot peak, the sustained plateau, and the falling tail.

## Privacy review

Every selected fixture line (not the full raw captures) was independently
re-reviewed against the trace v1 schema for anything outside the fixed,
already-reviewed field set:

- No usernames, home directories, or other absolute local filesystem paths.
- No hostnames.
- No serial numbers (the only identity-shaped fields present --
  `sys_vendor`/`product_name`/`product_version`/`board_vendor`/`board_name`/
  `board_version`/`bios_vendor`/`bios_version`/`ec_build`/
  `ec_board_version` -- are the same public model/firmware fingerprint
  fields already checked into this directory's other fixtures, not
  per-unit serials).
- No workload secrets, process names, or free-text fields of any kind --
  every sample field is a fixed numeric/boolean/enum schema field
  (temperatures, fan RPM, per-core CPU percentages by logical index only,
  power presence, APU rise, validity).
- `configuration_digest` is an opaque FNV-1a hash of the six-line
  configuration above, not a secret.

A structural check independently confirmed every decoded record's key set
in all three fixtures matches exactly the metadata/sample schema's expected
key set, with no extra or unexpected fields.

**Result: PASS.** No sanitization/redaction was required; the fixtures are
checked in as selected verbatim.

## Pending scenarios

Battery-only and suspend/resume traces were **not** captured for this slice
-- both require Drew's physical action (unplugging AC, or suspending and
resuming the laptop). Asked in the active conversation on 2026-07-19, Drew
explicitly chose to defer both scenarios to a later session; they should be
captured before Phase 4 policy work needs power-transition or
suspend-anomaly fixtures. `idle.jsonl`,
`transient-load.jsonl`, and `sustained-load.jsonl` are AC-powered captures
only; `docs/impl-log/phase-3-observability-and-replay.md`'s Slice 3.8
checklist item for capturing "AC/battery, and suspend/resume traces
separately" remains open pending those two scenarios.

**Still open as of Phase 4 Slice 4.8 (2026-07-19):** the deferred captures
above have still not happened. This slice's own fixture-replay work
(`src/replay.rs`'s `PolicyDecisionConsumer` fixture tests, see "Fixture
tests" below) deliberately did **not** author a synthetic AC/battery or
suspend/resume fixture to paper over this gap: `crate::policy::PolicyInput`
excludes power/AC-battery state entirely (see that module's own top-of-file
doc comment -- design §14's policy model has no power-conditioned
threshold), so a synthetic battery-transition fixture would exercise no
reducer-relevant path at all and would only pretend coverage the reducer
cannot use. AC/battery and suspend/resume scenario evidence therefore
remains genuinely open, pending Drew's deferred captures, not merely
undocumented.

## Synthetic Phase 4 fixture

`synthetic-invalid-telemetry-recovery.jsonl` (Phase 4 Slice 4.8, added
2026-07-19) is a hand-authored, checked-in synthetic fixture -- **never
presented as a live capture** -- built to exercise the reducer's
`Degraded`-related transitions end to end through replay, none of which
appear in any of the three live Phase 3 captures above (which never contain
an invalid sample: "every sample's `validity.valid` is `true` with an empty
`issues` array"). It uses the same public platform fingerprint as the three
live captures above (not a per-unit identifier), and a synthetic,
obviously-placeholder `configuration_digest`
(`fnv1a64:75ddbc62854eeca4`, matching `tests/fixtures/policy/observe.toml`'s
own validated digest) rather than reusing the live captures' digest, so it
is never mistaken for a fourth live capture.

Eight samples at one-second intervals (`monotonic_ns` 0 through 7,000,000,000):

| Sample | Shape | Reducer transition exercised |
|---:|---|---|
| 0-1 | Valid, low CPU, flat APU temperature | ordinary `RemainingResponsive` |
| 2 | Invalid (`validity.valid: false`, one synthetic `hwmon` issue) | `EnteringDegraded` |
| 3 | Invalid again (a second synthetic `hwmon` issue) | `RemainingDegraded` (`DegradedRecoveryOutcome::Reset`) |
| 4-5 | Valid again | `RemainingDegraded` (`DegradedRecoveryOutcome::Progressed`, counter 1 then 2) |
| 6 | Valid (the third consecutive valid sample) | `RecoveringFromDegraded` (`tests/fixtures/policy/observe.toml`'s `recovery_valid_samples = 3`) |
| 7 | Valid, low CPU | ordinary `RemainingResponsive` |

Every field follows the same v1 trace schema every other fixture in this
directory uses; no field contains anything outside the fixed, already-reviewed
schema set documented in "Privacy review" above (no free text beyond the two
synthetic `hwmon` issue detail strings, both of which say only "synthetic" and
name no real path, host, or hardware fact).

## Fixture tests

`src/replay.rs`'s `replay::tests` module asserts, per fixture: the exact
`Metadata`-then-`Sample*` record-type sequence, the exact selected
`monotonic_ns` sequence, byte-for-byte `decode_json_lines` ->
`encode_json_lines` stability, and byte-for-byte determinism across two
`replay_trace` + `encode_replay_output` passes with `NullDecisionConsumer`.
`sustained-load.jsonl` additionally has a dedicated test asserting the exact
selected APU (4th sensor, `cpu@4c`) millidegree sequence, to make the
preserved ramp/peak/plateau/fall shape a durable regression check. These
fixtures were ready for a future Phase 4 policy test to `include_str!`/decode
directly and feed to the real reducer through the `DecisionConsumer` seam,
mirroring `replay-small.jsonl`'s existing documented purpose; no policy
logic was implemented by Phase 3.

**Phase 4 Slice 4.8 (2026-07-19):** that future test now exists.
`src/replay.rs`'s `PolicyDecisionConsumer`-backed fixture tests
(`idle_fixture_replay_is_all_remaining_responsive_with_no_transitions`,
`transient_load_fixture_replay_produces_the_derived_boost_entry_and_exit_sequence`,
`sustained_load_fixture_replay_never_exits_boost_within_the_capture_window`,
`synthetic_invalid_telemetry_recovery_fixture_exercises_every_degraded_transition`)
`include_str!`/decode `idle.jsonl`, `transient-load.jsonl`,
`sustained-load.jsonl`, and the new synthetic fixture above, replay each one
through `crate::policy::step` (the design §15 candidate-default policy
config in `tests/fixtures/policy/observe.toml`), and assert the exact
computed `(previous_state, next_state, desired_profile, reason)` sequence
against a hand-derived expectation built from each fixture's own recorded
cpu/temperature/rise values -- not only the final state.
