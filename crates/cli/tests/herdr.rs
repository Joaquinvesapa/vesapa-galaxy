//! End-to-end tests of `vesapa-galaxy herdr` on a herdr-app config directory
//! built from the fixtures. Everything lives in a temp dir, HOME included.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

const RAIL: &str = "mods/noir-rail/main.js";
const INBOX: &str = "mods/noir-rail/inbox.js";
const TABS: &str = "mods/noir-tabs/main.js";
const PICKER: &str = "mods/noir-picker/main.js";
const LAYOUT: &str = "layouts/noir.json";
const EDITED: [&str; 5] = [RAIL, INBOX, TABS, PICKER, LAYOUT];

const PANEL: &str = "mods/vesapa-orchestrator";
const MAIN_JS: &str = include_str!("../../../clients/herdr-app-mod/main.js");
const MOD_JSON: &str = include_str!("../../../clients/herdr-app-mod/mod.json");
/// What herdr-app leaves in a panel.
const GENERATED: [&str; 3] = ["gpui-kit.d.ts", "herdr.d.ts", "jsconfig.json"];

const VSP: &[&str] = &["vsp"];
const PHARO: &[&str] = &["vsp", "pharo"];

struct Env {
    root: TempDir,
}

impl Env {
    /// A herdr-app config directory with these fixtures, one over the other.
    fn new(machines: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("herdr-app");
        fs::create_dir(&home).unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/herdr-app");
        for machine in machines {
            copy(&fixtures.join(machine), &home);
        }
        Self { root }
    }

    fn installed() -> Self {
        let env = Self::new(VSP);
        env.ok("install");
        env
    }

    fn home(&self) -> PathBuf {
        self.root.path().join("herdr-app")
    }

    fn path(&self, file: &str) -> PathBuf {
        self.home().join(file)
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.path(file)).unwrap()
    }

    fn write(&self, file: &str, content: &str) {
        fs::create_dir_all(self.path(file).parent().unwrap()).unwrap();
        fs::write(self.path(file), content).unwrap();
    }

    fn replace(&self, file: &str, from: &str, to: &str) {
        let content = self.read(file);
        assert!(content.contains(from), "no {from} in {file}");
        self.write(file, &content.replace(from, to));
    }

    fn layout(&self) -> Value {
        serde_json::from_str(&self.read(LAYOUT)).unwrap()
    }

    fn tree(&self) -> Tree {
        tree(&self.home())
    }

    /// The backups, oldest first.
    fn backups(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.root.path().join("state/backups")) else {
            return Vec::new();
        };
        let mut found: Vec<_> = entries.map(|e| e.unwrap().path()).collect();
        found.sort();
        found
    }

    /// Without `--herdr-home`.
    fn command(&self, command: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
        cmd.args(["herdr", command, "--state-dir"])
            .arg(self.root.path().join("state"))
            .env("HOME", self.root.path().join("home"))
            .env_remove("HERDR_APP_HOME");
        cmd
    }

    #[track_caller]
    fn run(&self, command: &str, code: i32) -> Output {
        let output = self
            .command(command)
            .arg("--herdr-home")
            .arg(self.home())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{command}: {output:?}");
        output
    }

    /// The lines of a command that works.
    #[track_caller]
    fn ok(&self, command: &str) -> Vec<String> {
        lines(&self.run(command, 0))
    }

    #[track_caller]
    fn assert_status(&self, code: i32, expected: [&str; 2]) {
        assert_eq!(lines(&self.run("status", code)), expected);
    }

    /// The command fails, says why and changes nothing.
    #[track_caller]
    fn assert_rejected(&self, command: &str, reasons: &[&str]) {
        let (before, backups) = (self.tree(), self.backups());
        let output = self.run(command, 1);
        let error = String::from_utf8(output.stderr).unwrap();
        for reason in reasons {
            assert!(error.contains(reason), "'{reason}' not in: {error}");
        }
        assert_same(&before, &self.tree());
        assert_eq!(self.backups(), backups);
    }
}

fn lines(output: &Output) -> Vec<String> {
    let text = std::str::from_utf8(&output.stdout).unwrap();
    text.lines().map(str::to_string).collect()
}

fn copy(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir_all(&target).unwrap();
            copy(&entry.path(), &target);
        } else {
            fs::write(target, fs::read(entry.path()).unwrap()).unwrap();
        }
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Everything under a directory: relative path -> mode and content.
type Tree = BTreeMap<PathBuf, (u32, Vec<u8>)>;

fn tree(root: &Path) -> Tree {
    let mut found = Tree::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            let value = if path.is_symlink() {
                let target = fs::read_link(&path).unwrap();
                (0, target.into_os_string().into_encoded_bytes())
            } else if path.is_dir() {
                pending.push(path.clone());
                (mode(&path), Vec::new())
            } else {
                (mode(&path), fs::read(&path).unwrap())
            };
            found.insert(relative, value);
        }
    }
    found
}

/// Names the files that differ instead of printing their bytes.
#[track_caller]
fn assert_same(before: &Tree, after: &Tree) {
    let paths = before.keys().chain(after.keys());
    let changed: Vec<_> = paths.filter(|p| before.get(*p) != after.get(*p)).collect();
    assert!(changed.is_empty(), "changed: {changed:?}");
}

#[track_caller]
fn assert_contains(content: &str, part: &str) {
    assert!(content.contains(part), "missing: {part}");
}

/// The content without what the installer marked.
fn unmarked(content: &str) -> String {
    let mut out = String::new();
    let mut rest = content;
    while let Some((before, marked)) = rest.split_once("/* vesapa-galaxy:begin ") {
        let (id, marked) = marked.split_once(" */").unwrap();
        let end = format!("/* vesapa-galaxy:end {id} */");
        let (text, after) = marked.split_once(&end).unwrap();
        out.push_str(before);
        rest = match text.starts_with('\n') {
            true => after.strip_prefix('\n').unwrap(),
            false => after,
        };
    }
    out + rest
}

#[test]
fn test_install_adds_panel_and_button_with_a_backup() {
    let env = Env::new(VSP);
    env.write("mods/other/main.js", "// other\n");
    chmod(&env.path(TABS), 0o600);
    let before = env.tree();

    let start = Instant::now();
    let out = env.ok("install");
    assert!(start.elapsed() < Duration::from_secs(2));

    let backups = env.backups();
    assert_eq!(backups.len(), 1, "{out:?}");
    let backup = backups[0].display().to_string();
    assert_eq!(
        out,
        [
            "panel: installed",
            "button: installed",
            &format!("backup: {backup}")
        ]
    );

    // The panel.
    assert_eq!(env.read("mods/vesapa-orchestrator/main.js"), MAIN_JS);
    assert_eq!(env.read("mods/vesapa-orchestrator/mod.json"), MOD_JSON);

    // The button, literally.
    let rail = env.read(RAIL);
    for part in [
        "import { Inbox } from \"./inbox.js\";\n/* vesapa-galaxy:begin import */\nimport { setShared as vgSetShared } from \"herdr\";\n/* vesapa-galaxy:end import */\n",
        "/* vesapa-galaxy:begin methods */\n  isCentral() {\n",
        "/* vesapa-galaxy:end methods */\n  space({ w, i, g }, open, profile) {\n",
        "    const on = /* vesapa-galaxy:begin active */!this.isCentral() && /* vesapa-galaxy:end active */w.active;\n",
        "else if (from === i) /* vesapa-galaxy:begin select */this.openWork(), /* vesapa-galaxy:end select */run(\"space.select\", { id: w.id });",
        "/* vesapa-galaxy:begin new-in-machine */this.openWork(); /* vesapa-galaxy:end new-in-machine */run(\"space.new\", { machine: m ?? \"\" });",
        "/* vesapa-galaxy:begin row */\n      .child(this.centralRow(open))\n/* vesapa-galaxy:end row */\n      .child(spacesBox)\n",
        "() => /* vesapa-galaxy:begin new */this.openWork() || /* vesapa-galaxy:end new */run(\"space.new\"), open)",
    ] {
        assert_contains(&rail, part);
    }
    let focus = "() => /* vesapa-galaxy:begin focus */vgOpenWork() || /* vesapa-galaxy:end focus */run(\"agent.focus\", { terminal: a.address })";
    assert_eq!(env.read(INBOX).matches(focus).count(), 3);
    assert_contains(
        &env.read(TABS),
        "/* vesapa-galaxy:begin header */\n    if (vgProps()?.mode === \"central\") {\n",
    );
    assert_contains(
        &env.read(PICKER),
        "/* vesapa-galaxy:begin select */vgOpenWork(); /* vesapa-galaxy:end select */run(\"space.select\", { id: item.space.id });",
    );
    let stage = &env.layout()["children"][1];
    assert_eq!(stage["id"], "stage");
    assert_eq!(stage["children"][0]["id"], "central");

    // Nothing else: no other file changed and no temporary file left.
    let mut after = env.tree();
    for file in EDITED {
        let (path, (mode, old)) = before.get_key_value(Path::new(file)).unwrap();
        let (new_mode, new) = after.insert(path.clone(), (*mode, old.clone())).unwrap();
        assert!(new != *old, "{file} did not change");
        assert_eq!(new_mode, *mode, "{file}");
    }
    after.retain(|path, _| !path.starts_with(PANEL));
    assert_same(&before, &after);
    let mut panel: Vec<_> = tree(&env.path(PANEL)).into_keys().collect();
    panel.sort();
    assert_eq!(
        panel,
        [".vesapa-galaxy", "main.js", "mod.json"].map(PathBuf::from)
    );

    // The backup.
    let name = backups[0].file_name().unwrap().to_str().unwrap();
    let shape: String = name
        .chars()
        .map(|c| if c.is_ascii_digit() { '0' } else { c })
        .collect();
    assert_eq!(shape, "herdr-app-00000000-000000.000");
    let copies = tree(&backups[0]);
    let files: Vec<_> = copies.iter().filter(|(_, (m, _))| *m == 0o600).collect();
    assert_eq!(files.len(), EDITED.len());
    for file in EDITED {
        let path = Path::new(file);
        assert!(copies[path].1 == before[path].1, "{file}");
    }
    assert_eq!(mode(&backups[0]), 0o700);
    assert!(copies.values().all(|(m, _)| [0o600, 0o700].contains(m)));
}

#[test]
fn test_install_keeps_local_changes_of_both_machines() {
    for machines in [VSP, PHARO] {
        let env = Env::new(machines);
        for file in [RAIL, INBOX, TABS, PICKER] {
            env.write(file, &format!("// mine\n{}// ñ", env.read(file)));
        }
        env.replace(LAYOUT, "\"gap\": 8", "\"mine\": [1.5], \"gap\": 3");
        let (before, layout) = (env.tree(), env.layout());

        env.ok("install");

        for file in [RAIL, INBOX, TABS, PICKER] {
            let new = env.read(file);
            assert_contains(&new, "/* vesapa-galaxy:begin ");
            let same = unmarked(&new).as_bytes() == before[Path::new(file)].1;
            assert!(same, "{file}");
        }
        let mut new = env.layout();
        assert_eq!(new["children"][1]["id"], "stage");
        new["children"][1] = new["children"][1]["children"][1].take();
        assert_eq!(new, layout);
    }
}

#[test]
fn test_install_twice_changes_nothing() {
    let env = Env::new(VSP);
    env.ok("install");
    let (before, backups) = (env.tree(), env.backups());
    assert_eq!(backups.len(), 1);

    let out = env.ok("install");
    assert_eq!(
        out,
        ["panel: installed", "button: installed", "nothing changed"]
    );
    assert_same(&before, &env.tree());
    assert_eq!(env.backups(), backups);
}

#[test]
fn test_mismatched_file_error_leaves_everything_untouched() {
    let cases: &[(&str, &str, &str, &str)] = &[
        (RAIL, "const on = w.active;", "", "does not match"),
        (INBOX, "agent.focus", "agent.show", "does not match"),
        (PICKER, "const MOD = \"noir-picker\";", "", "does not match"),
        (
            TABS,
            "const MOD",
            "/* vesapa-galaxy:begin x */ const MOD",
            "invalid vesapa-galaxy markers",
        ),
        (LAYOUT, "\"work\"", "\"other\"", "does not match"),
        (LAYOUT, "\"sidebar\"", "\"stage\"", "conflict"),
        (LAYOUT, "{", "{,", "invalid JSON"),
    ];
    for (file, from, to, reason) in cases {
        let env = Env::new(VSP);
        env.replace(file, from, to);
        env.assert_rejected("install", &[file, reason]);
        // Also when there is nothing to remove, or a panel to remove.
        env.assert_rejected("uninstall", &[file, reason]);
        env.write("mods/vesapa-orchestrator/.vesapa-galaxy", "");
        env.assert_rejected("uninstall", &[file, reason]);
    }
    for file in [RAIL, INBOX, TABS, PICKER] {
        let env = Env::new(VSP);
        fs::remove_file(env.path(file)).unwrap();
        env.assert_rejected("install", &[file]);
        env.assert_rejected("uninstall", &[file]);

        fs::write(env.path(file), b"\xff").unwrap();
        env.assert_rejected("install", &[file]);
    }
}

#[test]
fn test_status_reports_panel_and_button() {
    let env = Env::new(VSP);
    let before = env.tree();
    env.assert_status(3, ["panel: missing", "button: missing"]);
    assert_same(&before, &env.tree());

    env.ok("install");
    let installed = env.tree();
    env.assert_status(0, ["panel: installed", "button: installed"]);
    assert_same(&installed, &env.tree());

    // One of the two.
    env.replace(RAIL, "!this.isCentral() && ", "");
    env.assert_status(3, ["panel: installed", "button: outdated"]);
    env.ok("install");
    env.replace("mods/vesapa-orchestrator/main.js", "a", "b");
    env.assert_status(3, ["panel: outdated", "button: installed"]);

    // Part of the button.
    let layout = env.read(LAYOUT);
    fs::copy(fixture(LAYOUT), env.path(LAYOUT)).unwrap();
    env.assert_status(3, ["panel: outdated", "button: outdated"]);
    env.write(LAYOUT, &layout);

    // What cannot be edited.
    env.replace(RAIL, "w.active;", "");
    let out = lines(&env.run("status", 3));
    assert_eq!(out[0], "panel: outdated");
    assert_contains(&out[1], "button: needs attention (");
    assert_contains(&out[1], RAIL);
    assert_contains(&out[1], "does not match");
    assert_eq!(out.len(), 2);
}

fn fixture(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/herdr-app/vsp")
        .join(file)
}

#[test]
fn test_uninstall_restores_the_original_files() {
    for machines in [VSP, PHARO] {
        let env = Env::new(machines);
        // One line: the printed layout is not this one.
        env.write(LAYOUT, &env.layout().to_string());
        let (mut before, layout) = (env.tree(), env.layout());

        // Nothing to remove yet.
        let nothing = [
            "panel: not installed",
            "button: not installed",
            "nothing changed",
        ];
        assert_eq!(env.ok("uninstall"), nothing);
        assert_same(&before, &env.tree());
        assert!(env.backups().is_empty());

        env.ok("install");
        let installed = env.tree();
        let out = env.ok("uninstall");
        assert_eq!(out[..2], ["panel: removed", "button: removed"]);

        let backups = env.backups();
        assert_eq!(backups.len(), 2);
        assert_eq!(out[2..], [format!("backup: {}", backups[1].display())]);
        for (path, (mode, old)) in tree(&backups[1]) {
            assert!(mode == 0o700 || old == installed[&path].1, "{path:?}");
        }

        // The layout has the same values, not the same bytes.
        assert_eq!(env.layout(), layout);
        let mut after = env.tree();
        before.remove(Path::new(LAYOUT));
        after.remove(Path::new(LAYOUT));
        assert_same(&before, &after);

        assert_eq!(env.ok("uninstall"), nothing);
        assert_eq!(env.backups(), backups);
    }
}

#[test]
fn test_install_updates_an_outdated_panel() {
    let env = Env::installed();
    let old = "// old\n";
    env.write("mods/vesapa-orchestrator/main.js", old);
    fs::remove_file(env.path("mods/vesapa-orchestrator/mod.json")).unwrap();
    for name in GENERATED {
        env.write(&format!("{PANEL}/{name}"), name);
    }
    env.assert_status(3, ["panel: outdated", "button: installed"]);

    let out = env.ok("install");
    assert_eq!(out[..2], ["panel: installed", "button: installed"]);

    assert_eq!(env.read("mods/vesapa-orchestrator/main.js"), MAIN_JS);
    assert_eq!(env.read("mods/vesapa-orchestrator/mod.json"), MOD_JSON);
    for name in GENERATED {
        assert_eq!(env.read(&format!("{PANEL}/{name}")), name);
    }
    // Only what changed is backed up.
    let backups = env.backups();
    assert_eq!(backups.len(), 2);
    let copies = tree(&backups[1]);
    let files: Vec<_> = copies.iter().filter(|(_, (m, _))| *m == 0o600).collect();
    assert_eq!(files.len(), 1);
    let main = Path::new("mods/vesapa-orchestrator/main.js");
    assert_eq!(copies[main].1, old.as_bytes());
}

#[test]
fn test_uninstall_removes_files_generated_by_herdr_app() {
    let env = Env::installed();
    for name in GENERATED {
        env.write(&format!("{PANEL}/{name}"), name);
    }
    let out = env.ok("uninstall");
    assert_eq!(out[0], "panel: removed");
    assert!(!env.path(PANEL).exists());

    // Anything else stays.
    env.ok("install");
    env.write("mods/vesapa-orchestrator/notes/a.txt", "mine");
    let out = env.ok("uninstall");
    assert_eq!(out[..2], ["panel: removed", "button: removed"]);
    assert_contains(&out[2], "notes");
    assert_contains(&out[2], PANEL);
    let left: Vec<_> = tree(&env.path(PANEL)).into_keys().collect();
    assert_eq!(left, ["notes", "notes/a.txt"].map(PathBuf::from));
}

#[test]
fn test_uninstall_of_a_hand_made_button_is_rejected() {
    let reasons = ["was edited by hand", RAIL, "docs/herdr-app-install.md"];
    let button = "// .child(this.centralRow(open))\n";
    let env = Env::installed();
    let rail = env.read(RAIL);
    env.write(RAIL, &(rail + button));
    env.assert_rejected("uninstall", &reasons);
    env.assert_rejected("install", &reasons);

    // By hand in the mods, with a stage like ours in the layout.
    let env = Env::installed();
    for file in [RAIL, INBOX, TABS, PICKER] {
        fs::copy(fixture(file), env.path(file)).unwrap();
    }
    env.write(RAIL, &(env.read(RAIL) + button));
    env.assert_rejected("uninstall", &reasons);

    // The stage of a button made by hand.
    let env = Env::installed();
    env.replace(LAYOUT, "\"central-body\"", "\"my-central\"");
    env.assert_rejected("uninstall", &["conflict", LAYOUT]);
}

#[test]
fn test_symlinked_file_is_written_through() {
    let env = Env::new(VSP);
    let dotfiles = env.root.path().join("dotfiles");
    fs::create_dir(&dotfiles).unwrap();
    let rail = dotfiles.join("rail.js");
    fs::rename(env.path(RAIL), &rail).unwrap();
    chmod(&rail, 0o640);
    symlink("../../../dotfiles/rail.js", env.path(RAIL)).unwrap();
    fs::rename(env.path("layouts"), dotfiles.join("layouts")).unwrap();
    symlink(dotfiles.join("layouts"), env.path("layouts")).unwrap();
    let (home, before) = (env.tree(), tree(&dotfiles));

    env.ok("install");
    env.assert_status(0, ["panel: installed", "button: installed"]);
    assert!(env.path(RAIL).is_symlink());
    assert!(env.path("layouts").is_symlink());
    assert_contains(&fs::read_to_string(&rail).unwrap(), "centralRow");
    assert_eq!(mode(&rail), 0o640);
    // No temporary file left.
    assert!(tree(&dotfiles).keys().eq(before.keys()));

    env.ok("uninstall");
    assert_same(&home, &env.tree());
    assert_same(&before, &tree(&dotfiles));
}

#[test]
fn test_install_without_noir_layout_adds_only_the_panel() {
    for machines in [VSP, &[]] {
        let env = Env::new(machines);
        let _ = fs::remove_file(env.path(LAYOUT));
        let mut before = env.tree();
        before.insert("mods".into(), (mode(&env.home()), Vec::new()));

        let out = env.ok("install");
        assert_eq!(out, ["panel: installed", "button: no noir layout"]);
        let mut after = env.tree();
        assert!(after.contains_key(&Path::new(PANEL).join("main.js")));
        after.retain(|path, _| !path.starts_with(PANEL));
        assert_same(&before, &after);
        env.assert_status(3, ["panel: installed", "button: no noir layout"]);

        let out = env.ok("uninstall");
        assert_eq!(out[..2], ["panel: removed", "button: no noir layout"]);
        assert_same(&before, &env.tree());
    }
}

#[test]
fn test_uninstall_without_noir_layout_restores_the_mods() {
    let env = Env::installed();
    fs::remove_file(env.path(LAYOUT)).unwrap();
    fs::remove_file(env.path(PICKER)).unwrap();

    let out = env.ok("uninstall");
    assert_eq!(out[..2], ["panel: removed", "button: removed"]);
    for file in [RAIL, INBOX, TABS] {
        assert_eq!(
            env.read(file),
            fs::read_to_string(fixture(file)).unwrap(),
            "{file}"
        );
    }
}

#[test]
fn test_linked_panel_is_kept() {
    let env = Env::new(VSP);
    let checkout = env.root.path().join("checkout");
    fs::create_dir(&checkout).unwrap();
    fs::write(checkout.join("main.js"), "// mine\n").unwrap();
    fs::write(checkout.join("mod.json"), "{}").unwrap();
    // Not even when it has our file.
    fs::write(checkout.join(".vesapa-galaxy"), "").unwrap();
    symlink(&checkout, env.path(PANEL)).unwrap();
    let (home, before) = (env.tree(), tree(&checkout));

    let out = env.ok("install");
    assert_eq!(out[..2], ["panel: linked", "button: installed"]);
    env.assert_status(0, ["panel: linked", "button: installed"]);
    assert_same(&before, &tree(&checkout));

    let out = env.ok("uninstall");
    assert_eq!(out[..2], ["panel: linked", "button: removed"]);
    assert_same(&before, &tree(&checkout));
    assert_same(&home, &env.tree());
}

#[test]
fn test_missing_herdr_home_is_an_error() {
    let env = Env::new(VSP);
    let file = env.root.path().join("file");
    fs::write(&file, "").unwrap();
    let root = tree(env.root.path());
    for home in [env.root.path().join("nope"), file] {
        for command in ["install", "status", "uninstall"] {
            let mut cmd = env.command(command);
            let output = cmd.arg("--herdr-home").arg(&home).output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{output:?}");
            let error = String::from_utf8(output.stderr).unwrap();
            assert_contains(&error, home.to_str().unwrap());
        }
    }
    assert_same(&root, &tree(env.root.path()));

    // Without the flag: $HERDR_APP_HOME, and without it the default.
    let run = |home: &str| {
        let mut cmd = env.command("status");
        cmd.env("HERDR_APP_HOME", home).output().unwrap()
    };
    assert_eq!(
        lines(&run(env.home().to_str().unwrap()))[0],
        "panel: missing"
    );
    let default = env.root.path().join("home/.config/herdr-app");
    let error = String::from_utf8(run("").stderr).unwrap();
    assert_contains(&error, default.to_str().unwrap());
    fs::create_dir_all(default).unwrap();
    assert_eq!(lines(&run(""))[1], "button: no noir layout");
}

#[test]
fn test_foreign_panel_is_a_conflict() {
    let setups: &[fn(&Env)] = &[
        // A folder without our file, also when the file is a symlink.
        |env| env.write("mods/vesapa-orchestrator/main.js", MAIN_JS),
        |env| {
            env.write("mods/vesapa-orchestrator/main.js", MAIN_JS);
            let file = env.path("mods/vesapa-orchestrator/.vesapa-galaxy");
            symlink(env.path(RAIL), file).unwrap();
        },
        // Broken symlinks.
        |env| symlink("/nonexistent", env.path(PANEL)).unwrap(),
        |env| symlink("noir-rail", env.path(PANEL)).unwrap(),
        |env| env.write(PANEL, ""),
        // A symlink inside our folder.
        |env| {
            env.write("mods/vesapa-orchestrator/.vesapa-galaxy", "");
            let file = env.path("mods/vesapa-orchestrator/main.js");
            symlink(env.path(RAIL), file).unwrap();
        },
    ];
    for setup in setups {
        let env = Env::new(VSP);
        setup(&env);
        let path = env.path(PANEL).display().to_string();
        env.assert_rejected("install", &["conflict", &path]);
        env.assert_rejected("uninstall", &["conflict", &path]);

        let out = lines(&env.run("status", 3));
        assert_contains(&out[0], "panel: needs attention (conflict");
        assert_eq!(out[1], "button: missing");
    }
}

#[test]
fn test_write_error_rolls_back() {
    // The command fails because it cannot write in `locked`.
    let check = |env: &Env, command: &str, locked: &str, reason: &str| {
        let dir = env.path(locked);
        let before_mode = mode(&dir);
        chmod(&dir, 0o555);
        let before = env.tree();
        let output = env.run(command, 1);
        let after = env.tree();
        chmod(&dir, before_mode);

        let error = String::from_utf8(output.stderr).unwrap();
        for part in ["Permission denied", reason] {
            assert!(error.contains(part), "'{part}' not in: {error}");
        }
        assert_same(&before, &after);
    };

    let env = Env::new(VSP);
    let panel = format!("{}/mods", env.home().display());
    for (locked, reason) in [
        ("mods", panel.as_str()),
        ("mods/noir-tabs", TABS),
        ("layouts", LAYOUT),
    ] {
        check(&env, "install", locked, reason);
    }

    env.ok("install");
    env.write("mods/vesapa-orchestrator/jsconfig.json", "{}");
    for (locked, reason) in [
        ("layouts", LAYOUT),
        ("mods/noir-tabs", TABS),
        // The panel comes last: at first its files, then its folder.
        (PANEL, PANEL),
        ("mods", PANEL),
    ] {
        check(&env, "uninstall", locked, reason);
    }

    // An update that fails later keeps the old panel.
    env.write("mods/vesapa-orchestrator/main.js", "// old\n");
    fs::copy(fixture(LAYOUT), env.path(LAYOUT)).unwrap();
    check(&env, "install", "layouts", LAYOUT);

    // Nor does it go on without a backup.
    let state = env.root.path().join("state");
    fs::remove_dir_all(&state).unwrap();
    fs::write(&state, "").unwrap();
    let before = env.tree();
    let output = env.run("install", 1);
    let error = String::from_utf8(output.stderr).unwrap();
    assert_contains(&error, state.to_str().unwrap());
    assert_same(&before, &env.tree());

    fs::remove_file(&state).unwrap();
    env.ok("install");
    env.assert_status(0, ["panel: installed", "button: installed"]);
}

#[test]
fn test_guide_names_every_command() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/herdr-app-install.md");
    let guide = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    for part in [
        "vesapa-galaxy herdr install",
        "vesapa-galaxy herdr status",
        "vesapa-galaxy herdr uninstall",
        "herdr-app status",
        "does not match",
        "was edited by hand",
    ] {
        assert_contains(&guide, part);
    }
}
