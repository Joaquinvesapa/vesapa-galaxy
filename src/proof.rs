//! What was proven of a run, and what is missing. `check` saves facts (commands and how they
//! ended, changes found); what they are worth is worked out each time from the criteria that are
//! approved now, so a change of one criterion only expires what depends on it.

use crate::changes::Finding;
use crate::review::{
    self, MAX_RETURNS, Mark, Outcome, ROUNDS_ID, Remark, Review, Severity, failed_rounds,
};
use crate::tasks::{Contract, Criterion, CriterionKind, Slice, is_inside_repo};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn default_time_limit() -> u64 {
    30
}

/// `galaxy/config.toml`: how a project is checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    /// Run once in the clean checkout, before the rest, such as `npm ci`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
    /// For each command.
    #[serde(default = "default_time_limit")]
    pub time_limit_minutes: u64,
    /// Files that stay between checks, to build faster. Everything else is deleted.
    #[serde(default)]
    pub keep: Vec<String>,
    /// A change here needs a verifier, whatever the log says.
    #[serde(default)]
    pub risky_paths: Vec<String>,
    /// Run for every task.
    #[serde(default)]
    pub checks: Vec<ProjectCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectCheck {
    pub name: String,
    pub run: String,
}

impl ProjectConfig {
    pub(crate) fn parse(name: &str, text: &str) -> Result<Self> {
        let config: Self =
            toml::from_str(text).with_context(|| format!("failed to parse {name}"))?;
        if !(1..=24 * 60).contains(&config.time_limit_minutes) {
            bail!("{name}: time_limit_minutes must be between 1 and 1440");
        }
        if config.setup.as_deref().is_some_and(|s| s.trim().is_empty()) {
            bail!("{name}: setup is empty");
        }
        if let Some(bad) = config
            .keep
            .iter()
            .chain(&config.risky_paths)
            .find(|path| !is_inside_repo(path) || path.starts_with('!'))
        {
            bail!("{name}: '{bad}' is not a path inside the repository");
        }
        let mut names = HashSet::new();
        for check in &config.checks {
            if check.name.trim().is_empty() || check.run.trim().is_empty() {
                bail!("{name}: a check needs a name and a command in `run`");
            }
            if !names.insert(check.name.as_str()) {
                bail!("{name}: the check '{}' is repeated", check.name);
            }
        }
        Ok(config)
    }

    /// Whether what was found with `other` still holds, apart from the list of checks.
    fn is_same_ground(&self, other: &Self) -> bool {
        let ground = |config: &Self| Self {
            checks: Vec::new(),
            ..config.clone()
        };
        ground(self) == ground(other)
    }
}

/// How a command ended on the commit of the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommandResult {
    pub run: String,
    pub passed: bool,
    /// Why it did not pass.
    pub detail: String,
    pub seconds: u64,
    pub output: PathBuf,
    /// It has failed on this same commit, so it had to pass twice in a row.
    pub unsteady: bool,
}

/// What the new tests did on the old code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum OldOutcome {
    Fails,
    Passes,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OldResult {
    pub run: String,
    pub outcome: OldOutcome,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<PathBuf>,
}

/// `tasks/<repo>/<task>/<run>/proof.json`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proof {
    pub run: String,
    pub branch: String,
    pub base: String,
    pub commit: String,
    pub checked_at: String,
    pub config: ProjectConfig,
    /// The part of the task that this run does.
    pub slices: Vec<Slice>,
    pub uncommitted: usize,
    pub forbidden: Vec<String>,
    pub risky: Vec<String>,
    pub findings: Vec<Finding>,
    pub setup: Option<CommandResult>,
    pub results: Vec<CommandResult>,
    pub old_code: Vec<OldResult>,
}

/// What the user approved besides the criteria.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum Accepted {
    Finding {
        run: String,
        finding: Finding,
        quote: String,
        accepted_at: String,
    },
    /// Of one commit: they saw that result, not a later one.
    Criterion {
        criterion: Criterion,
        commit: String,
        quote: String,
        accepted_at: String,
    },
    /// Something serious that a verifier found outside the criteria.
    Remark {
        run: String,
        remark: Remark,
        quote: String,
        accepted_at: String,
    },
    /// Another round after that many failed ones.
    Round {
        run: String,
        failed: usize,
        quote: String,
        accepted_at: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ItemStatus {
    Passed,
    Failed,
    /// `check` has to run again.
    Expired,
    WaitsForUser,
    NeedsReview,
}

impl ItemStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Expired => "expired",
            Self::WaitsForUser => "waits for user",
            Self::NeedsReview => "needs review",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProofState {
    Proven,
    Failed,
    Expired,
    WaitsForUser,
    NeedsReview,
}

impl ProofState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Proven => "proven",
            Self::Failed => "failed",
            Self::Expired => "expired",
            Self::WaitsForUser => "waits for user",
            Self::NeedsReview => "needs review",
        }
    }
}

/// One thing that has to be true: a criterion (`C1`), a finding (`E1`), something serious that a
/// verifier found (`V1`), another round (`R1`) or a check of the project.
#[derive(Debug, Clone, Serialize)]
pub struct ProofItem {
    pub id: String,
    pub status: ItemStatus,
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<PathBuf>,
    /// What the verifier says. Not for the log, which may be public.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProofReport {
    pub task: String,
    pub run: String,
    pub slices: Vec<String>,
    pub state: ProofState,
    pub commit: String,
    pub base: String,
    pub checked_at: String,
    /// Things to know that do not change the result.
    pub notes: Vec<String>,
    pub items: Vec<ProofItem>,
}

/// What `proof` is worth now. `branch_commit` is `None` when the branch is gone.
pub(crate) fn evaluate(
    contract: &Contract,
    accepted: &[Accepted],
    config: Option<&ProjectConfig>,
    branch_commit: Option<&str>,
    proof: &Proof,
    reviews: &[Review],
) -> ProofReport {
    let mut notes = Vec::new();
    let expired = if branch_commit.is_some_and(|commit| commit != proof.commit) {
        Some("the branch has other commits now")
    } else if config.is_none_or(|config| !config.is_same_ground(&proof.config)) {
        Some("galaxy/config.toml changed")
    } else if proof.slices.iter().any(|s| !contract.slices.contains(s)) {
        Some("the slices of the task changed")
    } else {
        None
    };
    if let Some(reason) = expired {
        notes.push(format!("{reason}: run `check` again"));
    }
    if proof.uncommitted > 0 {
        notes.push(format!(
            "{} uncommitted files in its worktree, which are not part of this",
            proof.uncommitted
        ));
    }

    let mut items = Vec::new();
    if let Some(setup) = proof.setup.as_ref().filter(|setup| !setup.passed) {
        items.push(setup_item(setup));
    }
    if !proof.forbidden.is_empty() {
        items.push(ProofItem {
            id: "galaxy".to_string(),
            status: ItemStatus::Failed,
            text: "A run does not touch galaxy/".to_string(),
            note: format!(
                "it changed {}; undo it in the branch",
                proof.forbidden.join(", ")
            ),
            command: None,
            output: None,
            evidence: None,
        });
    }
    for criterion in covered(contract, &proof.slices) {
        let mut item = criterion_item(criterion, accepted, proof);
        add_opinion(&mut item, criterion, proof, reviews);
        items.push(item);
    }
    for check in config.iter().flat_map(|config| &config.checks) {
        items.push(project_item(check, &proof.results));
    }
    for (index, finding) in proof.findings.iter().enumerate() {
        let quote = accepted.iter().find_map(|accepted| match accepted {
            Accepted::Finding {
                run,
                finding: known,
                quote,
                ..
            } if *run == proof.run && known == finding => Some(quote),
            _ => None,
        });
        items.push(user_item(
            format!("E{}", index + 1),
            finding.describe(),
            quote,
        ));
    }

    for (index, (review, remark)) in serious_remarks(reviews).enumerate() {
        let quote = accepted.iter().find_map(|accepted| match accepted {
            Accepted::Remark {
                run,
                remark: known,
                quote,
                ..
            } if *run == proof.run && known == remark => Some(quote),
            _ => None,
        });
        items.push(user_item(
            format!("V{}", index + 1),
            format!(
                "{}, found by `{}` in commit {}: {}",
                remark.severity.as_str(),
                review.verifier,
                short(&review.commit),
                remark.text
            ),
            quote,
        ));
    }
    let failed = failed_rounds(reviews);
    if failed > MAX_RETURNS {
        let quote = accepted.iter().find_map(|accepted| match accepted {
            Accepted::Round {
                run,
                failed: known,
                quote,
                ..
            } if *run == proof.run && *known == failed => Some(quote),
            _ => None,
        });
        items.push(user_item(
            ROUNDS_ID.to_string(),
            format!("Verifiers failed it {failed} times: another round, or something else?"),
            quote,
        ));
    }
    notes.extend(review_notes(reviews, &proof.commit));

    let has = |status| items.iter().any(|item: &ProofItem| item.status == status);
    let mut risks = contract.risk.clone();
    risks.extend(proof.risky.iter().map(|path| format!("it changes {path}")));
    let is_verified = {
        let mut asked = review::for_verifier(contract, &proof.slices).peekable();
        asked.peek().is_some()
            && asked.all(|criterion| {
                review::opinion(reviews, &proof.commit, criterion)
                    .is_some_and(|(_, answer)| answer.result == Mark::Pass)
            })
    };
    // It may still say that something is wrong
    let is_waiting = reviews
        .iter()
        .any(|review| review.commit == proof.commit && review.outcome.is_none());
    let lacks_verifier = !risks.is_empty() && !is_verified;
    if lacks_verifier {
        notes.push(format!("needs a verifier: {}", risks.join(", ")));
    }
    let state = if expired.is_some() {
        ProofState::Expired
    } else if has(ItemStatus::Failed) {
        ProofState::Failed
    } else if has(ItemStatus::Expired) {
        ProofState::Expired
    } else if has(ItemStatus::WaitsForUser) {
        ProofState::WaitsForUser
    } else if has(ItemStatus::NeedsReview)
        || lacks_verifier
        || is_waiting
        || covered(contract, &proof.slices).next().is_none()
    {
        ProofState::NeedsReview
    } else {
        ProofState::Proven
    };
    ProofReport {
        task: contract.task.clone(),
        run: proof.run.clone(),
        slices: proof.slices.iter().map(|slice| slice.id.clone()).collect(),
        state,
        commit: proof.commit.clone(),
        base: proof.base.clone(),
        checked_at: proof.checked_at.clone(),
        notes,
        items,
    }
}

pub(crate) fn covered<'a>(
    contract: &'a Contract,
    slices: &'a [Slice],
) -> impl Iterator<Item = &'a Criterion> {
    contract
        .criteria
        .iter()
        .filter(|criterion| slices.iter().any(|s| s.covers.contains(&criterion.id)))
}

fn criterion_item(criterion: &Criterion, accepted: &[Accepted], proof: &Proof) -> ProofItem {
    match (criterion.kind, &criterion.run) {
        (CriterionKind::Command, Some(run)) => {
            let (mut item, passed) = run_item(&criterion.id, &criterion.text, run, &proof.results);
            if passed && criterion.fails_before {
                let old = proof.old_code.iter().find(|old| old.run == *run);
                (item.status, item.note) = match old.map(|old| (old.outcome, &old.detail)) {
                    None => (ItemStatus::Expired, "not tried on the old code yet".into()),
                    Some((OldOutcome::Fails, detail)) => (
                        ItemStatus::Passed,
                        join_notes(&item.note, &format!("on the old code: {detail}")),
                    ),
                    Some((OldOutcome::Passes, detail)) => (ItemStatus::Failed, detail.clone()),
                    Some((OldOutcome::Unknown, detail)) => (
                        ItemStatus::NeedsReview,
                        format!("passes, but not checked on the old code: {detail}"),
                    ),
                };
                item.output = old.and_then(|old| old.output.clone()).or(item.output);
            }
            item
        }
        (CriterionKind::Human, _) => {
            let quote = accepted.iter().find_map(|accepted| match accepted {
                Accepted::Criterion {
                    criterion: known,
                    commit,
                    quote,
                    ..
                } if known == criterion && *commit == proof.commit => Some(quote),
                _ => None,
            });
            user_item(criterion.id.clone(), criterion.text.clone(), quote)
        }
        _ => ProofItem {
            id: criterion.id.clone(),
            status: ItemStatus::NeedsReview,
            text: criterion.text.clone(),
            note: "another agent has to judge it".to_string(),
            command: None,
            output: None,
            evidence: None,
        },
    }
}

/// What the verifiers found outside the criteria that stops the task. A later commit does not
/// make it go away: the user decides about it.
pub(crate) fn serious_remarks(reviews: &[Review]) -> impl Iterator<Item = (&Review, &Remark)> {
    let mut seen: Vec<&Remark> = Vec::new();
    let mut read: Vec<&Review> = reviews.iter().collect();
    read.sort_by_key(|review| review.read_order);
    read.into_iter()
        .filter_map(|review| Some((review, review.verdict()?)))
        .flat_map(|(review, verdict)| verdict.findings.iter().map(move |remark| (review, remark)))
        .filter(move |(_, remark)| {
            let is_new = remark.severity != Severity::Other && !seen.contains(remark);
            if is_new {
                seen.push(remark);
            }
            is_new
        })
}

fn review_notes(reviews: &[Review], commit: &str) -> Vec<String> {
    let mut notes = Vec::new();
    for review in reviews.iter().filter(|review| review.commit == commit) {
        let name = &review.verifier;
        match &review.outcome {
            None => notes.push(format!(
                "the verifier `{name}` has not given its verdict yet"
            )),
            Some(Outcome::Void { changes, .. }) => notes.push(format!(
                "the verdict of `{name}` is void, so what it approved does not count: {}",
                changes.join("; ")
            )),
            Some(Outcome::Missing(why)) => {
                notes.push(format!("`{name}` left no verdict that can be used: {why}"));
            }
            Some(Outcome::Given(verdict)) => notes.extend(
                verdict
                    .findings
                    .iter()
                    .filter(|remark| remark.severity == Severity::Other)
                    .map(|remark| format!("noted by `{name}`: {}", remark.text)),
            ),
        }
    }
    notes
}

/// A verifier can fail what a command passed, and cover what it could not tell, but not pass
/// what it failed.
fn add_opinion(item: &mut ProofItem, criterion: &Criterion, proof: &Proof, reviews: &[Review]) {
    let is_open = matches!(item.status, ItemStatus::Passed | ItemStatus::NeedsReview);
    let Some((review, answer)) = review::opinion(reviews, &proof.commit, criterion)
        .filter(|_| is_open && criterion.kind != CriterionKind::Human)
    else {
        return;
    };
    let says = match answer.result {
        Mark::Pass => {
            item.status = ItemStatus::Passed;
            "pass"
        }
        Mark::Fail => {
            item.status = ItemStatus::Failed;
            "fail"
        }
        Mark::NotChecked => "not checked",
    };
    let before = if criterion.kind == CriterionKind::Review {
        ""
    } else {
        &item.note
    };
    item.note = join_notes(before, &format!("verifier `{}`: {says}", review.verifier));
    item.evidence = Some(answer.evidence.clone());
}

fn join_notes(a: &str, b: &str) -> String {
    [a, b]
        .into_iter()
        .filter(|note| !note.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

/// The item of a command, and whether it passed.
fn run_item(id: &str, text: &str, run: &str, results: &[CommandResult]) -> (ProofItem, bool) {
    match results.iter().find(|result| result.run == run) {
        Some(result) => (command_item(id, text, result), result.passed),
        None => (
            ProofItem {
                id: id.to_string(),
                status: ItemStatus::Expired,
                text: text.to_string(),
                note: "not run yet on this commit".to_string(),
                command: Some(run.to_string()),
                output: None,
                evidence: None,
            },
            false,
        ),
    }
}

fn setup_item(setup: &CommandResult) -> ProofItem {
    command_item("setup", "The setup of the project", setup)
}

fn project_item(check: &ProjectCheck, results: &[CommandResult]) -> ProofItem {
    run_item(&check.name, "Check of the project", &check.run, results).0
}

/// How the commands of a run ended on the result of merging it.
pub(crate) fn merge_items(
    contract: &Contract,
    slices: &[Slice],
    config: &ProjectConfig,
    setup: Option<&CommandResult>,
    results: &[CommandResult],
) -> Vec<ProofItem> {
    let mut items: Vec<ProofItem> = setup
        .filter(|setup| !setup.passed)
        .map(setup_item)
        .into_iter()
        .collect();
    items.extend(covered(contract, slices).filter_map(|criterion| {
        let run = criterion.run.as_ref()?;
        Some(run_item(&criterion.id, &criterion.text, run, results).0)
    }));
    items.extend(config.checks.iter().map(|c| project_item(c, results)));
    items
}

fn command_item(id: &str, text: &str, result: &CommandResult) -> ProofItem {
    let unsteady = if result.unsteady {
        "it has failed on this same commit, so it had to pass twice in a row"
    } else {
        ""
    };
    ProofItem {
        id: id.to_string(),
        status: if result.passed {
            ItemStatus::Passed
        } else {
            ItemStatus::Failed
        },
        text: text.to_string(),
        note: join_notes(&result.detail, unsteady),
        command: Some(result.run.clone()),
        output: Some(result.output.clone()),
        evidence: None,
    }
}

fn user_item(id: String, text: String, quote: Option<&String>) -> ProofItem {
    ProofItem {
        id,
        status: match quote {
            Some(_) => ItemStatus::Passed,
            None => ItemStatus::WaitsForUser,
        },
        text,
        note: quote.map_or(String::new(), |quote| format!("User: \"{quote}\"")),
        command: None,
        output: None,
        evidence: None,
    }
}

pub(crate) fn short(commit: &str) -> &str {
    commit.get(..8).unwrap_or(commit)
}

pub fn format_proof(report: &ProofReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}: {}  (task {}, {}, commit {})",
        report.run,
        report.state.as_str(),
        report.task,
        report.slices.join(" "),
        short(&report.commit)
    );
    out.push_str(&format_items(&report.items));
    for note in &report.notes {
        let _ = writeln!(out, "  note: {note}");
    }
    let waiting: Vec<String> = report
        .items
        .iter()
        .filter(|item| item.status == ItemStatus::WaitsForUser)
        .map(|item| format!("--accept {}", item.id))
        .collect();
    // The other rounds are for the worker to correct, before the user looks at it
    if report.state == ProofState::WaitsForUser
        || report.state == ProofState::Failed && waiting.iter().any(|w| w.ends_with(ROUNDS_ID))
    {
        let _ = writeln!(
            out,
            "  show the user what waits for them, then: vesapa-galaxy task approve {} --run {} {} --quote \"<their answer>\"",
            report.task,
            report.run,
            waiting.join(" ")
        );
    }
    out
}

pub(crate) fn format_items(items: &[ProofItem]) -> String {
    let mut out = String::new();
    for item in items {
        let _ = writeln!(
            out,
            "  {:<14}  {}  {}",
            item.status.as_str(),
            item.id,
            item.text
        );
        let mut detail = |text: &str| {
            let _ = writeln!(out, "  {:<14}      {text}", "");
        };
        if let Some(command) = &item.command {
            detail(&format!("$ {command}"));
        }
        if !item.note.is_empty() {
            detail(&item.note);
        }
        if let Some(evidence) = &item.evidence {
            detail(&evidence.replace('\n', " "));
        }
        if let Some(output) = item
            .output
            .as_ref()
            .filter(|_| item.status != ItemStatus::Passed)
        {
            detail(&format!("output: {}", output.display()));
        }
    }
    out
}

/// The section `## Proof` of a log. It leaves out the private paths of the outputs.
pub(crate) fn render_section(reports: &[ProofReport]) -> String {
    let mut out = String::new();
    for report in reports {
        let _ = writeln!(
            out,
            "- Run `{}`, commit `{}`, checked {}: **{}**",
            report.run,
            short(&report.commit),
            report.checked_at,
            report.state.as_str()
        );
        for item in &report.items {
            let _ = write!(
                out,
                "  - {} {}: {}",
                item.id,
                item.status.as_str(),
                item.text
            );
            if let Some(command) = &item.command {
                let _ = write!(out, " (`{}`)", command.replace(['\n', '`'], " "));
            }
            if !item.note.is_empty() {
                let _ = write!(out, ". {}", item.note);
            }
            out.push('\n');
        }
        for note in &report.notes {
            let _ = writeln!(out, "  - Note: {note}");
        }
    }
    out
}

pub(crate) fn proof_file(folder: &Path) -> PathBuf {
    folder.join("proof.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_says_what_is_wrong() {
        let parse = |text: &str| ProjectConfig::parse("galaxy/config.toml", text);
        let config = parse("[[checks]]\nname = \"tests\"\nrun = \"cargo test\"\n").unwrap();
        assert_eq!((config.time_limit_minutes, config.checks.len()), (30, 1));
        for (text, problem) in [
            ("time_limit_minutes = 0", "between"),
            ("setup = \" \"", "setup"),
            ("keep = [\"../x\"]", "../x"),
            ("risky_paths = [\":!src\"]", ":!src"),
            ("risky = []", "risky"),
            ("[[checks]]\nname = \"a\"\nrun = \"\"", "command"),
            (
                "[[checks]]\nname = \"a\"\nrun = \"x\"\n[[checks]]\nname = \"a\"\nrun = \"y\"",
                "repeated",
            ),
        ] {
            let err = format!("{:?}", parse(text).unwrap_err());
            assert!(err.contains(problem), "{text}: {err}");
        }
    }
}
