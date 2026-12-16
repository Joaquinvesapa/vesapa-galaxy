use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Output};

/// Thin, testable wrapper around the `herdr-core` (`hc`) CLI.
#[derive(Debug, Clone)]
pub struct HcClient {
    bin: String,
}

#[derive(Debug, Clone)]
pub struct HcRunSpec {
    pub name: String,
    pub cwd: PathBuf,
    pub machine: Option<String>,
    pub labels: Vec<(String, String)>,
    pub no_notify: bool,
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcRunResult {
    pub address: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub turn: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcTerminalSummary {
    pub address: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Empty when the terminal is unnamed (`hc` omits the field).
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub turn: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcTerminalStatus {
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub msg: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcTerminalDetail {
    pub address: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Empty when the terminal is unnamed (`hc` omits the field).
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub status: Option<HcTerminalStatus>,
    #[serde(default)]
    pub turn: Option<u64>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct HcLsResponse {
    #[serde(default)]
    terminals: Vec<HcTerminalSummary>,
}

impl HcClient {
    pub fn new(bin: String) -> Self {
        let trimmed = bin.trim();
        let resolved = if trimmed.is_empty() {
            "hc".to_string()
        } else {
            trimmed.to_string()
        };
        Self { bin: resolved }
    }

    pub fn bin(&self) -> &str {
        &self.bin
    }

    pub fn run_bg(&self, spec: &HcRunSpec) -> Result<HcRunResult> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["run", "--bg", "--json", "--name", &spec.name, "--cwd"])
            .arg(&spec.cwd);

        if let Some(machine) = spec.machine.as_deref() {
            cmd.args(["--on", machine]);
        }
        if spec.no_notify {
            cmd.arg("--no-notify");
        }
        for (k, v) in &spec.labels {
            cmd.arg("--label").arg(format!("{k}={v}"));
        }
        if !spec.argv.is_empty() {
            cmd.arg("--").args(&spec.argv);
        }

        let output = self.exec(cmd, "run")?;
        serde_json::from_slice(&output.stdout)
            .with_context(|| format!("failed to parse `{} run --bg` JSON output", self.bin))
    }

    pub fn ls(&self, all: bool, labels: &[(&str, &str)]) -> Result<Vec<HcTerminalSummary>> {
        let mut cmd = Command::new(&self.bin);
        cmd.arg("ls");
        if all {
            cmd.arg("--all");
        }
        for (k, v) in labels {
            cmd.arg("--label").arg(format!("{k}={v}"));
        }
        cmd.arg("--json");

        let output = self.exec(cmd, "ls")?;
        let parsed: HcLsResponse = serde_json::from_slice(&output.stdout)
            .with_context(|| format!("failed to parse `{} ls --json` output", self.bin))?;
        Ok(parsed.terminals)
    }

    pub fn get(&self, target: &str) -> Result<HcTerminalDetail> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["get", "--json", target]);

        let output = self.exec(cmd, "get")?;
        serde_json::from_slice(&output.stdout)
            .with_context(|| format!("failed to parse `{} get {target}` JSON output", self.bin))
    }

    pub fn keys(&self, target: &str, keys: &[&str]) -> Result<()> {
        if keys.is_empty() {
            bail!("`{} keys` requires at least one key name", self.bin);
        }
        let mut cmd = Command::new(&self.bin);
        cmd.arg("keys").arg(target).args(keys);
        self.exec(cmd, "keys")?;
        Ok(())
    }

    pub fn send(&self, target: &str, message: &str, force: bool) -> Result<()> {
        let mut cmd = Command::new(&self.bin);
        cmd.arg("send");
        if force {
            cmd.arg("--force");
        }
        cmd.arg(target).arg(message);
        self.exec(cmd, "send")?;
        Ok(())
    }

    pub fn read(&self, target: &str, lines: usize) -> Result<String> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["read", "--lines", &lines.to_string(), target]);
        let output = self.exec(cmd, "read")?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    pub fn kill(&self, target: &str) -> Result<()> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["kill", target]);
        self.exec(cmd, "kill")?;
        Ok(())
    }

    pub fn rm(&self, target: &str) -> Result<()> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["rm", target]);
        self.exec(cmd, "rm")?;
        Ok(())
    }

    fn exec(&self, mut cmd: Command, subcmd: &str) -> Result<Output> {
        let output = cmd
            .output()
            .with_context(|| format!("failed to execute `{} {subcmd}`", self.bin))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() {
                stderr
            } else if !stdout.is_empty() {
                stdout
            } else {
                format!("exit status {}", output.status)
            };
            bail!(
                "`{} {subcmd}` failed ({}): {detail}",
                self.bin,
                output.status
            );
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn make_stub_hc(dir: &std::path::Path, script: &str) -> HcClient {
        let path = dir.join("stub-hc");
        fs::write(&path, script).unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
        HcClient::new(path.to_string_lossy().into_owned())
    }

    #[test]
    fn test_hc_client_parses_all_commands_against_stub() {
        let tmp = TempDir::new().unwrap();
        let log_file = tmp.path().join("calls.log");
        let script = format!(
            r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{log}"
case "$1" in
  run)
    echo '{{"address":"t10f","agent":"agy","cwd":"/tmp/wt","name":"demo","parent":"t74","state":"live","turn":0}}'
    ;;
  ls)
    echo '{{"terminals":[{{"address":"t10f","agent":"agy","cwd":"/tmp/wt","name":"demo","parent":"t74","state":"live","status":"working","turn":1}}]}}'
    ;;
  get)
    echo '{{"address":"t10f","agent":"agy","cwd":"/tmp/wt","name":"demo","parent":"t74","state":"live","status":{{"app":"antigravity","msg":"Trust this folder?","state":"blocked"}},"turn":0,"labels":{{"galaxy":"1","slug":"demo"}}}}'
    ;;
  read)
    echo "line 1"
    echo "line 2"
    ;;
  keys|send|kill|rm)
    ;;
  *)
    echo "bad subcmd: $1" >&2
    exit 2
    ;;
esac
"#,
            log = log_file.display()
        );

        let hc = make_stub_hc(tmp.path(), &script);

        let run_res = hc
            .run_bg(&HcRunSpec {
                name: "demo".to_string(),
                cwd: PathBuf::from("/tmp/wt"),
                machine: Some("box-1".to_string()),
                labels: vec![("galaxy".to_string(), "1".to_string())],
                no_notify: true,
                argv: vec!["echo".to_string(), "hi".to_string()],
            })
            .unwrap();
        assert_eq!(run_res.address, "t10f");
        assert_eq!(run_res.name, "demo");
        assert_eq!(run_res.parent.as_deref(), Some("t74"));

        let list = hc.ls(true, &[("galaxy", "1")]).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].address, "t10f");
        assert_eq!(list[0].status.as_deref(), Some("working"));

        let detail = hc.get("demo").unwrap();
        assert_eq!(detail.labels.get("slug").map(String::as_str), Some("demo"));
        assert_eq!(
            detail.status.as_ref().and_then(|s| s.msg.as_deref()),
            Some("Trust this folder?")
        );

        hc.keys("demo", &["enter"]).unwrap();
        hc.send("demo", "continue", true).unwrap();
        let screen = hc.read("demo", 50).unwrap();
        assert!(screen.contains("line 2"));
        hc.kill("demo").unwrap();
        hc.rm("demo").unwrap();

        let calls = fs::read_to_string(&log_file).unwrap();
        assert!(calls.contains("keys demo enter"));
        assert!(calls.contains("send --force demo continue"));
        assert!(calls.contains("read --lines 50 demo"));
        assert!(calls.contains("kill demo"));
        assert!(calls.contains("rm demo"));
    }

    #[test]
    fn test_hc_client_default_bin_fallback_and_empty_keys_guard() {
        let hc = HcClient::new("   ".to_string());
        assert_eq!(hc.bin(), "hc");
        let err = hc.keys("demo", &[]).unwrap_err().to_string();
        assert!(err.contains("at least one key"));
    }
}
