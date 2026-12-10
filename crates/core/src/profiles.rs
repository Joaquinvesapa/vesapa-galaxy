//! Declarative TOML worker profiles and built-in starter registry.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use orchestrator_protocol::ProfileSummary;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DEFAULT_RUNTIME: &str = "gentle-shell";
pub const DEFAULT_REPORT_EVERY_SECONDS: u64 = 60;

#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("failed to read profile path '{path}': {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("profiles path '{path}' is not a directory")]
    NotADirectory { path: PathBuf },
    #[error("invalid TOML in profile '{path}': {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("invalid profile '{path}': {message}")]
    Validation { path: PathBuf, message: String },
    #[error("duplicate profile id '{id}' defined in '{first}' and '{second}'")]
    DuplicateId {
        id: String,
        first: PathBuf,
        second: PathBuf,
    },
}

pub type ProfileResult<T> = Result<T, ProfileError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileIsolation {
    #[serde(default)]
    pub read_only: bool,
    #[serde(default = "default_true")]
    pub load_context_files: bool,
}

impl Default for ProfileIsolation {
    fn default() -> Self {
        Self {
            read_only: false,
            load_context_files: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileTools {
    #[serde(default)]
    pub allow: Option<Vec<String>>,
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub mcp_servers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileProgress {
    #[serde(default = "default_report_every_seconds")]
    pub report_every_seconds: u64,
    #[serde(default = "default_true")]
    pub report_on_tool_milestone: bool,
}

impl Default for ProfileProgress {
    fn default() -> Self {
        Self {
            report_every_seconds: DEFAULT_REPORT_EVERY_SECONDS,
            report_on_tool_milestone: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_runtime")]
    pub runtime: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub thinking: Option<String>,
    pub instructions: String,
    #[serde(default)]
    pub instructions_file: Option<PathBuf>,
    #[serde(default)]
    pub isolation: ProfileIsolation,
    #[serde(default)]
    pub tools: ProfileTools,
    #[serde(default)]
    pub progress: ProfileProgress,
}

impl WorkerProfile {
    pub fn summary(&self) -> ProfileSummary {
        ProfileSummary {
            id: self.id.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            runtime: self.runtime.clone(),
            model: self.model.clone(),
            read_only: self.isolation.read_only,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorkerProfile {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default = "default_runtime")]
    runtime: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    instructions: String,
    #[serde(default)]
    instructions_file: Option<PathBuf>,
    #[serde(default)]
    isolation: ProfileIsolation,
    #[serde(default)]
    tools: ProfileTools,
    #[serde(default)]
    progress: ProfileProgress,
}

/// Registry of available worker profiles, keyed by `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileRegistry {
    profiles: BTreeMap<String, WorkerProfile>,
}

impl Default for ProfileRegistry {
    fn default() -> Self {
        Self::built_in()
    }
}

impl ProfileRegistry {
    /// Returns the built-in starter profiles (`general`, `coder`, `researcher`, `reviewer`).
    pub fn built_in() -> Self {
        let mut profiles = BTreeMap::new();
        for profile in default_builtin_profiles() {
            profiles.insert(profile.id.clone(), profile);
        }
        Self { profiles }
    }

    /// Loads all `*.toml` profile files from `dir` and merges them over built-in defaults.
    ///
    /// User profiles with the same `id` override built-in profiles. If `dir` does not exist,
    /// built-in defaults are returned cleanly.
    pub fn load_from_dir(dir: impl AsRef<Path>) -> ProfileResult<Self> {
        let dir = dir.as_ref();
        let mut registry = Self::built_in();

        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(registry),
            Err(err) => {
                if dir.is_file() {
                    return Err(ProfileError::NotADirectory {
                        path: dir.to_path_buf(),
                    });
                }
                return Err(ProfileError::Io {
                    path: dir.to_path_buf(),
                    source: err,
                });
            }
        };

        let mut toml_paths = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| ProfileError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
            let path = entry.path();
            if path.is_file() && path.extension() == Some(OsStr::new("toml")) {
                toml_paths.push(path);
            }
        }
        toml_paths.sort();

        let mut seen_user_ids: HashMap<String, PathBuf> = HashMap::new();
        for path in toml_paths {
            let profile = load_profile_file(&path)?;
            if let Some(first) = seen_user_ids.insert(profile.id.clone(), path.clone()) {
                return Err(ProfileError::DuplicateId {
                    id: profile.id,
                    first,
                    second: path,
                });
            }
            registry.profiles.insert(profile.id.clone(), profile);
        }

        Ok(registry)
    }

    pub fn list(&self) -> Vec<&WorkerProfile> {
        self.profiles.values().collect()
    }

    pub fn summaries(&self) -> Vec<ProfileSummary> {
        self.profiles.values().map(WorkerProfile::summary).collect()
    }

    pub fn get(&self, id: &str) -> Option<&WorkerProfile> {
        self.profiles.get(id)
    }

    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }
}

fn load_profile_file(path: &Path) -> ProfileResult<WorkerProfile> {
    let raw_toml = fs::read_to_string(path).map_err(|source| ProfileError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let raw: RawWorkerProfile =
        toml::from_str(&raw_toml).map_err(|source| ProfileError::Parse {
            path: path.to_path_buf(),
            source,
        })?;

    let id = raw.id.trim().to_string();
    if id.is_empty() {
        return Err(ProfileError::Validation {
            path: path.to_path_buf(),
            message: "profile 'id' must not be empty".to_string(),
        });
    }

    let runtime = if raw.runtime.trim().is_empty() {
        DEFAULT_RUNTIME.to_string()
    } else {
        raw.runtime.trim().to_string()
    };

    let (instructions, resolved_instructions_file) =
        resolve_instructions(path, &raw.instructions, raw.instructions_file.as_deref())?;

    if instructions.trim().is_empty() {
        return Err(ProfileError::Validation {
            path: path.to_path_buf(),
            message: "profile 'instructions' must not be empty".to_string(),
        });
    }

    let name = raw
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| id.clone());

    Ok(WorkerProfile {
        id,
        name,
        description: raw.description,
        runtime,
        model: raw.model,
        thinking: raw.thinking,
        instructions,
        instructions_file: resolved_instructions_file,
        isolation: raw.isolation,
        tools: raw.tools,
        progress: raw.progress,
    })
}

fn resolve_instructions(
    toml_path: &Path,
    inline: &str,
    instructions_file: Option<&Path>,
) -> ProfileResult<(String, Option<PathBuf>)> {
    let Some(file_ref) = instructions_file else {
        return Ok((inline.to_string(), None));
    };

    let resolved_path = if file_ref.is_absolute() {
        file_ref.to_path_buf()
    } else {
        let base_dir = toml_path.parent().unwrap_or_else(|| Path::new("."));
        base_dir.join(file_ref)
    };

    let file_contents = fs::read_to_string(&resolved_path).map_err(|source| ProfileError::Io {
        path: resolved_path.clone(),
        source,
    })?;

    let combined = match (inline.trim().is_empty(), file_contents.trim().is_empty()) {
        (true, _) => file_contents,
        (false, true) => inline.to_string(),
        (false, false) => format!("{}\n\n{}", inline.trim_end(), file_contents),
    };

    Ok((combined, Some(resolved_path)))
}

fn default_true() -> bool {
    true
}

fn default_runtime() -> String {
    DEFAULT_RUNTIME.to_string()
}

fn default_report_every_seconds() -> u64 {
    DEFAULT_REPORT_EVERY_SECONDS
}

fn default_builtin_profiles() -> Vec<WorkerProfile> {
    vec![
        WorkerProfile {
            id: "general".to_string(),
            name: "General Worker".to_string(),
            description: "Handles general scoped tasks and reports concise progress.".to_string(),
            runtime: DEFAULT_RUNTIME.to_string(),
            model: None,
            thinking: None,
            instructions: "Execute the assigned task methodically and keep status updates concise and factual. Ask clearly when human input or approval is needed.".to_string(),
            instructions_file: None,
            isolation: ProfileIsolation {
                read_only: false,
                load_context_files: true,
            },
            tools: ProfileTools::default(),
            progress: ProfileProgress::default(),
        },
        WorkerProfile {
            id: "coder".to_string(),
            name: "Code Implementer".to_string(),
            description: "Implements scoped code changes, runs tests, and reports concise status."
                .to_string(),
            runtime: DEFAULT_RUNTIME.to_string(),
            model: None,
            thinking: None,
            instructions: "Work methodically in the assigned directory. Implement scoped changes, run relevant tests, and keep updates concise and factual. If a product decision or risky action requires human approval, ask clearly and wait.".to_string(),
            instructions_file: None,
            isolation: ProfileIsolation {
                read_only: false,
                load_context_files: true,
            },
            tools: ProfileTools::default(),
            progress: ProfileProgress::default(),
        },
        WorkerProfile {
            id: "researcher".to_string(),
            name: "Researcher".to_string(),
            description: "Investigates codebases, documentation, and technical questions without modifying files.".to_string(),
            runtime: DEFAULT_RUNTIME.to_string(),
            model: None,
            thinking: None,
            instructions: "Investigate the assigned question thoroughly without modifying files. Cite exact file paths, symbols, and verified observations in concise summaries.".to_string(),
            instructions_file: None,
            isolation: ProfileIsolation {
                read_only: true,
                load_context_files: true,
            },
            tools: ProfileTools::default(),
            progress: ProfileProgress::default(),
        },
        WorkerProfile {
            id: "reviewer".to_string(),
            name: "Code Reviewer".to_string(),
            description: "Reviews diffs and code for correctness, regressions, and risks in read-only mode.".to_string(),
            runtime: DEFAULT_RUNTIME.to_string(),
            model: None,
            thinking: None,
            instructions: "Inspect the target changes in read-only mode. Report concrete defects, edge cases, and verification gaps with exact file and line references, ordered by severity.".to_string(),
            instructions_file: None,
            isolation: ProfileIsolation {
                read_only: true,
                load_context_files: true,
            },
            tools: ProfileTools::default(),
            progress: ProfileProgress::default(),
        },
    ]
}
