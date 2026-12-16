use std::process::Command;

#[test]
fn test_cli_help_lists_v2_subcommands() {
    let output = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
        .arg("--help")
        .output()
        .expect("run vesapa-galaxy --help");

    assert!(output.status.success(), "help should exit 0");
    let stdout = String::from_utf8_lossy(&output.stdout);
    for cmd in [
        "accounts", "brain", "central", "spawn", "ls", "status", "read", "send", "close",
    ] {
        assert!(
            stdout.contains(cmd),
            "expected --help to mention '{cmd}', got:\n{stdout}"
        );
    }
}

#[test]
fn test_cli_version_reports_v2() {
    let output = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
        .arg("--version")
        .output()
        .expect("run vesapa-galaxy --version");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("vesapa-galaxy 0.2.0"),
        "unexpected version output: {stdout}"
    );
}

#[test]
fn test_cli_spawn_help_lists_expected_options() {
    let output = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
        .args(["spawn", "--help"])
        .output()
        .expect("run vesapa-galaxy spawn --help");

    assert!(output.status.success(), "spawn --help should exit 0");
    let stdout = String::from_utf8_lossy(&output.stdout);
    for flag in [
        "--name",
        "--repo",
        "--runtime",
        "--role",
        "--account",
        "--model",
        "--effort",
        "--mode",
        "--base-ref",
        "--worktree-dir",
        "--on",
        "--task",
        "--task-file",
        "--no-notify",
        "--no-auto-trust",
        "--json",
    ] {
        assert!(
            stdout.contains(flag),
            "expected spawn --help to mention '{flag}', got:\n{stdout}"
        );
    }
}
