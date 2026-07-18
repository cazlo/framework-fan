#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> std::process::ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut stdout = std::io::stdout().lock();

    let code = if let Some("profiles" | "validate") = arguments.first().map(String::as_str) {
        let policy = framework_fan::platform::direct_apu_profile_policy();
        framework_fan::config::run_cli(
            arguments,
            |path: &str| std::fs::read_to_string(path),
            &policy,
            &mut stdout,
        )
    } else {
        let mut host = framework_fan::status::LinuxStatusHost;
        framework_fan::status::run_cli(
            arguments,
            &mut host,
            framework_fan::ec::open_default_thermal_reader,
            &mut stdout,
        )
    };
    std::process::ExitCode::from(code.get())
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() -> std::process::ExitCode {
    eprintln!("framework-fanctl status requires Linux x86-64");
    std::process::ExitCode::from(framework_fan::status::ExitCode::Transport.get())
}
