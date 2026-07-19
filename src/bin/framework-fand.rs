//! `framework-fand`: the policy daemon binary (design §16, §20).
//!
//! Phase 4 Slice 4.8: only `--config FILE --observe --foreground [--record
//! OUTPUT.jsonl]` is implemented. Mutating (non-observe) mode is Slice
//! 4.9's own job; `framework_fan::daemon::observe::run_cli` refuses it with
//! a structured, distinct exit code rather than this binary special-casing
//! it. This file is a thin adapter over `framework_fan::daemon::observe::run_production_cli`
//! -- argument forwarding, presentation, and exit-code mapping only,
//! mirroring `framework-fanctl.rs`'s own established binary style.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> std::process::ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut stdout = std::io::stdout().lock();
    let code = framework_fan::daemon::observe::run_production_cli(arguments, &mut stdout);
    std::process::ExitCode::from(code.get())
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() -> std::process::ExitCode {
    eprintln!("framework-fand requires Linux x86-64");
    std::process::ExitCode::from(framework_fan::status::ExitCode::Transport.get())
}
