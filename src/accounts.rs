use crate::hc::{env_timeout_ms, output_with_deadline};
use crate::paths::{Paths, validate_account_name};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Deadline for `agy usage --json`. `spawn --account auto` calls it while holding the run's lock
/// and the parent's shared lock, so a hung network request or login prompt cannot block forever.
const USAGE_TIMEOUT: Duration = Duration::from_secs(30);
const USAGE_TIMEOUT_ENV: &str = "VESAPA_GALAXY_AGY_USAGE_TIMEOUT_MS";

const DEV_TOOLING_SYMLINKS: &[&str] = &[".gitconfig", ".ssh", ".config", ".local", ".cache"];

const PRESERVED_ENV_FALLBACKS: &[(&str, &str)] = &[
    ("XDG_CONFIG_HOME", ".config"),
    ("XDG_CACHE_HOME", ".cache"),
    ("XDG_DATA_HOME", ".local/share"),
    ("XDG_STATE_HOME", ".local/state"),
    ("CARGO_HOME", ".cargo"),
    ("RUSTUP_HOME", ".rustup"),
    ("GOPATH", "go"),
    ("NPM_CONFIG_CACHE", ".npm"),
    ("GNUPGHOME", ".gnupg"),
];

const TOKEN_REL_PATH: &str = ".gemini/antigravity-cli/antigravity-oauth-token";
const CONVERSATIONS_REL_PATH: &str = ".gemini/antigravity-cli/conversations";
const ONBOARDING_REL_PATH: &str = ".gemini/antigravity-cli/cache/onboarding.json";
const SETTINGS_REL_PATH: &str = ".gemini/antigravity-cli/settings.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountInfo {
    pub name: String,
    pub kind: String,
    pub home: PathBuf,
    pub has_token: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuotaBucket {
    pub remaining_fraction: f64,
    pub reset_time: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AccountUsage {
    pub name: String,
    pub kind: String,
    pub gemini_5h: Option<QuotaBucket>,
    pub gemini_weekly: Option<QuotaBucket>,
    pub third_party_5h: Option<QuotaBucket>,
    pub third_party_weekly: Option<QuotaBucket>,
    /// The interactive first-run setup (theme, terms) is unfinished, so a child would block on it.
    #[serde(default)]
    pub setup_pending: bool,
    pub error: Option<String>,
}

impl AccountUsage {
    fn with_error(account: &AccountInfo, error: String) -> Self {
        Self {
            name: account.name.clone(),
            kind: account.kind.clone(),
            gemini_5h: None,
            gemini_weekly: None,
            third_party_5h: None,
            third_party_weekly: None,
            setup_pending: is_setup_pending(&account.home),
            error: Some(error),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawUsageResponse {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    command: Option<RawUsageCommand>,
}

#[derive(Debug, Deserialize)]
struct RawUsageCommand {
    #[serde(default)]
    data: Option<RawUsageData>,
}

#[derive(Debug, Deserialize)]
struct RawUsageData {
    #[serde(default)]
    groups: Vec<RawUsageGroup>,
}

#[derive(Debug, Deserialize)]
struct RawUsageGroup {
    #[serde(default)]
    buckets: Vec<RawUsageBucket>,
}

#[derive(Debug, Deserialize)]
struct RawUsageBucket {
    id: String,
    remaining_fraction: f64,
    #[serde(default)]
    reset_time: Option<String>,
}

/// Builds the environment variable overrides for an isolated `agy` account directory.
///
/// Sets `HOME=<account_dir>`, `VESAPA_GALAXY_REAL_HOME=<real_home>`, and
/// `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`, while keeping developer tooling paths anchored at
/// `paths.real_home` (or their existing non-empty environment values).
pub fn build_isolated_env(paths: &Paths, account_dir: &Path) -> Vec<(String, String)> {
    build_isolated_env_with(paths, account_dir, |key| std::env::var_os(key))
}

fn build_isolated_env_with<F>(
    paths: &Paths,
    account_dir: &Path,
    mut get_env: F,
) -> Vec<(String, String)>
where
    F: FnMut(&str) -> Option<OsString>,
{
    let mut env = Vec::with_capacity(4 + PRESERVED_ENV_FALLBACKS.len());
    env.push((
        "HOME".to_string(),
        account_dir.to_string_lossy().into_owned(),
    ));
    env.push((
        crate::paths::REAL_HOME_ENV.to_string(),
        paths.real_home.to_string_lossy().into_owned(),
    ));
    env.push((
        "AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string(),
        "1".to_string(),
    ));

    for (key, rel_fallback) in PRESERVED_ENV_FALLBACKS {
        let existing = get_env(key).filter(|v| !v.is_empty()).filter(|v| {
            // Per the XDG Base Directory Specification, relative XDG_* paths are ignored.
            if key.starts_with("XDG_") {
                Path::new(v).is_absolute()
            } else {
                true
            }
        });
        let val = match existing {
            Some(v) => v.to_string_lossy().into_owned(),
            None => paths
                .real_home
                .join(rel_fallback)
                .to_string_lossy()
                .into_owned(),
        };
        env.push(((*key).to_string(), val));
    }

    // Only set GIT_CONFIG_GLOBAL when inherited or when ~/.gitconfig actually exists;
    // setting it unconditionally to a missing ~/.gitconfig makes git ignore
    // $XDG_CONFIG_HOME/git/config and fail `git config --global --list`.
    if let Some(existing) = get_env("GIT_CONFIG_GLOBAL").filter(|v| !v.is_empty()) {
        env.push((
            "GIT_CONFIG_GLOBAL".to_string(),
            existing.to_string_lossy().into_owned(),
        ));
    } else {
        let dot_gitconfig = paths.real_home.join(".gitconfig");
        if dot_gitconfig.exists() {
            env.push((
                "GIT_CONFIG_GLOBAL".to_string(),
                dot_gitconfig.to_string_lossy().into_owned(),
            ));
        }
    }

    env
}

/// Builds the environment variable overrides for running `agy` under either `"default"`
/// (system keyring account) or a validated existing isolated profile.
pub fn build_agy_env(paths: &Paths, account: &str) -> Result<Vec<(String, String)>> {
    if account == "default" {
        return Ok(vec![(
            "HOME".to_string(),
            paths.real_home.to_string_lossy().into_owned(),
        )]);
    }

    let account_dir = ensure_existing_account_dir(paths, account)?;
    Ok(build_isolated_env(paths, &account_dir))
}

/// Creates a new isolated `agy` profile under `<data_dir>/agy-accounts/<name>` and,
/// unless `no_login` is true, runs `<agy_bin> acp --login` interactively.
pub fn add_account(
    paths: &Paths,
    name: &str,
    no_login: bool,
    agy_bin: &str,
) -> Result<AccountInfo> {
    validate_account_name(name)?;
    let accounts_dir = ensure_accounts_dir(paths)?;
    let account_dir = accounts_dir.join(name);

    match fs::symlink_metadata(&account_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "account '{name}' already exists as a symlink (refusing symlink): {}",
                    account_dir.display()
                );
            }
            bail!(
                "account '{name}' already exists at {}",
                account_dir.display()
            );
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect account directory {}",
                    account_dir.display()
                )
            });
        }
    }

    DirBuilder::new()
        .mode(0o700)
        .create(&account_dir)
        .map_err(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                anyhow::anyhow!(
                    "account '{name}' already exists at {}",
                    account_dir.display()
                )
            } else {
                anyhow::Error::new(err).context(format!(
                    "failed to create account directory {}",
                    account_dir.display()
                ))
            }
        })?;

    let setup_result: Result<()> = (|| {
        set_dir_mode_0700(&account_dir)?;

        let gemini_dir = account_dir.join(".gemini");
        DirBuilder::new()
            .mode(0o700)
            .create(&gemini_dir)
            .with_context(|| {
                format!(
                    "failed to create .gemini directory {}",
                    gemini_dir.display()
                )
            })?;
        set_dir_mode_0700(&gemini_dir)?;

        for entry in DEV_TOOLING_SYMLINKS {
            let src = paths.real_home.join(entry);
            if src.exists() {
                let dst = account_dir.join(entry);
                symlink(&src, &dst).with_context(|| {
                    format!(
                        "failed to symlink developer tooling {} -> {}",
                        dst.display(),
                        src.display()
                    )
                })?;
            }
        }

        Ok(())
    })();

    if let Err(err) = setup_result {
        let _ = fs::remove_dir_all(&account_dir);
        return Err(err);
    }

    if !no_login {
        let agy_bin = resolve_agy_bin(agy_bin);
        let env_vars = build_isolated_env(paths, &account_dir);
        // No time limit: interactive login waits for the person to finish signing in.
        let status_res = Command::new(agy_bin)
            .args(["acp", "--login"])
            .envs(env_vars)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status();

        match status_res {
            Ok(status) if status.success() => {}
            Ok(status) => {
                if !has_token_file(&account_dir) {
                    let _ = fs::remove_dir_all(&account_dir);
                }
                bail!("`{agy_bin} acp --login` failed for account '{name}' with status {status}");
            }
            Err(err) => {
                if !has_token_file(&account_dir) {
                    let _ = fs::remove_dir_all(&account_dir);
                }
                bail!("failed to spawn `{agy_bin} acp --login` for account '{name}': {err}");
            }
        }
    }

    Ok(AccountInfo {
        name: name.to_string(),
        kind: "isolated".to_string(),
        has_token: has_token_file(&account_dir),
        home: account_dir,
    })
}

/// Lists `"default"` followed by sorted real subdirectories under `<data_dir>/agy-accounts/`.
/// Symlinks inside `agy-accounts/` are ignored.
pub fn list_accounts(paths: &Paths) -> Result<Vec<AccountInfo>> {
    let mut accounts = vec![AccountInfo {
        name: "default".to_string(),
        kind: "system".to_string(),
        home: paths.real_home.clone(),
        has_token: has_token_file(&paths.real_home),
    }];

    let accounts_dir = paths.agy_accounts_dir();
    if !check_accounts_dir_not_symlink(&accounts_dir)? {
        return Ok(accounts);
    }

    let mut isolated = Vec::new();
    let entries = fs::read_dir(&accounts_dir).with_context(|| {
        format!(
            "failed to read accounts directory {}",
            accounts_dir.display()
        )
    })?;

    for entry in entries {
        let entry = entry.with_context(|| {
            format!(
                "failed to read entry inside accounts directory {}",
                accounts_dir.display()
            )
        })?;
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to inspect account entry {}", path.display())
                });
            }
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if validate_account_name(&name).is_err() {
            continue;
        }
        isolated.push(AccountInfo {
            name,
            kind: "isolated".to_string(),
            has_token: has_token_file(&path),
            home: path,
        });
    }

    isolated.sort_by(|a, b| a.name.cmp(&b.name));
    accounts.extend(isolated);
    Ok(accounts)
}

/// Queries `<agy_bin> usage --json` in parallel across all listed accounts, or for a single
/// specified account after validating its existence.
pub fn query_usage(
    paths: &Paths,
    account_filter: Option<&str>,
    agy_bin: &str,
) -> Result<Vec<AccountUsage>> {
    let targets = match account_filter {
        Some("default") => vec![AccountInfo {
            name: "default".to_string(),
            kind: "system".to_string(),
            home: paths.real_home.clone(),
            has_token: has_token_file(&paths.real_home),
        }],
        Some(name) => {
            let account_dir = ensure_existing_account_dir(paths, name)?;
            vec![AccountInfo {
                name: name.to_string(),
                kind: "isolated".to_string(),
                has_token: has_token_file(&account_dir),
                home: account_dir,
            }]
        }
        None => list_accounts(paths)?,
    };

    let agy_bin = resolve_agy_bin(agy_bin);

    let reports = std::thread::scope(|scope| {
        let handles: Vec<_> = targets
            .iter()
            .map(|account| scope.spawn(move || query_single_account(paths, account, agy_bin)))
            .collect();

        handles
            .into_iter()
            .zip(targets.iter())
            .map(|(handle, account)| match handle.join() {
                Ok(report) => report,
                Err(_) => AccountUsage::with_error(
                    account,
                    format!(
                        "internal worker panicked while querying usage for '{}'",
                        account.name
                    ),
                ),
            })
            .collect()
    });

    Ok(reports)
}

fn query_single_account(paths: &Paths, account: &AccountInfo, agy_bin: &str) -> AccountUsage {
    let env_vars = match build_agy_env(paths, &account.name) {
        Ok(env) => env,
        Err(err) => return AccountUsage::with_error(account, err.to_string()),
    };

    let mut cmd = Command::new(agy_bin);
    cmd.args(["usage", "--json"]);
    if account.name == "default" {
        cmd.env_remove("AGY_CLI_FORCE_FILE_TOKEN_STORAGE");
    }
    cmd.envs(env_vars);

    let timeout = env_timeout_ms(USAGE_TIMEOUT_ENV, USAGE_TIMEOUT);
    let output = match output_with_deadline(cmd, timeout) {
        Ok(Some(output)) => output,
        Ok(None) => {
            return AccountUsage::with_error(
                account,
                format!(
                    "`{agy_bin} usage --json` did not answer within {} ms",
                    timeout.as_millis()
                ),
            );
        }
        Err(err) => {
            return AccountUsage::with_error(
                account,
                format!("failed to spawn `{agy_bin} usage --json`: {err}"),
            );
        }
    };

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
        return AccountUsage::with_error(
            account,
            format!(
                "`{agy_bin} usage --json` failed ({}): {detail}",
                output.status
            ),
        );
    }

    parse_usage_json(account, &output.stdout, agy_bin)
}

fn parse_usage_json(account: &AccountInfo, stdout: &[u8], agy_bin: &str) -> AccountUsage {
    let raw: RawUsageResponse = match serde_json::from_slice(stdout) {
        Ok(parsed) => parsed,
        Err(err) => {
            return AccountUsage::with_error(
                account,
                format!("failed to parse `{agy_bin} usage --json` output: {err}"),
            );
        }
    };

    if let Some(status) = raw.status.as_deref()
        && !status.eq_ignore_ascii_case("SUCCESS")
    {
        let detail = raw
            .error
            .unwrap_or_else(|| format!("unexpected status '{status}'"));
        return AccountUsage::with_error(
            account,
            format!("`{agy_bin} usage --json` returned error: {detail}"),
        );
    }

    let Some(data) = raw.command.and_then(|cmd| cmd.data) else {
        return AccountUsage::with_error(
            account,
            format!("`{agy_bin} usage --json` response missing command.data.groups"),
        );
    };

    let mut report = AccountUsage {
        name: account.name.clone(),
        kind: account.kind.clone(),
        gemini_5h: None,
        gemini_weekly: None,
        third_party_5h: None,
        third_party_weekly: None,
        setup_pending: is_setup_pending(&account.home),
        error: None,
    };

    for group in data.groups {
        for bucket in group.buckets {
            let parsed = QuotaBucket {
                remaining_fraction: bucket.remaining_fraction,
                reset_time: bucket.reset_time,
            };
            match bucket.id.as_str() {
                "gemini-5h" => report.gemini_5h = Some(parsed),
                "gemini-weekly" => report.gemini_weekly = Some(parsed),
                "3p-5h" => report.third_party_5h = Some(parsed),
                "3p-weekly" => report.third_party_weekly = Some(parsed),
                _ => {}
            }
        }
    }

    report
}

/// Returns why `report` cannot be picked by `--account auto`, or `None` when it is healthy
/// (no error, first-run setup finished, and its lowest reported Gemini quota is above 0).
pub fn auto_skip_reason(report: &AccountUsage) -> Option<String> {
    if let Some(err) = report.error.as_deref() {
        return Some(err.to_string());
    }
    if report.setup_pending {
        return Some("setup pending".to_string());
    }
    match effective_gemini_quota(report) {
        Some((_, low, _)) if low > 0.0 => None,
        Some(_) => Some(format!(
            "no remaining Gemini quota (5h {}, weekly {})",
            format_pct(report.gemini_5h.as_ref()),
            format_pct(report.gemini_weekly.as_ref()),
        )),
        None => Some("no Gemini quota reported".to_string()),
    }
}

/// Picks the account with the highest remaining Gemini quota among error-free accounts that
/// finished first-run setup and still have quota left (above 0).
///
/// Accounts reporting both Gemini buckets (5-hour and weekly) always rank ahead of accounts that
/// report only one bucket, and are scored by the lower of the two (breaking ties by the higher
/// one). A single-bucket account is picked only when no eligible two-bucket account qualifies.
pub fn pick_best_account(reports: &[AccountUsage]) -> Option<&str> {
    let mut best: Option<(&str, bool, f64, f64)> = None;

    for report in reports {
        if auto_skip_reason(report).is_some() {
            continue;
        }
        let Some((has_both, low, high)) = effective_gemini_quota(report) else {
            continue;
        };

        let is_better = match best {
            None => true,
            Some((_, best_both, best_low, best_high)) => has_both
                .cmp(&best_both)
                .then_with(|| low.total_cmp(&best_low))
                .then_with(|| high.total_cmp(&best_high))
                .is_gt(),
        };

        if is_better {
            best = Some((report.name.as_str(), has_both, low, high));
        }
    }

    best.map(|(name, _, _, _)| name)
}

fn effective_gemini_quota(report: &AccountUsage) -> Option<(bool, f64, f64)> {
    match (report.gemini_5h.as_ref(), report.gemini_weekly.as_ref()) {
        (Some(b5), Some(bw))
            if b5.remaining_fraction.is_finite() && bw.remaining_fraction.is_finite() =>
        {
            Some((
                true,
                b5.remaining_fraction.min(bw.remaining_fraction),
                b5.remaining_fraction.max(bw.remaining_fraction),
            ))
        }
        (Some(b), None) | (None, Some(b)) if b.remaining_fraction.is_finite() => {
            Some((false, b.remaining_fraction, -1.0))
        }
        _ => None,
    }
}

/// Removes an isolated `agy` account directory without touching symlink targets in `real_home`.
///
/// Refuses to remove accounts containing a saved OAuth token or conversations unless `force` is true.
pub fn remove_account(paths: &Paths, name: &str, force: bool) -> Result<PathBuf> {
    validate_account_name(name)?;
    let account_dir = ensure_existing_account_dir(paths, name)?;

    if !force && (has_token_file(&account_dir) || has_conversations(&account_dir)) {
        bail!(
            "account '{name}' at {} contains saved OAuth credentials or conversation history; re-run with --force to remove it",
            account_dir.display()
        );
    }

    fs::remove_dir_all(&account_dir).with_context(|| {
        format!(
            "failed to remove account '{name}' at {}",
            account_dir.display()
        )
    })?;

    Ok(account_dir)
}

pub fn format_accounts_table(accounts: &[AccountInfo]) -> String {
    let name_w = accounts
        .iter()
        .map(|a| a.name.len())
        .max()
        .unwrap_or(4)
        .max("NAME".len());
    let kind_w = accounts
        .iter()
        .map(|a| a.kind.len())
        .max()
        .unwrap_or(4)
        .max("KIND".len());
    let token_w = "keyring".len().max("TOKEN".len());

    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<name_w$}  {:<kind_w$}  {:<token_w$}  HOME",
        "NAME", "KIND", "TOKEN"
    );
    for acct in accounts {
        let token_label = if acct.kind == "system" {
            if acct.has_token { "file" } else { "keyring" }
        } else if acct.has_token {
            "yes"
        } else {
            "no"
        };
        let _ = writeln!(
            out,
            "{:<name_w$}  {:<kind_w$}  {:<token_w$}  {}",
            acct.name,
            acct.kind,
            token_label,
            acct.home.display()
        );
    }
    out
}

pub fn format_usage_table(reports: &[AccountUsage]) -> String {
    let rows: Vec<[String; 9]> = reports
        .iter()
        .map(|r| {
            let status = match &r.error {
                Some(err) => format!("error: {err}"),
                None if r.setup_pending => "setup pending".to_string(),
                None => "ok".to_string(),
            };
            [
                r.name.clone(),
                r.kind.clone(),
                format_pct(r.gemini_5h.as_ref()),
                format_reset(r.gemini_5h.as_ref()),
                format_pct(r.gemini_weekly.as_ref()),
                format_reset(r.gemini_weekly.as_ref()),
                format_pct(r.third_party_5h.as_ref()),
                format_pct(r.third_party_weekly.as_ref()),
                status,
            ]
        })
        .collect();

    let headers = [
        "NAME",
        "KIND",
        "GEMINI 5H",
        "5H RESET",
        "GEMINI WK",
        "WK RESET",
        "3P 5H",
        "3P WK",
        "STATUS",
    ];

    let mut widths = headers.map(str::len);
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            if cell.len() > widths[i] {
                widths[i] = cell.len();
            }
        }
    }

    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {:<w5$}  {:<w6$}  {:<w7$}  {}",
        headers[0],
        headers[1],
        headers[2],
        headers[3],
        headers[4],
        headers[5],
        headers[6],
        headers[7],
        headers[8],
        w0 = widths[0],
        w1 = widths[1],
        w2 = widths[2],
        w3 = widths[3],
        w4 = widths[4],
        w5 = widths[5],
        w6 = widths[6],
        w7 = widths[7],
    );

    for row in &rows {
        let _ = writeln!(
            out,
            "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {:<w5$}  {:<w6$}  {:<w7$}  {}",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            row[5],
            row[6],
            row[7],
            row[8],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
            w5 = widths[5],
            w6 = widths[6],
            w7 = widths[7],
        );
    }

    if reports.len() > 1
        && let Some(best) = pick_best_account(reports)
    {
        let _ = writeln!(out, "\nRecommended account: {best}");
    }

    out
}

fn format_pct(bucket: Option<&QuotaBucket>) -> String {
    match bucket {
        Some(b) if b.remaining_fraction.is_finite() => {
            format!("{}%", (b.remaining_fraction * 100.0).round() as i64)
        }
        _ => "-".to_string(),
    }
}

fn format_reset(bucket: Option<&QuotaBucket>) -> String {
    match bucket.and_then(|b| b.reset_time.as_deref()) {
        Some(ts) if !ts.is_empty() => ts.to_string(),
        _ => "-".to_string(),
    }
}

fn resolve_agy_bin(agy_bin: &str) -> &str {
    let trimmed = agy_bin.trim();
    if trimmed.is_empty() { "agy" } else { trimmed }
}

fn has_token_file(home: &Path) -> bool {
    fs::symlink_metadata(home.join(TOKEN_REL_PATH))
        .map(|meta| meta.file_type().is_file())
        .unwrap_or(false)
}

/// Home directory holding the `.gemini/` state of `account`.
pub(crate) fn account_home(paths: &Paths, account: &str) -> PathBuf {
    if account == "default" {
        paths.real_home.clone()
    } else {
        paths.agy_accounts_dir().join(account)
    }
}

/// Path of the `agy` user settings under an account home.
pub(crate) fn settings_path(home: &Path) -> PathBuf {
    home.join(SETTINGS_REL_PATH)
}

/// Whether `agy` recorded its first-run setup as unfinished. `agy` rewrites this file on every
/// start, including `agy usage`. A missing or unrecognized file counts as "not pending" so a
/// format change in `agy` cannot disable every account.
pub(crate) fn is_setup_pending(home: &Path) -> bool {
    fs::read(home.join(ONBOARDING_REL_PATH))
        .ok()
        .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
        .and_then(|value| value.get("onboardingComplete")?.as_bool())
        == Some(false)
}

fn has_conversations(home: &Path) -> bool {
    fs::symlink_metadata(home.join(CONVERSATIONS_REL_PATH)).is_ok()
}

fn set_dir_mode_0700(path: &Path) -> Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("failed to set 0700 permissions on {}", path.display()))
}

fn ensure_accounts_dir(paths: &Paths) -> Result<PathBuf> {
    let accounts_dir = paths.agy_accounts_dir();
    match fs::symlink_metadata(&accounts_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked accounts directory: {}",
                    accounts_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "accounts path exists and is not a directory: {}",
                    accounts_dir.display()
                );
            }
            set_dir_mode_0700(&accounts_dir)?;
            Ok(accounts_dir)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(&paths.data_dir).with_context(|| {
                format!(
                    "failed to create data directory {}",
                    paths.data_dir.display()
                )
            })?;
            DirBuilder::new()
                .mode(0o700)
                .create(&accounts_dir)
                .with_context(|| {
                    format!(
                        "failed to create accounts directory {}",
                        accounts_dir.display()
                    )
                })?;
            set_dir_mode_0700(&accounts_dir)?;
            Ok(accounts_dir)
        }
        Err(err) => Err(err).with_context(|| {
            format!(
                "failed to inspect accounts directory {}",
                accounts_dir.display()
            )
        }),
    }
}

fn check_accounts_dir_not_symlink(accounts_dir: &Path) -> Result<bool> {
    match fs::symlink_metadata(accounts_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked accounts directory: {}",
                    accounts_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "accounts path exists and is not a directory: {}",
                    accounts_dir.display()
                );
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| {
            format!(
                "failed to inspect accounts directory {}",
                accounts_dir.display()
            )
        }),
    }
}

fn ensure_existing_account_dir(paths: &Paths, name: &str) -> Result<PathBuf> {
    let account_dir = paths.agy_account_dir(name)?;
    let _ = check_accounts_dir_not_symlink(&paths.agy_accounts_dir())?;
    match fs::symlink_metadata(&account_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked account profile '{name}' at {}",
                    account_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "account profile '{name}' at {} is not a directory",
                    account_dir.display()
                );
            }
            Ok(account_dir)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            bail!(
                "account '{name}' does not exist at {}",
                account_dir.display()
            )
        }
        Err(err) => Err(err).with_context(|| {
            format!(
                "failed to inspect account '{name}' at {}",
                account_dir.display()
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tempfile::TempDir;

    fn sample_usage(
        name: &str,
        gemini_5h: Option<f64>,
        gemini_weekly: Option<f64>,
        error: Option<&str>,
    ) -> AccountUsage {
        AccountUsage {
            name: name.to_string(),
            kind: "isolated".to_string(),
            gemini_5h: gemini_5h.map(|f| QuotaBucket {
                remaining_fraction: f,
                reset_time: Some("2026-12-17T05:00:00Z".to_string()),
            }),
            gemini_weekly: gemini_weekly.map(|f| QuotaBucket {
                remaining_fraction: f,
                reset_time: Some("2026-12-20T00:00:00Z".to_string()),
            }),
            third_party_5h: None,
            third_party_weekly: None,
            setup_pending: false,
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn test_pick_best_account_prefers_highest_5h_then_weekly_and_skips_errors() {
        let reports = vec![
            sample_usage("default", Some(0.40), Some(0.99), None),
            sample_usage(
                "acct-err",
                Some(1.00),
                Some(1.00),
                Some("not authenticated"),
            ),
            sample_usage("acct-a", Some(0.90), Some(0.50), None),
            sample_usage("acct-b", Some(0.90), Some(0.85), None),
            sample_usage("acct-c", Some(0.90), Some(0.85), None),
        ];

        assert_eq!(pick_best_account(&reports), Some("acct-b"));
    }

    #[test]
    fn test_pick_best_account_skips_accounts_with_pending_setup() {
        let mut pending = sample_usage("acct-new", Some(1.0), Some(1.0), None);
        pending.setup_pending = true;
        let reports = vec![
            sample_usage("default", Some(0.40), Some(0.50), None),
            pending.clone(),
        ];
        assert_eq!(pick_best_account(&reports), Some("default"));
        assert!(format_usage_table(&reports).contains("setup pending"));

        assert_eq!(pick_best_account(&[pending]), None);
    }

    #[test]
    fn test_is_setup_pending_only_when_agy_says_so() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path();
        assert!(!is_setup_pending(home), "missing file is not pending");

        let file = home.join(ONBOARDING_REL_PATH);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        for (raw, expected) in [
            (r#"{"onboardingComplete": false}"#, true),
            (r#"{"onboardingComplete": true}"#, false),
            (r#"{"somethingElse": false}"#, false),
            ("not json", false),
        ] {
            fs::write(&file, raw).unwrap();
            assert_eq!(is_setup_pending(home), expected, "content: {raw}");
        }
    }

    #[test]
    fn test_pick_best_account_returns_none_when_no_healthy_quota_exists() {
        assert_eq!(pick_best_account(&[]), None);

        let all_errored = vec![
            sample_usage("acct-1", Some(1.0), Some(1.0), Some("auth failed")),
            sample_usage("acct-2", None, None, None),
        ];
        assert_eq!(pick_best_account(&all_errored), None);
    }

    #[test]
    fn test_pick_best_account_scores_by_lower_quota() {
        let reports = vec![
            sample_usage("acct-empty-wk", Some(1.00), Some(0.00), None),
            sample_usage("acct-healthy", Some(0.90), Some(0.80), None),
        ];
        assert_eq!(pick_best_account(&reports), Some("acct-healthy"));

        let balanced = vec![
            sample_usage("acct-low-wk", Some(1.00), Some(0.20), None),
            sample_usage("acct-balanced", Some(0.70), Some(0.70), None),
        ];
        assert_eq!(pick_best_account(&balanced), Some("acct-balanced"));

        let empty_5h = vec![
            sample_usage("acct-empty-5h", Some(0.00), Some(1.00), None),
            sample_usage("acct-small", Some(0.30), Some(0.40), None),
        ];
        assert_eq!(pick_best_account(&empty_5h), Some("acct-small"));
    }

    #[test]
    fn test_pick_best_account_skips_zero_or_negative_quotas() {
        assert_eq!(
            pick_best_account(&[sample_usage("acct-zero", Some(0.0), Some(0.0), None)]),
            None
        );
        assert_eq!(
            pick_best_account(&[sample_usage("acct-zero-wk", Some(1.0), Some(0.0), None)]),
            None
        );
        assert_eq!(
            pick_best_account(&[sample_usage("acct-neg", Some(-0.1), Some(0.8), None)]),
            None
        );
    }

    #[test]
    fn test_pick_best_account_prefers_accounts_with_both_buckets_over_partial() {
        let real_shape = vec![
            sample_usage("default", Some(0.70), Some(0.92), None),
            sample_usage("acct-free-1", None, Some(1.00), None),
            sample_usage("acct-free-2", None, Some(1.00), None),
        ];
        assert_eq!(pick_best_account(&real_shape), Some("default"));

        let empty_default = vec![
            sample_usage("default", Some(1.00), Some(0.00), None),
            sample_usage("acct-free-1", None, Some(0.80), None),
            sample_usage("acct-free-2", None, Some(1.00), None),
        ];
        assert_eq!(pick_best_account(&empty_default), Some("acct-free-2"));

        let broken_default = vec![
            sample_usage("default", None, None, Some("not logged in")),
            sample_usage("acct-free-1", None, Some(1.00), None),
        ];
        assert_eq!(pick_best_account(&broken_default), Some("acct-free-1"));
    }

    #[test]
    fn test_build_isolated_env_preserves_overrides_and_falls_back_to_real_home() {
        let paths = Paths {
            real_home: PathBuf::from("/real/home"),
            config_dir: PathBuf::from("/real/config"),
            data_dir: PathBuf::from("/real/data"),
        };
        let acct_dir = PathBuf::from("/real/data/agy-accounts/acct-1");

        let env_map: HashMap<String, String> =
            build_isolated_env_with(&paths, &acct_dir, |key| match key {
                "CARGO_HOME" => Some(OsString::from("/custom/cargo")),
                "XDG_CONFIG_HOME" => Some(OsString::from("")),
                _ => None,
            })
            .into_iter()
            .collect();

        assert_eq!(
            env_map.get("HOME").map(String::as_str),
            Some("/real/data/agy-accounts/acct-1")
        );
        assert_eq!(
            env_map.get(crate::paths::REAL_HOME_ENV).map(String::as_str),
            Some("/real/home")
        );
        assert_eq!(
            env_map
                .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            env_map.get("CARGO_HOME").map(String::as_str),
            Some("/custom/cargo")
        );
        assert_eq!(
            env_map.get("XDG_CONFIG_HOME").map(String::as_str),
            Some("/real/home/.config")
        );
        assert_eq!(
            env_map.get("XDG_CACHE_HOME").map(String::as_str),
            Some("/real/home/.cache")
        );
        assert_eq!(
            env_map.get("XDG_DATA_HOME").map(String::as_str),
            Some("/real/home/.local/share")
        );
        assert_eq!(
            env_map.get("XDG_STATE_HOME").map(String::as_str),
            Some("/real/home/.local/state")
        );
        assert_eq!(
            env_map.get("RUSTUP_HOME").map(String::as_str),
            Some("/real/home/.rustup")
        );
        assert_eq!(
            env_map.get("GOPATH").map(String::as_str),
            Some("/real/home/go")
        );
        assert_eq!(
            env_map.get("NPM_CONFIG_CACHE").map(String::as_str),
            Some("/real/home/.npm")
        );
        assert!(
            !env_map.contains_key("GIT_CONFIG_GLOBAL"),
            "GIT_CONFIG_GLOBAL must be omitted when ~/.gitconfig does not exist"
        );
        assert_eq!(
            env_map.get("GNUPGHOME").map(String::as_str),
            Some("/real/home/.gnupg")
        );

        // When ~/.gitconfig exists, GIT_CONFIG_GLOBAL points at it; relative XDG_* values fall back.
        let tmp = TempDir::new().unwrap();
        let real_home = tmp.path().join("home");
        fs::create_dir_all(&real_home).unwrap();
        fs::write(real_home.join(".gitconfig"), "[user]\n\tname = Dot\n").unwrap();
        let tmp_paths = Paths {
            real_home: real_home.clone(),
            config_dir: tmp.path().join("config"),
            data_dir: tmp.path().join("data"),
        };
        let env_with_dot: HashMap<String, String> =
            build_isolated_env_with(&tmp_paths, &tmp.path().join("acct"), |k| match k {
                "XDG_CONFIG_HOME" => Some(OsString::from("relative/config")),
                _ => None,
            })
            .into_iter()
            .collect();
        assert_eq!(
            env_with_dot.get("GIT_CONFIG_GLOBAL").map(String::as_str),
            Some(real_home.join(".gitconfig").to_string_lossy().as_ref())
        );
        assert_eq!(
            env_with_dot.get("XDG_CONFIG_HOME").map(String::as_str),
            Some(real_home.join(".config").to_string_lossy().as_ref())
        );
    }

    #[test]
    fn test_build_agy_env_default_does_not_force_file_token_storage() {
        let tmp = TempDir::new().unwrap();
        let paths = Paths {
            real_home: tmp.path().join("home"),
            config_dir: tmp.path().join("config"),
            data_dir: tmp.path().join("data"),
        };

        let env_map: HashMap<String, String> = build_agy_env(&paths, "default")
            .unwrap()
            .into_iter()
            .collect();

        assert_eq!(
            env_map.get("HOME").map(String::as_str),
            Some(paths.real_home.to_string_lossy().as_ref())
        );
        assert!(!env_map.contains_key("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"));

        // Non-existent isolated profile errors cleanly
        let err = build_agy_env(&paths, "missing").unwrap_err().to_string();
        assert!(err.contains("missing"));
        assert!(err.contains("does not exist"));
    }

    #[test]
    fn test_parse_usage_json_extracts_all_buckets_and_handles_errors() {
        let acct = AccountInfo {
            name: "acct-a".to_string(),
            kind: "isolated".to_string(),
            home: PathBuf::from("/tmp/acct-a"),
            has_token: true,
        };

        let payload = br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.92,"reset_time":"2026-12-20T00:00:00Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":1.0,"reset_time":"2026-12-17T05:00:00Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":0.75,"reset_time":"2026-12-21T00:00:00Z"},{"id":"3p-5h","window":"5h","remaining_fraction":0.60,"reset_time":"2026-12-17T04:00:00Z"}]}]}}}"#;

        let parsed = parse_usage_json(&acct, payload, "agy");
        assert!(parsed.error.is_none());
        assert_eq!(parsed.gemini_5h.as_ref().unwrap().remaining_fraction, 1.0);
        assert_eq!(
            parsed.gemini_weekly.as_ref().unwrap().remaining_fraction,
            0.92
        );
        assert_eq!(
            parsed.third_party_5h.as_ref().unwrap().remaining_fraction,
            0.60
        );
        assert_eq!(
            parsed
                .third_party_weekly
                .as_ref()
                .unwrap()
                .remaining_fraction,
            0.75
        );

        let bad = parse_usage_json(&acct, b"not-json", "agy");
        assert!(bad.error.as_deref().unwrap().contains("failed to parse"));

        let api_err = parse_usage_json(&acct, br#"{"status":"ERROR","error":"expired"}"#, "agy");
        assert!(api_err.error.as_deref().unwrap().contains("expired"));
    }
}
