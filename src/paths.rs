use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Environment variable carrying the user's real `$HOME` into isolated `agy` child sessions
/// where `HOME` points to an account profile directory.
pub const REAL_HOME_ENV: &str = "VESAPA_GALAXY_REAL_HOME";

/// Resolved filesystem locations for `vesapa-galaxy` v2.
///
/// - `config_dir` (`~/.config/vesapa-galaxy`): portable config + Markdown brain.
/// - `data_dir` (`~/.local/share/vesapa-galaxy`): machine-local runtime state
///   (isolated `agy` accounts, run artifacts, scratch `tmp/`).
/// - `real_home`: the user's real `$HOME` (used to preserve dev tooling inside
///   isolated `agy` profiles without duplicating credentials).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub real_home: PathBuf,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    pub fn resolve(
        config_override: Option<PathBuf>,
        data_override: Option<PathBuf>,
        home_override: Option<PathBuf>,
    ) -> Result<Self> {
        let real_home = match home_override {
            Some(path) => path,
            None => resolve_real_home_with(|key| std::env::var_os(key))?,
        };

        let config_dir = match config_override {
            Some(path) => path,
            None => {
                default_xdg_dir("XDG_CONFIG_HOME", &real_home.join(".config")).join("vesapa-galaxy")
            }
        };

        let data_dir = match data_override {
            Some(path) => path,
            None => default_xdg_dir("XDG_DATA_HOME", &real_home.join(".local/share"))
                .join("vesapa-galaxy"),
        };

        // Agents start in their worktree, where a relative path would point elsewhere
        let data_dir = std::path::absolute(&data_dir)
            .with_context(|| format!("invalid data directory {:?}", data_dir.display()))?;

        Ok(Self {
            real_home,
            config_dir,
            data_dir,
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn orchestrator_md(&self) -> PathBuf {
        self.config_dir.join("ORCHESTRATOR.md")
    }

    /// One `learnings/<repo>.md` for each project.
    pub fn learnings_dir(&self) -> PathBuf {
        self.config_dir.join("learnings")
    }

    /// Where the notes of the projects used to be; no longer read.
    pub fn projects_dir(&self) -> PathBuf {
        self.config_dir.join("projects")
    }

    /// The rules of each role, `roles/<role>.md`.
    pub fn roles_dir(&self) -> PathBuf {
        self.config_dir.join("roles")
    }

    /// Where the rules of the roles used to be; no longer read.
    pub fn templates_dir(&self) -> PathBuf {
        self.config_dir.join("templates")
    }

    /// What Claude Code reads by itself in the folder where Central starts. The user has things here too.
    pub fn claude_dir(&self) -> PathBuf {
        self.config_dir.join(".claude")
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.claude_dir().join("skills")
    }

    /// How Central writes a Trello card.
    pub fn trello_cards_skill_dir(&self) -> PathBuf {
        self.skills_dir().join("trello-cards")
    }

    pub fn trello_cards_skill_file(&self) -> PathBuf {
        self.trello_cards_skill_dir().join("SKILL.md")
    }

    /// Private design folders under `<config_dir>/designs/`.
    pub fn designs_dir(&self) -> PathBuf {
        self.config_dir.join("designs")
    }

    pub fn design_dir(&self, id: &str) -> Result<PathBuf> {
        validate_design_id(id)?;
        Ok(self.designs_dir().join(id))
    }

    pub fn agy_accounts_dir(&self) -> PathBuf {
        self.data_dir.join("agy-accounts")
    }

    pub fn agy_account_dir(&self, name: &str) -> Result<PathBuf> {
        validate_account_name(name)?;
        Ok(self.agy_accounts_dir().join(name))
    }

    pub fn runs_dir(&self) -> PathBuf {
        self.data_dir.join("runs")
    }

    pub fn run_dir(&self, slug: &str) -> Result<PathBuf> {
        validate_slug(slug)?;
        Ok(self.runs_dir().join(slug))
    }

    /// Lock files live outside `runs/<slug>/` so that they outlast the run they protect.
    pub fn locks_dir(&self) -> PathBuf {
        self.data_dir.join("locks")
    }

    pub fn map_server_file(&self) -> PathBuf {
        self.data_dir.join("map-server.json")
    }

    pub fn map_names_file(&self) -> PathBuf {
        self.data_dir.join("map-names.json")
    }

    pub fn map_server_lock_file(&self) -> PathBuf {
        self.data_dir.join("map-server.lock")
    }
}

fn resolve_real_home_with<F>(mut get_env: F) -> Result<PathBuf>
where
    F: FnMut(&str) -> Option<OsString>,
{
    if let Some(candidate) = get_env(REAL_HOME_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
    {
        return Ok(candidate);
    }

    get_env("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .context("HOME environment variable is not set")
}

fn default_xdg_dir(env_key: &str, fallback: &Path) -> PathBuf {
    std::env::var_os(env_key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| fallback.to_path_buf())
}

/// Validates a child task slug matching `hc --name` constraints:
/// 1..=32 characters of `[a-z0-9-_]`, starting with an alphanumeric char.
pub fn validate_slug(slug: &str) -> Result<()> {
    if slug.is_empty() || slug.len() > 32 {
        bail!("invalid slug '{slug}': length must be 1..=32");
    }
    let bytes = slug.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        bail!("invalid slug '{slug}': must start with a lowercase letter or digit");
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        bail!("invalid slug '{slug}': allowed characters are a-z, 0-9, '-', '_'");
    }
    Ok(())
}

/// Validates a design ID using the same rules as a run slug:
/// 1..=32 characters of `[a-z0-9-_]`, starting with a lowercase letter or digit.
pub fn validate_design_id(id: &str) -> Result<()> {
    validate_slug(id).with_context(|| format!("invalid design id '{id}'"))
}

/// Validates an isolated `agy` account profile name.
/// Rejects `"default"` (reserved for the system keyring account) and `"auto"` (selector keyword).
pub fn validate_account_name(name: &str) -> Result<()> {
    validate_slug(name).with_context(|| format!("invalid account name '{name}'"))?;
    if matches!(name, "default" | "auto") {
        bail!("account name '{name}' is reserved");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_paths_resolve_explicit_overrides() {
        let paths = Paths::resolve(
            Some(PathBuf::from("/tmp/cfg")),
            Some(PathBuf::from("/tmp/data")),
            Some(PathBuf::from("/tmp/home")),
        )
        .unwrap();

        assert_eq!(paths.real_home, PathBuf::from("/tmp/home"));
        assert_eq!(paths.config_dir, PathBuf::from("/tmp/cfg"));
        assert_eq!(paths.data_dir, PathBuf::from("/tmp/data"));
        assert_eq!(
            paths.agy_account_dir("work-1").unwrap(),
            PathBuf::from("/tmp/data/agy-accounts/work-1")
        );
        assert_eq!(
            paths.run_dir("auth_fix").unwrap(),
            PathBuf::from("/tmp/data/runs/auth_fix")
        );
        assert_eq!(
            paths.design_dir("login-new").unwrap(),
            PathBuf::from("/tmp/cfg/designs/login-new")
        );
        assert!(paths.design_dir("../escape").is_err());
    }

    #[test]
    fn test_validate_account_name_rejects_reserved_and_unsafe_names() {
        assert!(validate_account_name("pro-1").is_ok());
        assert!(validate_account_name("acct_2").is_ok());

        for bad in [
            "",
            "default",
            "auto",
            "../escape",
            "a/b",
            "Upper",
            "-leading-dash",
            "this-name-is-way-longer-than-thirty-two-chars",
        ] {
            assert!(
                validate_account_name(bad).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn test_resolve_real_home_uses_env_only_when_absolute_existing_dir() {
        let tmp = tempfile::TempDir::new().unwrap();
        let real_dir = tmp.path().join("real-home");
        let isolated_dir = tmp.path().join("acct-1");
        let regular_file = tmp.path().join("not-a-dir");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::create_dir_all(&isolated_dir).unwrap();
        std::fs::write(&regular_file, "x").unwrap();

        let resolve = |real_env: Option<&str>| {
            resolve_real_home_with(|key| match key {
                REAL_HOME_ENV => real_env.map(OsString::from),
                "HOME" => Some(isolated_dir.as_os_str().to_os_string()),
                _ => None,
            })
            .unwrap()
        };

        // Valid absolute existing directory wins over isolated HOME
        assert_eq!(resolve(Some(real_dir.to_str().unwrap())), real_dir);

        // Unset, empty, relative, nonexistent, or file all fall back to HOME
        assert_eq!(resolve(None), isolated_dir);
        assert_eq!(resolve(Some("")), isolated_dir);
        assert_eq!(resolve(Some("relative/path")), isolated_dir);
        assert_eq!(
            resolve(Some(tmp.path().join("does-not-exist").to_str().unwrap())),
            isolated_dir
        );
        assert_eq!(resolve(Some(regular_file.to_str().unwrap())), isolated_dir);
    }
}
