use std::process::Command;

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

#[test]
fn global_help_lists_every_supported_subcommand_and_succeeds() {
    for flag in ["-h", "--help"] {
        let output = Command::new(env!("CARGO_BIN_EXE_framework-fanctl"))
            .arg(flag)
            .output()
            .expect("framework-fanctl should run");

        assert!(output.status.success(), "{flag}");
        assert_eq!(output.stdout, HELP.as_bytes(), "{flag}");
        assert!(output.stderr.is_empty(), "{flag}");
    }
}
