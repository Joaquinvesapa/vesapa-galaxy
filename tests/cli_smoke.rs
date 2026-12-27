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
        "accounts", "brain", "central", "spawn", "ls", "overlap", "status", "read", "send",
        "close", "map", "design",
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

#[test]
fn test_cli_lifecycle_subcommands_help_list_expected_options() {
    let cases: &[(&[&str], &[&str])] = &[
        (&["ls", "--help"], &["--all", "--json", "--hc-bin"]),
        (&["overlap", "--help"], &["--repo", "--json", "--hc-bin"]),
        (&["status", "--help"], &["--json", "--hc-bin"]),
        (
            &["read", "--help"],
            &["--report", "--screen", "--lines", "--hc-bin"],
        ),
        (&["send", "--help"], &["--force", "--hc-bin"]),
        (
            &["close", "--help"],
            &[
                "--keep-worktree",
                "--delete-branch",
                "--force",
                "--json",
                "--hc-bin",
            ],
        ),
        (
            &["map", "--help"],
            &[
                "--json",
                "--port",
                "--no-open",
                "--hc-bin",
                "--herdr-app-bin",
                "--hyprctl-bin",
                "--webapp-bin",
                "--xdg-open-bin",
            ],
        ),
        (&["brain", "--help"], &["init", "add-project", "status"]),
        (&["brain", "init", "--help"], &["--force", "--json"]),
        (
            &["brain", "add-project", "--help"],
            &["--repo", "--force", "--json"],
        ),
        (&["brain", "status", "--help"], &["--json"]),
        (
            &["design", "--help"],
            &[
                "new", "assign", "ls", "show", "checkout", "publish", "change", "undo", "choose",
                "wait", "done", "open",
            ],
        ),
        (
            &["design", "new", "--help"],
            &["--project", "--brief", "--json", "--hc-bin"],
        ),
        (
            &["design", "change", "--help"],
            &["--add", "--json", "--hc-bin"],
        ),
        (
            &["design", "choose", "--help"],
            &["--none", "--json", "--hc-bin"],
        ),
        (
            &["design", "wait", "--help"],
            &["--timeout", "--json", "--hc-bin"],
        ),
        (
            &["central", "--help"],
            &[
                "--here",
                "--init",
                "--model",
                "--effort",
                "--autocompact",
                "--name",
                "--space",
                "--resume",
                "--claude-bin",
                "--herdr-app-bin",
                "--dry-run",
                "--json",
            ],
        ),
    ];

    for (args, flags) in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
            .args(*args)
            .output()
            .expect("run subcommand --help");
        assert!(output.status.success(), "{args:?} should exit 0");
        let stdout = String::from_utf8_lossy(&output.stdout);
        for flag in *flags {
            assert!(
                stdout.contains(flag),
                "expected {args:?} to mention '{flag}', got:\n{stdout}"
            );
        }
    }
}
