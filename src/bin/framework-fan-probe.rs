//! `framework-fan-probe`: the operator-only, read-only component-isolation
//! diagnostic for Phase 4.5's suspend/resume investigation (Slice 4.5.2).
//!
//! See `framework_fan::probe`'s module doc comment for the closed mode set,
//! the structural read-only proof, and why this is a checked-in binary
//! rather than a feature-gated test target. This file stays a thin adapter
//! -- argument forwarding, presentation, and exit-code mapping only --
//! mirroring `framework-fand.rs`'s established binary style.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> std::process::ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut stdout = std::io::stdout().lock();
    let code = framework_fan::probe::run_production_cli(arguments, &mut stdout);
    std::process::ExitCode::from(code.get())
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() -> std::process::ExitCode {
    eprintln!("framework-fan-probe requires Linux x86-64");
    std::process::ExitCode::from(framework_fan::status::ExitCode::Transport.get())
}
