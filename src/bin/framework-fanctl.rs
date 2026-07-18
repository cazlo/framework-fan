#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> std::process::ExitCode {
    let mut host = framework_fan::status::LinuxStatusHost;
    let mut stdout = std::io::stdout().lock();
    let code = framework_fan::status::run_cli(
        std::env::args().skip(1),
        &mut host,
        framework_fan::ec::open_default_thermal_reader,
        &mut stdout,
    );
    std::process::ExitCode::from(code.get())
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() -> std::process::ExitCode {
    eprintln!("framework-fanctl status requires Linux x86-64");
    std::process::ExitCode::from(framework_fan::status::ExitCode::Transport.get())
}
