//! Planet of each project, moon of each worker, and probe/telescope of each verifier:
//! assigned once, then remembered in `map-names.json`.

use crate::map::{MapState, WorkerEntry, parse_rfc3339_unix_secs};
use crate::paths::Paths;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Planets in the order they are handed out, with their real moons and the real probes or
/// telescopes that visited or observed them.
const PLANETS: [(&str, &[&str], &[&str]); 8] = [
    (
        "Saturno",
        &[
            "Titán",
            "Rea",
            "Encélado",
            "Jápeto",
            "Dione",
            "Tetis",
            "Mimas",
            "Hiperión",
            "Febe",
            "Jano",
        ],
        &["Cassini", "Huygens", "Pioneer 11", "Voyager 1"],
    ),
    (
        "Júpiter",
        &[
            "Europa",
            "Ganímedes",
            "Ío",
            "Calisto",
            "Amaltea",
            "Himalia",
            "Tebe",
            "Metis",
            "Adrastea",
            "Elara",
        ],
        &["Juno", "Galileo", "Pioneer 10", "Juice", "Europa Clipper"],
    ),
    (
        "Neptuno",
        &[
            "Tritón", "Nereida", "Proteo", "Larisa", "Galatea", "Despina", "Talasa", "Náyade",
        ],
        &["Voyager 2", "Hubble", "Webb", "Keck"],
    ),
    (
        "Urano",
        &[
            "Titania", "Oberón", "Miranda", "Ariel", "Umbriel", "Puck", "Porcia", "Julieta",
        ],
        &["Herschel", "Kuiper", "Spitzer", "Palomar"],
    ),
    (
        "Marte",
        &["Fobos", "Deimos"],
        &[
            "Perseverance",
            "Curiosity",
            "Opportunity",
            "Viking 1",
            "InSight",
            "Mariner 9",
        ],
    ),
    (
        "Tierra",
        &["Luna"],
        &["Landsat", "Sentinel", "Terra", "Aqua", "Sputnik"],
    ),
    (
        "Venus",
        &[],
        &[
            "Venera 9",
            "Akatsuki",
            "Magellan",
            "Venus Express",
            "Mariner 2",
        ],
    ),
    ("Mercurio", &[], &["Messenger", "BepiColombo", "Mariner 10"]),
];

fn moons_of(planet: &str) -> &'static [&'static str] {
    PLANETS
        .iter()
        .find(|(name, _, _)| *name == planet)
        .map_or(&[], |(_, moons, _)| moons)
}

fn probes_of(planet: &str) -> &'static [&'static str] {
    PLANETS
        .iter()
        .find(|(name, _, _)| *name == planet)
        .map_or(&[], |(_, _, probes)| probes)
}

fn is_verifier(w: &WorkerEntry) -> bool {
    w.reviews.is_some() || matches!(w.role.as_deref(), Some("verifier" | "verificador"))
}

type ProjectWorkers<'a> = BTreeMap<&'a str, Vec<(&'a Option<String>, &'a str, bool)>>;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct ProjectNames {
    planet: String,
    /// Worker slug -> moon.
    #[serde(default)]
    moons: BTreeMap<String, String>,
    /// Verifier slug -> probe or telescope.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    probes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Names {
    #[serde(default)]
    projects: BTreeMap<String, ProjectNames>,
}

impl Names {
    /// Drops whatever a hand-edited or damaged file could bring: unknown or repeated planets,
    /// moons, and probes.
    fn sanitized(mut self) -> Self {
        let mut planets = HashSet::new();
        self.projects.retain(|_, p| {
            let known = PLANETS.iter().any(|(name, _, _)| *name == p.planet);
            if !known || !planets.insert(p.planet.clone()) {
                return false;
            }
            let moons = moons_of(&p.planet);
            let mut seen_moons = HashSet::new();
            p.moons
                .retain(|_, m| moons.contains(&m.as_str()) && seen_moons.insert(m.clone()));
            let probes = probes_of(&p.planet);
            let mut seen_probes = HashSet::new();
            p.probes
                .retain(|_, pr| probes.contains(&pr.as_str()) && seen_probes.insert(pr.clone()));
            true
        });
        self
    }

    fn assign(&mut self, state: &MapState) {
        let mut workers: ProjectWorkers<'_> = BTreeMap::new();
        for w in &state.workers {
            if let Some(project) = w.project.as_deref() {
                workers.entry(project).or_default().push((
                    &w.created_at,
                    w.slug.as_str(),
                    is_verifier(w),
                ));
            }
        }
        // Project -> last activity; a project that is not listed any more has none.
        let activity: HashMap<&str, i64> = state
            .projects
            .iter()
            .map(|p| {
                let at = p.last_activity.as_deref().and_then(parse_rfc3339_unix_secs);
                (p.id.as_str(), at.unwrap_or(i64::MIN + 1))
            })
            .collect();

        // Moons and probes of closed runs (or changed kind) are free again.
        for (project, names) in &mut self.projects {
            let (alive_moons, alive_probes): (BTreeSet<&str>, BTreeSet<&str>) = workers
                .get(project.as_str())
                .map(|ws| {
                    let moons = ws
                        .iter()
                        .filter(|(_, _, ver)| !*ver)
                        .map(|(_, slug, _)| *slug)
                        .collect();
                    let probes = ws
                        .iter()
                        .filter(|(_, _, ver)| *ver)
                        .map(|(_, slug, _)| *slug)
                        .collect();
                    (moons, probes)
                })
                .unwrap_or_default();
            names
                .moons
                .retain(|slug, _| alive_moons.contains(slug.as_str()));
            names
                .probes
                .retain(|slug, _| alive_probes.contains(slug.as_str()));
        }

        // Projects with workers or an active design choose first, then the most recent ones.
        let busy: BTreeSet<&str> = workers
            .keys()
            .copied()
            .chain(state.designs.iter().map(|d| d.project.as_str()))
            .collect();
        let mut waiting: Vec<&str> = state
            .projects
            .iter()
            .map(|p| p.id.as_str())
            .filter(|id| !self.projects.contains_key(*id))
            .collect();
        waiting.sort_by_key(|id| {
            (
                !busy.contains(id),
                std::cmp::Reverse(activity.get(id).copied()),
                *id,
            )
        });
        for id in waiting {
            let planet = self.free_planet().or_else(|| {
                if busy.contains(id) {
                    self.take_quietest(&busy, &activity)
                } else {
                    None
                }
            });
            if let Some(planet) = planet {
                self.projects.insert(
                    id.to_string(),
                    ProjectNames {
                        planet,
                        moons: BTreeMap::new(),
                        probes: BTreeMap::new(),
                    },
                );
            }
        }

        for (project, mut list) in workers {
            let Some(names) = self.projects.get_mut(project) else {
                continue;
            };
            list.sort();
            for (_, slug, verifier) in list {
                if verifier {
                    if names.probes.contains_key(slug) {
                        continue;
                    }
                    let free = probes_of(&names.planet)
                        .iter()
                        .find(|pr| !names.probes.values().any(|used| used == *pr));
                    if let Some(probe) = free {
                        names.probes.insert(slug.to_string(), (*probe).to_string());
                    }
                } else {
                    if names.moons.contains_key(slug) {
                        continue;
                    }
                    let free = moons_of(&names.planet)
                        .iter()
                        .find(|m| !names.moons.values().any(|used| used == *m));
                    if let Some(moon) = free {
                        names.moons.insert(slug.to_string(), (*moon).to_string());
                    }
                }
            }
        }
    }

    fn free_planet(&self) -> Option<String> {
        PLANETS
            .iter()
            .map(|(name, _, _)| *name)
            .find(|name| !self.projects.values().any(|p| p.planet == *name))
            .map(str::to_string)
    }

    /// Frees the planet of the project without workers or design that has been quiet the longest.
    fn take_quietest(
        &mut self,
        busy: &BTreeSet<&str>,
        activity: &HashMap<&str, i64>,
    ) -> Option<String> {
        let id = self
            .projects
            .keys()
            .filter(|id| !busy.contains(id.as_str()))
            .min_by_key(|id| activity.get(id.as_str()).copied().unwrap_or(i64::MIN))?
            .clone();
        self.projects.remove(&id).map(|p| p.planet)
    }

    fn fill(&self, state: &mut MapState) {
        for p in &mut state.projects {
            p.planet = self.projects.get(&p.id).map(|n| n.planet.clone());
        }
        for w in &mut state.workers {
            w.alias = w
                .project
                .as_ref()
                .and_then(|p| self.projects.get(p))
                .and_then(|n| {
                    if is_verifier(w) {
                        n.probes.get(&w.slug)
                    } else {
                        n.moons.get(&w.slug)
                    }
                })
                .cloned();
        }
    }
}

/// The names in memory plus their file. Names stay stable for the life of the server even when the
/// file cannot be written.
#[derive(Debug)]
pub struct NameBook {
    path: PathBuf,
    names: Names,
    saved: Names,
}

impl NameBook {
    /// A missing, unreadable or corrupt file starts an empty book.
    pub fn load(paths: &Paths) -> Self {
        let path = paths.map_names_file();
        let names = read_names(&path).unwrap_or_default();
        Self {
            path,
            saved: names.clone(),
            names,
        }
    }

    /// Fills in the names already assigned, without assigning or writing anything.
    pub fn fill(&self, state: &mut MapState) {
        self.names.fill(state);
    }

    /// Assigns missing names, frees unused ones and saves the file if something changed.
    /// A failed write is retried with the next state.
    pub fn apply(&mut self, state: &mut MapState) {
        self.names.assign(state);
        self.names.fill(state);
        if self.names != self.saved && write_names(&self.path, &self.names).is_ok() {
            self.saved = self.names.clone();
        }
    }
}

fn read_names(path: &Path) -> Option<Names> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut raw = String::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_FILE_BYTES)
        .read_to_string(&mut raw)
        .ok()?;
    serde_json::from_str::<Names>(&raw)
        .ok()
        .map(Names::sanitized)
}

fn write_names(path: &Path, names: &Names) -> Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_file()) {
        bail!("refusing to replace {}: not a regular file", path.display());
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("invalid map names path: {}", path.display()))?;
    let payload = serde_json::to_vec_pretty(names).context("failed to serialize map names")?;
    let tmp_path = parent.join(format!(".map-names.{}.tmp", std::process::id()));
    // Only a previous crash of a process with this same pid could have left it there.
    let _ = fs::remove_file(&tmp_path);
    let written = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        fs::rename(&tmp_path, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    written.with_context(|| format!("failed to write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::{ProjectEntry, WorkerEntry, WorkerState};
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn state(projects: &[(&str, u32)], workers: &[(&str, &str)]) -> MapState {
        MapState {
            generated_at: String::new(),
            centrals: Vec::new(),
            projects: projects
                .iter()
                .map(|(id, day)| ProjectEntry {
                    id: id.to_string(),
                    planet: None,
                    last_activity: (*day > 0).then(|| format!("2026-12-{day:02}T10:00:00Z")),
                })
                .collect(),
            workers: workers
                .iter()
                .map(|(slug, project)| WorkerEntry {
                    slug: slug.to_string(),
                    alias: None,
                    project: Some(project.to_string()),
                    role: None,
                    runtime: None,
                    branch: None,
                    terminal: None,
                    live: true,
                    parent: None,
                    reviews: None,
                    central: None,
                    state: WorkerState::Working,
                    ask: None,
                    message: None,
                    created_at: None,
                    state_since: None,
                    steps: None,
                })
                .collect(),
            closed: Vec::new(),
            designs: Vec::new(),
            broken_designs: Vec::new(),
        }
    }

    fn book(tmp: &TempDir) -> NameBook {
        NameBook::load(&Paths {
            real_home: tmp.path().into(),
            config_dir: tmp.path().into(),
            data_dir: tmp.path().into(),
        })
    }

    fn planet<'a>(s: &'a MapState, id: &str) -> Option<&'a str> {
        s.projects
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| p.planet.as_deref())
    }

    fn alias<'a>(s: &'a MapState, slug: &str) -> Option<&'a str> {
        s.workers
            .iter()
            .find(|w| w.slug == slug)
            .and_then(|w| w.alias.as_deref())
    }

    #[test]
    fn test_a_project_with_a_design_takes_a_planet_as_one_with_workers() {
        let tmp = TempDir::new().unwrap();
        let mut book = book(&tmp);
        // Eight recent projects, and a ninth one that is older than all of them.
        let ids: Vec<String> = (0..8).map(|i| format!("quiet-{i}")).collect();
        let mut projects: Vec<(&str, u32)> = ids.iter().map(|id| (id.as_str(), 20)).collect();
        let mut s = state(&projects, &[]);
        book.apply(&mut s);
        projects.push(("designed", 1));
        let mut s = state(&projects, &[]);
        book.apply(&mut s);
        assert_eq!(planet(&s, "designed"), None);

        s.designs.push(crate::map::designs::DesignEntry {
            id: "login-new".to_string(),
            project: "designed".to_string(),
            brief: String::new(),
            chosen: None,
            designer: None,
            artboards: Vec::new(),
            requests: Vec::new(),
        });
        book.apply(&mut s);
        assert!(planet(&s, "designed").is_some());
    }

    #[test]
    fn test_names_are_assigned_in_order_and_survive_a_restart() {
        let tmp = TempDir::new().unwrap();
        let mut s = state(&[("a", 1), ("b", 9), ("c", 3)], &[("w1", "c"), ("w2", "c")]);
        book(&tmp).apply(&mut s);
        // With workers first, then the most recent.
        assert_eq!(planet(&s, "c"), Some("Saturno"));
        assert_eq!(planet(&s, "b"), Some("Júpiter"));
        assert_eq!(planet(&s, "a"), Some("Neptuno"));
        assert_eq!(alias(&s, "w1"), Some("Titán"));
        assert_eq!(alias(&s, "w2"), Some("Rea"));
        let file = tmp.path().join("map-names.json");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // Another server: same planets although the activity changed; the moon of a closed run is free again.
        let mut s = state(
            &[("a", 30), ("b", 9), ("c", 3)],
            &[("w2", "c"), ("w3", "c")],
        );
        book(&tmp).apply(&mut s);
        assert_eq!(planet(&s, "a"), Some("Neptuno"));
        assert_eq!(alias(&s, "w2"), Some("Rea"));
        assert_eq!(alias(&s, "w3"), Some("Titán"));
    }

    #[test]
    fn test_ninth_project_waits_in_the_belt_until_it_has_workers() {
        let tmp = TempDir::new().unwrap();
        let ids: Vec<String> = (1..=9).map(|i| format!("p{i}")).collect();
        let list: Vec<(&str, u32)> = ids
            .iter()
            .zip(2..)
            .map(|(id, d)| (id.as_str(), d))
            .collect();
        let mut b = book(&tmp);
        let mut s = state(&list, &[("w", "p2")]);
        b.apply(&mut s);
        assert_eq!(planet(&s, "p1"), None, "the quietest one is left out");
        let p3 = planet(&s, "p3").unwrap().to_string();

        // p2 is older than p3 but has a worker, so p3 gives its planet.
        let mut s = state(&list, &[("w", "p2"), ("x", "p1")]);
        b.apply(&mut s);
        assert_eq!(planet(&s, "p1"), Some(p3.as_str()));
        assert_eq!(planet(&s, "p3"), None);
        assert_eq!(planet(&s, "p2"), Some("Saturno"));

        // Everyone busy: the ninth keeps no planet, and nobody loses theirs.
        let all: Vec<(&str, &str)> = ids.iter().map(|id| (id.as_str(), id.as_str())).collect();
        let mut s = state(&list, &all);
        b.apply(&mut s);
        assert_eq!(planet(&s, "p3"), None);
        assert_eq!(s.projects.iter().filter(|p| p.planet.is_some()).count(), 8);
    }

    #[test]
    fn test_no_moons_left_means_no_alias() {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("map-names.json"),
            r#"{"projects":{"m":{"planet":"Marte"},"v":{"planet":"Venus"}}}"#,
        )
        .unwrap();
        let mut s = state(
            &[("m", 1), ("v", 1)],
            &[("a", "m"), ("b", "m"), ("c", "m"), ("d", "v")],
        );
        book(&tmp).apply(&mut s);
        assert_eq!(alias(&s, "a"), Some("Fobos"));
        assert_eq!(alias(&s, "b"), Some("Deimos"));
        assert_eq!(alias(&s, "c"), None);
        assert_eq!(alias(&s, "d"), None);
    }

    #[test]
    fn test_damaged_or_unwritable_file_never_breaks_the_names() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("map-names.json");
        for junk in [
            "{broken",
            "[]",
            r#"{"projects":{"x":{"planet":"<b>Plutón</b>","moons":{"w":"Titán"}}}}"#,
            r#"{"projects":{"a":{"planet":"Marte"},"x":{"planet":"Marte","moons":{"w":"<i>"}}}}"#,
        ] {
            fs::write(&file, junk).unwrap();
            let mut s = state(&[("x", 1)], &[("w", "x")]);
            book(&tmp).apply(&mut s);
            let name = planet(&s, "x").unwrap();
            assert!(PLANETS.iter().any(|(p, _, _)| *p == name), "{junk}: {name}");
        }

        // A directory in its place cannot be replaced: names still work, and stay, in memory.
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let mut b = book(&tmp);
        let mut s = state(&[("x", 1)], &[("w", "x")]);
        b.apply(&mut s);
        let mut again = state(&[("x", 1), ("y", 20)], &[("v", "y"), ("w", "x")]);
        b.apply(&mut again);
        assert_eq!(planet(&again, "x"), Some("Saturno"));
        assert_eq!(alias(&again, "w"), Some("Titán"));
        assert_eq!(
            fs::read_dir(tmp.path()).unwrap().count(),
            1,
            "no temporary files left"
        );
    }

    #[test]
    fn test_fill_never_assigns_nor_writes() {
        let tmp = TempDir::new().unwrap();
        let mut s = state(&[("x", 1)], &[("w", "x")]);
        book(&tmp).fill(&mut s);
        assert_eq!(planet(&s, "x"), None);
        assert!(!tmp.path().join("map-names.json").exists());
    }

    #[test]
    fn test_verifiers_get_probes_not_moons_including_planets_without_moons() {
        let tmp = TempDir::new().unwrap();
        // Verify catalog invariants: every planet has at least 3 probes, distinct across planets
        // and distinct from moons.
        let mut all_probes = HashSet::new();
        for (planet_name, moons, probes) in PLANETS {
            assert!(
                probes.len() >= 3,
                "{planet_name} should have at least 3 probes"
            );
            for probe in probes {
                assert!(
                    !moons.contains(probe),
                    "{planet_name}: probe {probe} collides with moon"
                );
                assert!(
                    all_probes.insert(*probe),
                    "duplicate probe name across planets: {probe}"
                );
            }
        }

        // Saturno + Júpiter: workers get moons, verifiers get real probes for that planet.
        let mut s = state(
            &[("sat-proj", 2), ("jup-proj", 1)],
            &[
                ("w1", "sat-proj"),
                ("v1", "sat-proj"),
                ("v2", "sat-proj"),
                ("jw1", "jup-proj"),
                ("jv1", "jup-proj"),
            ],
        );
        for w in &mut s.workers {
            if w.slug.starts_with('v') || w.slug.starts_with("jv") {
                w.reviews = Some("w1".to_string());
            }
        }
        book(&tmp).apply(&mut s);
        assert_eq!(planet(&s, "sat-proj"), Some("Saturno"));
        assert_eq!(planet(&s, "jup-proj"), Some("Júpiter"));
        assert_eq!(alias(&s, "w1"), Some("Titán"));
        assert_eq!(alias(&s, "v1"), Some("Cassini"));
        assert_eq!(alias(&s, "v2"), Some("Huygens"));
        assert_eq!(alias(&s, "jw1"), Some("Europa"));
        assert_eq!(alias(&s, "jv1"), Some("Juno"));

        // Planet without moons (Venus & Mercurio) still assigns probes to verifiers, while regular
        // workers get None.
        let tmp2 = TempDir::new().unwrap();
        fs::write(
            tmp2.path().join("map-names.json"),
            r#"{"projects":{"v":{"planet":"Venus"},"m":{"planet":"Mercurio"}}}"#,
        )
        .unwrap();
        let mut s2 = state(
            &[("v", 1), ("m", 1)],
            &[("vw", "v"), ("vv", "v"), ("mw", "m"), ("mv", "m")],
        );
        for w in &mut s2.workers {
            if w.slug == "vv" || w.slug == "mv" {
                w.reviews = Some("other".to_string());
            }
        }
        book(&tmp2).apply(&mut s2);
        assert_eq!(alias(&s2, "vw"), None);
        assert_eq!(alias(&s2, "vv"), Some("Venera 9"));
        assert_eq!(alias(&s2, "mw"), None);
        assert_eq!(alias(&s2, "mv"), Some("Messenger"));

        // Probe names survive restart and are freed when a verifier closes.
        let mut s3 = state(&[("v", 1), ("m", 1)], &[("vv2", "v"), ("mv", "m")]);
        for w in &mut s3.workers {
            w.reviews = Some("other".to_string());
        }
        book(&tmp2).apply(&mut s3);
        assert_eq!(alias(&s3, "vv2"), Some("Venera 9"));
        assert_eq!(alias(&s3, "mv"), Some("Messenger"));

        // Damaged probe names in map-names.json are dropped by sanitization.
        fs::write(
            tmp2.path().join("map-names.json"),
            r#"{"projects":{"v":{"planet":"Venus","probes":{"vv2":"<b>fake</b>"}}}}"#,
        )
        .unwrap();
        book(&tmp2).apply(&mut s3);
        assert_eq!(alias(&s3, "vv2"), Some("Venera 9"));
    }
}
