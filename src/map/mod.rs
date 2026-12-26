pub mod assets;
pub mod design_routes;
pub mod designs;
pub mod http;
pub mod memo;
pub mod names;
pub mod open;
pub mod order;
pub mod server;

use crate::hc::{
    DEFAULT_EVENTS_SNAPSHOT_TIMEOUT, HcClient, HcEventTerminal, parse_central_here_argv,
};
use crate::paths::{Paths, validate_slug};
use crate::spawn::{RunMeta, format_unix_secs_rfc3339};
use anyhow::Result;
use clap::Args;
use designs::{BrokenDesign, DesignCache, DesignEntry, attach_designs, scan_designs};
use memo::{Memo, ReadStats, Stamp};
use names::NameBook;
use order::{
    CentralOrder, TranscriptCache, claude_config_dir, read_central_order,
    read_central_order_from_child, truncate_chars,
};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CLOSED_WINDOW_SECS: i64 = 48 * 3600;
const MAX_MESSAGE_CHARS: usize = 200;

#[derive(Debug, Clone, Args)]
pub struct MapArgs {
    /// Print the current orchestration state as JSON
    #[arg(long)]
    pub json: bool,

    /// Port on 127.0.0.1 for the local map server
    #[arg(long, default_value_t = 4747)]
    pub port: u16,

    /// Print the full URL with auth token instead of opening the window
    #[arg(long)]
    pub no_open: bool,

    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,

    /// Path or command name for `herdr-app` binary
    #[arg(long, env = "VESAPA_GALAXY_HERDR_APP_BIN", default_value = "herdr-app")]
    pub herdr_app_bin: String,

    /// Path or command name for `hyprctl` binary
    #[arg(long, env = "VESAPA_GALAXY_HYPRCTL_BIN", default_value = "hyprctl")]
    pub hyprctl_bin: String,

    /// Path or command name for `omarchy-launch-or-focus-webapp` binary
    #[arg(
        long,
        env = "VESAPA_GALAXY_WEBAPP_BIN",
        default_value = "omarchy-launch-or-focus-webapp"
    )]
    pub webapp_bin: String,

    /// Path or command name for `xdg-open` binary
    #[arg(long, env = "VESAPA_GALAXY_XDG_OPEN_BIN", default_value = "xdg-open")]
    pub xdg_open_bin: String,

    /// Internal: run the local map HTTP/SSE server in the foreground
    #[arg(long, hide = true)]
    pub serve: bool,
}

#[derive(Debug, Clone)]
pub enum MapCommandOutput {
    Json(MapState),
    Launched(String),
    Served,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MapState {
    pub generated_at: String,
    pub centrals: Vec<CentralEntry>,
    pub projects: Vec<ProjectEntry>,
    pub workers: Vec<WorkerEntry>,
    pub closed: Vec<ClosedEntry>,
    /// The designs that are being worked on.
    #[serde(default)]
    pub designs: Vec<DesignEntry>,
    /// Active designs that are left out because they cannot be read.
    #[serde(default)]
    pub broken_designs: Vec<BrokenDesign>,
}

impl MapState {
    /// Compares two states ignoring `generated_at`.
    pub fn content_eq(&self, other: &Self) -> bool {
        self.centrals == other.centrals
            && self.projects == other.projects
            && self.workers == other.workers
            && self.closed == other.closed
            && self.designs == other.designs
            && self.broken_designs == other.broken_designs
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CentralEntry {
    pub terminal: String,
    pub state: String,
    pub order: Option<CentralOrder>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectEntry {
    pub id: String,
    /// Planet that lends its name, once assigned (see [`names`]).
    pub planet: Option<String>,
    pub last_activity: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WorkerState {
    Working,
    Needs,
    Error,
    Review,
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerEntry {
    pub slug: String,
    /// Moon of the planet of its project, once assigned (see [`names`]).
    pub alias: Option<String>,
    pub project: Option<String>,
    pub role: Option<String>,
    pub runtime: Option<String>,
    pub branch: Option<String>,
    pub terminal: Option<String>,
    pub live: bool,
    pub parent: Option<String>,
    pub reviews: Option<String>,
    pub central: Option<String>,
    pub state: WorkerState,
    pub ask: Option<String>,
    pub message: Option<String>,
    pub created_at: Option<String>,
    pub state_since: Option<String>,
    pub steps: Option<[u32; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClosedEntry {
    pub slug: String,
    pub project: Option<String>,
    pub closed_at: String,
}

/// On-disk run data for a single `runs/<slug>/` directory.
#[derive(Debug, Clone)]
pub struct DiskRun {
    pub slug: String,
    pub meta: Option<RunMeta>,
    pub has_report: bool,
}

/// Pure inputs to [`build_map_state`].
#[derive(Debug, Clone)]
pub struct MapInput {
    pub now_unix_secs: i64,
    pub brain_dir: PathBuf,
    pub brain_projects: Vec<String>,
    pub terminals: Vec<HcEventTerminal>,
    pub disk_runs: Vec<DiskRun>,
    pub central_orders: BTreeMap<String, CentralOrder>,
}

/// Collects live inputs from `hc events`, the Markdown brain, on-disk run metadata, and
/// best-effort Claude transcripts, then constructs the [`MapState`].
pub fn collect_map_state(paths: &Paths, hc: &HcClient) -> Result<MapState> {
    collect_map_state_with_timeout(paths, hc, DEFAULT_EVENTS_SNAPSHOT_TIMEOUT)
}

/// Same as [`collect_map_state`], bounding how long `hc events` may take to emit its snapshot.
pub fn collect_map_state_with_timeout(
    paths: &Paths,
    hc: &HcClient,
    snapshot_timeout: Duration,
) -> Result<MapState> {
    collect_map_state_cached(paths, hc, snapshot_timeout, &mut RefreshCache::default())
}

/// What a refresh keeps from the one before, so that the next one reads only what changed: each
/// `meta.json`, whether each report has text, and Central's last order, by date and size.
#[derive(Debug, Default)]
pub struct RefreshCache {
    metas: Memo<Option<RunMeta>>,
    reports: Memo<bool>,
    transcripts: TranscriptCache,
    designs: DesignCache,
    stats: ReadStats,
}

/// Same as [`collect_map_state_with_timeout`], reusing what `cache` kept from the last refresh.
pub fn collect_map_state_cached(
    paths: &Paths,
    hc: &HcClient,
    snapshot_timeout: Duration,
    cache: &mut RefreshCache,
) -> Result<MapState> {
    let terminals = hc.events_snapshot_with_timeout(snapshot_timeout)?;
    let brain_dir =
        fs::canonicalize(&paths.config_dir).unwrap_or_else(|_| paths.config_dir.clone());
    let brain_projects = scan_brain_projects(&paths.learnings_dir());
    let disk_runs = scan_disk_runs(&paths.runs_dir(), cache);
    let claude_dir = claude_config_dir(&paths.real_home);

    let mut central_orders = BTreeMap::new();
    cache.transcripts.turn();
    for term in &terminals {
        let Some(kind) = central_kind(term, &brain_dir) else {
            continue;
        };
        let order = match kind {
            CentralKind::ByCwd => positive_pid(term.pid)
                .and_then(|pid| read_central_order(&claude_dir, pid, &mut cache.transcripts)),
            CentralKind::ByForeground => term
                .foreground
                .as_ref()
                .and_then(|fg| positive_pid(fg.pid))
                .and_then(|pid| {
                    read_central_order_from_child(&claude_dir, pid, &mut cache.transcripts)
                }),
        };
        if let Some(order) = order {
            central_orders.insert(term.address.clone(), order);
        }
    }

    let now_unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut state = build_map_state(&MapInput {
        now_unix_secs,
        brain_dir,
        brain_projects,
        terminals,
        disk_runs,
        central_orders,
    });
    let (stored, broken) = scan_designs(paths, &mut cache.designs);
    attach_designs(&mut state, stored);
    state.broken_designs = broken;
    Ok(state)
}

/// Pure projection from collected inputs to the map state.
pub fn build_map_state(input: &MapInput) -> MapState {
    let generated_at = format_unix_secs_rfc3339(u64::try_from(input.now_unix_secs).unwrap_or(0));

    let local_terminals: Vec<&HcEventTerminal> = input
        .terminals
        .iter()
        .filter(|t| is_local_terminal(t))
        .collect();

    let mut terminals_by_addr: HashMap<&str, &HcEventTerminal> = HashMap::new();
    for &term in &local_terminals {
        terminals_by_addr.insert(term.address.as_str(), term);
    }

    // Centrals (rule 6)
    let mut central_addrs: HashSet<&str> = HashSet::new();
    let mut centrals: Vec<CentralEntry> = Vec::new();
    for &term in &local_terminals {
        if is_central_terminal(term, &input.brain_dir) {
            central_addrs.insert(term.address.as_str());
            let state = term
                .status
                .as_ref()
                .and_then(|s| non_empty(s.state.as_deref()))
                .unwrap_or("unknown")
                .to_string();
            let order = input.central_orders.get(&term.address).cloned();
            centrals.push(CentralEntry {
                terminal: term.address.clone(),
                state,
                order,
            });
        }
    }
    centrals.sort_by(|a, b| a.terminal.cmp(&b.terminal));

    // Disk runs indexed by slug
    let mut disk_runs_by_slug: BTreeMap<&str, &DiskRun> = BTreeMap::new();
    for run in &input.disk_runs {
        disk_runs_by_slug.insert(run.slug.as_str(), run);
    }

    // Galaxy terminals indexed by slug (prefer live over non-live on duplicate slug)
    let mut galaxy_terms_by_slug: BTreeMap<String, &HcEventTerminal> = BTreeMap::new();
    for &term in &local_terminals {
        if term.labels.get("galaxy").map(String::as_str) != Some("1") {
            continue;
        }
        let slug = terminal_slug(term);
        match galaxy_terms_by_slug.get(&slug) {
            Some(&existing) if !should_prefer_terminal(term, existing) => {}
            _ => {
                galaxy_terms_by_slug.insert(slug, term);
            }
        }
    }

    // Candidate slugs: all galaxy terminals + all disk runs with valid meta.json
    let mut candidate_slugs: BTreeSet<String> = galaxy_terms_by_slug.keys().cloned().collect();
    for run in &input.disk_runs {
        if run.meta.is_some() {
            candidate_slugs.insert(run.slug.clone());
        }
    }

    // Partition into closed runs vs active/orphan workers (rule 4, first match)
    let mut active: Vec<(String, Option<&HcEventTerminal>, Option<&DiskRun>)> = Vec::new();
    let mut closed_with_ts: Vec<(i64, ClosedEntry)> = Vec::new();

    for slug in candidate_slugs {
        let term = galaxy_terms_by_slug.get(&slug).copied();
        let disk_run = disk_runs_by_slug.get(slug.as_str()).copied();
        let meta = disk_run.and_then(|r| r.meta.as_ref());

        if let Some(closed_ts) = meta.and_then(|m| non_empty(m.closed_at.as_deref())) {
            if let Some(closed_secs) = parse_rfc3339_unix_secs(closed_ts)
                && input.now_unix_secs - closed_secs <= CLOSED_WINDOW_SECS
            {
                let project = meta
                    .and_then(|m| non_empty(Some(m.repo_name.as_str())))
                    .or_else(|| {
                        term.and_then(|t| non_empty(t.labels.get("repo").map(String::as_str)))
                    })
                    .map(str::to_string);
                closed_with_ts.push((
                    closed_secs,
                    ClosedEntry {
                        slug,
                        project,
                        closed_at: closed_ts.to_string(),
                    },
                ));
            }
            continue;
        }

        active.push((slug, term, disk_run));
    }

    // Map terminal addresses of active workers to their slugs for parent resolution (rule 5)
    let mut worker_slug_by_addr: HashMap<&str, &str> = HashMap::new();
    for (slug, term, _) in &active {
        if let Some(t) = term {
            worker_slug_by_addr.insert(t.address.as_str(), slug.as_str());
        }
    }

    let mut workers: Vec<WorkerEntry> = Vec::with_capacity(active.len());
    for (slug, term, disk_run) in &active {
        let term = *term;
        let disk_run = *disk_run;
        let meta = disk_run.and_then(|r| r.meta.as_ref());
        let has_report = disk_run.is_some_and(|r| r.has_report);

        let project = meta
            .and_then(|m| non_empty(Some(m.repo_name.as_str())))
            .or_else(|| term.and_then(|t| non_empty(t.labels.get("repo").map(String::as_str))))
            .map(str::to_string);
        let role = meta
            .map(|m| m.role.as_str())
            .or_else(|| term.and_then(|t| non_empty(t.labels.get("role").map(String::as_str))))
            .map(str::to_string);
        let runtime = meta
            .map(|m| m.runtime.as_str())
            .or_else(|| term.and_then(|t| non_empty(t.labels.get("runtime").map(String::as_str))))
            .map(str::to_string);
        let branch = meta
            .and_then(|m| non_empty(Some(m.branch.as_str())))
            .or_else(|| term.and_then(|t| non_empty(t.labels.get("branch").map(String::as_str))))
            .map(str::to_string);

        let terminal = term.map(|t| t.address.clone());
        let live = term.is_some_and(is_live_terminal);
        let parent_addr = term
            .and_then(|t| non_empty(t.parent.as_deref()))
            .or_else(|| {
                if term.is_none() {
                    meta.and_then(|m| non_empty(m.parent_terminal.as_deref()))
                } else {
                    None
                }
            });
        let parent = match meta.and_then(|m| m.parent_run.as_ref()) {
            Some(run) => run
                .as_deref()
                .filter(|run| active.iter().any(|(slug, _, _)| slug == run)),
            // Metadata older than `parent_run`, or none: only the address of the parent is left.
            None => parent_addr.and_then(|addr| worker_slug_by_addr.get(addr).copied()),
        };
        let parent = parent
            .filter(|&p_slug| p_slug != slug.as_str())
            .map(str::to_string);
        let reviews = meta
            .and_then(|m| non_empty(m.reviews.as_deref()))
            .or_else(|| term.and_then(|t| non_empty(t.labels.get("reviews").map(String::as_str))))
            .filter(|&r_slug| r_slug != slug.as_str())
            .map(str::to_string);
        let central = resolve_central(
            term.map(|t| t.address.as_str()),
            parent_addr,
            &central_addrs,
            &terminals_by_addr,
        );

        let state = classify_worker_state(term, has_report);
        let ask = term
            .and_then(|t| t.status.as_ref())
            .and_then(|s| s.kind.as_deref())
            .and_then(sanitize_kind);
        let message = term
            .and_then(|t| t.status.as_ref())
            .and_then(|s| s.msg.as_deref())
            .and_then(sanitize_message);
        let created_at = meta
            .and_then(|m| non_empty(Some(m.created_at.as_str())))
            .map(str::to_string)
            .or_else(|| term.and_then(|t| format_unix_ms_rfc3339(t.created_ms)));
        let state_since = term.and_then(|t| format_unix_ms_rfc3339(t.status_ms));
        let steps = term
            .and_then(|t| t.labels.get("progress").map(String::as_str))
            .and_then(parse_progress);

        workers.push(WorkerEntry {
            slug: slug.clone(),
            alias: None,
            project,
            role,
            runtime,
            branch,
            terminal,
            live,
            parent,
            reviews,
            central,
            state,
            ask,
            message,
            created_at,
            state_since,
            steps,
        });
    }
    workers.sort_by(|a, b| a.slug.cmp(&b.slug));
    inherit_centrals(&mut workers);

    closed_with_ts.sort_by(|(ts_a, a), (ts_b, b)| {
        Reverse(*ts_a)
            .cmp(&Reverse(*ts_b))
            .then_with(|| a.slug.cmp(&b.slug))
    });
    let closed: Vec<ClosedEntry> = closed_with_ts.into_iter().map(|(_, entry)| entry).collect();

    // Projects (rule 7)
    let mut project_activity: BTreeMap<String, Option<(i64, String)>> = BTreeMap::new();
    for project in &input.brain_projects {
        if let Some(id) = non_empty(Some(project.as_str())) {
            project_activity.entry(id.to_string()).or_insert(None);
        }
    }
    for run in &input.disk_runs {
        let Some(meta) = run.meta.as_ref() else {
            continue;
        };
        let Some(repo) = non_empty(Some(meta.repo_name.as_str())) else {
            continue;
        };
        let slot = project_activity.entry(repo.to_string()).or_insert(None);
        update_newest_activity(slot, Some(meta.created_at.as_str()));
        update_newest_activity(slot, meta.closed_at.as_deref());
    }
    for project in workers.iter().filter_map(|w| w.project.as_deref()) {
        project_activity.entry(project.to_string()).or_insert(None);
    }
    let projects: Vec<ProjectEntry> = project_activity
        .into_iter()
        .map(|(id, activity)| ProjectEntry {
            id,
            planet: None,
            last_activity: activity.map(|(_, ts)| ts),
        })
        .collect();

    MapState {
        generated_at,
        centrals,
        projects,
        workers,
        closed,
        designs: Vec::new(),
        broken_designs: Vec::new(),
    }
}

pub fn run_map_command(paths: &Paths, args: &MapArgs) -> Result<MapCommandOutput> {
    if args.json {
        let hc = HcClient::new(args.hc_bin.clone());
        let mut state = collect_map_state(paths, &hc)?;
        // Read only: names are assigned by the server, when there is a map to show them.
        NameBook::load(paths).fill(&mut state);
        for broken in &state.broken_designs {
            eprintln!(
                "warning: design '{}' is left out of the map: {}",
                broken.id, broken.error
            );
        }
        return Ok(MapCommandOutput::Json(state));
    }
    if args.serve {
        server::serve_map(paths, args)?;
        return Ok(MapCommandOutput::Served);
    }
    let output_url = server::launch_or_reuse_map(paths, args)?;
    Ok(MapCommandOutput::Launched(output_url))
}

fn is_local_terminal(term: &HcEventTerminal) -> bool {
    let addr = term.address.trim();
    !addr.is_empty() && !addr.contains('/')
}

fn is_live_terminal(term: &HcEventTerminal) -> bool {
    term.state.as_deref() == Some("live")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CentralKind {
    ByCwd,
    ByForeground,
}

fn positive_pid(pid: Option<i64>) -> Option<u32> {
    pid.and_then(|p| u32::try_from(p).ok()).filter(|&p| p > 0)
}

fn config_dir_matches_brain(
    raw: &str,
    fg_cwd: Option<&str>,
    term_cwd: Option<&str>,
    brain_dir: &Path,
) -> bool {
    if raw.is_empty() {
        return false;
    }
    let path = Path::new(raw);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(base) = fg_cwd.or(term_cwd).filter(|s| !s.is_empty()) {
        Path::new(base).join(path)
    } else {
        return false;
    };
    let candidate = fs::canonicalize(&resolved).unwrap_or(resolved);
    let brain = fs::canonicalize(brain_dir).unwrap_or_else(|_| brain_dir.to_path_buf());
    candidate == brain
}

fn central_kind(term: &HcEventTerminal, brain_dir: &Path) -> Option<CentralKind> {
    if !is_local_terminal(term)
        || !is_live_terminal(term)
        || term.labels.contains_key("galaxy")
        || term.status.as_ref().and_then(|s| s.app.as_deref()) != Some("claude-code")
    {
        return None;
    }
    if let Some(fg) = term.foreground.as_ref()
        && let Some(cmd) = parse_central_here_argv(&fg.argv)
    {
        let matches_brain = match cmd.config_dir {
            None => true,
            Some(raw) => {
                config_dir_matches_brain(raw, fg.cwd.as_deref(), term.cwd.as_deref(), brain_dir)
            }
        };
        return matches_brain.then_some(CentralKind::ByForeground);
    }
    term.cwd
        .as_deref()
        .is_some_and(|cwd| Path::new(cwd) == brain_dir)
        .then_some(CentralKind::ByCwd)
}

fn is_central_terminal(term: &HcEventTerminal, brain_dir: &Path) -> bool {
    central_kind(term, brain_dir).is_some()
}

fn terminal_slug(term: &HcEventTerminal) -> String {
    non_empty(term.name.as_deref())
        .or_else(|| non_empty(term.labels.get("slug").map(String::as_str)))
        .unwrap_or(term.address.as_str())
        .to_string()
}

fn should_prefer_terminal(candidate: &HcEventTerminal, existing: &HcEventTerminal) -> bool {
    match (is_live_terminal(candidate), is_live_terminal(existing)) {
        (true, false) => true,
        (false, true) => false,
        _ => candidate
            .created_ms
            .unwrap_or(i64::MIN)
            .cmp(&existing.created_ms.unwrap_or(i64::MIN))
            .then_with(|| candidate.address.cmp(&existing.address))
            .is_gt(),
    }
}

fn classify_worker_state(term: Option<&HcEventTerminal>, has_report: bool) -> WorkerState {
    if let Some(t) = term
        && is_live_terminal(t)
    {
        let status_state = t
            .status
            .as_ref()
            .and_then(|s| non_empty(s.state.as_deref()));
        match status_state {
            Some("blocked") => return WorkerState::Needs,
            Some("error") => return WorkerState::Error,
            Some("working") => return WorkerState::Working,
            None => return WorkerState::Working,
            Some(_) if t.turn == Some(0) => return WorkerState::Working,
            Some(_) => {}
        }
    }

    if has_report {
        WorkerState::Review
    } else {
        WorkerState::Stopped
    }
}

fn resolve_central(
    self_addr: Option<&str>,
    parent_addr: Option<&str>,
    central_addrs: &HashSet<&str>,
    terminals_by_addr: &HashMap<&str, &HcEventTerminal>,
) -> Option<String> {
    let mut visited: HashSet<&str> = HashSet::new();
    if let Some(addr) = self_addr {
        visited.insert(addr);
    }

    let mut curr = parent_addr;
    while let Some(addr) = curr {
        if !visited.insert(addr) {
            return None;
        }
        if central_addrs.contains(addr) {
            return Some(addr.to_string());
        }
        curr = terminals_by_addr
            .get(addr)
            .and_then(|t| non_empty(t.parent.as_deref()));
    }

    None
}

/// Gives each worker that reaches no Central through its terminals the one of its nearest leader
/// that has it.
fn inherit_centrals(workers: &mut [WorkerEntry]) {
    let known: HashMap<String, (Option<String>, Option<String>)> = workers
        .iter()
        .map(|w| (w.slug.clone(), (w.parent.clone(), w.central.clone())))
        .collect();
    for worker in workers.iter_mut().filter(|w| w.central.is_none()) {
        let mut visited: HashSet<&str> = HashSet::new();
        let mut leader = worker.parent.as_deref();
        while let Some(slug) = leader
            && visited.insert(slug)
            && let Some((parent, central)) = known.get(slug)
        {
            if central.is_some() {
                worker.central.clone_from(central);
                break;
            }
            leader = parent.as_deref();
        }
    }
}

fn sanitize_message(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_chars(trimmed, MAX_MESSAGE_CHARS))
    }
}

fn sanitize_kind(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn parse_progress(raw: &str) -> Option<[u32; 2]> {
    let (done_str, total_str) = raw.split_once('/')?;
    if done_str.is_empty()
        || total_str.is_empty()
        || !done_str.bytes().all(|b| b.is_ascii_digit())
        || !total_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let done: u32 = done_str.parse().ok()?;
    let total: u32 = total_str.parse().ok()?;
    if !(1..=99).contains(&total) || done > total {
        return None;
    }
    Some([done, total])
}

fn format_unix_ms_rfc3339(ms: Option<i64>) -> Option<String> {
    let ms = ms?;
    if ms <= 0 {
        return None;
    }
    Some(format_unix_secs_rfc3339((ms / 1000) as u64))
}

fn update_newest_activity(slot: &mut Option<(i64, String)>, candidate: Option<&str>) {
    let Some(ts_str) = non_empty(candidate) else {
        return;
    };
    let Some(ts_secs) = parse_rfc3339_unix_secs(ts_str) else {
        return;
    };
    let replace = match slot.as_ref() {
        None => true,
        Some((best_secs, best_str)) => {
            ts_secs > *best_secs || (ts_secs == *best_secs && ts_str > best_str.as_str())
        }
    };
    if replace {
        *slot = Some((ts_secs, ts_str.to_string()));
    }
}

/// Parses an RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)`) into Unix seconds.
pub(crate) fn parse_rfc3339_unix_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }

    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let minute: u32 = s.get(14..16)?.parse().ok()?;
    let second: u32 = s.get(17..19)?.parse().ok()?;

    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let mut rest = s.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if frac_len == 0 {
            return None;
        }
        rest = &after_dot[frac_len..];
    }

    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign: i64 = if rest.starts_with('+') { 1 } else { -1 };
        if rest.as_bytes()[3] != b':' {
            return None;
        }
        let off_h: i64 = rest.get(1..3)?.parse().ok()?;
        let off_m: i64 = rest.get(4..6)?.parse().ok()?;
        if !(0..=23).contains(&off_h) || !(0..=59).contains(&off_m) {
            return None;
        }
        sign * (off_h * 3600 + off_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs_of_day = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second.min(59));
    Some(days * 86_400 + secs_of_day - offset_secs)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's `days_from_civil` algorithm: (year, month, day) -> days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn scan_brain_projects(learnings_dir: &Path) -> Vec<String> {
    let Ok(dir_meta) = fs::symlink_metadata(learnings_dir) else {
        return Vec::new();
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Vec::new();
    }

    let Ok(entries) = fs::read_dir(learnings_dir) else {
        return Vec::new();
    };

    let mut names = BTreeSet::new();
    for entry in entries.flatten() {
        let Some(file_name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }
        let Some(stem) = file_name.strip_suffix(".md") else {
            continue;
        };
        if stem.is_empty() {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            continue;
        }
        names.insert(stem.to_string());
    }

    names.into_iter().collect()
}

/// Runs on disk. A closed run never needs its report (only open workers show `review`), so it is
/// not touched: the history of closed runs costs one `meta.json`, kept by date and size.
fn scan_disk_runs(runs_dir: &Path, cache: &mut RefreshCache) -> Vec<DiskRun> {
    cache.metas.turn();
    cache.reports.turn();

    let Ok(dir_meta) = fs::symlink_metadata(runs_dir) else {
        return Vec::new();
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Vec::new();
    }

    let Ok(entries) = fs::read_dir(runs_dir) else {
        return Vec::new();
    };

    let mut runs = Vec::new();
    for entry in entries.flatten() {
        let Some(slug) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if validate_slug(&slug).is_err() {
            continue;
        }
        let run_dir = entry.path();
        let Ok(run_meta_fs) = fs::symlink_metadata(&run_dir) else {
            continue;
        };
        if run_meta_fs.file_type().is_symlink() || !run_meta_fs.is_dir() {
            continue;
        }

        let meta = read_run_meta_cached(&run_dir.join("meta.json"), cache);
        let default_report = run_dir.join("report.md");
        let has_report = match meta.as_ref() {
            Some(m) if non_empty(m.closed_at.as_deref()).is_some() => false,
            Some(m) => {
                report_has_text(&m.report_file, cache)
                    || (m.report_file != default_report && report_has_text(&default_report, cache))
            }
            None => report_has_text(&default_report, cache),
        };

        runs.push(DiskRun {
            slug,
            meta,
            has_report,
        });
    }

    runs.sort_by(|a, b| a.slug.cmp(&b.slug));
    runs
}

fn read_run_meta_cached(path: &Path, cache: &mut RefreshCache) -> Option<RunMeta> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let stats = &mut cache.stats;
    cache.metas.get_or(path, Stamp::of(&meta), || {
        let raw = fs::read_to_string(path).ok()?;
        stats.files += 1;
        stats.bytes += raw.len() as u64;
        serde_json::from_str(&raw).ok()
    })
}

fn report_has_text(path: &Path, cache: &mut RefreshCache) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() || meta.len() == 0 {
        return false;
    }
    let stats = &mut cache.stats;
    cache
        .reports
        .get_or(path, Stamp::of(&meta), || file_is_non_blank(path, stats))
}

/// Reads up to the first byte that is not ASCII whitespace.
fn file_is_non_blank(path: &Path, stats: &mut ReadStats) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    stats.files += 1;
    let mut buf = [0u8; 4096];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return false,
            Ok(n) => {
                stats.bytes += n as u64;
                if buf[..n].iter().any(|b| !b.is_ascii_whitespace()) {
                    return true;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hc::{HcEventForeground, HcEventStatus};
    use crate::spawn::{RoleKind, RuntimeKind};
    use tempfile::TempDir;

    const NOW_SECS: i64 = 1_797_508_800; // 2026-12-17T12:00:00Z

    fn make_meta(slug: &str, repo: &str, created_at: &str, closed_at: Option<&str>) -> RunMeta {
        RunMeta {
            slug: slug.to_string(),
            repo_name: repo.to_string(),
            repo_root: PathBuf::from(format!("/work/{repo}")),
            worktree: PathBuf::from(format!("/work/{repo}/.orq/{slug}")),
            branch: format!("orq/{slug}"),
            base_commit: None,
            runtime: RuntimeKind::Agy,
            role: RoleKind::Worker,
            account: Some("default".to_string()),
            model: None,
            effort: None,
            mode: None,
            hc_address: format!("t-{slug}"),
            hc_name: slug.to_string(),
            machine: None,
            parent_terminal: None,
            parent_run: Some(None),
            created_at: created_at.to_string(),
            closed_at: closed_at.map(str::to_string),
            reviews: None,
            prompt_file: PathBuf::from(format!("/runs/{slug}/prompt.md")),
            report_file: PathBuf::from(format!("/runs/{slug}/report.md")),
            learnings_file: None,
            tmp_dir: PathBuf::from(format!("/runs/{slug}/tmp")),
        }
    }

    fn make_galaxy_terminal(
        address: &str,
        name: Option<&str>,
        state: Option<&str>,
        status: Option<HcEventStatus>,
        turn: Option<u64>,
    ) -> HcEventTerminal {
        let mut labels = BTreeMap::new();
        labels.insert("galaxy".to_string(), "1".to_string());
        labels.insert("repo".to_string(), "vesapa-galaxy".to_string());
        labels.insert("role".to_string(), "worker".to_string());
        labels.insert("runtime".to_string(), "agy".to_string());
        if let Some(n) = name {
            labels.insert("slug".to_string(), n.to_string());
            labels.insert("branch".to_string(), format!("orq/{n}"));
        }
        HcEventTerminal {
            address: address.to_string(),
            name: name.map(str::to_string),
            labels,
            state: state.map(str::to_string),
            status,
            turn,
            ..Default::default()
        }
    }

    fn make_central_terminal(
        address: &str,
        brain_dir: &str,
        status_state: &str,
    ) -> HcEventTerminal {
        HcEventTerminal {
            address: address.to_string(),
            name: Some("Central".to_string()),
            cwd: Some(brain_dir.to_string()),
            state: Some("live".to_string()),
            status: Some(HcEventStatus {
                app: Some("claude-code".to_string()),
                state: Some(status_state.to_string()),
                kind: None,
                msg: None,
            }),
            ..Default::default()
        }
    }

    fn status(state: &str, kind: Option<&str>, msg: Option<&str>) -> Option<HcEventStatus> {
        Some(HcEventStatus {
            app: Some("antigravity".to_string()),
            state: Some(state.to_string()),
            kind: kind.map(str::to_string),
            msg: msg.map(str::to_string),
        })
    }

    #[test]
    fn test_worker_state_rules_all_cases() {
        let brain = PathBuf::from("/brain");
        let input = MapInput {
            now_unix_secs: NOW_SECS,
            brain_dir: brain,
            brain_projects: vec!["vesapa-galaxy".to_string()],
            terminals: vec![
                // 1. closed_at present -> not a worker, even with a live terminal reusing the slug
                make_galaxy_terminal(
                    "t1",
                    Some("closed-live"),
                    Some("live"),
                    status("working", None, None),
                    Some(2),
                ),
                // 2. live + blocked (even at turn 0) -> needs
                make_galaxy_terminal(
                    "t2",
                    Some("w-needs"),
                    Some("live"),
                    status("blocked", Some("permission"), Some("Allow\x07 read?")),
                    Some(0),
                ),
                // 3. live + error -> error
                make_galaxy_terminal(
                    "t3",
                    Some("w-error"),
                    Some("live"),
                    status("error", Some("crash"), Some("boom")),
                    Some(1),
                ),
                // 4. live + working -> working
                make_galaxy_terminal(
                    "t4",
                    Some("w-working"),
                    Some("live"),
                    status("working", None, None),
                    Some(3),
                ),
                // 5. live + turn 0 with idle status -> working (starting)
                make_galaxy_terminal(
                    "t5",
                    Some("w-start-turn0"),
                    Some("live"),
                    status("idle", None, None),
                    Some(0),
                ),
                // 6. live + no status yet -> working (starting)
                make_galaxy_terminal("t6", Some("w-start-nostatus"), Some("live"), None, Some(2)),
                // 7. live + idle (turn > 0) + report -> review
                make_galaxy_terminal(
                    "t7",
                    Some("w-review-live"),
                    Some("live"),
                    status("idle", None, None),
                    Some(2),
                ),
                // 8. live + done (turn > 0) + no report -> stopped
                make_galaxy_terminal(
                    "t8",
                    Some("w-stopped-live"),
                    Some("live"),
                    status("done", None, None),
                    Some(2),
                ),
                // 9. finished + report -> review
                make_galaxy_terminal(
                    "t9",
                    Some("w-review-finished"),
                    Some("finished"),
                    status("working", None, None),
                    Some(0),
                ),
                // 10. finished + no report -> stopped
                make_galaxy_terminal(
                    "t10",
                    Some("w-stopped-finished"),
                    Some("finished"),
                    None,
                    None,
                ),
                // 11. unnamed terminal (name: null, no slug label)
                HcEventTerminal {
                    address: "t11".to_string(),
                    name: None,
                    labels: BTreeMap::from([
                        ("galaxy".to_string(), "1".to_string()),
                        ("repo".to_string(), "label-repo".to_string()),
                    ]),
                    state: Some("live".to_string()),
                    status: status("working", None, None),
                    created_ms: Some(NOW_SECS * 1000),
                    status_ms: Some(NOW_SECS * 1000),
                    ..Default::default()
                },
                // 12. remote machine terminal -> ignored
                make_galaxy_terminal(
                    "remote/t12",
                    Some("remote-worker"),
                    Some("live"),
                    status("working", None, None),
                    Some(1),
                ),
                // 13. live terminal with corrupt meta.json (DiskRun.meta == None)
                make_galaxy_terminal(
                    "t13",
                    Some("corrupt-live"),
                    Some("live"),
                    status("idle", None, None),
                    Some(1),
                ),
            ],
            disk_runs: vec![
                DiskRun {
                    slug: "closed-live".to_string(),
                    meta: Some(make_meta(
                        "closed-live",
                        "vesapa-galaxy",
                        "2026-12-17T08:00:00Z",
                        Some("2026-12-17T10:00:00Z"),
                    )),
                    has_report: true,
                },
                DiskRun {
                    slug: "closed-old".to_string(),
                    meta: Some(make_meta(
                        "closed-old",
                        "old-repo",
                        "2026-12-10T08:00:00Z",
                        Some("2026-12-10T10:00:00Z"),
                    )),
                    has_report: true,
                },
                DiskRun {
                    slug: "w-review-live".to_string(),
                    meta: Some(make_meta(
                        "w-review-live",
                        "vesapa-galaxy",
                        "2026-12-17T09:00:00Z",
                        None,
                    )),
                    has_report: true,
                },
                DiskRun {
                    slug: "w-review-finished".to_string(),
                    meta: Some(make_meta(
                        "w-review-finished",
                        "vesapa-galaxy",
                        "2026-12-17T09:00:00Z",
                        None,
                    )),
                    has_report: true,
                },
                // Orphan run (no terminal, no closed_at) with report -> review
                DiskRun {
                    slug: "orphan-review".to_string(),
                    meta: Some(make_meta(
                        "orphan-review",
                        "vesapa-galaxy",
                        "2026-12-17T09:00:00Z",
                        None,
                    )),
                    has_report: true,
                },
                // Orphan run (no terminal, no closed_at) without report -> stopped
                DiskRun {
                    slug: "orphan-stopped".to_string(),
                    meta: Some(make_meta(
                        "orphan-stopped",
                        "vesapa-galaxy",
                        "2026-12-17T09:00:00Z",
                        None,
                    )),
                    has_report: false,
                },
                // Corrupt meta.json with live terminal -> still uses report.md
                DiskRun {
                    slug: "corrupt-live".to_string(),
                    meta: None,
                    has_report: true,
                },
                // Corrupt meta.json without terminal -> skipped without error
                DiskRun {
                    slug: "corrupt-orphan".to_string(),
                    meta: None,
                    has_report: true,
                },
            ],
            central_orders: BTreeMap::new(),
        };

        let map = build_map_state(&input);
        assert_eq!(map.generated_at, "2026-12-17T12:00:00Z");

        let by_slug: HashMap<&str, &WorkerEntry> =
            map.workers.iter().map(|w| (w.slug.as_str(), w)).collect();

        assert!(!by_slug.contains_key("closed-live"));
        assert!(!by_slug.contains_key("closed-old"));
        assert!(!by_slug.contains_key("remote-worker"));
        assert!(!by_slug.contains_key("corrupt-orphan"));

        assert_eq!(by_slug["w-needs"].state, WorkerState::Needs);
        assert_eq!(by_slug["w-needs"].ask.as_deref(), Some("permission"));
        assert_eq!(by_slug["w-needs"].message.as_deref(), Some("Allow read?"));

        assert_eq!(by_slug["w-error"].state, WorkerState::Error);
        assert!(by_slug["w-error"].live);
        assert_eq!(by_slug["w-working"].state, WorkerState::Working);
        assert!(by_slug["w-working"].live);
        assert_eq!(by_slug["w-start-turn0"].state, WorkerState::Working);
        assert_eq!(by_slug["w-start-nostatus"].state, WorkerState::Working);
        assert_eq!(by_slug["w-review-live"].state, WorkerState::Review);
        assert!(by_slug["w-review-live"].live);
        assert_eq!(by_slug["w-stopped-live"].state, WorkerState::Stopped);
        assert!(by_slug["w-stopped-live"].live);
        assert_eq!(by_slug["w-review-finished"].state, WorkerState::Review);
        assert!(!by_slug["w-review-finished"].live);
        assert_eq!(by_slug["w-stopped-finished"].state, WorkerState::Stopped);
        assert!(!by_slug["w-stopped-finished"].live);

        assert_eq!(by_slug["orphan-review"].state, WorkerState::Review);
        assert_eq!(by_slug["orphan-review"].terminal, None);
        assert!(!by_slug["orphan-review"].live);
        assert_eq!(by_slug["orphan-stopped"].state, WorkerState::Stopped);
        assert_eq!(by_slug["orphan-stopped"].terminal, None);
        assert!(!by_slug["orphan-stopped"].live);

        assert_eq!(by_slug["t11"].state, WorkerState::Working);
        assert_eq!(by_slug["t11"].project.as_deref(), Some("label-repo"));
        assert_eq!(
            by_slug["t11"].created_at.as_deref(),
            Some("2026-12-17T12:00:00Z")
        );
        assert_eq!(
            by_slug["t11"].state_since.as_deref(),
            Some("2026-12-17T12:00:00Z")
        );
        assert_eq!(by_slug["t11"].steps, None);

        assert_eq!(by_slug["corrupt-live"].state, WorkerState::Review);
        assert_eq!(
            by_slug["corrupt-live"].project.as_deref(),
            Some("vesapa-galaxy")
        );

        // Closed list: only within last 48h
        assert_eq!(map.closed.len(), 1);
        assert_eq!(map.closed[0].slug, "closed-live");
        assert_eq!(map.closed[0].project.as_deref(), Some("vesapa-galaxy"));
        assert_eq!(map.closed[0].closed_at, "2026-12-17T10:00:00Z");

        // Projects union includes old-repo from >48h closed run with its last_activity
        let projects: HashMap<&str, Option<&str>> = map
            .projects
            .iter()
            .map(|p| (p.id.as_str(), p.last_activity.as_deref()))
            .collect();
        assert_eq!(projects["vesapa-galaxy"], Some("2026-12-17T10:00:00Z"));
        assert_eq!(projects["old-repo"], Some("2026-12-10T10:00:00Z"));
    }

    #[test]
    fn test_parent_and_central_resolution_direct_nested_and_cycles() {
        let brain = "/brain";
        let central = make_central_terminal("t1", brain, "working");
        // Non-central claude terminal in another cwd must not be a Central
        let other_claude = make_central_terminal("t99", "/other", "idle");

        // Direct child of Central
        let mut leader = make_galaxy_terminal(
            "t2",
            Some("leader"),
            Some("live"),
            status("working", None, None),
            Some(1),
        );
        leader.parent = Some("t1".to_string());

        // Nested child of leader
        let mut nested = make_galaxy_terminal(
            "t3",
            Some("nested"),
            Some("live"),
            status("working", None, None),
            Some(1),
        );
        nested.parent = Some("t2".to_string());

        // 2-node cycle: t4 <-> t5
        let mut cyc_a = make_galaxy_terminal(
            "t4",
            Some("cyc-a"),
            Some("live"),
            status("working", None, None),
            Some(1),
        );
        cyc_a.parent = Some("t5".to_string());
        let mut cyc_b = make_galaxy_terminal(
            "t5",
            Some("cyc-b"),
            Some("live"),
            status("working", None, None),
            Some(1),
        );
        cyc_b.parent = Some("t4".to_string());

        // Self-cycle: t6 -> t6
        let mut self_cyc = make_galaxy_terminal(
            "t6",
            Some("self-cyc"),
            Some("live"),
            status("working", None, None),
            Some(1),
        );
        self_cyc.parent = Some("t6".to_string());

        // Worker hanging from non-central claude
        let mut unattached = make_galaxy_terminal(
            "t7",
            Some("unattached"),
            Some("live"),
            status("working", None, None),
            Some(1),
        );
        unattached.parent = Some("t99".to_string());

        let map = build_map_state(&MapInput {
            now_unix_secs: NOW_SECS,
            brain_dir: PathBuf::from(brain),
            brain_projects: Vec::new(),
            terminals: vec![
                central,
                other_claude,
                leader,
                nested,
                cyc_a,
                cyc_b,
                self_cyc,
                unattached,
            ],
            disk_runs: Vec::new(),
            central_orders: BTreeMap::from([(
                "t1".to_string(),
                CentralOrder {
                    text: "Ship phase 1".to_string(),
                    at: Some("2026-12-17T11:55:00Z".to_string()),
                },
            )]),
        });

        assert_eq!(map.centrals.len(), 1);
        assert_eq!(map.centrals[0].terminal, "t1");
        assert_eq!(map.centrals[0].state, "working");
        assert_eq!(
            map.centrals[0].order.as_ref().map(|o| o.text.as_str()),
            Some("Ship phase 1")
        );

        let by_slug: HashMap<&str, &WorkerEntry> =
            map.workers.iter().map(|w| (w.slug.as_str(), w)).collect();

        assert_eq!(by_slug["leader"].parent, None);
        assert_eq!(by_slug["leader"].central.as_deref(), Some("t1"));

        assert_eq!(by_slug["nested"].parent.as_deref(), Some("leader"));
        assert_eq!(by_slug["nested"].central.as_deref(), Some("t1"));

        assert_eq!(by_slug["cyc-a"].parent.as_deref(), Some("cyc-b"));
        assert_eq!(by_slug["cyc-a"].central, None);
        assert_eq!(by_slug["cyc-b"].parent.as_deref(), Some("cyc-a"));
        assert_eq!(by_slug["cyc-b"].central, None);

        assert_eq!(by_slug["self-cyc"].parent, None);
        assert_eq!(by_slug["self-cyc"].central, None);

        assert_eq!(by_slug["unattached"].parent, None);
        assert_eq!(by_slug["unattached"].central, None);
    }

    /// `(slug, parent_run, parent_terminal)` of a `meta.json`.
    type Run<'a> = (&'a str, Option<Option<&'a str>>, Option<&'a str>);

    /// `(parent, central)` of each worker, from terminals `(address, slug, parent address)` and runs.
    /// `t1` is a Central.
    fn family_of(
        terminals: &[(&str, &str, &str)],
        runs: &[Run],
    ) -> HashMap<String, (Option<String>, Option<String>)> {
        let mut all = vec![make_central_terminal("t1", "/brain", "working")];
        for (address, slug, parent) in terminals {
            let mut term = make_galaxy_terminal(address, Some(slug), Some("live"), None, None);
            term.parent = Some(parent.to_string());
            all.push(term);
        }
        let disk_runs = runs
            .iter()
            .map(|(slug, parent_run, parent_terminal)| {
                let mut meta = make_meta(slug, "atlas-api", "2026-12-17T10:00:00Z", None);
                meta.parent_run = parent_run.map(|run| run.map(str::to_string));
                meta.parent_terminal = parent_terminal.map(str::to_string);
                DiskRun {
                    slug: slug.to_string(),
                    meta: Some(meta),
                    has_report: false,
                }
            })
            .collect();
        let map = build_map_state(&MapInput {
            now_unix_secs: NOW_SECS,
            brain_dir: PathBuf::from("/brain"),
            brain_projects: Vec::new(),
            terminals: all,
            disk_runs,
            central_orders: BTreeMap::new(),
        });
        map.workers
            .into_iter()
            .map(|w| (w.slug, (w.parent, w.central)))
            .collect()
    }

    fn tie(parent: Option<&str>, central: Option<&str>) -> (Option<String>, Option<String>) {
        (parent.map(str::to_string), central.map(str::to_string))
    }

    #[test]
    fn test_parent_run_keeps_a_worker_with_its_leader_without_the_leader_terminal() {
        // The terminals of `lead` (t2) and `mid` (t3) are gone.
        let by_slug = family_of(
            &[("t4", "kid", "t3")],
            &[
                ("lead", Some(None), Some("t1")),
                ("mid", Some(Some("lead")), Some("t2")),
                ("kid", Some(Some("mid")), Some("t3")),
            ],
        );
        assert_eq!(by_slug["lead"], tie(None, Some("t1")));
        assert_eq!(by_slug["mid"], tie(Some("lead"), Some("t1")));
        assert_eq!(by_slug["kid"], tie(Some("mid"), Some("t1")));
    }

    #[test]
    fn test_parent_run_wins_over_the_terminal_address_and_null_means_no_leader() {
        let by_slug = family_of(
            &[
                ("t2", "lead", "t1"),
                ("t3", "other", "t9"),
                ("t4", "moved", "t3"),
                ("t5", "alone", "t2"),
                ("t6", "lost", "t2"),
                ("t7", "older", "t2"),
                ("t8", "no-meta", "t2"),
                ("t10", "selfish", "t2"),
            ],
            &[
                ("lead", Some(None), None),
                ("other", Some(None), None),
                ("moved", Some(Some("lead")), None),
                ("alone", Some(None), None),
                ("lost", Some(Some("closed-run")), None),
                ("older", None, None),
                ("selfish", Some(Some("selfish")), None),
            ],
        );
        // The address says `other`, which reaches no Central, so it takes the one of `lead`.
        assert_eq!(by_slug["moved"], tie(Some("lead"), Some("t1")));
        assert_eq!(by_slug["alone"], tie(None, Some("t1")));
        assert_eq!(by_slug["lost"], tie(None, Some("t1")));
        assert_eq!(by_slug["older"], tie(Some("lead"), Some("t1")));
        assert_eq!(by_slug["no-meta"], tie(Some("lead"), Some("t1")));
        assert_eq!(by_slug["selfish"], tie(None, Some("t1")));
        assert_eq!(by_slug["other"], tie(None, None));
    }

    #[test]
    fn test_parent_run_cycles_end_without_a_central() {
        let by_slug = family_of(
            &[("t4", "kid", "t9")],
            &[
                ("loop-a", Some(Some("loop-b")), None),
                ("loop-b", Some(Some("loop-a")), None),
                ("kid", Some(Some("loop-a")), None),
            ],
        );
        assert_eq!(by_slug["loop-a"], tie(Some("loop-b"), None));
        assert_eq!(by_slug["loop-b"], tie(Some("loop-a"), None));
        assert_eq!(by_slug["kid"], tie(Some("loop-a"), None));
    }

    #[test]
    fn test_a_central_that_a_worker_reaches_by_itself_wins() {
        let mut second = make_central_terminal("t20", "/brain", "idle");
        second.parent = None;
        let mut kid = make_galaxy_terminal("t4", Some("kid"), Some("live"), None, None);
        kid.parent = Some("t20".to_string());
        let mut meta = make_meta("kid", "atlas-api", "2026-12-17T10:00:00Z", None);
        meta.parent_run = Some(Some("lead".to_string()));
        let mut lead = make_galaxy_terminal("t2", Some("lead"), Some("live"), None, None);
        lead.parent = Some("t1".to_string());
        let map = build_map_state(&MapInput {
            now_unix_secs: NOW_SECS,
            brain_dir: PathBuf::from("/brain"),
            brain_projects: Vec::new(),
            terminals: vec![
                make_central_terminal("t1", "/brain", "working"),
                second,
                lead,
                kid,
            ],
            disk_runs: vec![DiskRun {
                slug: "kid".to_string(),
                meta: Some(meta),
                has_report: false,
            }],
            central_orders: BTreeMap::new(),
        });
        let kid = map.workers.iter().find(|w| w.slug == "kid").unwrap();
        assert_eq!(kid.parent.as_deref(), Some("lead"));
        assert_eq!(kid.central.as_deref(), Some("t20"));
    }

    #[test]
    fn test_message_sanitization_strips_controls_and_cuts_200_chars() {
        let raw = format!("\x1b[31m{}\n\t\x00", "ñ".repeat(250));
        let msg = sanitize_message(&raw).unwrap();
        assert_eq!(msg.chars().count(), 200);
        assert!(!msg.chars().any(char::is_control));
        assert!(msg.starts_with("[31mññ"));
        assert_eq!(sanitize_message("\x00\x07\n\t   "), None);
    }

    #[test]
    fn test_scan_brain_projects_and_corrupt_disk_run_meta() {
        let tmp = TempDir::new().unwrap();
        let projects = tmp.path().join("learnings");
        fs::create_dir_all(&projects).unwrap();
        fs::write(projects.join("alpha.md"), "# alpha").unwrap();
        fs::write(projects.join("notes.txt"), "note").unwrap();
        fs::write(projects.join("beta.md"), "# beta").unwrap();
        fs::write(projects.join(".hidden.md"), "# hidden").unwrap();

        assert_eq!(scan_brain_projects(&projects), vec!["alpha", "beta"]);

        let runs = tmp.path().join("runs");
        let broken = runs.join("broken-run");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("meta.json"), "{not valid json").unwrap();
        fs::write(broken.join("report.md"), "Finished report\n").unwrap();

        let blank = runs.join("blank-report");
        fs::create_dir_all(&blank).unwrap();
        fs::write(blank.join("report.md"), "   \n\t  ").unwrap();

        let scanned = scan_disk_runs(&runs, &mut RefreshCache::default());
        assert_eq!(scanned.len(), 2);
        let by_slug: HashMap<&str, &DiskRun> =
            scanned.iter().map(|r| (r.slug.as_str(), r)).collect();
        assert!(by_slug["broken-run"].meta.is_none());
        assert!(by_slug["broken-run"].has_report);
        assert!(by_slug["blank-report"].meta.is_none());
        assert!(!by_slug["blank-report"].has_report);
    }

    fn write_run(runs: &Path, slug: &str, closed_at: Option<&str>, report: &str) -> PathBuf {
        let dir = runs.join(slug);
        fs::create_dir_all(&dir).unwrap();
        let mut meta = make_meta(slug, "atlas-api", "2026-12-01T10:00:00Z", closed_at);
        meta.report_file = dir.join("report.md");
        fs::write(&meta.report_file, report).unwrap();
        fs::write(dir.join("meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
        meta.report_file
    }

    #[test]
    fn test_scan_never_reads_the_report_of_a_closed_run() {
        let tmp = TempDir::new().unwrap();
        let runs = tmp.path().join("runs");
        write_run(&runs, "login-flow", None, "# Report\n");
        write_run(
            &runs,
            "paper-trail",
            Some("2026-12-17T10:00:00Z"),
            "# Report\n",
        );
        write_run(
            &runs,
            "atlas-old",
            Some("2026-11-01T10:00:00Z"),
            "# Report\n",
        );

        let mut cache = RefreshCache::default();
        let scanned = scan_disk_runs(&runs, &mut cache);
        assert_eq!(scanned.len(), 3);
        assert!(scanned.iter().all(|r| r.meta.is_some()));
        let open = scanned.iter().find(|r| r.slug == "login-flow").unwrap();
        assert!(open.has_report);
        // Three meta.json and the report of the only open run.
        assert_eq!(cache.stats.files, 4, "{:?}", cache.stats);
    }

    #[test]
    fn test_scan_stops_reading_a_report_at_its_first_character() {
        let tmp = TempDir::new().unwrap();
        let runs = tmp.path().join("runs");
        let report = format!("\n \t\n# Report\n{}", "All done. ".repeat(400_000));
        write_run(&runs, "login-flow", None, &report);
        write_run(&runs, "blank-one", None, &" \n".repeat(10_000));

        let mut cache = RefreshCache::default();
        let scanned = scan_disk_runs(&runs, &mut cache);
        let by_slug: HashMap<&str, &DiskRun> =
            scanned.iter().map(|r| (r.slug.as_str(), r)).collect();
        assert!(by_slug["login-flow"].has_report);
        assert!(!by_slug["blank-one"].has_report);
        // Both meta.json, the blank report whole (20 KB) and one block of the long one (4 MB).
        assert!(cache.stats.bytes < 64 * 1024, "{:?}", cache.stats);
    }

    #[test]
    fn test_scan_keeps_unchanged_files_by_date_and_size() {
        let tmp = TempDir::new().unwrap();
        let runs = tmp.path().join("runs");
        let report = write_run(&runs, "login-flow", None, "");

        let mut cache = RefreshCache::default();
        assert!(!scan_disk_runs(&runs, &mut cache)[0].has_report);
        fs::write(&report, "# Report\n").unwrap();
        assert!(scan_disk_runs(&runs, &mut cache)[0].has_report);

        cache.stats = ReadStats::default();
        let again = scan_disk_runs(&runs, &mut cache);
        assert!(again[0].has_report && again[0].meta.is_some());
        assert_eq!(cache.stats.files, 0, "nothing changed: {:?}", cache.stats);

        // Blank again, with a new size: read again.
        fs::write(&report, "\n\n\n").unwrap();
        assert!(!scan_disk_runs(&runs, &mut cache)[0].has_report);
        assert_eq!(cache.stats.files, 1, "{:?}", cache.stats);
    }

    #[test]
    fn test_parse_rfc3339_unix_secs() {
        assert_eq!(parse_rfc3339_unix_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_unix_secs("2026-12-17T12:00:00Z"),
            Some(NOW_SECS)
        );
        assert_eq!(
            parse_rfc3339_unix_secs("2026-12-17T12:00:00.999Z"),
            Some(NOW_SECS)
        );
        assert_eq!(
            parse_rfc3339_unix_secs("2026-12-17T09:00:00-03:00"),
            Some(NOW_SECS)
        );
        assert_eq!(
            parse_rfc3339_unix_secs("2024-02-29T12:34:56Z"),
            Some(1_709_210_096)
        );
        assert_eq!(parse_rfc3339_unix_secs("2025-02-29T00:00:00Z"), None);
        assert_eq!(parse_rfc3339_unix_secs("not-a-timestamp"), None);
    }

    #[test]
    fn test_progress_label_parsing_and_seven_of_seven_stays_working() {
        for (raw, expected) in [
            ("0/1", Some([0, 1])),
            ("0/7", Some([0, 7])),
            ("3/7", Some([3, 7])),
            ("7/7", Some([7, 7])),
            ("12/34", Some([12, 34])),
            ("99/99", Some([99, 99])),
        ] {
            assert_eq!(parse_progress(raw), expected, "valid progress: {raw:?}");
        }

        for bad in [
            "7/3",
            "a/b",
            "1/0",
            "0/0",
            "100/100",
            "1/100",
            "1/2/3",
            " 1/2",
            "1/2 ",
            "1 / 2",
            "1/ 2",
            " 3/7 ",
            "<b>3/7</b>",
            "<script>1/2</script>",
            "-1/5",
            "+1/5",
            "1/",
            "/5",
            "",
            "3",
            "1.5/3",
        ] {
            assert_eq!(
                parse_progress(bad),
                None,
                "bad progress must be None: {bad:?}"
            );
        }

        let mut working_full = make_galaxy_terminal(
            "t1",
            Some("w-full"),
            Some("live"),
            status("working", None, None),
            Some(3),
        );
        working_full
            .labels
            .insert("progress".to_string(), "7/7".to_string());

        let mut bad_label = make_galaxy_terminal(
            "t2",
            Some("w-bad"),
            Some("live"),
            status("working", None, None),
            Some(2),
        );
        bad_label
            .labels
            .insert("progress".to_string(), "7/3".to_string());

        let map = build_map_state(&MapInput {
            now_unix_secs: NOW_SECS,
            brain_dir: PathBuf::from("/brain"),
            brain_projects: vec![],
            terminals: vec![working_full, bad_label],
            disk_runs: vec![],
            central_orders: BTreeMap::new(),
        });

        let by_slug: HashMap<&str, &WorkerEntry> =
            map.workers.iter().map(|w| (w.slug.as_str(), w)).collect();
        assert_eq!(by_slug["w-full"].steps, Some([7, 7]));
        assert_eq!(
            by_slug["w-full"].state,
            WorkerState::Working,
            "7/7 does not mean finished"
        );
        assert_eq!(by_slug["w-bad"].steps, None);
    }

    #[test]
    fn test_reviews_field_from_meta_or_label_and_ignores_self() {
        let mut from_label = make_galaxy_terminal(
            "t1",
            Some("ver-label"),
            Some("live"),
            status("working", None, None),
            Some(1),
        );
        from_label
            .labels
            .insert("reviews".to_string(), "target-a".to_string());

        let mut self_rev = make_galaxy_terminal(
            "t2",
            Some("ver-self"),
            Some("live"),
            status("working", None, None),
            Some(1),
        );
        self_rev
            .labels
            .insert("reviews".to_string(), "ver-self".to_string());

        let mut meta_ver = make_meta("ver-meta", "vesapa-galaxy", "2026-12-17T11:00:00Z", None);
        meta_ver.reviews = Some("gone-run".to_string());

        let map = build_map_state(&MapInput {
            now_unix_secs: NOW_SECS,
            brain_dir: PathBuf::from("/brain"),
            brain_projects: vec![],
            terminals: vec![from_label, self_rev],
            disk_runs: vec![DiskRun {
                slug: "ver-meta".to_string(),
                meta: Some(meta_ver),
                has_report: false,
            }],
            central_orders: BTreeMap::new(),
        });

        let by_slug: HashMap<&str, &WorkerEntry> =
            map.workers.iter().map(|w| (w.slug.as_str(), w)).collect();
        assert_eq!(by_slug["ver-label"].reviews.as_deref(), Some("target-a"));
        assert_eq!(by_slug["ver-self"].reviews, None);
        assert_eq!(by_slug["ver-meta"].reviews.as_deref(), Some("gone-run"));
    }

    /// Builds a data folder with `runs` invented runs (4 open, 4 closed today, the rest closed
    /// long ago, each with a 16 KiB report), a 1.5 MiB Central transcript and a stub `hc`.
    fn refresh_bench_fixture(root: &Path, runs: usize) -> (Paths, HcClient) {
        let cfg = root.join("config");
        let data = root.join("data");
        let claude = root.join("home/.claude");
        fs::create_dir_all(cfg.join("projects")).unwrap();
        fs::create_dir_all(claude.join("sessions")).unwrap();
        fs::create_dir_all(claude.join("projects/brain")).unwrap();
        fs::write(cfg.join("projects/atlas-api.md"), "# atlas-api").unwrap();

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let report = format!("# Report\n{}\n", "All done. ".repeat(1600));
        for i in 0..runs {
            let slug = format!("task-{i:04}");
            let dir = data.join("runs").join(&slug);
            fs::create_dir_all(&dir).unwrap();
            let closed = match i {
                0..4 => None,
                4..8 => Some(format_unix_secs_rfc3339(now - 3600)),
                _ => Some(format_unix_secs_rfc3339(now - 30 * 24 * 3600)),
            };
            let mut meta = make_meta(&slug, "atlas-api", "2026-11-01T10:00:00Z", None);
            meta.closed_at = closed;
            meta.report_file = dir.join("report.md");
            fs::write(dir.join("report.md"), &report).unwrap();
            fs::write(dir.join("meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
        }

        let pid = std::process::id();
        fs::write(
            claude.join(format!("sessions/{pid}.json")),
            r#"{"sessionId":"sess-bench"}"#,
        )
        .unwrap();
        let mut transcript = String::new();
        let filler = format!(
            r#"{{"type":"assistant","message":{{"content":"{}"}}}}"#,
            "x".repeat(500)
        );
        while transcript.len() < 1536 * 1024 {
            transcript.push_str(&filler);
            transcript.push('\n');
        }
        transcript.push_str(r#"{"type":"user","origin":{"kind":"human"},"timestamp":"2026-12-17T11:45:00Z","message":{"role":"user","content":"Ship login-flow"}}"#);
        transcript.push('\n');
        transcript.push_str(r#"{"type":"last-prompt","lastPrompt":"Ship login-flow"}"#);
        transcript.push('\n');
        fs::write(claude.join("projects/brain/sess-bench.jsonl"), transcript).unwrap();

        let snapshot = serde_json::json!({
            "seq": 1,
            "terminals": [{
                "address": "t1",
                "name": "Central",
                "pid": pid,
                "cwd": cfg.to_string_lossy(),
                "labels": {},
                "state": "live",
                "status": { "app": "claude-code", "state": "working" }
            }]
        });
        let hc_path = root.join("stub-hc");
        fs::write(
            &hc_path,
            format!("#!/bin/sh\nprintf '%s\\n' '{snapshot}'\n"),
        )
        .unwrap();
        let mut perms = fs::metadata(&hc_path).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        fs::set_permissions(&hc_path, perms).unwrap();

        let paths = Paths {
            real_home: root.join("home"),
            config_dir: cfg,
            data_dir: data,
        };
        (paths, HcClient::new(hc_path.to_string_lossy().into_owned()))
    }

    /// Measures one refresh with 30 and with 500 runs. Run it alone, without `CLAUDE_CONFIG_DIR`:
    /// `env -u CLAUDE_CONFIG_DIR cargo test --release refresh_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn test_measure_refresh_cost() {
        assert!(std::env::var_os("CLAUDE_CONFIG_DIR").is_none());
        for runs in [30usize, 500] {
            let tmp = TempDir::new().unwrap();
            let (paths, hc) = refresh_bench_fixture(tmp.path(), runs);
            let first = collect_map_state(&paths, &hc).unwrap();
            assert_eq!(first.workers.len(), 4);
            assert_eq!(
                first.centrals[0].order.as_ref().map(|o| o.text.as_str()),
                Some("Ship login-flow")
            );
            fn median(mut run: impl FnMut()) -> Duration {
                let mut times: Vec<Duration> = (0..30)
                    .map(|_| {
                        let start = std::time::Instant::now();
                        run();
                        start.elapsed()
                    })
                    .collect();
                times.sort();
                times[times.len() / 2]
            }
            // `map --json`: nothing kept from one refresh to the next.
            let fresh = median(|| {
                collect_map_state(&paths, &hc).unwrap();
            });
            // The server: one cache for its whole life.
            let mut cache = RefreshCache::default();
            let timeout = DEFAULT_EVENTS_SNAPSHOT_TIMEOUT;
            collect_map_state_cached(&paths, &hc, timeout, &mut cache).unwrap();
            cache.stats = ReadStats::default();
            let kept = median(|| {
                collect_map_state_cached(&paths, &hc, timeout, &mut cache).unwrap();
            });
            let per_refresh = cache.stats.bytes / 30;
            let snapshot = median(|| {
                hc.events_snapshot_with_timeout(timeout).unwrap();
            });
            println!(
                "refresh runs={runs}: fresh {fresh:?}, server {kept:?} ({per_refresh} bytes read), hc events alone {snapshot:?}"
            );
        }
    }

    #[test]
    fn test_central_here_recognition_and_config_dir_resolution() {
        let tmp = TempDir::new().unwrap();
        let brain = tmp.path().join("brain");
        let other_brain = tmp.path().join("other-brain");
        let work = tmp.path().join("project");
        fs::create_dir_all(&brain).unwrap();
        fs::create_dir_all(&other_brain).unwrap();
        fs::create_dir_all(&work).unwrap();
        let brain_canon = fs::canonicalize(&brain).unwrap();

        let make_fg_term = |addr: &str, cwd: &Path, argv: &[&str]| HcEventTerminal {
            address: addr.to_string(),
            cwd: Some(cwd.to_string_lossy().into_owned()),
            state: Some("live".to_string()),
            status: Some(HcEventStatus {
                app: Some("claude-code".to_string()),
                state: Some("working".to_string()),
                kind: None,
                msg: None,
            }),
            foreground: Some(HcEventForeground {
                pid: Some(42),
                cwd: Some(cwd.to_string_lossy().into_owned()),
                argv: argv.iter().map(|s| (*s).to_string()).collect(),
            }),
            ..Default::default()
        };

        // `central --here` from another folder (no --config-dir) -> ByForeground
        let t_here = make_fg_term("t1", &work, &["vesapa-galaxy", "central", "--here"]);
        assert_eq!(
            central_kind(&t_here, &brain_canon),
            Some(CentralKind::ByForeground)
        );

        // Relative `--config-dir ../brain` resolves against foreground.cwd -> ByForeground
        let t_rel = make_fg_term(
            "t2",
            &work,
            &[
                "vesapa-galaxy",
                "central",
                "--here",
                "--config-dir",
                "../brain",
            ],
        );
        assert_eq!(
            central_kind(&t_rel, &brain_canon),
            Some(CentralKind::ByForeground)
        );

        // Relative `--config-dir ../other-brain` -> rejected
        let t_other_rel = make_fg_term(
            "t3",
            &work,
            &[
                "vesapa-galaxy",
                "--config-dir",
                "../other-brain",
                "central",
                "--here",
            ],
        );
        assert_eq!(central_kind(&t_other_rel, &brain_canon), None);

        // With `galaxy` label -> rejected
        let mut t_worker = make_fg_term("t4", &work, &["vesapa-galaxy", "central", "--here"]);
        t_worker
            .labels
            .insert("galaxy".to_string(), "1".to_string());
        assert_eq!(central_kind(&t_worker, &brain_canon), None);

        // Tab opened directly in brain without `--here` -> ByCwd
        let t_cwd = make_central_terminal("t5", &brain_canon.to_string_lossy(), "idle");
        assert_eq!(central_kind(&t_cwd, &brain_canon), Some(CentralKind::ByCwd));
    }
}
