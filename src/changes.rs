//! What a branch changed, and which of those changes the user has to see: files nobody expected,
//! new dependencies, tests that are gone or skipped, and changes in what runs the tests.
//!
//! It reads two commits and never a working folder. Tests are recognized by their usual names and
//! marks, so an unusual one can be missed: this points at what to look at, it does not judge it.

use crate::worktree::git_stdout;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The folder of the logs and of the rules of the project: no run may change it.
const OWN_FOLDER: &str = "galaxy/";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FindingKind {
    ExtraFile,
    NewDependency,
    RemovedTest,
    SkippedTest,
    /// What the project runs by itself or by name: CI, or the scripts of `package.json`.
    AutomationChange,
}

impl FindingKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::ExtraFile => "file nobody expected",
            Self::NewDependency => "new dependency",
            Self::RemovedTest => "removed test",
            Self::SkippedTest => "skipped test",
            Self::AutomationChange => "change in what runs the checks",
        }
    }
}

/// A change that waits for the user. An approval is for exactly this: if the detail changes, it
/// is another finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub kind: FindingKind,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl Finding {
    pub(crate) fn describe(&self) -> String {
        let mut text = format!("{}: {}", self.kind.as_str(), self.path);
        if !self.detail.is_empty() {
            text.push_str(&format!(" ({})", self.detail));
        }
        text
    }
}

#[derive(Debug, Default)]
pub(crate) struct Changes {
    pub files: Vec<String>,
    /// Files of `galaxy/`, which only this program writes.
    pub forbidden: Vec<String>,
    pub risky: Vec<String>,
    /// Test files that exist after the change, to try them on the old code.
    pub test_files: Vec<String>,
    /// There are new tests in files that are not only tests, so they cannot be tried apart.
    pub inline_tests: bool,
    /// New and changed files that are not recognized as tests.
    pub other_files: Vec<String>,
    /// A changed file that decides how the tests run, or with what: on the old code, a command may
    /// fail only because its script, its target or its program is not there.
    pub runner: Option<String>,
    pub findings: Vec<Finding>,
}

pub(crate) struct Expected<'a> {
    pub files: Vec<&'a str>,
    pub risky: &'a [String],
    /// Whether `galaxy/` belongs to this program in this repository.
    pub owns_folder: bool,
}

pub(crate) fn inspect(
    root: &Path,
    base: &str,
    commit: &str,
    expected: &Expected,
) -> Result<Changes> {
    let mut changes = Changes::default();
    let expected_files = matching(root, base, commit, &expected.files)?;
    let risky: Vec<&str> = expected.risky.iter().map(String::as_str).collect();
    changes.risky = matching(root, base, commit, &risky)?.into_iter().collect();

    let mut tests = [Marks::default(), Marks::default()];
    let mut skips = [Marks::default(), Marks::default()];
    for (status, path) in changed_files(root, base, commit)? {
        let mut add = |kind, detail: String| {
            changes.findings.push(Finding {
                kind,
                path: path.clone(),
                detail,
            });
        };
        if expected.owns_folder && path.starts_with(OWN_FOLDER) {
            changes.forbidden.push(path.clone());
        } else if !expected_files.contains(&path) {
            add(FindingKind::ExtraFile, String::new());
        }
        if is_automation(&path) {
            add(FindingKind::AutomationChange, String::new());
        }

        let (is_test, code, manifest) = (is_test_path(&path), is_code(&path), is_manifest(&path));
        let read = |rev: &str, missing: char| -> Result<String> {
            if status == missing || !(code || manifest) {
                return Ok(String::new());
            }
            let raw = git_stdout(root, &["cat-file", "blob", &format!("{rev}:{path}")])?;
            Ok(String::from_utf8_lossy(&raw).into_owned())
        };
        let (old, new) = (read(base, 'A')?, read(commit, 'D')?);
        if manifest {
            let added = join_new(&dependencies(&path, &old), &dependencies(&path, &new));
            if !added.is_empty() {
                add(FindingKind::NewDependency, added);
            }
            let changed = changed_scripts(&scripts(&path, &old), &scripts(&path, &new));
            if !changed.is_empty() {
                add(FindingKind::AutomationChange, changed);
            }
        }
        if status == 'D' && is_test {
            // Also when its tests are in another file now: a new name may be one that nobody runs
            add(FindingKind::RemovedTest, "the whole file".to_string());
        }
        if code {
            let names = [test_names(&path, &old), test_names(&path, &new)];
            changes.inline_tests |= !is_test && names[1].iter().any(|n| !names[0].contains(n));
            if !(status == 'D' && is_test) {
                for (side, names) in tests.iter_mut().zip(&names) {
                    side.add(&path, names);
                }
            }
            for (side, text) in skips.iter_mut().zip([&old, &new]) {
                side.add(&path, &skip_marks(&path, text));
            }
        }
        if manifest || is_automation(&path) && !is_ci(&path) {
            changes.runner.get_or_insert_with(|| path.clone());
        }
        if status != 'D' && !is_test {
            changes.other_files.push(path.clone());
        }
        if is_test && status != 'D' {
            changes.test_files.push(path.clone());
        }
        changes.files.push(path);
    }
    // Compared across files, so that moving a test to another file is not losing it
    let [old_tests, new_tests] = &tests;
    let [old_skips, new_skips] = &skips;
    for (kind, more, less) in [
        (FindingKind::RemovedTest, old_tests, new_tests),
        (FindingKind::SkippedTest, new_skips, old_skips),
    ] {
        for (path, detail) in more.beyond(less) {
            changes.findings.push(Finding { kind, path, detail });
        }
    }
    Ok(changes)
}

/// Texts found in one version of the changed files, with how often and where.
#[derive(Debug, Default)]
struct Marks(BTreeMap<String, Vec<String>>);

impl Marks {
    fn add(&mut self, path: &str, texts: &[String]) {
        for text in texts {
            self.0
                .entry(text.clone())
                .or_default()
                .push(path.to_string());
        }
    }

    /// What is here more times than in `other`, by file.
    fn beyond(&self, other: &Self) -> BTreeMap<String, String> {
        let mut found: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for (text, places) in &self.0 {
            let mut left: Vec<&String> = places.iter().collect();
            let matched = other.0.get(text).map(Vec::as_slice).unwrap_or_default();
            // The ones that stay in their file first, so that the rest point to the right one
            let mut moved = 0;
            for place in matched {
                match left.iter().position(|p| *p == place) {
                    Some(at) => drop(left.remove(at)),
                    None => moved += 1,
                }
            }
            for place in left.into_iter().skip(moved) {
                found.entry(place.clone()).or_default().push(text);
            }
        }
        found
            .into_iter()
            .map(|(path, texts)| (path, texts.join(", ")))
            .collect()
    }
}

/// Status letter and path of each changed file. A rename is a removal and an addition.
fn changed_files(root: &Path, base: &str, commit: &str) -> Result<Vec<(char, String)>> {
    let raw = git_stdout(
        root,
        &[
            "diff-tree",
            "-r",
            "--no-renames",
            "--ignore-submodules=none",
            "--name-status",
            "-z",
            base,
            commit,
        ],
    )?;
    let mut fields = raw.split(|&b| b == 0).filter(|field| !field.is_empty());
    let mut files = Vec::new();
    while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
        files.push((char::from(status[0]), path_text(path)?));
    }
    Ok(files)
}

/// The changed files that `patterns` name: a path, a folder, or a pattern such as `src/**/*.rs`.
fn matching(root: &Path, base: &str, commit: &str, patterns: &[&str]) -> Result<BTreeSet<String>> {
    if patterns.is_empty() {
        // For git, no pattern means every file
        return Ok(BTreeSet::new());
    }
    let mut args = vec![
        "--glob-pathspecs",
        "diff-tree",
        "-r",
        "--no-renames",
        "--ignore-submodules=none",
        "--name-only",
        "-z",
        base,
        commit,
        "--",
    ];
    args.extend(patterns);
    git_stdout(root, &args)?
        .split(|&b| b == 0)
        .filter(|path| !path.is_empty())
        .map(path_text)
        .collect()
}

fn path_text(raw: &[u8]) -> Result<String> {
    String::from_utf8(raw.to_vec()).with_context(|| {
        format!(
            "the change has a file whose name is not UTF-8: {}",
            String::from_utf8_lossy(raw)
        )
    })
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn extension(path: &str) -> &str {
    file_name(path).rsplit_once('.').map_or("", |(_, ext)| ext)
}

fn is_code(path: &str) -> bool {
    matches!(
        extension(path),
        "rs" | "py" | "go" | "java" | "kt" | "rb" | "php" | "cs" | "dart"
    ) || is_javascript(path)
}

fn is_javascript(path: &str) -> bool {
    matches!(
        extension(path),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "vue" | "svelte"
    )
}

pub(crate) fn is_test_path(path: &str) -> bool {
    let name = file_name(path);
    let stem = name.split('.').next().unwrap_or(name);
    let folder = path.strip_suffix(name).unwrap_or_default();
    folder.split('/').any(|part| {
        matches!(
            part,
            "tests" | "test" | "__tests__" | "spec" | "specs" | "e2e" | "testdata"
        )
    }) || name.contains(".test.")
        || name.contains(".spec.")
        || name == "conftest.py"
        || stem.starts_with("test_")
        || ["_test", "_spec", "Test", "Tests"]
            .iter()
            .any(|end| stem.ends_with(end))
}

fn is_automation(path: &str) -> bool {
    is_ci(path)
        || path == ".cargo/config.toml"
        || matches!(
            file_name(path),
            "Makefile"
                | "makefile"
                | "GNUmakefile"
                | "Rakefile"
                | "justfile"
                | "Taskfile.yml"
                | "tox.ini"
                | "pytest.ini"
        )
}

/// A program that others call, so a command may use it without naming it.
pub(crate) fn is_script(path: &str) -> bool {
    matches!(extension(path), "sh" | "bash" | "zsh" | "fish" | "ps1")
        || path
            .split('/')
            .rev()
            .skip(1)
            .any(|part| matches!(part, "scripts" | "script" | "bin" | "tools"))
}

fn is_ci(path: &str) -> bool {
    [
        ".github/workflows/",
        ".github/actions/",
        ".circleci/",
        ".buildkite/",
    ]
    .iter()
    .any(|folder| path.starts_with(folder))
        || matches!(
            path,
            ".gitlab-ci.yml"
                | ".travis.yml"
                | "Jenkinsfile"
                | "azure-pipelines.yml"
                | "bitbucket-pipelines.yml"
        )
}

fn is_manifest(path: &str) -> bool {
    let name = file_name(path);
    matches!(
        name,
        "Cargo.toml"
            | "package.json"
            | "pyproject.toml"
            | "go.mod"
            | "Gemfile"
            | "composer.json"
            | "pom.xml"
            | "build.gradle"
            | "build.gradle.kts"
            | "pubspec.yaml"
            | "mix.exs"
            | "Pipfile"
            | "setup.py"
            | "setup.cfg"
            | "environment.yml"
            | "Package.swift"
            | "deno.json"
            | "libs.versions.toml"
            | "pnpm-workspace.yaml"
    ) || name.starts_with("requirements") && name.ends_with(".txt")
        || name.ends_with(".csproj")
}

/// By name in `Cargo.toml` and `package.json`, so a new version is not a new dependency. In the
/// other files, every line.
fn dependencies(path: &str, text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    match file_name(path) {
        "Cargo.toml" => {
            if let Ok(manifest) = toml::from_str::<toml::Table>(text) {
                cargo_dependencies(&manifest, &mut found);
                return found;
            }
        }
        "package.json" => {
            if let Ok(manifest) = serde_json::from_str::<serde_json::Value>(text) {
                for table in [
                    "dependencies",
                    "devDependencies",
                    "optionalDependencies",
                    "peerDependencies",
                ] {
                    for (name, version) in manifest[table].as_object().into_iter().flatten() {
                        let version = version.as_str().unwrap_or_default();
                        // Not a version of the registry, but an address or a folder
                        found.insert(if version.contains([':', '/']) {
                            format!("{name} from {version}")
                        } else {
                            name.clone()
                        });
                    }
                }
                for table in [
                    &manifest["overrides"],
                    &manifest["resolutions"],
                    &manifest["pnpm"]["overrides"],
                ] {
                    for (name, version) in table.as_object().into_iter().flatten() {
                        found.insert(format!("{name} replaced by {version}"));
                    }
                }
                return found;
            }
        }
        _ => {}
    }
    found.extend(
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with("//"))
            .map(str::to_string),
    );
    found
}

fn cargo_dependencies(table: &toml::Table, found: &mut BTreeSet<String>) {
    for (key, value) in table {
        let Some(inner) = value.as_table() else {
            continue;
        };
        if key == "patch" || key == "replace" {
            for (name, value) in inner {
                found.insert(format!("{name} replaced by {value}"));
            }
            continue;
        }
        if !key.ends_with("dependencies") {
            // `[workspace.dependencies]`, `[target.'cfg(unix)'.dependencies]`
            cargo_dependencies(inner, found);
            continue;
        }
        for (name, spec) in inner {
            let source = ["package", "git", "path", "registry"]
                .iter()
                .find_map(|field| spec.get(field)?.as_str());
            found.insert(match source {
                Some(source) => format!("{name} from {source}"),
                None => name.clone(),
            });
        }
    }
}

/// `npm test` runs whatever is written here.
fn scripts(path: &str, text: &str) -> BTreeMap<String, String> {
    if file_name(path) != "package.json" {
        return BTreeMap::new();
    }
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|manifest| manifest["scripts"].as_object().cloned())
        .into_iter()
        .flatten()
        .map(|(name, run)| (name, run.as_str().unwrap_or_default().to_string()))
        .collect()
}

fn changed_scripts(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> String {
    let changed = new
        .iter()
        .filter(|(name, run)| old.get(*name) != Some(run))
        .map(|(name, run)| format!("{name}: {run}"));
    let removed = old
        .keys()
        .filter(|name| !new.contains_key(*name))
        .map(|name| format!("{name} removed"));
    changed.chain(removed).collect::<Vec<_>>().join(", ")
}

fn join_new(old: &BTreeSet<String>, new: &BTreeSet<String>) -> String {
    new.difference(old).cloned().collect::<Vec<_>>().join(", ")
}

/// The word just before the first `(` of `line`.
fn called_name(line: &str) -> Option<&str> {
    let before = line.split('(').next()?.trim_end();
    // `fn test_x<T>(`
    let before = before.split('<').next()?;
    before
        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()
        .filter(|name| !name.is_empty())
}

/// The first text between quotes of `line`.
fn quoted(line: &str) -> Option<&str> {
    let start = line.find(['"', '\'', '`'])?;
    let quote = line[start..].chars().next()?;
    line[start + 1..].split(quote).next()
}

/// The lines of `text`, without their indent and empty where they are only a comment: a test that
/// is commented out is gone.
fn code_lines<'a>(path: &str, text: &'a str) -> Vec<&'a str> {
    let slashes = !matches!(extension(path), "py" | "rb");
    let mut in_block = false;
    text.lines()
        .map(str::trim)
        .map(|line| {
            if !slashes {
                return line;
            }
            if in_block || line.starts_with("/*") {
                in_block = !line.contains("*/");
                return "";
            }
            if line.starts_with("//") { "" } else { line }
        })
        .collect()
}

/// The names of the tests that `text` declares.
fn test_names(path: &str, text: &str) -> Vec<String> {
    let lines = tests_by_line(path, text);
    lines.into_iter().map(|(_, name)| name).collect()
}

/// The tests that `text` declares, with the number of their line.
fn tests_by_line(path: &str, text: &str) -> Vec<(usize, String)> {
    let mut names = Vec::new();
    // After `#[test]` or `@Test`, also in the same line, the next function is a test
    let mut marked = false;
    for (number, line) in code_lines(path, text).into_iter().enumerate() {
        let name = match extension(path) {
            "rs" => {
                marked |= line.starts_with("#[")
                    && line.split("#[").skip(1).any(|attribute| {
                        let attribute = attribute.split(['(', ']']).next().unwrap_or_default();
                        matches!(
                            attribute.rsplit("::").next().map(str::trim),
                            Some("test" | "rstest" | "test_case")
                        )
                    });
                line.find("fn ").filter(|_| marked).and_then(|at| {
                    marked = false;
                    called_name(&line[at..])
                })
            }
            "java" | "kt" => {
                let rest = ["@Test", "@ParameterizedTest"]
                    .iter()
                    .find_map(|mark| line.strip_prefix(mark));
                marked |= rest.is_some();
                // `@Test(timeout = 5) void one() {`
                let rest = match rest {
                    Some(rest) if rest.starts_with('(') => {
                        rest.split_once(')').map_or("", |(_, rest)| rest)
                    }
                    Some(rest) => rest,
                    None if line.starts_with('@') => "",
                    None => line,
                };
                rest.find('(').filter(|_| marked).and_then(|_| {
                    marked = false;
                    // fun `session expires`() {
                    match rest.split_once("fun `") {
                        Some((_, name)) => name.split('`').next(),
                        None => called_name(rest),
                    }
                })
            }
            "py" => line
                .strip_prefix("async ")
                .unwrap_or(line)
                .strip_prefix("def test")
                .and_then(|_| called_name(line)),
            "cs" => {
                // `[Test] public void One() {`, `[Fact(Skip = "x")]`, `[Test, Order(1)]`
                let (marks, rest) = match line.strip_prefix('[') {
                    Some(_) => line.rsplit_once(']').unwrap_or((line, "")),
                    None => ("", line),
                };
                marked |= marks.split(|c: char| !c.is_alphanumeric()).any(|word| {
                    matches!(
                        word,
                        "Test"
                            | "TestCase"
                            | "TestCaseSource"
                            | "Fact"
                            | "Theory"
                            | "TestMethod"
                            | "DataTestMethod"
                    )
                });
                rest.find('(').filter(|_| marked).and_then(|_| {
                    marked = false;
                    called_name(rest)
                })
            }
            // Also the methods of a suite: `func (s *Suite) TestOne() {`
            "go" => line
                .strip_prefix("func ")
                .map(|rest| match rest.strip_prefix('(') {
                    Some(rest) => rest.split_once(')').map_or("", |(_, rest)| rest).trim(),
                    None => rest,
                })
                .filter(|rest| rest.starts_with("Test"))
                .and_then(called_name),
            "php" => called_name(line).filter(|name| {
                line.contains(&format!("function {name}")) && name.starts_with("test")
            }),
            "rb" => match line.strip_prefix("def test_") {
                // Often without parentheses
                Some(_) => line["def ".len()..].split(['(', ' ', ';']).next(),
                None => ["it ", "it(", "test ", "test(", "specify "]
                    .iter()
                    .any(|start| line.starts_with(start))
                    .then(|| quoted(line))
                    .flatten(),
            },
            _ => is_javascript_test(line).then(|| quoted(line)).flatten(),
        };
        names.extend(name.map(|name| (number, name.to_string())));
    }
    names
}

fn is_javascript_test(line: &str) -> bool {
    ["it", "test", "testWidgets", "xit", "xtest", "fit"]
        .iter()
        .any(|word| {
            line.strip_prefix(word)
                .is_some_and(|rest| rest.starts_with('(') || rest.starts_with('.'))
        })
}

/// The lines of `text` that leave tests out, or run only some, with the test they are for: moving
/// a mark to another test skips another test.
fn skip_marks(path: &str, text: &str) -> Vec<String> {
    let starts: &[&str] = match extension(path) {
        "rs" => &["#[ignore"],
        "py" => &[
            "@pytest.mark.skip",
            "@pytest.mark.xfail",
            "@unittest.skip",
            "@skip",
            "pytest.skip(",
            "self.skipTest(",
            "pytestmark",
        ],
        "go" => &["t.Skip", "s.T().Skip", "suite.T().Skip"],
        "cs" => &["Assert.Ignore("],
        "dart" => &["@Skip"],
        "java" | "kt" => &["@Disabled", "@Ignore"],
        "php" => &["$this->markTestSkipped"],
        "rb" => &["skip", "xit ", "pending"],
        _ => &["xit(", "xtest(", "xdescribe(", "fit(", "fdescribe("],
    };
    let is_marked = |line: &str| {
        starts.iter().any(|start| {
            // `#[test] #[ignore] fn one() {}`
            line.starts_with(start) || line.starts_with(['#', '@']) && line.contains(start)
        }) || match extension(path) {
            // `[Test, Ignore("x")]`, `[Fact(Skip = "x")]`
            "cs" => {
                line.starts_with('[')
                    && (line.contains("Skip =")
                        || line.contains("Skip=")
                        || line
                            .split(|c: char| !c.is_alphanumeric())
                            .any(|word| matches!(word, "Ignore" | "Explicit")))
            }
            // `}, skip: true);` or its reason, and not `fetch(skip: 10)`
            "dart" => line.split("skip:").skip(1).any(|value| {
                let value = value.trim_start();
                value.starts_with("true") || value.starts_with(['\'', '"'])
            }),
            _ => false,
        } || is_javascript(path)
            && ["it", "test", "describe", "suite", "context"]
                .iter()
                .any(|word| {
                    line.strip_prefix(word).is_some_and(|rest| {
                        [".skip", ".only", ".todo", ".fixme"]
                            .iter()
                            .any(|mark| rest.starts_with(mark))
                    })
                })
    };
    let tests = tests_by_line(path, text);
    code_lines(path, text)
        .into_iter()
        .enumerate()
        .filter(|(_, line)| is_marked(line))
        .map(|(number, line)| {
            // `#[ignore]` and `@Disabled` go before their test, and `t.Skip()` inside
            let test = if line.starts_with(['#', '@', '[']) {
                tests.iter().find(|(at, _)| *at >= number)
            } else {
                tests.iter().rev().find(|(at, _)| *at <= number)
            };
            match test {
                Some((_, name)) if !line.contains(name) => format!("{line} in {name}"),
                _ => line.to_string(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_names_of_tests_in_each_language() {
        for (path, text, names) in [
            (
                "a.rs",
                "#[cfg(test)]\nmod tests {\n#[test]\n#[ignore]\nfn one() {}\n#[tokio::test]\nasync fn two() {}\nfn helper() {}\n#[test] fn three() {}",
                vec!["one", "two", "three"],
            ),
            (
                "a.py",
                "def test_one(x):\nasync def test_two():\ndef helper():",
                vec!["test_one", "test_two"],
            ),
            (
                "a.ts",
                "describe('all', () => {\n  it('works', () => {\n  test.each([1])(\"many\", f)\n  items(3)",
                vec!["works", "many"],
            ),
            (
                "a.go",
                "func TestOne(t *testing.T) {\nfunc helper() {",
                vec!["TestOne"],
            ),
            (
                "A.java",
                "@Test\n@Tag(\"x\")\nvoid one() {\nvoid helper() {\n@Test(timeout = 5) void two() {",
                vec!["one", "two"],
            ),
            (
                "a.kt",
                "@Test\nfun `session (new) expires`() {\n@Test fun two() {\nfun helper() {",
                vec!["session (new) expires", "two"],
            ),
            (
                "a.rb",
                "def test_one\ndef test_two(x)\ndef helper\nit 'works' do",
                vec!["test_one", "test_two", "works"],
            ),
            (
                "s.go",
                "func (s *Suite) TestOne() {\nfunc (s *Suite) helper() {",
                vec!["TestOne"],
            ),
            (
                "A.cs",
                "[Test]\npublic void One() {\n[Fact(Skip = \"x\")] public async Task Two() {\n[TestCase(1)]\n[TestCase(2)]\npublic void Three(int[] x) {\nvoid Helper() {",
                vec!["One", "Two", "Three"],
            ),
            (
                "a.dart",
                "test('one', () {\ntestWidgets(\"two\", (t) async {\ntester(3);",
                vec!["one", "two"],
            ),
        ] {
            assert_eq!(test_names(path, text), names, "{path}");
        }
    }

    #[test]
    fn test_comments_and_marks_in_one_line() {
        let text = "// #[test]\n// fn one() {}\n/*\n#[test]\nfn two() {}\n*/\n#[test] #[ignore] fn three() {}\n";
        assert_eq!(test_names("a.rs", text), ["three"]);
        assert_eq!(skip_marks("a.rs", text).len(), 1);
        assert_eq!(
            skip_marks("A.java", "@Test @Disabled void one() {}").len(),
            1
        );
    }

    #[test]
    fn test_skips_in_each_language() {
        for (path, text) in [
            ("a.py", "@skip(\"x\")\ndef test_one():"),
            ("a.go", "func (s *Suite) TestOne() {\n  s.T().Skip()"),
            ("A.cs", "[Test, Ignore(\"x\")]\npublic void test_one() {"),
            ("A.cs", "[Fact(Skip = \"x\")]\npublic void One() {"),
            ("a.dart", "test('one', () {\n}, skip: true);"),
        ] {
            assert_eq!(skip_marks(path, text).len(), 1, "{path}: {text}");
        }
        for (path, text) in [
            ("A.cs", "var x = items.Skip(1);"),
            ("A.cs", "[TestCase(StringComparison.OrdinalIgnoreCase)]"),
            ("a.dart", "repo.fetch(skip: 10, take: 5);"),
        ] {
            assert!(skip_marks(path, text).is_empty(), "{path}: {text}");
        }
    }

    #[test]
    fn test_paths_of_tests() {
        for path in [
            "tests/a.rs",
            "web/a.test.mjs",
            "src/__tests__/a.ts",
            "test_a.py",
            "a_test.go",
            "SessionTest.java",
        ] {
            assert!(is_test_path(path), "{path}");
        }
        for path in ["src/latest.rs", "src/contest/a.rs", "attest.py"] {
            assert!(!is_test_path(path), "{path}");
        }
    }

    #[test]
    fn test_only_new_names_are_new_dependencies() {
        let new = |path: &str, old: &str, new: &str| {
            join_new(&dependencies(path, old), &dependencies(path, new))
        };
        let old = "[dependencies]\nserde = \"1\"\n";
        assert_eq!(
            new("Cargo.toml", old, "[dependencies]\nserde = \"2\"\n"),
            ""
        );
        assert_eq!(
            new(
                "Cargo.toml",
                old,
                "[dependencies]\nserde = { git = \"https://x\" }\n[target.'cfg(unix)'.dev-dependencies]\nlibc = \"1\"\n"
            ),
            "libc, serde from https://x"
        );
        assert_eq!(
            new(
                "web/package.json",
                r#"{"dependencies":{"a":"1"}}"#,
                r#"{"dependencies":{"a":"2"},"devDependencies":{"b":"1"}}"#
            ),
            "b"
        );
        assert_eq!(
            new(
                "Cargo.toml",
                old,
                &format!("{old}[patch.crates-io]\nserde = {{ path = \"x\" }}\n")
            ),
            "crates-io replaced by { serde = { path = \"x\" } }"
        );
        assert_eq!(
            new("Pipfile", "", "[packages]\nleft = \"*\"\n"),
            "[packages], left = \"*\""
        );
        assert_eq!(new("requirements.txt", "a==1\n", "a==1\n# c\nb\n"), "b");
    }

    #[test]
    fn test_moving_a_mark_is_not_adding_it() {
        let marks = |places: &[(&str, &str)]| {
            let mut marks = Marks::default();
            for (path, text) in places {
                marks.add(path, &[text.to_string()]);
            }
            marks
        };
        let old = marks(&[("a", "one"), ("a", "two"), ("b", "one")]);
        assert!(
            old.beyond(&marks(&[("c", "one"), ("b", "one"), ("d", "two")]))
                .is_empty()
        );
        assert_eq!(
            old.beyond(&marks(&[("a", "one")])),
            BTreeMap::from([
                ("a".to_string(), "two".to_string()),
                ("b".to_string(), "one".to_string())
            ])
        );
    }
}
