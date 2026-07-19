//! `framework-fand`: the policy daemon binary (design §16, §20).
//!
//! Two invocation forms (design §16):
//!
//! ```text
//! framework-fand --config FILE --observe --foreground [--record OUTPUT.jsonl] [--log-level info|debug]
//! framework-fand --config FILE --foreground [--log-level info|debug]
//! ```
//!
//! This file dispatches on `--observe`'s literal presence in `argv` --
//! `--observe` given routes to `framework_fan::daemon::observe::run_production_cli`
//! (Phase 4 Slice 4.8; structurally cannot reach `crate::ec`/
//! `crate::transaction` -- see that module's own doc comment), its absence
//! routes to `framework_fan::daemon::mutating::run_production_cli` (Phase 4
//! Slice 4.9; the only path this binary has to a real EC write, gated on
//! every startup prerequisite -- configuration, platform, `[policy]`,
//! runtime directory, and the mutation lock -- before opening the
//! write-capable transport). Never both: this dispatch, not either
//! subcommand's own argument parser, is what keeps an `--observe` run from
//! ever reaching the mutating arm's symbols at all. This file otherwise
//! stays a thin adapter -- argument forwarding, presentation, and exit-code
//! mapping only -- mirroring `framework-fanctl.rs`'s own established binary
//! style.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> std::process::ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut stdout = std::io::stdout().lock();
    let code = if arguments.iter().any(|argument| argument == "--observe") {
        framework_fan::daemon::observe::run_production_cli(arguments, &mut stdout)
    } else {
        framework_fan::daemon::mutating::run_production_cli(arguments, &mut stdout)
    };
    std::process::ExitCode::from(code.get())
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() -> std::process::ExitCode {
    eprintln!("framework-fand requires Linux x86-64");
    std::process::ExitCode::from(framework_fan::status::ExitCode::Transport.get())
}
