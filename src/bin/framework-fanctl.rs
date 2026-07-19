const HELP: &str = concat!(
    "usage: framework-fanctl <COMMAND> [OPTIONS]\n",
    "\n",
    "commands:\n",
    "  status [--json]\n",
    "  profiles --config FILE\n",
    "  apply PROFILE --config FILE [--dry-run] [--json]\n",
    "  restore [--dry-run] [--json]\n",
    "  watch [--json]\n",
    "  record OUTPUT.jsonl --config FILE\n",
    "  replay INPUT.jsonl [--config FILE] [--allow-alternate-config]\n",
    "  explain INPUT.jsonl [--config FILE] [--json]\n",
    "  validate --config FILE\n",
    "\n",
    "options:\n",
    "  -h, --help  Print help\n",
);

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> std::process::ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut stdout = std::io::stdout().lock();

    let code = match arguments.first().map(String::as_str) {
        Some("-h" | "--help") => write_help(&mut stdout),
        Some("profiles" | "validate") => {
            let policy = framework_fan::platform::direct_apu_profile_policy();
            framework_fan::config::run_cli(
                arguments,
                |path: &str| std::fs::read_to_string(path),
                &policy,
                &mut stdout,
            )
        }
        // A hardware-write approval gate applies here (AGENTS.md's hardware
        // authority section): reaching this arm never itself performs a
        // write (see `run_apply_cli`'s own doc comment for the structural
        // proof), but actually running `apply`/`restore` against a real EC
        // -- even manually during development -- requires Drew's explicit
        // permission in the current conversation first.
        Some("apply") => {
            let policy = framework_fan::platform::direct_apu_profile_policy();
            let mut host = framework_fan::transaction::LinuxTransactionHost;
            let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
            framework_fan::transaction::run_apply_cli(
                arguments,
                |path: &str| std::fs::read_to_string(path),
                &policy,
                &mut host,
                framework_fan::ec::open_default_thermal_reader,
                framework_fan::ec::open_default_thermal_writer,
                runtime_dir.as_deref(),
                production_now_unix_seconds,
                &mut stdout,
            )
        }
        Some("restore") => {
            let mut host = framework_fan::transaction::LinuxTransactionHost;
            let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
            framework_fan::transaction::run_restore_cli(
                arguments,
                &mut host,
                framework_fan::ec::open_default_thermal_reader,
                framework_fan::ec::open_default_thermal_writer,
                runtime_dir.as_deref(),
                &mut stdout,
            )
        }
        Some("watch") => framework_fan::watch::run_production_cli(arguments, &mut stdout),
        Some("record") => framework_fan::record::run_production_cli(arguments, &mut stdout),
        Some("replay") => framework_fan::replay::run_production_cli(arguments, &mut stdout),
        Some("explain") => framework_fan::explain::run_production_cli(arguments, &mut stdout),
        _ => {
            let mut host = framework_fan::status::LinuxStatusHost;
            framework_fan::status::run_cli(
                arguments,
                &mut host,
                framework_fan::ec::open_default_thermal_reader,
                &mut stdout,
            )
        }
    };
    std::process::ExitCode::from(code.get())
}

fn write_help(output: &mut impl std::io::Write) -> framework_fan::status::ExitCode {
    match output.write_all(HELP.as_bytes()) {
        Ok(()) => framework_fan::status::ExitCode::Success,
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
            framework_fan::status::ExitCode::Success
        }
        Err(_) => framework_fan::status::ExitCode::Presentation,
    }
}

/// The real wall-clock second count `apply`'s boot-scoped baseline capture
/// records (`snapshot::capture_original_snapshot`'s injected
/// `now_unix_seconds` seam). Absent from unit-test builds like every other
/// production seam in this crate; ordinary tests inject a deterministic
/// closure instead (see `transaction.rs`'s own `never_read_clock` and
/// per-test closures).
///
/// A pre-`UNIX_EPOCH` system clock is treated as `0` rather than panicking:
/// this value only ever becomes a diagnostic capture timestamp, never a
/// safety-relevant input, so a defensive fallback is preferable to crashing
/// an otherwise-safe transaction over a misconfigured clock.
///
/// Not `#[cfg(not(test))]`: unlike the library's own production seams, this
/// helper lives in the binary crate itself, which the test harness build
/// (`cargo test --all-targets`) compiles with `cfg(test)` active for `main`
/// too; gating it the library's way would make `main` fail to compile under
/// that harness. It performs no hardware access at all (a wall-clock read,
/// not a device open), so unlike a `LinuxStatusHost`/`open_default_thermal_reader`
/// style seam, it is not itself something the ordinary test suite needs to
/// keep unreachable -- `main` is simply never invoked by `cargo test`.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn production_now_unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() -> std::process::ExitCode {
    let code = match std::env::args().nth(1).as_deref() {
        Some("-h" | "--help") => {
            let mut stdout = std::io::stdout().lock();
            write_help(&mut stdout)
        }
        _ => {
            eprintln!("framework-fanctl status requires Linux x86-64");
            framework_fan::status::ExitCode::Transport
        }
    };
    std::process::ExitCode::from(code.get())
}
