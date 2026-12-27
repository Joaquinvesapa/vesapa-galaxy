//! End-to-end tests for `vesapa-galaxy design ...` and the public feedback API.

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use vesapa_galaxy::design::{
    ActionError, FeedbackEntry, FeedbackKind, FeedbackPoint, UserAction, Which, read_artboard,
    read_chosen, record_feedback, show_design, user_action,
};
use vesapa_galaxy::paths::Paths;

/// Minimal stub `hc` answering `hc get <id>` from `$STUB_DIR/terms/<id>.json`.
const STUB_HC: &str = r#"#!/usr/bin/env node
const fs = require('fs');
const dir = process.env.STUB_DIR;
const [sub, ...args] = process.argv.slice(2);
const at = (f) => `${dir}/${f}`;
if (sub === 'get') {
  const target = args.find((a) => !a.startsWith('-'));
  const file = at(`terms/${target}.json`);
  if (!fs.existsSync(file)) {
    process.stderr.write(JSON.stringify({ error: { kind: 'not_found', message: `no terminal "${target}"` } }) + '\n');
    process.exit(3);
  }
  const t = JSON.parse(fs.readFileSync(file, 'utf8'));
  console.log(JSON.stringify({ ...t, name: t.name || null, parent: t.parent || null, status: t.status || null }));
} else {
  process.exit(2);
}
"#;

struct TestEnv {
    root: TempDir,
    config_dir: PathBuf,
    data_dir: PathBuf,
    hc_bin: PathBuf,
    stub_dir: PathBuf,
}

fn shared_stub_hc_bin() -> PathBuf {
    static BIN: std::sync::OnceLock<(TempDir, PathBuf)> = std::sync::OnceLock::new();
    let (_, path) = BIN.get_or_init(|| {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("hc");
        fs::write(&path, STUB_HC).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        (dir, path)
    });
    path.clone()
}

impl TestEnv {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        let config_dir = base.join("config");
        let data_dir = base.join("data");
        let stub_dir = base.join("stub");
        fs::create_dir_all(&config_dir).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(stub_dir.join("terms")).unwrap();

        let hc_bin = shared_stub_hc_bin();

        Self {
            root,
            config_dir,
            data_dir,
            hc_bin,
            stub_dir,
        }
    }

    fn paths(&self) -> Paths {
        Paths::resolve(
            Some(self.config_dir.clone()),
            Some(self.data_dir.clone()),
            Some(self.root.path().to_path_buf()),
        )
        .unwrap()
    }

    fn register_run_terminal(&self, address: &str, slug: &str, role: &str) {
        let term = json!({
            "address": address,
            "name": slug,
            "state": "live",
            "parent": null,
            "created_ms": 1000,
            "labels": {
                "galaxy": "1",
                "slug": slug,
                "role": role
            }
        });
        fs::write(
            self.stub_dir.join("terms").join(format!("{address}.json")),
            serde_json::to_string(&term).unwrap(),
        )
        .unwrap();
    }

    fn cmd(&self, args: &[&str], hc_terminal_id: Option<&str>) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
        cmd.arg("--config-dir")
            .arg(&self.config_dir)
            .arg("--data-dir")
            .arg(&self.data_dir)
            .args(args)
            .env("VESAPA_GALAXY_HC_BIN", &self.hc_bin)
            .env("STUB_DIR", &self.stub_dir)
            .env("VESAPA_GALAXY_DESIGN_WAIT_POLL_MS", "25")
            .env_remove("HC_TERMINAL_ID");
        if let Some(tid) = hc_terminal_id {
            cmd.env("HC_TERMINAL_ID", tid);
        }
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args, None).output().expect("run vesapa-galaxy")
    }

    fn run_as(&self, hc_terminal_id: &str, args: &[&str]) -> Output {
        self.cmd(args, Some(hc_terminal_id))
            .output()
            .expect("run vesapa-galaxy as terminal")
    }

    fn run_ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "expected success for {args:?}, got {:?}\nstdout: {}\nstderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn run_err(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            !out.status.success(),
            "expected failure for {args:?}, got exit 0\nstdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8(out.stderr).unwrap()
    }

    fn run_as_ok(&self, hc_terminal_id: &str, args: &[&str]) -> String {
        let out = self.run_as(hc_terminal_id, args);
        assert!(
            out.status.success(),
            "expected success for {args:?} as {hc_terminal_id}, got {:?}\nstdout: {}\nstderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn run_as_err(&self, hc_terminal_id: &str, args: &[&str]) -> String {
        let out = self.run_as(hc_terminal_id, args);
        assert!(
            !out.status.success(),
            "expected failure for {args:?} as {hc_terminal_id}, got exit 0\nstdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8(out.stderr).unwrap()
    }
}

fn write_valid_work_dir(dir: &Path, items: &[(&str, &str, u32, u32, &str, &str)]) {
    fs::create_dir_all(dir).unwrap();
    let mut meta = Vec::new();
    for (file, title, width, height, tradeoff, html) in items {
        fs::write(dir.join(file), html).unwrap();
        meta.push(json!({
            "file": file,
            "title": title,
            "width": width,
            "height": height,
            "tradeoff": tradeoff,
        }));
    }
    fs::write(
        dir.join("artboards.json"),
        serde_json::to_string_pretty(&meta).unwrap(),
    )
    .unwrap();
}

fn sample_three(dir: &Path) {
    write_valid_work_dir(
        dir,
        &[
            (
                "01-split.html",
                "Split layout",
                1280,
                800,
                "Balanced form and preview",
                "<!doctype html><html><head><meta charset=\"utf-8\"><style>body{color:#eee;}</style></head><body><h1>Split</h1><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\"></svg><p>Docs at https://example.com</p></body></html>",
            ),
            (
                "02-compact.html",
                "Compact card",
                1024,
                768,
                "Fits narrow screens with less padding",
                "<!doctype html><html><body><h1>Compact v1</h1><a href=\"#top\">Top</a></body></html>",
            ),
            (
                "03-minimal.html",
                "Minimal focus",
                1440,
                900,
                "Fewest controls, hides extra info",
                "<!doctype html><html><body><h1>Minimal</h1><img src=\"data:image/png;base64,AAAA\"></body></html>",
            ),
        ],
    );
}

fn stored(env: &TestEnv, id: &str, file: &str, which: Which) -> String {
    let (bytes, _) = read_artboard(&env.paths(), id, file, which).unwrap();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn test_full_lifecycle_all_commands_and_permissions() {
    let env = TestEnv::new();
    env.register_run_terminal("t10", "designer-a", "worker");
    env.register_run_terminal("t11", "designer-b", "worker");

    // new
    let created: Value = serde_json::from_str(&env.run_ok(&[
        "design",
        "new",
        "login-new",
        "--project",
        "atlas-api",
        "--brief",
        "Three login screen options",
        "--json",
    ]))
    .unwrap();
    assert_eq!(created["id"], "login-new");
    assert_eq!(created["project"], "atlas-api");
    assert_eq!(created["active"], true);
    assert_eq!(created["designer"], Value::Null);
    assert_eq!(created["chosen"], Value::Null);
    assert_eq!(created["seen"], 0);
    assert_eq!(created["artboards"].as_array().unwrap().len(), 0);

    // private permissions 0700 / 0600
    let designs_dir = env.config_dir.join("designs");
    let store_dir = designs_dir.join("login-new");
    assert_eq!(
        fs::metadata(&designs_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&store_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(store_dir.join("design.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    // duplicate ID refused (active)
    let dup = env.run_err(&[
        "design",
        "new",
        "login-new",
        "--project",
        "atlas-api",
        "--brief",
        "Duplicate",
    ]);
    assert!(dup.contains("already exists"), "{dup}");

    // assign and reassign
    env.run_ok(&["design", "assign", "login-new", "designer-a"]);
    let assigned: Value = serde_json::from_str(&env.run_ok(&[
        "design",
        "assign",
        "login-new",
        "designer-b",
        "--json",
    ]))
    .unwrap();
    assert_eq!(assigned["designer"], "designer-b");

    // publish 3 artboards as the assigned designer
    let work = env.root.path().join("work1");
    sample_three(&work);
    let pub1: Value = serde_json::from_str(&env.run_as_ok(
        "t11",
        &[
            "design",
            "publish",
            "login-new",
            work.to_str().unwrap(),
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(pub1["added"].as_array().unwrap().len(), 3);
    assert_eq!(
        fs::metadata(store_dir.join("artboards/01-split.1.html"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    // publishing the same again changes nothing and says so
    let noop_txt = env.run_as_ok(
        "t11",
        &["design", "publish", "login-new", work.to_str().unwrap()],
    );
    assert!(
        noop_txt.to_lowercase().contains("no changes"),
        "expected noop message, got: {noop_txt}"
    );

    // checkout to a new folder as designer
    let co_dir = env.root.path().join("checked-out");
    env.run_as_ok(
        "t11",
        &["design", "checkout", "login-new", co_dir.to_str().unwrap()],
    );
    assert!(co_dir.join("artboards.json").is_file());
    assert!(co_dir.join("02-compact.html").is_file());

    // checkout refuses non-empty folder
    let err_nonempty = env.run_err(&["design", "checkout", "login-new", co_dir.to_str().unwrap()]);
    assert!(
        err_nonempty.to_lowercase().contains("empty"),
        "{err_nonempty}"
    );

    // choose and unchoose
    env.run_ok(&["design", "choose", "login-new", "02-compact.html"]);
    let shown: Value =
        serde_json::from_str(&env.run_ok(&["design", "show", "login-new", "--json"])).unwrap();
    assert_eq!(shown["design"]["chosen"], "02-compact.html");
    assert_eq!(shown["waiting"], 1);
    assert_eq!(shown["answers"].as_array().unwrap().len(), 1);
    assert_eq!(shown["answers"][0]["kind"], "choose");
    assert_eq!(shown["answers"][0]["file"], "02-compact.html");

    // ls shows waiting count
    let ls_active: Value = serde_json::from_str(&env.run_ok(&["design", "ls", "--json"])).unwrap();
    assert_eq!(ls_active.as_array().unwrap().len(), 1);
    assert_eq!(ls_active[0]["waiting"], 1);

    // wait prints unread answer and marks read
    let wait_out: Value = serde_json::from_str(&env.run_ok(&[
        "design",
        "wait",
        "login-new",
        "--timeout",
        "2",
        "--json",
    ]))
    .unwrap();
    assert_eq!(wait_out[0]["id"], "login-new");
    assert_eq!(wait_out[0]["answers"].as_array().unwrap().len(), 1);
    assert_eq!(wait_out[0]["answers"][0]["n"], 1);

    let shown_after_wait: Value =
        serde_json::from_str(&env.run_ok(&["design", "show", "login-new", "--json"])).unwrap();
    assert_eq!(shown_after_wait["design"]["seen"], 1);
    assert_eq!(shown_after_wait["waiting"], 0);

    // change second artboard -> keeps it as the previous version, opens for change
    env.run_ok(&["design", "change", "login-new", "02-compact.html"]);
    let opened: Value =
        serde_json::from_str(&env.run_ok(&["design", "show", "login-new", "--json"])).unwrap();
    assert_eq!(opened["design"]["artboards"][1]["has_previous"], true);
    assert_eq!(opened["design"]["artboards"][0]["has_previous"], false);
    assert_eq!(
        fs::metadata(store_dir.join("artboards"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    // edit 02-compact.html in place and publish -> version 2, leaves open_for_change, clears chosen!
    fs::write(
        co_dir.join("02-compact.html"),
        "<!doctype html><html><body><h1>Compact v2</h1></body></html>",
    )
    .unwrap();
    env.run_as_ok(
        "t11",
        &["design", "publish", "login-new", co_dir.to_str().unwrap()],
    );

    let shown_v2: Value =
        serde_json::from_str(&env.run_ok(&["design", "show", "login-new", "--json"])).unwrap();
    assert_eq!(shown_v2["design"]["chosen"], Value::Null);
    assert_eq!(
        shown_v2["design"]["open_for_change"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(shown_v2["design"]["artboards"][1]["version"], 2);
    assert_eq!(shown_v2["design"]["artboards"][0]["version"], 1);

    // undo swaps back to v1, and second undo swaps back to v2
    env.run_ok(&["design", "undo", "login-new", "02-compact.html"]);
    assert!(stored(&env, "login-new", "02-compact.html", Which::Current).contains("Compact v1"));
    assert!(stored(&env, "login-new", "02-compact.html", Which::Previous).contains("Compact v2"));
    env.run_ok(&["design", "undo", "login-new", "02-compact.html"]);
    assert!(stored(&env, "login-new", "02-compact.html", Which::Current).contains("Compact v2"));

    // choose --none clears chosen and records unchoose
    env.run_ok(&["design", "choose", "login-new", "01-split.html"]);
    env.run_ok(&["design", "choose", "login-new", "--none"]);
    let shown_none: Value =
        serde_json::from_str(&env.run_ok(&["design", "show", "login-new", "--json"])).unwrap();
    assert_eq!(shown_none["design"]["chosen"], Value::Null);
    assert_eq!(
        shown_none["answers"].as_array().unwrap().last().unwrap()["kind"],
        "unchoose"
    );

    // change --add allows exactly one new artboard
    env.run_ok(&["design", "change", "login-new", "--add"]);
    fs::write(
        co_dir.join("04-dense.html"),
        "<!doctype html><html><body><h1>Dense</h1></body></html>",
    )
    .unwrap();
    let mut ab_json: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(co_dir.join("artboards.json")).unwrap()).unwrap();
    ab_json.push(json!({
        "file": "04-dense.html",
        "title": "Dense table",
        "width": 1280,
        "height": 800,
        "tradeoff": "High information density"
    }));
    fs::write(
        co_dir.join("artboards.json"),
        serde_json::to_string_pretty(&ab_json).unwrap(),
    )
    .unwrap();
    env.run_as_ok(
        "t11",
        &["design", "publish", "login-new", co_dir.to_str().unwrap()],
    );
    let shown_4: Value =
        serde_json::from_str(&env.run_ok(&["design", "show", "login-new", "--json"])).unwrap();
    assert_eq!(shown_4["design"]["artboards"].as_array().unwrap().len(), 4);

    // done hides from ls, keeps files, blocks new with same ID, blocks publish
    env.run_ok(&["design", "done", "login-new"]);
    let ls_empty: Value = serde_json::from_str(&env.run_ok(&["design", "ls", "--json"])).unwrap();
    assert_eq!(ls_empty.as_array().unwrap().len(), 0);
    let ls_all: Value =
        serde_json::from_str(&env.run_ok(&["design", "ls", "--all", "--json"])).unwrap();
    assert_eq!(ls_all.as_array().unwrap().len(), 1);
    assert_eq!(ls_all[0]["active"], false);
    assert!(store_dir.join("artboards/01-split.1.html").is_file());

    let dup_ended = env.run_err(&[
        "design",
        "new",
        "login-new",
        "--project",
        "paper-trail",
        "--brief",
        "Reuse ended id",
    ]);
    assert!(dup_ended.contains("already exists"), "{dup_ended}");

    let pub_inactive = env.run_err(&["design", "publish", "login-new", co_dir.to_str().unwrap()]);
    assert!(
        pub_inactive.to_lowercase().contains("not active"),
        "{pub_inactive}"
    );

    // open reactivates
    env.run_ok(&["design", "open", "login-new"]);
    let ls_reopened: Value =
        serde_json::from_str(&env.run_ok(&["design", "ls", "--json"])).unwrap();
    assert_eq!(ls_reopened.as_array().unwrap().len(), 1);
    assert_eq!(ls_reopened[0]["active"], true);
}

#[test]
fn test_publish_refusals_names_edit_in_place_and_limits() {
    let env = TestEnv::new();
    env.run_ok(&[
        "design",
        "new",
        "login-new",
        "--project",
        "atlas-api",
        "--brief",
        "Test refusals",
    ]);

    let work = env.root.path().join("work");
    sample_three(&work);

    // 1. nonexistent design
    let err_missing_design = env.run_err(&["design", "publish", "no-such", work.to_str().unwrap()]);
    assert!(
        err_missing_design.contains("no-such"),
        "{err_missing_design}"
    );

    // Publish initial 3
    env.run_ok(&["design", "publish", "login-new", work.to_str().unwrap()]);

    // 3. Changing an artboard NOT in open_for_change is refused
    fs::write(
        work.join("01-split.html"),
        "<!doctype html><html><body><h1>Edited without permission</h1></body></html>",
    )
    .unwrap();
    let err_closed = env.run_err(&["design", "publish", "login-new", work.to_str().unwrap()]);
    assert!(err_closed.contains("01-split.html"), "{err_closed}");
    assert!(err_closed.to_lowercase().contains("open"), "{err_closed}");

    // Restore 01-split.html, open 02-compact.html for change
    sample_three(&work);
    env.run_ok(&["design", "change", "login-new", "02-compact.html"]);

    // 2a. New file added instead of editing 02-compact.html -> refused, names 02-compact.html!
    let extra_dir = env.root.path().join("extra");
    sample_three(&extra_dir);
    fs::write(
        extra_dir.join("04-compact-v2.html"),
        "<!doctype html><html><body><h1>Compact v2</h1></body></html>",
    )
    .unwrap();
    let mut ab: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(extra_dir.join("artboards.json")).unwrap())
            .unwrap();
    ab.push(json!({
        "file": "04-compact-v2.html",
        "title": "Compact v2",
        "width": 1024,
        "height": 768,
        "tradeoff": "extra"
    }));
    fs::write(
        extra_dir.join("artboards.json"),
        serde_json::to_string_pretty(&ab).unwrap(),
    )
    .unwrap();
    let err_new = env.run_err(&[
        "design",
        "publish",
        "login-new",
        extra_dir.to_str().unwrap(),
    ]);
    assert!(err_new.contains("04-compact-v2.html"), "{err_new}");
    assert!(
        err_new.contains("02-compact.html"),
        "error should name the open file to edit in place: {err_new}"
    );

    // 2b. Renamed file (02-compact.html replaced by 02-compact-v2.html) -> refused, names 02-compact.html
    let renamed_dir = env.root.path().join("renamed");
    write_valid_work_dir(
        &renamed_dir,
        &[
            (
                "01-split.html",
                "Split layout",
                1280,
                800,
                "t",
                "<html><body>1</body></html>",
            ),
            (
                "02-compact-v2.html",
                "Compact v2",
                1024,
                768,
                "t",
                "<html><body>2</body></html>",
            ),
            (
                "03-minimal.html",
                "Minimal focus",
                1440,
                900,
                "t",
                "<html><body>3</body></html>",
            ),
        ],
    );
    let err_rename = env.run_err(&[
        "design",
        "publish",
        "login-new",
        renamed_dir.to_str().unwrap(),
    ]);
    assert!(err_rename.contains("02-compact.html"), "{err_rename}");
    assert!(err_rename.contains("02-compact-v2.html"), "{err_rename}");

    // 2c. Missing file -> refused, names missing file
    let missing_dir = env.root.path().join("missing");
    write_valid_work_dir(
        &missing_dir,
        &[
            (
                "01-split.html",
                "Split layout",
                1280,
                800,
                "t",
                "<html><body>1</body></html>",
            ),
            (
                "03-minimal.html",
                "Minimal focus",
                1440,
                900,
                "t",
                "<html><body>3</body></html>",
            ),
        ],
    );
    let err_miss = env.run_err(&[
        "design",
        "publish",
        "login-new",
        missing_dir.to_str().unwrap(),
    ]);
    assert!(err_miss.contains("02-compact.html"), "{err_miss}");

    // 4. Folder/file/metadata checks on a fresh design
    env.run_ok(&[
        "design",
        "new",
        "check-four",
        "--project",
        "paper-trail",
        "--brief",
        "Check rule 4",
    ]);

    // 4a. Non-regular file (subdirectory inside publish folder)
    let subdir_case = env.root.path().join("subdir-case");
    sample_three(&subdir_case);
    fs::create_dir(subdir_case.join("nested")).unwrap();
    let err = env.run_err(&[
        "design",
        "publish",
        "check-four",
        subdir_case.to_str().unwrap(),
    ]);
    assert!(err.contains("nested"), "{err}");

    // 4b. Bad filename
    let badname = env.root.path().join("badname");
    sample_three(&badname);
    fs::write(badname.join("notes.html"), "<html></html>").unwrap();
    let err = env.run_err(&["design", "publish", "check-four", badname.to_str().unwrap()]);
    assert!(err.contains("notes.html"), "{err}");

    // 4c. Over 512 KiB
    let huge = env.root.path().join("huge");
    let big_body = "a".repeat(512 * 1024 + 10);
    write_valid_work_dir(
        &huge,
        &[("01-big.html", "Big", 800, 600, "too big", &big_body)],
    );
    let err = env.run_err(&["design", "publish", "check-four", huge.to_str().unwrap()]);
    assert!(
        err.contains("512") || err.contains("size") || err.contains("KiB"),
        "{err}"
    );

    // 4d. artboards.json missing field
    let badmeta = env.root.path().join("badmeta");
    fs::create_dir_all(&badmeta).unwrap();
    fs::write(badmeta.join("01-one.html"), "<html><body>ok</body></html>").unwrap();
    fs::write(
        badmeta.join("artboards.json"),
        r#"[{"file":"01-one.html","title":"One","width":800,"height":600}]"#,
    )
    .unwrap();
    let err = env.run_err(&["design", "publish", "check-four", badmeta.to_str().unwrap()]);
    assert!(
        err.contains("tradeoff") || err.contains("artboards.json"),
        "{err}"
    );

    // 4e. width out of 200..=4000, height out of 200..=12000
    for (w, h, limit) in [
        (199, 600, "4000"),
        (4001, 600, "4000"),
        (800, 199, "12000"),
        (800, 12001, "12000"),
    ] {
        let badsize = env.root.path().join(format!("size-{w}-{h}"));
        write_valid_work_dir(
            &badsize,
            &[(
                "01-one.html",
                "One",
                w,
                h,
                "t",
                "<html><body>ok</body></html>",
            )],
        );
        let err = env.run_err(&["design", "publish", "check-four", badsize.to_str().unwrap()]);
        assert!(err.contains("200") && err.contains(limit), "{err}");
    }

    // 4f. More than 6 artboards refused
    let seven = env.root.path().join("seven");
    write_valid_work_dir(
        &seven,
        &[
            ("01-a.html", "A", 800, 600, "t", "<html>1</html>"),
            ("02-b.html", "B", 800, 600, "t", "<html>2</html>"),
            ("03-c.html", "C", 800, 600, "t", "<html>3</html>"),
            ("04-d.html", "D", 800, 600, "t", "<html>4</html>"),
            ("05-e.html", "E", 800, 600, "t", "<html>5</html>"),
            ("06-f.html", "F", 800, 600, "t", "<html>6</html>"),
            ("07-g.html", "G", 800, 600, "t", "<html>7</html>"),
        ],
    );
    let err = env.run_err(&["design", "publish", "check-four", seven.to_str().unwrap()]);
    assert!(err.contains("6"), "{err}");
}

#[test]
fn test_publish_refuses_unsafe_html_and_allows_xmlns_and_text_links() {
    let env = TestEnv::new();
    env.run_ok(&[
        "design",
        "new",
        "html-safety",
        "--project",
        "atlas-api",
        "--brief",
        "HTML check",
    ]);

    let bad_cases: &[(&str, &str)] = &[
        (
            "script",
            "<html><body><script>alert(1)</script></body></html>",
        ),
        (
            "SCRIPT_upper",
            "<html><body><SCRIPT src=\"x\"></SCRIPT></body></html>",
        ),
        (
            "iframe",
            "<html><body><iframe src=\"data:text/html,hi\"></iframe></body></html>",
        ),
        (
            "object",
            "<html><body><object data=\"x\"></object></body></html>",
        ),
        ("embed", "<html><body><embed src=\"x\"></body></html>"),
        (
            "link",
            "<html><head><link rel=\"preconnect\" href=\"https://evil.test\"></head></html>",
        ),
        ("base", "<html><head><base href=\"/\"></head></html>"),
        (
            "meta_http_equiv",
            "<html><head><meta http-equiv=\"refresh\" content=\"0\"></head></html>",
        ),
        (
            "onclick",
            "<html><body><button onclick=\"doBad()\">Hi</button></body></html>",
        ),
        (
            "onerror_upper",
            "<html><body><img ONERROR='bad()' src=\"data:image/png;base64,AA\"></body></html>",
        ),
        (
            "src_https",
            "<html><body><img src=\"https://evil.test/a.png\"></body></html>",
        ),
        (
            "src_proto_rel",
            "<html><body><img src=\"//evil.test/a.png\"></body></html>",
        ),
        (
            "href_http",
            "<html><body><a href=\"http://evil.test\">go</a></body></html>",
        ),
        (
            "style_url_https",
            "<html><head><style>.a{background:url('https://evil.test/b.png')}</style></head></html>",
        ),
        (
            "inline_style_url",
            "<html><body><div style=\"background:url(//evil.test/b.png)\"></div></body></html>",
        ),
        (
            "css_import_str",
            "<html><head><style>@import \"https://evil.test/a.css\";</style></head></html>",
        ),
        (
            "css_import_url",
            "<html><head><style>@import url(http://evil.test/a.css);</style></head></html>",
        ),
    ];

    for (label, html) in bad_cases {
        let dir = env.root.path().join(format!("bad-{label}"));
        write_valid_work_dir(&dir, &[("01-test.html", "Test", 800, 600, "t", html)]);
        let err = env.run_err(&["design", "publish", "html-safety", dir.to_str().unwrap()]);
        assert!(!err.is_empty(), "expected refusal for {label}");
    }

    // Valid HTML with xmlns, links in plain text, data URI, and meta charset passes!
    let good_dir = env.root.path().join("good-html");
    write_valid_work_dir(
        &good_dir,
        &[(
            "01-good.html",
            "Good",
            800,
            600,
            "clean",
            r##"<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width">
  <style>
    /* reference note: https://example.com */
    .icon { background: url("data:image/svg+xml,<svg/>"); }
    .grad { fill: url(#mygrad); }
  </style>
</head>
<body>
  <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 10 10"></svg>
  <p>Read more at https://example.com or http://example.org // note</p>
  <a href="#section-1">Jump</a>
  <img src="data:image/png;base64,iVBORw0KGgo=" alt="ok">
</body>
</html>"##,
        )],
    );
    env.run_ok(&[
        "design",
        "publish",
        "html-safety",
        good_dir.to_str().unwrap(),
    ]);
}

#[test]
fn test_caller_guards_run_vs_designer_vs_central() {
    let env = TestEnv::new();
    env.register_run_terminal("t10", "designer-a", "worker");
    env.register_run_terminal("t11", "other-run", "worker");

    // A run cannot run Central-only commands
    let err_new = env.run_as_err(
        "t10",
        &[
            "design",
            "new",
            "login-new",
            "--project",
            "atlas-api",
            "--brief",
            "nope",
        ],
    );
    assert!(err_new.contains("designer-a"), "{err_new}");

    // Central creates it
    env.run_ok(&[
        "design",
        "new",
        "login-new",
        "--project",
        "atlas-api",
        "--brief",
        "ok",
    ]);

    let work = env.root.path().join("work");
    sample_three(&work);

    // No designer assigned yet -> run cannot publish or checkout
    let err_unassigned = env.run_as_err(
        "t10",
        &["design", "publish", "login-new", work.to_str().unwrap()],
    );
    assert!(err_unassigned.contains("designer"), "{err_unassigned}");

    // Assign designer-a
    env.run_ok(&["design", "assign", "login-new", "designer-a"]);

    // Wrong run (other-run) cannot publish or checkout
    let err_wrong_pub = env.run_as_err(
        "t11",
        &["design", "publish", "login-new", work.to_str().unwrap()],
    );
    assert!(err_wrong_pub.contains("other-run"), "{err_wrong_pub}");
    assert!(err_wrong_pub.contains("designer-a"), "{err_wrong_pub}");

    let co_other = env.root.path().join("co-other");
    let err_wrong_co = env.run_as_err(
        "t11",
        &[
            "design",
            "checkout",
            "login-new",
            co_other.to_str().unwrap(),
        ],
    );
    assert!(err_wrong_co.contains("other-run"), "{err_wrong_co}");

    // Assigned designer CAN publish and checkout, and ANYONE can ls and show
    env.run_as_ok(
        "t10",
        &["design", "publish", "login-new", work.to_str().unwrap()],
    );
    let co_ok = env.root.path().join("co-ok");
    env.run_as_ok(
        "t10",
        &["design", "checkout", "login-new", co_ok.to_str().unwrap()],
    );
    env.run_as_ok("t11", &["design", "ls"]);
    env.run_as_ok("t11", &["design", "show", "login-new"]);

    // Even the assigned designer CANNOT run Central-only commands
    for args in [
        &["design", "assign", "login-new", "other-run"][..],
        &["design", "change", "login-new", "01-split.html"][..],
        &["design", "undo", "login-new", "01-split.html"][..],
        &["design", "choose", "login-new", "01-split.html"][..],
        &["design", "wait", "login-new", "--timeout", "1"][..],
        &["design", "done", "login-new"][..],
        &["design", "open", "login-new"][..],
    ] {
        let err = env.run_as_err("t10", args);
        assert!(err.contains("designer-a"), "for {args:?}: {err}");
    }

    // Unknown HC_TERMINAL_ID -> refused (no benefit of the doubt)
    let err_unknown_tid = env.run_as_err(
        "t999",
        &["design", "publish", "login-new", work.to_str().unwrap()],
    );
    assert!(err_unknown_tid.contains("t999"), "{err_unknown_tid}");
}

#[test]
fn test_symlinks_and_path_traversal_refused() {
    let env = TestEnv::new();
    env.run_ok(&[
        "design",
        "new",
        "login-new",
        "--project",
        "atlas-api",
        "--brief",
        "Symlinks and traversal",
    ]);

    // ../ in ID, project, artboard filename, and record_feedback
    assert!(
        env.run_err(&[
            "design",
            "new",
            "../escape",
            "--project",
            "atlas-api",
            "--brief",
            "bad"
        ])
        .contains("invalid")
    );
    assert!(
        env.run_err(&[
            "design",
            "new",
            "ok-id",
            "--project",
            "../atlas",
            "--brief",
            "bad"
        ])
        .to_lowercase()
        .contains("project")
    );

    let trav_dir = env.root.path().join("trav");
    fs::create_dir_all(&trav_dir).unwrap();
    fs::write(
        trav_dir.join("artboards.json"),
        r#"[{"file":"../01-a.html","title":"Bad","width":800,"height":600,"tradeoff":"t"}]"#,
    )
    .unwrap();
    let err_trav = env.run_err(&["design", "publish", "login-new", trav_dir.to_str().unwrap()]);
    assert!(!err_trav.is_empty());

    // Symlink in publish folder (artboard is a symlink)
    let link_work = env.root.path().join("link-work");
    sample_three(&link_work);
    let outside = env.root.path().join("outside.html");
    fs::write(&outside, "<html><body>outside</body></html>").unwrap();
    fs::remove_file(link_work.join("01-split.html")).unwrap();
    symlink(&outside, link_work.join("01-split.html")).unwrap();
    let err_link_file = env.run_err(&[
        "design",
        "publish",
        "login-new",
        link_work.to_str().unwrap(),
    ]);
    assert!(
        err_link_file.to_lowercase().contains("symlink")
            || err_link_file.to_lowercase().contains("link"),
        "{err_link_file}"
    );

    // Symlink as publish folder itself
    let real_work = env.root.path().join("real-work");
    sample_three(&real_work);
    let sym_dir = env.root.path().join("sym-work");
    symlink(&real_work, &sym_dir).unwrap();
    let err_link_dir = env.run_err(&["design", "publish", "login-new", sym_dir.to_str().unwrap()]);
    assert!(
        err_link_dir.to_lowercase().contains("symlink")
            || err_link_dir.to_lowercase().contains("link"),
        "{err_link_dir}"
    );

    // Publish clean files first so store exists with artboards
    env.run_ok(&[
        "design",
        "publish",
        "login-new",
        real_work.to_str().unwrap(),
    ]);
    env.run_ok(&["design", "change", "login-new", "01-split.html"]);

    // Symlink in checkout target
    let target_dir = env.root.path().join("real-empty");
    fs::create_dir(&target_dir).unwrap();
    let sym_target = env.root.path().join("sym-empty");
    symlink(&target_dir, &sym_target).unwrap();
    let err_co_sym = env.run_err(&[
        "design",
        "checkout",
        "login-new",
        sym_target.to_str().unwrap(),
    ]);
    assert!(
        err_co_sym.to_lowercase().contains("symlink"),
        "{err_co_sym}"
    );

    // Symlink in the store: design.json replaced by symlink
    let store_dir = env.config_dir.join("designs/login-new");
    let moved_json = env.root.path().join("moved-design.json");
    fs::rename(store_dir.join("design.json"), &moved_json).unwrap();
    symlink(&moved_json, store_dir.join("design.json")).unwrap();
    let err_store_json = env.run_err(&["design", "show", "login-new"]);
    assert!(
        err_store_json.to_lowercase().contains("symlink"),
        "{err_store_json}"
    );
    fs::remove_file(store_dir.join("design.json")).unwrap();
    fs::rename(&moved_json, store_dir.join("design.json")).unwrap();

    // Symlink in the store: artboard replaced by symlink
    let moved_ab = env.root.path().join("moved-01.html");
    let listed = store_dir.join("artboards/01-split.1.html");
    fs::rename(&listed, &moved_ab).unwrap();
    symlink(&moved_ab, &listed).unwrap();
    let err_store_ab = env.run_err(&[
        "design",
        "publish",
        "login-new",
        real_work.to_str().unwrap(),
    ]);
    assert!(
        err_store_ab.to_lowercase().contains("symlink"),
        "{err_store_ab}"
    );
    fs::remove_file(&listed).unwrap();
    fs::rename(&moved_ab, &listed).unwrap();

    // Symlink in the store: designs/<id> itself is a symlink
    let moved_store = env.root.path().join("moved-store");
    fs::rename(&store_dir, &moved_store).unwrap();
    symlink(&moved_store, &store_dir).unwrap();
    // Never followed: the design is named in a warning and left out.
    let out = env.run(&["design", "ls"]);
    let warned = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{warned}");
    assert!(
        warned.contains("login-new") && warned.contains("symlink"),
        "{warned}"
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("atlas-api"));
}

#[test]
fn test_wait_before_after_two_in_a_row_any_active_and_timeout() {
    let env = TestEnv::new();
    env.run_ok(&[
        "design",
        "new",
        "login-new",
        "--project",
        "atlas-api",
        "--brief",
        "Wait tests",
    ]);
    let work = env.root.path().join("work");
    sample_three(&work);
    env.run_ok(&["design", "publish", "login-new", work.to_str().unwrap()]);

    // Timeout returns exit code 3
    let start = Instant::now();
    let timeout_out = env.run(&["design", "wait", "login-new", "--timeout", "0.15"]);
    assert_eq!(timeout_out.status.code(), Some(3));
    assert!(start.elapsed() >= Duration::from_millis(100));

    // 1. Wait starts AFTER answer already arrived
    env.run_ok(&["design", "choose", "login-new", "01-split.html"]);
    let after: Value = serde_json::from_str(&env.run_ok(&[
        "design",
        "wait",
        "login-new",
        "--timeout",
        "2",
        "--json",
    ]))
    .unwrap();
    assert_eq!(after[0]["answers"].as_array().unwrap().len(), 1);
    assert_eq!(after[0]["answers"][0]["n"], 1);

    // 2. Wait is ALREADY waiting when answer arrives (with no ID = any active design)
    let child = env
        .cmd(&["design", "wait", "--timeout", "5", "--json"], None)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    thread::sleep(Duration::from_millis(120));
    let paths = env.paths();
    record_feedback(
        &paths,
        "login-new",
        FeedbackKind::Change,
        Some("02-compact.html"),
        "Make the header tighter",
        Some(FeedbackPoint { x: 42.5, y: 18.0 }),
    )
    .unwrap();

    let live_out = child.wait_with_output().unwrap();
    assert!(
        live_out.status.success(),
        "wait failed: {}",
        String::from_utf8_lossy(&live_out.stderr)
    );
    let live: Value = serde_json::from_slice(&live_out.stdout).unwrap();
    assert_eq!(live[0]["id"], "login-new");
    assert_eq!(live[0]["answers"].as_array().unwrap().len(), 1);
    assert_eq!(live[0]["answers"][0]["n"], 2);
    assert_eq!(live[0]["answers"][0]["text"], "Make the header tighter");
    assert_eq!(live[0]["answers"][0]["x"], 42.5);
    assert_eq!(live[0]["answers"][0]["y"], 18.0);

    // 3. Two answers in a row: both printed and marked read, then next wait times out
    record_feedback(
        &paths,
        "login-new",
        FeedbackKind::Change,
        Some("02-compact.html"),
        "First comment",
        None,
    )
    .unwrap();
    record_feedback(
        &paths,
        "login-new",
        FeedbackKind::Choose,
        Some("03-minimal.html"),
        "Actually prefer minimal",
        None,
    )
    .unwrap();

    let two: Value = serde_json::from_str(&env.run_ok(&[
        "design",
        "wait",
        "login-new",
        "--timeout",
        "2",
        "--json",
    ]))
    .unwrap();
    let answers = two[0]["answers"].as_array().unwrap();
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0]["n"], 3);
    assert_eq!(answers[0]["text"], "First comment");
    assert_eq!(answers[1]["n"], 4);
    assert_eq!(answers[1]["kind"], "choose");
    assert_eq!(answers[1]["file"], "03-minimal.html");

    // Nothing left unread now
    let empty_wait = env.run(&["design", "wait", "login-new", "--timeout", "0.1"]);
    assert_eq!(empty_wait.status.code(), Some(3));

    // 4. Two answers sequentially across two waits: neither lost nor duplicated
    record_feedback(
        &paths,
        "login-new",
        FeedbackKind::Change,
        Some("01-split.html"),
        "Sequential one",
        None,
    )
    .unwrap();
    let seq1: Value = serde_json::from_str(&env.run_ok(&[
        "design",
        "wait",
        "login-new",
        "--timeout",
        "2",
        "--json",
    ]))
    .unwrap();
    assert_eq!(seq1[0]["answers"].as_array().unwrap().len(), 1);
    assert_eq!(seq1[0]["answers"][0]["n"], 5);

    record_feedback(
        &paths,
        "login-new",
        FeedbackKind::Change,
        Some("01-split.html"),
        "Sequential two",
        None,
    )
    .unwrap();
    let seq2: Value = serde_json::from_str(&env.run_ok(&[
        "design",
        "wait",
        "login-new",
        "--timeout",
        "2",
        "--json",
    ]))
    .unwrap();
    assert_eq!(seq2[0]["answers"].as_array().unwrap().len(), 1);
    assert_eq!(seq2[0]["answers"][0]["n"], 6);
}

#[test]
fn test_record_feedback_public_api_validation() {
    let env = TestEnv::new();
    env.run_ok(&[
        "design",
        "new",
        "login-new",
        "--project",
        "atlas-api",
        "--brief",
        "Feedback validation",
    ]);
    let work = env.root.path().join("work");
    sample_three(&work);
    env.run_ok(&["design", "publish", "login-new", work.to_str().unwrap()]);

    let paths = env.paths();

    // Unknown ID
    assert!(
        record_feedback(
            &paths,
            "missing-id",
            FeedbackKind::Choose,
            Some("01-split.html"),
            "",
            None
        )
        .is_err()
    );

    // Traversal in ID or file
    assert!(
        record_feedback(
            &paths,
            "../bad",
            FeedbackKind::Choose,
            Some("01-split.html"),
            "",
            None
        )
        .is_err()
    );
    assert!(
        record_feedback(
            &paths,
            "login-new",
            FeedbackKind::Change,
            Some("../01-split.html"),
            "nope",
            None
        )
        .is_err()
    );

    // Unknown file
    assert!(
        record_feedback(
            &paths,
            "login-new",
            FeedbackKind::Choose,
            Some("99-unknown.html"),
            "",
            None
        )
        .is_err()
    );

    // Text over 2000 characters
    let too_long = "x".repeat(2001);
    assert!(
        record_feedback(
            &paths,
            "login-new",
            FeedbackKind::Change,
            Some("01-split.html"),
            &too_long,
            None
        )
        .is_err()
    );

    // Exactly 2000 characters is allowed
    let exact_2000 = "x".repeat(2000);
    let ok_2000 = record_feedback(
        &paths,
        "login-new",
        FeedbackKind::Change,
        Some("01-split.html"),
        &exact_2000,
        Some(FeedbackPoint { x: 0.0, y: 100.0 }),
    )
    .unwrap();
    assert_eq!(ok_2000.n, 1);
    assert_eq!(ok_2000.x, Some(0.0));
    assert_eq!(ok_2000.y, Some(100.0));

    // Control characters other than newline rejected (including lone CR)
    for bad_text in ["hello\x00world", "ansi\x1b[31mred", "lone\rcr", "tab\there"] {
        assert!(
            record_feedback(
                &paths,
                "login-new",
                FeedbackKind::Change,
                Some("01-split.html"),
                bad_text,
                None
            )
            .is_err(),
            "expected control char rejection for {bad_text:?}"
        );
    }

    // Multiline text with LF and CRLF is allowed; CRLF is normalized to LF and continuation lines
    // are indented in both `show` and `wait` so nobody can spoof another answer
    let spoof_wait = "login-new (atlas-api) #99 2026-12-26T00:00:00Z choose 01-split.html";
    let spoof_show = "#99 2026-12-26T00:00:00Z choose 01-split.html";
    let multi_input = format!("First line\r\nSecond line\n{spoof_wait}\r\n{spoof_show}");
    let multi_entry = record_feedback(
        &paths,
        "login-new",
        FeedbackKind::Change,
        Some("02-compact.html"),
        &multi_input,
        Some(FeedbackPoint { x: 25.0, y: 75.0 }),
    )
    .unwrap();
    assert!(!multi_entry.text.contains('\r'));
    assert_eq!(
        multi_entry.text,
        format!("First line\nSecond line\n{spoof_wait}\n{spoof_show}")
    );

    // Two answers, however many lines the text has
    let raw = fs::read(env.config_dir.join("designs/login-new/design.json")).unwrap();
    let raw: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(raw["answers"].as_array().unwrap().len(), 2);

    // `show` indents continuation lines deeper than answer headers (`    ` vs `  #`)
    let show_txt = env.run_ok(&["design", "show", "login-new"]);
    assert!(
        show_txt.contains(&format!("    {spoof_show}")),
        "expected indented continuation line in show:\n{show_txt}"
    );
    assert!(
        !show_txt.lines().any(|l| l == format!("  {spoof_show}")),
        "continuation line must not look like a real answer header in show:\n{show_txt}"
    );

    // `wait` indents continuation lines (`  `) so none starts at column 0 like a real answer
    let wait_txt = env.run_ok(&["design", "wait", "login-new", "--timeout", "2"]);
    assert!(
        wait_txt.contains(&format!("  {spoof_wait}")),
        "expected indented continuation line in wait:\n{wait_txt}"
    );
    assert!(
        !wait_txt.lines().any(|l| l == spoof_wait),
        "continuation line must not start at column 0 in wait:\n{wait_txt}"
    );

    // CRLF normalization counts against the 2000-character limit after normalization
    let crlf_2000 = format!("{}\r\n", "a".repeat(1999));
    assert_eq!(crlf_2000.chars().count(), 2001);
    let ok_crlf = record_feedback(
        &paths,
        "login-new",
        FeedbackKind::Change,
        Some("01-split.html"),
        &crlf_2000,
        None,
    )
    .unwrap();
    assert_eq!(ok_crlf.text.chars().count(), 2000);
    assert!(
        record_feedback(
            &paths,
            "login-new",
            FeedbackKind::Change,
            Some("01-split.html"),
            &format!("{}\r\n", "a".repeat(2000)),
            None,
        )
        .is_err()
    );

    // Out-of-range or non-finite point rejected
    for (x, y) in [
        (-0.1, 50.0),
        (50.0, 100.1),
        (f64::NAN, 10.0),
        (10.0, f64::INFINITY),
    ] {
        assert!(
            record_feedback(
                &paths,
                "login-new",
                FeedbackKind::Change,
                Some("01-split.html"),
                "pin",
                Some(FeedbackPoint { x, y })
            )
            .is_err(),
            "expected point rejection for ({x}, {y})"
        );
    }

    // Done feedback works without file
    let done_fb = record_feedback(
        &paths,
        "login-new",
        FeedbackKind::Done,
        None,
        "All set",
        None,
    )
    .unwrap();
    assert_eq!(done_fb.kind, FeedbackKind::Done);
    assert_eq!(done_fb.file, None);
}

#[test]
fn test_two_concurrent_publishes_serialize_cleanly() {
    let env = TestEnv::new();
    env.run_ok(&[
        "design",
        "new",
        "race-test",
        "--project",
        "atlas-api",
        "--brief",
        "Concurrent publish test",
    ]);
    let base = env.root.path().join("base");
    sample_three(&base);
    env.run_ok(&["design", "publish", "race-test", base.to_str().unwrap()]);
    env.run_ok(&["design", "change", "race-test", "02-compact.html"]);

    let dir_a = env.root.path().join("pub-a");
    let dir_b = env.root.path().join("pub-b");
    sample_three(&dir_a);
    sample_three(&dir_b);
    fs::write(
        dir_a.join("02-compact.html"),
        "<!doctype html><html><body><h1>Version A</h1></body></html>",
    )
    .unwrap();
    fs::write(
        dir_b.join("02-compact.html"),
        "<!doctype html><html><body><h1>Version B</h1></body></html>",
    )
    .unwrap();

    let c1 = env
        .cmd(
            &["design", "publish", "race-test", dir_a.to_str().unwrap()],
            None,
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let c2 = env
        .cmd(
            &["design", "publish", "race-test", dir_b.to_str().unwrap()],
            None,
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let o1 = c1.wait_with_output().unwrap();
    let o2 = c2.wait_with_output().unwrap();

    // Exactly one wins the single open change slot; the second waits on the lock,
    // sees 02-compact.html is no longer open_for_change, and refuses cleanly.
    assert_ne!(
        o1.status.success(),
        o2.status.success(),
        "expected exactly one winner:\n1: {:?} {}\n2: {:?} {}",
        o1.status.code(),
        String::from_utf8_lossy(&o1.stderr),
        o2.status.code(),
        String::from_utf8_lossy(&o2.stderr),
    );

    // Store is valid JSON with version 2 and consistent content
    let shown: Value =
        serde_json::from_str(&env.run_ok(&["design", "show", "race-test", "--json"])).unwrap();
    assert_eq!(shown["design"]["artboards"][1]["version"], 2);
    assert_eq!(
        shown["design"]["open_for_change"].as_array().unwrap().len(),
        0
    );
    let content = stored(&env, "race-test", "02-compact.html", Which::Current);
    assert!(
        content.contains("Version A") || content.contains("Version B"),
        "{content}"
    );
}

#[test]
fn test_add_limits_chosen_preservation_and_undo_without_previous() {
    let env = TestEnv::new();
    env.run_ok(&[
        "design",
        "new",
        "edge-cases",
        "--project",
        "paper-trail",
        "--brief",
        "Edge cases",
    ]);
    let work = env.root.path().join("work");
    sample_three(&work);
    env.run_ok(&["design", "publish", "edge-cases", work.to_str().unwrap()]);

    // undo without .previous/ refuses
    let err_undo = env.run_err(&["design", "undo", "edge-cases", "01-split.html"]);
    assert!(err_undo.contains("no previous"), "{err_undo}");

    // choose 01-split.html, change only 02-compact.html -> chosen stays 01-split.html
    env.run_ok(&["design", "choose", "edge-cases", "01-split.html"]);
    env.run_ok(&["design", "change", "edge-cases", "02-compact.html"]);
    fs::write(
        work.join("02-compact.html"),
        "<!doctype html><html><body><h1>Compact updated</h1></body></html>",
    )
    .unwrap();
    env.run_ok(&["design", "publish", "edge-cases", work.to_str().unwrap()]);
    let shown: Value =
        serde_json::from_str(&env.run_ok(&["design", "show", "edge-cases", "--json"])).unwrap();
    assert_eq!(shown["design"]["chosen"], "01-split.html");

    // --add allows at most ONE new artboard (two new artboards refused)
    env.run_ok(&["design", "change", "edge-cases", "--add"]);
    fs::write(work.join("04-d.html"), "<html><body>D</body></html>").unwrap();
    fs::write(work.join("05-e.html"), "<html><body>E</body></html>").unwrap();
    let mut ab: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(work.join("artboards.json")).unwrap()).unwrap();
    ab.push(json!({"file":"04-d.html","title":"D","width":800,"height":600,"tradeoff":"t"}));
    ab.push(json!({"file":"05-e.html","title":"E","width":800,"height":600,"tradeoff":"t"}));
    fs::write(
        work.join("artboards.json"),
        serde_json::to_string_pretty(&ab).unwrap(),
    )
    .unwrap();
    let err_two_new = env.run_err(&["design", "publish", "edge-cases", work.to_str().unwrap()]);
    assert!(err_two_new.contains("at most one"), "{err_two_new}");
}

/// A design with two artboards, the first one changed once.
fn changed_design(env: &TestEnv) -> Paths {
    env.run_ok(&[
        "design",
        "new",
        "login-new",
        "--project",
        "atlas-api",
        "--brief",
        "Login",
    ]);
    let dir = env.root.path().join("work");
    let first = [
        ("01-a.html", "A", 800, 600, "a", "<p>a1</p>"),
        ("02-b.html", "B", 800, 600, "b", "<p>b1</p>"),
    ];
    write_valid_work_dir(&dir, &first);
    env.run_ok(&["design", "publish", "login-new", dir.to_str().unwrap()]);
    env.run_ok(&["design", "change", "login-new", "01-a.html"]);
    fs::write(dir.join("01-a.html"), "<p>a2</p>").unwrap();
    env.run_ok(&["design", "publish", "login-new", dir.to_str().unwrap()]);
    env.paths()
}

fn act(paths: &Paths, action: &UserAction) -> Result<FeedbackEntry, ActionError> {
    user_action(paths, "login-new", action, Duration::from_secs(2))
}

#[test]
fn test_user_actions_change_the_design_and_leave_answers_for_central() {
    let env = TestEnv::new();
    let paths = changed_design(&env);
    let a = "01-a.html".to_string();

    act(&paths, &UserAction::Choose { file: a.clone() }).unwrap();
    assert_eq!(
        show_design(&paths, "login-new").unwrap().design.chosen,
        Some(a.clone())
    );
    act(&paths, &UserAction::Unchoose).unwrap();
    let asked = act(
        &paths,
        &UserAction::Change {
            file: Some(a.clone()),
            text: "Tighter".to_string(),
            point: Some(FeedbackPoint { x: 10.0, y: 20.0 }),
        },
    )
    .unwrap();
    assert_eq!(asked.version, Some(2));
    act(&paths, &UserAction::Choose { file: a.clone() }).unwrap();
    let undone = act(&paths, &UserAction::Undo { file: a.clone() }).unwrap();
    assert_eq!(undone.kind, FeedbackKind::Undo);

    let shown = show_design(&paths, "login-new").unwrap();
    assert_eq!(
        shown.design.chosen, None,
        "an undo of the chosen one clears the choice"
    );
    assert_eq!(shown.design.artboards[0].version, 3);
    let (bytes, version) = read_artboard(&paths, "login-new", &a, Which::Current).unwrap();
    assert_eq!((bytes.as_slice(), version), (&b"<p>a1</p>"[..], 3));
    let (bytes, _) = read_artboard(&paths, "login-new", &a, Which::Previous).unwrap();
    assert_eq!(bytes, b"<p>a2</p>");

    act(&paths, &UserAction::End).unwrap();
    assert!(!show_design(&paths, "login-new").unwrap().design.active);
    // The last answer reaches a `wait` without IDs, although the design is finished.
    let out = env.run_ok(&["design", "wait", "--timeout", "2"]);
    for kind in ["choose", "unchoose", "change", "undo", "done"] {
        assert!(out.contains(kind), "missing {kind} in {out}");
    }
}

#[test]
fn test_user_actions_and_reads_refuse_what_they_must() {
    let env = TestEnv::new();
    let paths = changed_design(&env);
    let file = |f: &str| f.to_string();

    assert!(matches!(
        user_action(&paths, "nobody", &UserAction::Unchoose, Duration::ZERO),
        Err(ActionError::NoDesign)
    ));
    assert!(matches!(
        act(
            &paths,
            &UserAction::Choose {
                file: file("09-z.html")
            }
        ),
        Err(ActionError::NoArtboard)
    ));
    assert!(matches!(
        act(
            &paths,
            &UserAction::Undo {
                file: file("02-b.html")
            }
        ),
        Err(ActionError::NoPrevious)
    ));
    let long = UserAction::Change {
        file: None,
        text: "a".repeat(2001),
        point: None,
    };
    assert!(matches!(act(&paths, &long), Err(ActionError::Invalid(_))));
    let empty = UserAction::Change {
        file: None,
        text: "  ".to_string(),
        point: None,
    };
    assert!(matches!(act(&paths, &empty), Err(ActionError::Invalid(_))));
    assert!(show_design(&paths, "login-new").unwrap().answers.is_empty());

    for (id, name, which) in [
        ("nobody", "01-a.html", Which::Current),
        ("login-new", "09-z.html", Which::Current),
        ("login-new", "../01-a.html", Which::Current),
        ("login-new", "design.json", Which::Current),
        ("login-new", "02-b.html", Which::Previous),
    ] {
        assert!(
            read_artboard(&paths, id, name, which).is_err(),
            "{id} {name}"
        );
    }
    // Never through a link.
    let listed = paths
        .design_dir("login-new")
        .unwrap()
        .join("artboards/02-b.1.html");
    fs::remove_file(&listed).unwrap();
    symlink(env.root.path().join("work/02-b.html"), &listed).unwrap();
    assert!(read_artboard(&paths, "login-new", "02-b.html", Which::Current).is_err());

    env.run_ok(&["design", "done", "login-new"]);
    assert!(read_artboard(&paths, "login-new", "01-a.html", Which::Current).is_err());
}

/// A design with one published artboard.
fn one_board(env: &TestEnv, id: &str) -> PathBuf {
    env.run_ok(&[
        "design",
        "new",
        id,
        "--project",
        "atlas-api",
        "--brief",
        "One",
    ]);
    let work = env.root.path().join(format!("work-{id}"));
    write_valid_work_dir(&work, &[("01-a.html", "A", 800, 600, "a", "<p>a1</p>")]);
    env.run_ok(&["design", "publish", id, work.to_str().unwrap()]);
    work
}

fn show_json(env: &TestEnv, id: &str) -> Value {
    serde_json::from_str(&env.run_ok(&["design", "show", id, "--json"])).unwrap()
}

/// Holds the lock of a design, as a command that is using it does.
fn hold_design(env: &TestEnv, id: &str) -> fs::File {
    let file = fs::File::options()
        .write(true)
        .open(env.data_dir.join(format!("locks/design.{id}.lock")))
        .unwrap();
    file.lock().unwrap();
    file
}

#[test]
fn test_checkout_stays_out_of_the_brain_and_the_data_folder() {
    let env = TestEnv::new();
    env.register_run_terminal("t10", "designer-a", "worker");
    one_board(&env, "a");
    one_board(&env, "b");
    env.run_ok(&["design", "assign", "a", "designer-a"]);
    let own = env.data_dir.join("runs/designer-a/tmp");
    let other = env.data_dir.join("runs/designer-b/tmp");
    fs::create_dir_all(&own).unwrap();
    fs::create_dir_all(&other).unwrap();

    for target in [
        env.config_dir.join("designs/b/.previous"),
        env.config_dir.join("designs/junk"),
        env.config_dir.join("learnings"),
        env.data_dir.join("locks/out"),
        other.join("out"),
        own.join("../../designer-b/out"),
    ] {
        let err = env.run_as_err(
            "t10",
            &["design", "checkout", "a", target.to_str().unwrap()],
        );
        assert!(err.contains("inside"), "{target:?}: {err}");
        assert!(!target.exists(), "{target:?}");
    }
    // Central has no run folder of its own
    let err = env.run_err(&["design", "checkout", "a", other.to_str().unwrap()]);
    assert!(err.contains("inside"), "{err}");

    env.run_as_ok(
        "t10",
        &["design", "checkout", "a", own.join("v1").to_str().unwrap()],
    );
    env.run_as_ok(
        "t10",
        &["design", "publish", "a", own.join("v1").to_str().unwrap()],
    );
    let err = env.run_as_err(
        "t10",
        &[
            "design",
            "publish",
            "a",
            env.config_dir.join("designs/b").to_str().unwrap(),
        ],
    );
    assert!(err.contains("inside"), "{err}");
}

#[test]
fn test_checkout_and_publish_follow_no_link_in_the_way() {
    let env = TestEnv::new();
    let work = one_board(&env, "a");
    let outside = env.root.path().join("outside");
    fs::create_dir_all(outside.join("sub")).unwrap();
    let link = env.root.path().join("link");
    symlink(&outside, &link).unwrap();
    let empty = env.root.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let to_empty = env.root.path().join("to-empty");
    symlink(&empty, &to_empty).unwrap();

    for target in [
        format!("{}/", to_empty.display()),
        format!("{}/sub", link.display()),
        format!("{}/new", link.display()),
    ] {
        let err = env.run_err(&["design", "checkout", "a", &target]);
        assert!(err.contains("symlink"), "{target}: {err}");
    }
    assert!(!empty.join("artboards.json").exists());
    assert!(!outside.join("sub/artboards.json").exists());
    assert!(!outside.join("new").exists());

    let parent = env.root.path().join("to-root");
    symlink(env.root.path(), &parent).unwrap();
    let through = parent.join(work.file_name().unwrap());
    for source in [
        through.display().to_string(),
        format!("{}/", through.display()),
    ] {
        let err = env.run_err(&["design", "publish", "a", &source]);
        assert!(err.contains("symlink"), "{source}: {err}");
    }
}

#[test]
fn test_one_damaged_design_does_not_stop_the_others() {
    let env = TestEnv::new();
    one_board(&env, "a");
    one_board(&env, "broken");
    env.run_ok(&["design", "choose", "a", "01-a.html"]);
    fs::write(env.config_dir.join("designs/broken/design.json"), "{").unwrap();

    let out = env.run(&["design", "ls", "--json"]);
    let warned = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{warned}");
    assert!(warned.contains("broken"), "{warned}");
    let list: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], "a");

    for args in [
        &["design", "wait", "--timeout", "2"][..],
        &["design", "wait", "a", "broken", "--timeout", "2"][..],
    ] {
        let out = env.run(args);
        let warned = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{warned}");
        assert_eq!(warned.matches("warning").count(), 1, "{warned}");
        assert!(warned.contains("broken"), "{warned}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("choose"));
        env.run_ok(&["design", "choose", "a", "01-a.html"]);
    }
    // Nor does a link in the place of a design
    let designs = env.config_dir.join("designs");
    symlink(designs.join("a"), designs.join("linked")).unwrap();
    let out = env.run(&["design", "wait", "a", "linked", "--timeout", "2"]);
    let warned = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{warned}");
    assert!(warned.contains("linked"), "{warned}");

    let err = env.run_err(&["design", "wait", "broken", "--timeout", "2"]);
    assert!(err.contains("broken"), "{err}");
}

#[test]
fn test_a_folder_without_design_json_is_no_design() {
    let env = TestEnv::new();
    one_board(&env, "a");
    // What a killed `new` leaves
    let left = env.config_dir.join("designs/c");
    fs::create_dir(&left).unwrap();
    fs::write(left.join(".design.json.tmp"), "{").unwrap();

    let out = env.run(&["design", "ls"]);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    let err = env.run_err(&["design", "show", "c"]);
    assert!(err.contains("does not exist"), "{err}");
    env.run_ok(&[
        "design",
        "new",
        "c",
        "--project",
        "atlas-api",
        "--brief",
        "Again",
    ]);
    assert_eq!(show_json(&env, "c")["design"]["brief"], "Again");
}

#[test]
fn test_wait_keeps_unread_what_it_could_not_print() {
    let env = TestEnv::new();
    one_board(&env, "a");
    env.run_ok(&["design", "choose", "a", "01-a.html"]);

    // A full disk
    let status = env
        .cmd(&["design", "wait", "a", "--timeout", "1"], None)
        .stdout(fs::File::options().write(true).open("/dev/full").unwrap())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert_eq!(status.status.code(), Some(1), "{status:?}");
    assert_eq!(show_json(&env, "a")["waiting"], 1);

    // A reader that went away
    let mut child = env
        .cmd(&["design", "wait", "a", "--timeout", "1", "--json"], None)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert_eq!(show_json(&env, "a")["waiting"], 1);

    assert!(
        env.run_ok(&["design", "wait", "a", "--timeout", "1"])
            .contains("choose")
    );
    assert_eq!(show_json(&env, "a")["waiting"], 0);
}

#[test]
fn test_wait_timeout_limits_the_wait_for_a_lock_and_loses_nothing() {
    let env = TestEnv::new();
    one_board(&env, "a");
    one_board(&env, "b");
    env.run_ok(&["design", "choose", "a", "01-a.html"]);
    env.run_ok(&["design", "choose", "b", "01-a.html"]);

    let held = hold_design(&env, "b");
    // Kills the child if the lock stops it, so that the test ends
    let wait = |id: &[&str]| {
        let mut args = vec!["design", "wait"];
        args.extend(id);
        args.extend(["--timeout", "0.3"]);
        let mut child = env
            .cmd(&args, None)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(5) {
                child.kill().unwrap();
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        child.wait_with_output().unwrap()
    };

    let alone = wait(&["b"]);
    assert_eq!(alone.status.code(), Some(3), "{alone:?}");
    let both = wait(&["a", "b"]);
    assert_eq!(both.status.code(), Some(0), "{both:?}");
    let said = String::from_utf8_lossy(&both.stdout);
    assert!(said.starts_with("a ") && !said.contains("\nb "), "{said}");

    drop(held);
    let rest = env.run_ok(&["design", "wait", "a", "b", "--timeout", "1"]);
    assert!(rest.starts_with("b "), "{rest}");
}

#[test]
fn test_undo_brings_back_the_title_size_and_tradeoff() {
    let env = TestEnv::new();
    let work = one_board(&env, "a");
    env.run_ok(&["design", "change", "a", "01-a.html"]);
    write_valid_work_dir(
        &work,
        &[("01-a.html", "NEWTITLE", 3000, 600, "new", "<p>a2</p>")],
    );
    env.run_ok(&["design", "publish", "a", work.to_str().unwrap()]);

    let meta = || {
        let board = show_json(&env, "a")["design"]["artboards"][0].clone();
        json!([board["title"], board["width"], board["tradeoff"]])
    };
    env.run_ok(&["design", "undo", "a", "01-a.html"]);
    assert_eq!(meta(), json!(["A", 800, "a"]));
    env.run_ok(&["design", "undo", "a", "01-a.html"]);
    assert_eq!(meta(), json!(["NEWTITLE", 3000, "new"]));
}

#[test]
fn test_add_is_for_the_next_publish_that_changes_something() {
    let env = TestEnv::new();
    let work = one_board(&env, "a");
    env.run_ok(&["design", "change", "a", "01-a.html", "--add"]);
    // Nothing to publish: still allowed
    env.run_ok(&["design", "publish", "a", work.to_str().unwrap()]);
    assert_eq!(show_json(&env, "a")["design"]["allow_add"], true);

    fs::write(work.join("01-a.html"), "<p>a2</p>").unwrap();
    env.run_ok(&["design", "publish", "a", work.to_str().unwrap()]);
    assert_eq!(show_json(&env, "a")["design"]["allow_add"], false);

    write_valid_work_dir(
        &work,
        &[
            ("01-a.html", "A", 800, 600, "a", "<p>a2</p>"),
            ("02-b.html", "B", 800, 600, "b", "<p>b</p>"),
        ],
    );
    let err = env.run_err(&["design", "publish", "a", work.to_str().unwrap()]);
    assert!(err.contains("02-b.html"), "{err}");
}

#[test]
fn test_the_chosen_artboard_can_be_read_after_the_design_is_done() {
    let env = TestEnv::new();
    one_board(&env, "a");
    let paths = env.paths();
    let err = read_chosen(&paths, "a").unwrap_err().to_string();
    assert!(err.contains("design choose a"), "{err}");

    env.run_ok(&["design", "choose", "a", "01-a.html"]);
    env.run_ok(&["design", "done", "a"]);
    let chosen = read_chosen(&paths, "a").unwrap();
    assert_eq!(chosen.file, "01-a.html");
    assert_eq!(
        (chosen.title.as_str(), chosen.tradeoff.as_str()),
        ("A", "a")
    );
    assert_eq!((chosen.width, chosen.height, chosen.version), (800, 600, 1));
    assert_eq!(chosen.bytes, b"<p>a1</p>");

    let listed = env.config_dir.join("designs/a/artboards/01-a.1.html");
    fs::remove_file(&listed).unwrap();
    symlink(env.root.path().join("work-a/01-a.html"), &listed).unwrap();
    assert!(read_chosen(&paths, "a").is_err());
}

// ---------------------------------------------------------------------------------------------
// design capture

/// A stand-in for chromium: notes how it was called and what it was asked to open, and writes the
/// screenshot. With `STUB_HANG` it leaves a child behind and never ends.
const STUB_CHROMIUM: &str = r#"#!/usr/bin/env node
const fs = require('fs');
const { spawn } = require('child_process');
const dir = process.env.STUB_DIR;
const args = process.argv.slice(2);
fs.writeFileSync(`${dir}/chromium-args.json`, JSON.stringify(args));
const pipe = args.includes('--remote-debugging-pipe');
if (!pipe) fs.copyFileSync(args[args.length - 1], `${dir}/chromium-opened.html`);
if (process.env.STUB_HANG) {
  const child = spawn('sleep', ['60'], { stdio: 'ignore' });
  fs.writeFileSync(`${dir}/chromium-child.pid`, String(child.pid));
  setInterval(() => {}, 1000);
} else if (pipe) {
  // The protocol of DevTools on fd 3 and 4, one JSON message before each NUL byte.
  const send = (m) => fs.writeSync(4, JSON.stringify(m) + '\0');
  const seen = [];
  let buf = '', y = 0;
  new (require('net').Socket)({ fd: 3, readable: true, writable: false }).on('data', (d) => {
    buf += d;
    let at;
    while ((at = buf.indexOf('\0')) >= 0) {
      const m = JSON.parse(buf.slice(0, at));
      buf = buf.slice(at + 1);
      seen.push(m);
      fs.writeFileSync(`${dir}/chromium-cdp.json`, JSON.stringify(seen));
      let result = {};
      if (m.method === 'Target.createTarget') result = { targetId: 't' };
      if (m.method === 'Target.attachToTarget') result = { sessionId: 's' };
      if (m.method === 'Page.navigate') fs.copyFileSync(new URL(m.params.url), `${dir}/chromium-opened.html`);
      if (m.method === 'Runtime.evaluate') y = m.params.expression;
      if (m.method === 'Page.captureScreenshot') result = { data: Buffer.from(`PNG ${y}`).toString('base64') };
      send({ id: m.id, result });
      if (m.method === 'Page.navigate') send({ method: 'Page.loadEventFired', params: {}, sessionId: 's' });
    }
  });
} else {
  const shot = args.find((a) => a.startsWith('--screenshot=')).slice('--screenshot='.length);
  fs.writeFileSync(shot, 'PNG-BYTES');
}
"#;

fn stub_chromium() -> PathBuf {
    static BIN: std::sync::OnceLock<(TempDir, PathBuf)> = std::sync::OnceLock::new();
    let (_, path) = BIN.get_or_init(|| {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("chromium");
        fs::write(&path, STUB_CHROMIUM).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        (dir, path)
    });
    path.clone()
}

/// A design `shot` with its designer `des`, and a work folder in that run.
fn capture_setup(env: &TestEnv) -> PathBuf {
    env.run_ok(&[
        "design",
        "new",
        "shot",
        "--project",
        "atlas-api",
        "--brief",
        "b",
    ]);
    env.run_ok(&["design", "assign", "shot", "des"]);
    env.register_run_terminal("t9", "des", "designer");
    let dir = env.data_dir.join("runs/des/tmp/v1");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("01-a.html"), "<p>hello</p>").unwrap();
    fs::write(
        dir.join("artboards.json"),
        r#"[{"file":"01-a.html","title":"A","width":640,"height":360,"tradeoff":"t"}]"#,
    )
    .unwrap();
    dir
}

fn capture(env: &TestEnv, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut all = vec!["design", "capture"];
    all.extend_from_slice(args);
    let mut cmd = env.cmd(&all, Some("t9"));
    cmd.env("VESAPA_GALAXY_CHROMIUM_BIN", stub_chromium());
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.output().expect("run design capture")
}

#[test]
fn test_capture_scans_first_and_runs_chromium_at_the_size_without_network() {
    let env = TestEnv::new();
    let dir = capture_setup(&env);
    let at = dir.to_str().unwrap();
    // A link where the picture goes is replaced, never followed
    let elsewhere = env.root.path().join("precious");
    fs::write(&elsewhere, "precious").unwrap();
    symlink(&elsewhere, dir.join("01-a.png")).unwrap();

    let out = capture(&env, &["shot", at, "01-a.html"], &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(dir.join("01-a.png")).unwrap(), b"PNG-BYTES");
    assert!(dir.join("01-a.png").symlink_metadata().unwrap().is_file());
    assert_eq!(fs::read_to_string(&elsewhere).unwrap(), "precious");
    assert!(String::from_utf8_lossy(&out.stdout).contains("01-a.png"));

    let args: Vec<String> =
        serde_json::from_slice(&fs::read(env.stub_dir.join("chromium-args.json")).unwrap())
            .unwrap();
    for wanted in [
        "--headless",
        "--window-size=640,360",
        "--host-resolver-rules=MAP * ~NOTFOUND",
        "--proxy-server=127.0.0.1:9",
        "--proxy-bypass-list=<-loopback>",
    ] {
        assert!(args.iter().any(|a| a == wanted), "{wanted}: {args:?}");
    }
    let profile = args
        .iter()
        .find_map(|a| a.strip_prefix("--user-data-dir="))
        .expect("a profile of its own");
    assert!(!Path::new(profile).exists(), "profile left: {profile}");
    // What it opens is a copy of the very bytes that were checked
    assert_ne!(
        args.last().unwrap(),
        dir.join("01-a.html").to_str().unwrap()
    );
    assert_eq!(
        fs::read_to_string(env.stub_dir.join("chromium-opened.html")).unwrap(),
        "<p>hello</p>"
    );
    // The captures stay beside the files and do not stop a publish
    env.run_ok(&["design", "publish", "shot", at]);
}

#[test]
fn test_capture_refusals_never_start_chromium() {
    let env = TestEnv::new();
    let dir = capture_setup(&env);
    let at = dir.to_str().unwrap().to_string();
    let refused = |args: &[&str], envs: &[(&str, &str)], needle: &str| {
        let out = capture(&env, args, envs);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{args:?}");
        assert!(err.contains(needle), "{args:?}: {err}");
        assert!(
            !env.stub_dir.join("chromium-args.json").exists(),
            "{args:?}"
        );
        assert!(!dir.join("01-a.png").exists(), "{args:?}");
    };
    // A further option could name the program that says who is calling
    refused(
        &["shot", &at, "01-a.html", "--hc-bin", "/bin/true"],
        &[],
        "takes no options",
    );
    refused(&["shot", &at, "02-b.html"], &[], "artboards.json");
    refused(
        &["shot", &at, "../01-a.html"],
        &[],
        "invalid artboard filename",
    );
    let outside = env.root.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    refused(
        &["shot", outside.to_str().unwrap(), "01-a.html"],
        &[],
        "artboards.json",
    );
    let other = env.data_dir.join("runs/other/tmp");
    fs::create_dir_all(&other).unwrap();
    refused(
        &["shot", other.to_str().unwrap(), "01-a.html"],
        &[],
        "inside the data folder",
    );
    refused(
        &["shot", &at, "01-a.html"],
        &[("VESAPA_GALAXY_CHROMIUM_BIN", "/nowhere/chromium")],
        "chromium is not installed",
    );
    fs::write(dir.join("01-a.html"), "<script>fetch(1)</script>").unwrap();
    refused(&["shot", &at, "01-a.html"], &[], "<script");
    env.run_ok(&["design", "assign", "shot", "someone-else"]);
    refused(&["shot", &at, "01-a.html"], &[], "someone-else");
}

#[test]
fn test_capture_ends_a_chromium_that_does_not_end_and_its_group() {
    let env = TestEnv::new();
    let dir = capture_setup(&env);
    let started = Instant::now();
    let out = capture(
        &env,
        &["shot", dir.to_str().unwrap(), "01-a.html"],
        &[
            ("STUB_HANG", "1"),
            ("VESAPA_GALAXY_CAPTURE_TIMEOUT_MS", "1500"),
        ],
    );
    assert!(!out.status.success());
    assert!(started.elapsed() < Duration::from_secs(20));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("did not finish"), "{err}");
    let pid = fs::read_to_string(env.stub_dir.join("chromium-child.pid")).unwrap();
    // Gone, or a zombie that its new parent has not reaped yet
    let ended = || {
        fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| stat.contains(") Z "))
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ended() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(ended(), "the child {pid} of chromium is still running");
}

#[test]
fn test_capture_scroll_takes_one_picture_of_a_screen_at_each_point() {
    let env = TestEnv::new();
    let dir = capture_setup(&env);
    let at = dir.to_str().unwrap();

    let out = capture(
        &env,
        &["shot", at, "01-a.html", "--scroll", "0,50,100"],
        &[],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let printed = String::from_utf8_lossy(&out.stdout);
    for point in [0, 50, 100] {
        let name = format!("01-a.scroll-{point}.png");
        let picture = fs::read_to_string(dir.join(&name)).unwrap();
        assert!(picture.starts_with("PNG "), "{picture}");
        assert!(picture.contains(&format!("* {point} / 100")), "{picture}");
        assert!(printed.contains(&name), "{printed}");
    }
    assert!(!dir.join("01-a.png").exists());

    let args: Vec<String> =
        serde_json::from_slice(&fs::read(env.stub_dir.join("chromium-args.json")).unwrap())
            .unwrap();
    for wanted in [
        "--headless",
        "--remote-debugging-pipe",
        "--host-resolver-rules=MAP * ~NOTFOUND",
        "--proxy-server=127.0.0.1:9",
        "--proxy-bypass-list=<-loopback>",
    ] {
        assert!(args.iter().any(|a| a == wanted), "{wanted}: {args:?}");
    }
    assert!(!args.iter().any(|a| a.contains("remote-debugging-port")));
    let asked: Vec<Value> =
        serde_json::from_slice(&fs::read(env.stub_dir.join("chromium-cdp.json")).unwrap()).unwrap();
    let position = |method: &str| asked.iter().position(|m| m["method"] == method).unwrap();
    let call = |method: &str| &asked[position(method)]["params"];
    assert_eq!(call("Emulation.setScriptExecutionDisabled")["value"], true);
    assert!(position("Emulation.setScriptExecutionDisabled") < position("Page.navigate"));
    let screen = call("Emulation.setDeviceMetricsOverride");
    assert_eq!(
        (&screen["width"], &screen["height"]),
        (&640.into(), &900.into())
    );
    assert_eq!(
        fs::read_to_string(env.stub_dir.join("chromium-opened.html")).unwrap(),
        "<p>hello</p>"
    );
    // The pictures stay beside the files and do not stop a publish
    env.run_ok(&["design", "publish", "shot", at]);

    let out = capture(
        &env,
        &["shot", at, "01-a.html", "--scroll=25", "--screen", "2400"],
        &[],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let asked: Vec<Value> =
        serde_json::from_slice(&fs::read(env.stub_dir.join("chromium-cdp.json")).unwrap()).unwrap();
    let screen = asked
        .iter()
        .find(|m| m["method"] == "Emulation.setDeviceMetricsOverride")
        .unwrap();
    assert_eq!(screen["params"]["height"], 2400);
}

#[test]
fn test_capture_scroll_refusals_never_start_chromium_and_a_hang_ends() {
    let env = TestEnv::new();
    let dir = capture_setup(&env);
    let at = dir.to_str().unwrap().to_string();
    let base = ["shot", at.as_str(), "01-a.html"];
    for (more, needle) in [
        (&["--scroll", "101"][..], "101"),
        (&["--scroll", "half"], "half"),
        (&["--scroll", "0", "--screen", "3001"], "3001"),
        (&["--screen", "900"], "--scroll"),
        (
            &["--scroll", "0", "--hc-bin", "/bin/true"],
            "takes no options",
        ),
        (&["--scroll=--hc-bin", "/bin/true"], "invalid value"),
        (&["--hc-bin=/bin/true", "--scroll", "0"], "takes no options"),
    ] {
        let out = capture(&env, &[&base[..], more].concat(), &[]);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{more:?}");
        assert!(err.contains(needle), "{more:?}: {err}");
        assert!(
            !env.stub_dir.join("chromium-args.json").exists(),
            "{more:?}"
        );
    }

    let scrolled = [&base[..], &["--scroll", "0"]].concat();
    let out = capture(
        &env,
        &scrolled,
        &[("VESAPA_GALAXY_CHROMIUM_BIN", "/nowhere/chromium")],
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("chromium is not installed"), "{err}");

    let started = Instant::now();
    let out = capture(
        &env,
        &scrolled,
        &[
            ("STUB_HANG", "1"),
            ("VESAPA_GALAXY_CAPTURE_TIMEOUT_MS", "1500"),
        ],
    );
    assert!(!out.status.success());
    assert!(started.elapsed() < Duration::from_secs(20));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("did not finish"), "{err}");
    let pid = fs::read_to_string(env.stub_dir.join("chromium-child.pid")).unwrap();
    let ended = || {
        fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| stat.contains(") Z "))
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ended() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(ended(), "the child {pid} of chromium is still running");
}
