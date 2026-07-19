//! Text/filesystem-only tests for the checked-in systemd observe user unit
//! and hardened mutating system unit (`docs/design.md` §20/§23 Phase 5).
//!
//! Unlike `tests/hardware_readonly.rs`/`tests/hardware_write.rs`, this file
//! is an ordinary, always-run integration test: it is never `#[ignore]`d,
//! drives no hardware, and NEVER invokes `systemctl`/`loginctl`/
//! `journalctl` or copies either unit file to a live systemd path
//! (`~/.config/systemd`, `/etc/systemd`, `/usr/lib/systemd`). It only reads
//! the two checked-in unit files under this crate's own `systemd/`
//! directory, parses them with a small, test-local INI-subset reader (no
//! new dependency, and not a systemd unit-file parser: no line
//! continuation, no quoting, no specifier resolution -- `%h`/`%E` are
//! asserted on as literal text), and feeds each unit's own `ExecStart`
//! argument list through the real `framework_fan::daemon::{observe,
//! mutating}::run_cli` argument parsers with every runtime seam either
//! structurally unreachable or a panicking stand-in (`NeverCalled`/
//! `NeverCalledExecutor` below): a deterministic configuration-read
//! failure is the intended stopping point for that proof (see
//! `run_observe_args_through_the_real_parser`'s own doc comment), not
//! argument rejection.

use framework_fan::action::mutating::{ActionExecutor, ExecutorOutcome};
use framework_fan::daemon::{ConfigReloadReader, LogEvent, LogSink, Signal, SignalSource};
use framework_fan::daemon::{SleepInhibitor, SleepInhibitorError};
use framework_fan::daemon::{TelemetrySource, TelemetrySourceError};
use framework_fan::host::IdentityError;
use framework_fan::hwmon::SampleEpoch;
use framework_fan::platform::PlatformIdentity;
use framework_fan::sampler::TelemetrySample;
use framework_fan::status::ExitCode;
use framework_fan::telemetry::MonotonicTime;
use framework_fan::watch::{Cancellation, ScheduleClock, ScheduleError, SleepOutcome, Sleeper};
use std::fs;
use std::path::Path;

// ---------------------------------------------------------------------
// A small, test-local INI-subset reader.
// ---------------------------------------------------------------------

/// One parsed unit file: an ordered list of `(key, value)` pairs per
/// `[section]`, comment/blank lines stripped, values trimmed.
struct Unit {
    sections: Vec<(String, Vec<(String, String)>)>,
}

fn parse_unit(text: &str) -> Unit {
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut current: Option<usize> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            sections.push((name.to_owned(), Vec::new()));
            current = Some(sections.len() - 1);
            continue;
        }
        let Some(index) = current else {
            panic!("key=value line before any [section] header: {raw_line:?}");
        };
        let Some((key, value)) = line.split_once('=') else {
            panic!("line is neither blank, a comment, a [section], nor key=value: {raw_line:?}");
        };
        sections[index]
            .1
            .push((key.trim().to_owned(), value.trim().to_owned()));
    }
    Unit { sections }
}

impl Unit {
    fn values<'a>(&'a self, section: &str, key: &str) -> Vec<&'a str> {
        self.sections
            .iter()
            .filter(|(name, _)| name == section)
            .flat_map(|(_, entries)| entries.iter())
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    fn get(&self, section: &str, key: &str) -> &str {
        let mut found = self.values(section, key);
        assert_eq!(
            found.len(),
            1,
            "expected exactly one [{section}] {key}, found {found:?}"
        );
        found.pop().unwrap()
    }

    fn keys(&self, section: &str) -> Vec<&str> {
        self.sections
            .iter()
            .filter(|(name, _)| name == section)
            .flat_map(|(_, entries)| entries.iter())
            .map(|(k, _)| k.as_str())
            .collect()
    }
}

fn manifest_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn observe_unit_text() -> String {
    fs::read_to_string(manifest_dir().join("systemd/framework-fan-observe.service")).expect(
        "checked-in observe-mode unit file must exist at systemd/framework-fan-observe.service",
    )
}

fn mutating_unit_text() -> String {
    fs::read_to_string(manifest_dir().join("systemd/framework-fan.service"))
        .expect("checked-in mutating unit file must exist at systemd/framework-fan.service")
}

// ---------------------------------------------------------------------
// ExecStart content
// ---------------------------------------------------------------------

#[test]
fn observe_unit_exec_start_is_the_write_free_invocation() {
    let unit = parse_unit(&observe_unit_text());
    assert_eq!(
        unit.get("Service", "ExecStart"),
        "%h/.local/bin/framework-fand --config %E/framework-fan/config.toml --observe --foreground --log-level info"
    );
}

#[test]
fn mutating_unit_exec_start_omits_observe_and_record() {
    let unit = parse_unit(&mutating_unit_text());
    let exec_start = unit.get("Service", "ExecStart");
    assert_eq!(
        exec_start,
        "/usr/local/bin/framework-fand --config /etc/framework-fan/config.toml --foreground --log-level info"
    );
    assert!(!exec_start.contains("--observe"));
    assert!(!exec_start.contains("--record"));
}

#[test]
fn service_units_never_enable_unbounded_trace_recording() {
    for text in [observe_unit_text(), mutating_unit_text()] {
        assert!(
            !text
                .lines()
                .any(|line| line.contains("ExecStart=") && line.contains("--record")),
            "long-running service units must not enable or suggest unbounded trace recording"
        );
    }
}

#[test]
fn mutating_unit_uses_a_dedicated_unprivileged_identity_and_runtime_root() {
    let unit = parse_unit(&mutating_unit_text());
    assert_eq!(unit.get("Service", "User"), "framework-fan");
    assert_eq!(unit.get("Service", "Group"), "framework-fan");
    assert_eq!(unit.get("Service", "RuntimeDirectory"), "framework-fan");
    assert_eq!(unit.get("Service", "RuntimeDirectoryMode"), "0700");
    assert_eq!(
        unit.get("Service", "Environment"),
        "XDG_RUNTIME_DIR=/run/framework-fan"
    );
}

#[test]
fn mutating_unit_confines_devices_and_retains_only_cros_ec() {
    let unit = parse_unit(&mutating_unit_text());
    assert_eq!(unit.get("Service", "DevicePolicy"), "closed");
    assert_eq!(unit.get("Service", "DeviceAllow"), "/dev/cros_ec rw");
    assert_eq!(unit.values("Service", "DeviceAllow").len(), 1);
}

#[test]
fn mutating_unit_retains_the_reviewed_hardening_set() {
    let unit = parse_unit(&mutating_unit_text());
    for (key, expected) in [
        ("NoNewPrivileges", "yes"),
        ("PrivateTmp", "yes"),
        ("ProtectSystem", "strict"),
        ("ProtectHome", "yes"),
        ("ProtectKernelTunables", "yes"),
    ] {
        assert_eq!(unit.get("Service", key), expected, "{key}");
    }
}

#[test]
fn dedicated_identity_and_udev_assets_are_narrow() {
    let sysusers = fs::read_to_string(manifest_dir().join("systemd/framework-fan.sysusers"))
        .expect("dedicated system-user declaration");
    assert_eq!(
        sysusers.trim(),
        "u framework-fan - \"Framework fan controller\" / -"
    );

    let udev = fs::read_to_string(manifest_dir().join("udev/70-framework-fan.rules"))
        .expect("cros_ec udev rule");
    assert_eq!(
        udev.trim(),
        "SUBSYSTEM==\"misc\", KERNEL==\"cros_ec\", GROUP=\"framework-fan\", MODE=\"0660\""
    );
    assert!(!udev.contains("TAG+=\"uaccess\""));
    assert_eq!(udev.lines().count(), 1);
}

// ---------------------------------------------------------------------
// Restart policy: bounded restart loops, journald, and the pinned
// permanent-failure exit-code contract with `src/status.rs`.
// ---------------------------------------------------------------------

#[test]
fn both_units_share_the_same_bounded_restart_policy() {
    for unit in [
        parse_unit(&observe_unit_text()),
        parse_unit(&mutating_unit_text()),
    ] {
        assert_eq!(unit.get("Service", "Restart"), "on-failure");
        assert_eq!(unit.get("Service", "RestartSec"), "2");
        assert_eq!(unit.get("Unit", "StartLimitIntervalSec"), "60");
        assert_eq!(unit.get("Unit", "StartLimitBurst"), "5");
    }
}

#[test]
fn both_units_declare_standard_output_and_error_to_journald() {
    for unit in [
        parse_unit(&observe_unit_text()),
        parse_unit(&mutating_unit_text()),
    ] {
        assert_eq!(unit.get("Service", "StandardOutput"), "journal");
        assert_eq!(unit.get("Service", "StandardError"), "journal");
    }
}

#[test]
fn both_units_use_event_only_logging_and_a_per_unit_rate_limit() {
    for unit in [
        parse_unit(&observe_unit_text()),
        parse_unit(&mutating_unit_text()),
    ] {
        assert!(
            unit.get("Service", "ExecStart")
                .ends_with("--log-level info")
        );
        assert_eq!(unit.get("Service", "LogRateLimitIntervalSec"), "30s");
        assert_eq!(unit.get("Service", "LogRateLimitBurst"), "60");
    }
}

/// Pins the cross-file contract: `RestartPreventExitStatus`'s numbers must
/// equal exactly the permanent-failure `src/status.rs::ExitCode` variants
/// design §16 groups as "invalid configuration, unsupported platform" plus
/// this daemon's own CLI usage error -- so a future exit-code renumbering
/// in `src/status.rs` breaks this test rather than silently drifting the
/// checked-in unit files out of sync.
#[test]
fn restart_prevent_exit_status_matches_the_permanent_failure_exit_codes() {
    let mut expected = vec![
        ExitCode::Usage.get(),
        ExitCode::Unsupported.get(),
        ExitCode::InvalidConfigSyntax.get(),
        ExitCode::InvalidConfigSemantics.get(),
        ExitCode::UnsupportedConfigSchema.get(),
    ];
    expected.sort_unstable();

    for unit in [
        parse_unit(&observe_unit_text()),
        parse_unit(&mutating_unit_text()),
    ] {
        let mut actual: Vec<u8> = unit
            .get("Service", "RestartPreventExitStatus")
            .split_whitespace()
            .map(|token| token.parse::<u8>().expect("exit codes are u8"))
            .collect();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }
}

// ---------------------------------------------------------------------
// [Install] has no side effect beyond the standard enable target.
// ---------------------------------------------------------------------

#[test]
fn units_use_their_respective_user_and_system_enable_targets() {
    let observe = parse_unit(&observe_unit_text());
    let mutating = parse_unit(&mutating_unit_text());
    assert_eq!(observe.keys("Install"), vec!["WantedBy"]);
    assert_eq!(observe.get("Install", "WantedBy"), "default.target");
    assert_eq!(mutating.keys("Install"), vec!["WantedBy"]);
    assert_eq!(mutating.get("Install", "WantedBy"), "multi-user.target");
}

// ---------------------------------------------------------------------
// No build/test command installs anything.
// ---------------------------------------------------------------------

#[test]
fn ordinary_build_and_test_commands_install_nothing() {
    assert!(
        !manifest_dir().join("build.rs").exists(),
        "a build.rs could run arbitrary code on every build; this repository has none"
    );
    let makefile = fs::read_to_string(manifest_dir().join("Makefile"))
        .expect("this repository's checked-in Makefile must exist");
    for target in ["build:", "test:", "check:"] {
        let recipe = makefile
            .lines()
            .find(|line| line.starts_with(target))
            .expect("ordinary target exists");
        assert!(
            !recipe.contains("install-systemd"),
            "{target} must not depend on the explicit manual installer"
        );
    }
    assert_eq!(
        makefile
            .lines()
            .filter(|line| line.starts_with("install-systemd:"))
            .count(),
        1,
        "one explicitly named, non-default manual install target is allowed"
    );
}

// ---------------------------------------------------------------------
// Each unit's ExecStart argument list is accepted by the real argument
// parser it targets, all the way to a config-read failure (never to
// argument rejection). Every other runtime seam is either structurally
// unreachable (observe mode never opens `crate::ec`/`crate::transaction`)
// or a panicking stand-in that would fail this test loudly if the CLI
// seam ever reached it -- which it must not, since a nonexistent
// configuration path always fails first.
// ---------------------------------------------------------------------

/// Panics if any of its trait methods are ever called. Every `run_cli`
/// invocation below is expected to stop at configuration read, strictly
/// before any of these seams would be touched.
struct NeverCalled;

impl TelemetrySource for NeverCalled {
    fn sample(&mut self, _epoch: SampleEpoch) -> Result<TelemetrySample, TelemetrySourceError> {
        panic!("telemetry seam reached: config read should have failed first")
    }
    fn reinitialize(&mut self) -> Result<(), TelemetrySourceError> {
        panic!("telemetry seam reached: config read should have failed first")
    }
}

impl ScheduleClock for NeverCalled {
    fn now(&mut self) -> Result<MonotonicTime, ScheduleError> {
        panic!("clock seam reached: config read should have failed first")
    }
}

impl Sleeper for NeverCalled {
    fn sleep_until(&mut self, _deadline: MonotonicTime) -> Result<SleepOutcome, ScheduleError> {
        panic!("sleeper seam reached: config read should have failed first")
    }
}

impl Cancellation for NeverCalled {
    fn is_cancelled(&mut self) -> bool {
        panic!("cancellation seam reached: config read should have failed first")
    }
}

impl SignalSource for NeverCalled {
    fn poll(&mut self) -> Option<Signal> {
        panic!("signal seam reached: config read should have failed first")
    }
}

impl ConfigReloadReader for NeverCalled {
    fn read(&mut self) -> std::io::Result<String> {
        panic!("reload seam reached: config read should have failed first")
    }
}

impl SleepInhibitor for NeverCalled {
    fn acquire(&mut self) -> Result<(), SleepInhibitorError> {
        panic!("sleep-inhibitor seam reached: config read should have failed first")
    }
    fn release(&mut self) {
        panic!("sleep-inhibitor seam reached: config read should have failed first")
    }
}

impl LogSink for NeverCalled {
    fn log(&mut self, _event: LogEvent) {
        panic!("log seam reached: config read should have failed first")
    }
}

/// Panics if `mutating::run_cli`'s own extra `build_executor` seam is ever
/// invoked. See [`NeverCalled`]'s identical rationale.
struct NeverCalledExecutor;

impl ActionExecutor for NeverCalledExecutor {
    fn apply(&mut self, _profile_name: &str, _epoch: SampleEpoch) -> ExecutorOutcome {
        panic!("executor seam reached: config read should have failed first")
    }
}

fn always_missing_config(_path: &str) -> std::io::Result<String> {
    Err(std::io::Error::from(std::io::ErrorKind::NotFound))
}

fn never_called_read_identity() -> Result<PlatformIdentity, IdentityError> {
    panic!("read_identity seam reached: config read should have failed first")
}

/// Feeds `args` (an `ExecStart` line's arguments, binary path already
/// stripped) through the real `framework_fan::daemon::observe::run_cli`
/// parser and startup sequence. `read_config` always fails with
/// `NotFound` regardless of the `--config` value the unit supplies (a
/// literal, unresolved `%E`/... specifier would not exist as a real path
/// either), so a genuinely accepted argument list reaches
/// `resolve_context`'s config-read step and stops there --
/// `ExitCode::Transport` -- while a rejected one would instead return
/// `ExitCode::Usage` or `ExitCode::PolicyRefusal` without ever calling
/// `read_config` at all.
fn run_observe_args_through_the_real_parser(args: &[&str]) -> ExitCode {
    let policy = framework_fan::platform::direct_apu_profile_policy();
    let mut telemetry = NeverCalled;
    let mut clock = NeverCalled;
    let mut sleeper = NeverCalled;
    let mut cancellation = NeverCalled;
    let mut signals = NeverCalled;
    let mut inhibitor = NeverCalled;
    let mut reload_reader = NeverCalled;
    let mut log = NeverCalled;
    let mut output: Vec<u8> = Vec::new();
    framework_fan::daemon::observe::run_cli(
        args.to_vec(),
        always_missing_config,
        &policy,
        never_called_read_identity,
        &mut telemetry,
        &mut clock,
        &mut sleeper,
        &mut cancellation,
        &mut signals,
        &mut inhibitor,
        &mut reload_reader,
        &mut log,
        &mut output,
    )
}

/// The `mutating::run_cli` equivalent of
/// [`run_observe_args_through_the_real_parser`]; see its doc comment.
fn run_mutating_args_through_the_real_parser(args: &[&str]) -> ExitCode {
    let policy = framework_fan::platform::direct_apu_profile_policy();
    let mut telemetry = NeverCalled;
    let mut clock = NeverCalled;
    let mut sleeper = NeverCalled;
    let mut cancellation = NeverCalled;
    let mut signals = NeverCalled;
    let mut inhibitor = NeverCalled;
    let mut reload_reader = NeverCalled;
    let mut log = NeverCalled;
    let mut output: Vec<u8> = Vec::new();
    framework_fan::daemon::mutating::run_cli(
        args.to_vec(),
        always_missing_config,
        &policy,
        never_called_read_identity,
        None,
        |_guard, _dir, _configuration| -> Result<NeverCalledExecutor, framework_fan::ec::EcError> {
            panic!("build_executor seam reached: config read should have failed first")
        },
        &mut telemetry,
        &mut clock,
        &mut sleeper,
        &mut cancellation,
        &mut signals,
        &mut inhibitor,
        &mut reload_reader,
        &mut log,
        &mut output,
    )
}

fn exec_start_args(exec_start_value: &str) -> Vec<&str> {
    let mut tokens = exec_start_value.split_whitespace();
    let _binary = tokens.next().expect("ExecStart must name a binary first");
    tokens.collect()
}

#[test]
fn observe_unit_exec_start_arguments_are_accepted_by_the_real_observe_parser() {
    let unit = parse_unit(&observe_unit_text());
    let args = exec_start_args(unit.get("Service", "ExecStart"));
    assert_eq!(
        run_observe_args_through_the_real_parser(&args),
        ExitCode::Transport,
        "arguments must be accepted (reaching config read) rather than rejected as usage"
    );
}

#[test]
fn mutating_unit_exec_start_arguments_are_accepted_by_the_real_mutating_parser() {
    let unit = parse_unit(&mutating_unit_text());
    let args = exec_start_args(unit.get("Service", "ExecStart"));
    assert_eq!(
        run_mutating_args_through_the_real_parser(&args),
        ExitCode::Transport,
        "arguments must be accepted (reaching config read) rather than rejected as usage"
    );
}
