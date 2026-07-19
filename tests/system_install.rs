//! Filesystem-only tests for the explicit manual system-service installer.
//!
//! Every installer execution here supplies a fresh temporary `--root`; the
//! script must never invoke sysusers, udev, systemctl, or write a live host
//! path in this mode. No test installs, enables, starts, stops, or otherwise
//! interacts with a real service or `/dev/cros_ec`.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    alternate_config: PathBuf,
    systemctl_log: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "framework-fan-system-install-{}-{sequence}",
            std::process::id()
        ));
        let root = base.join("root");
        fs::create_dir_all(&root).expect("create staging root");
        let alternate_config = base.join("alternate.toml");
        let systemctl_log = base.join("systemctl.log");
        fs::write(&alternate_config, b"replacement must not win\n")
            .expect("write alternate config");
        Self {
            base,
            root,
            alternate_config,
            systemctl_log,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.base).ok();
    }
}

fn manifest_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn installer() -> PathBuf {
    manifest_dir().join("packaging/install-systemd.sh")
}

fn sleep_hook() -> PathBuf {
    manifest_dir().join("systemd/framework-fan-sleep")
}

fn source_config() -> PathBuf {
    manifest_dir().join("config/framework-fan.toml")
}

fn run_installer(root: &Path, config: &Path) -> std::process::Output {
    let test_binary = std::env::current_exe().expect("current test executable");
    Command::new("bash")
        .arg(installer())
        .arg("--root")
        .arg(root)
        .arg("--fand")
        .arg(&test_binary)
        .arg("--fanctl")
        .arg(&test_binary)
        .arg("--config")
        .arg(config)
        .output()
        .expect("run staged installer")
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path)
        .expect("installed metadata")
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn staged_install_contains_the_exact_service_assets_and_safe_modes() {
    let fixture = Fixture::new();
    let output = run_installer(&fixture.root, &source_config());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let expected = [
        ("usr/local/bin/framework-fand", 0o755),
        ("usr/local/bin/framework-fanctl", 0o755),
        ("usr/lib/systemd/system/framework-fan.service", 0o644),
        ("usr/lib/sysusers.d/framework-fan.conf", 0o644),
        ("usr/lib/udev/rules.d/70-framework-fan.rules", 0o644),
        ("usr/lib/systemd/system-sleep/framework-fan", 0o755),
        ("etc/framework-fan/config.toml", 0o640),
    ];
    for (relative, expected_mode) in expected {
        let path = fixture.root.join(relative);
        assert!(path.is_file(), "{}", path.display());
        assert_eq!(mode(&path), expected_mode, "{}", path.display());
    }

    assert_eq!(
        fs::read(fixture.root.join("etc/framework-fan/config.toml")).unwrap(),
        fs::read(source_config()).unwrap()
    );
    for (installed, source) in [
        (
            "usr/lib/systemd/system/framework-fan.service",
            "systemd/framework-fan.service",
        ),
        (
            "usr/lib/sysusers.d/framework-fan.conf",
            "systemd/framework-fan.sysusers",
        ),
        (
            "usr/lib/udev/rules.d/70-framework-fan.rules",
            "udev/70-framework-fan.rules",
        ),
        (
            "usr/lib/systemd/system-sleep/framework-fan",
            "systemd/framework-fan-sleep",
        ),
    ] {
        assert_eq!(
            fs::read(fixture.root.join(installed)).unwrap(),
            fs::read(manifest_dir().join(source)).unwrap(),
            "{installed}"
        );
    }
    assert!(String::from_utf8_lossy(&output.stdout).contains("not enabled or started"));
}

fn write_fake_systemctl(fixture: &Fixture, create_marker: bool) -> PathBuf {
    let fake = fixture.base.join("systemctl");
    let marker_action = if create_marker {
        r#"if [ "$1" = "kill" ]; then touch "$FRAMEWORK_FAN_TEST_RUNTIME_DIR/framework-fand.quiesced"; fi"#
    } else {
        ""
    };
    fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$FRAMEWORK_FAN_TEST_SYSTEMCTL_LOG\"\n{marker_action}\nexit 0\n"
        ),
    )
    .expect("write fake systemctl");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755))
        .expect("make fake systemctl executable");
    fake
}

fn run_sleep_hook(fixture: &Fixture, phase: &str, create_marker: bool) -> std::process::Output {
    let runtime_dir = fixture.base.join("runtime");
    fs::create_dir_all(&runtime_dir).expect("create fake runtime directory");
    let fake_systemctl = write_fake_systemctl(fixture, create_marker);
    Command::new("bash")
        .arg(sleep_hook())
        .arg(phase)
        .arg("suspend")
        .env("FRAMEWORK_FAN_SLEEP_HOOK_TESTING", "1")
        .env("FRAMEWORK_FAN_TEST_SYSTEMCTL", fake_systemctl)
        .env("FRAMEWORK_FAN_TEST_SYSTEMCTL_LOG", &fixture.systemctl_log)
        .env("FRAMEWORK_FAN_TEST_RUNTIME_DIR", runtime_dir)
        .env("FRAMEWORK_FAN_TEST_WAIT_STEPS", "1")
        .env("FRAMEWORK_FAN_TEST_SLEEP", "/bin/true")
        .output()
        .expect("run sleep hook")
}

#[test]
fn sleep_hook_quiesces_before_sleep_and_resumes_afterward() {
    let fixture = Fixture::new();
    let pre = run_sleep_hook(&fixture, "pre", true);
    assert!(
        pre.status.success(),
        "{}",
        String::from_utf8_lossy(&pre.stderr)
    );
    let pre_log = fs::read_to_string(&fixture.systemctl_log).unwrap();
    assert!(pre_log.contains("is-active --quiet framework-fan.service"));
    assert!(pre_log.contains("kill --kill-whom=main --signal=SIGUSR1 framework-fan.service"));

    fs::write(&fixture.systemctl_log, b"").unwrap();
    let post = run_sleep_hook(&fixture, "post", false);
    assert!(
        post.status.success(),
        "{}",
        String::from_utf8_lossy(&post.stderr)
    );
    let post_log = fs::read_to_string(&fixture.systemctl_log).unwrap();
    assert!(post_log.contains("kill --kill-whom=main --signal=SIGUSR2 framework-fan.service"));
}

#[test]
fn sleep_hook_timeout_is_bounded_and_does_not_block_suspend() {
    let fixture = Fixture::new();
    let output = run_sleep_hook(&fixture, "pre", false);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("timed out"));
}

#[test]
fn staged_reinstall_preserves_an_existing_operator_configuration() {
    let fixture = Fixture::new();
    assert!(
        run_installer(&fixture.root, &source_config())
            .status
            .success()
    );
    let installed = fixture.root.join("etc/framework-fan/config.toml");
    let original = fs::read(&installed).unwrap();

    let output = run_installer(&fixture.root, &fixture.alternate_config);
    assert!(output.status.success());
    assert_eq!(fs::read(installed).unwrap(), original);
    assert!(String::from_utf8_lossy(&output.stdout).contains("preserving existing configuration"));
}

#[test]
fn installer_rejects_relative_or_live_root_overrides() {
    for root in [Path::new("relative"), Path::new("/")] {
        let output = run_installer(root, &source_config());
        assert!(!output.status.success(), "{}", root.display());
    }
}

#[test]
fn manual_make_target_has_a_config_source_and_never_starts_the_service() {
    let makefile = fs::read_to_string(manifest_dir().join("Makefile")).unwrap();
    assert!(makefile.contains("install-systemd:"));
    assert!(makefile.contains("SYSTEM_CONFIG ?= $(CURDIR)/config/framework-fan.toml"));

    let script = fs::read_to_string(installer()).expect("installer script");
    assert!(!script.contains("systemctl enable"));
    assert!(!script.contains("systemctl start"));
    assert!(!script.contains("systemctl restart"));
    assert!(!script.contains("systemctl enable --now"));
    assert!(script.contains("systemctl is-active --quiet framework-fan.service"));
    assert!(script.contains("pgrep -x framework-fand"));
}

#[test]
fn manual_make_target_uses_the_shipped_config_by_default() {
    let shipped = source_config();
    let config = fs::read_to_string(&shipped).expect("shipped system configuration");
    assert!(config.contains("stop_behavior = \"baseline\""));
    assert!(config.contains("[policy]"));

    let output = Command::new("make")
        .args(["-n", "install-systemd", "CARGO=/bin/true", "SUDO=/bin/true"])
        .current_dir(manifest_dir())
        .output()
        .expect("dry-run default Make install");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains(shipped.to_str().unwrap()));
}

#[test]
fn manual_make_target_rejects_a_missing_config_before_build_or_sudo() {
    let output = Command::new("make")
        .arg("install-systemd")
        .arg("SYSTEM_CONFIG=/definitely/missing/framework-fan.toml")
        .current_dir(manifest_dir())
        .output()
        .expect("run Make input guard");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("regular, non-symlink file"), "{stderr}");
}
