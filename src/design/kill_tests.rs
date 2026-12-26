//! A kill at every step of every change. The test binary runs one command as a child that
//! `store::kill_point` ends, and then looks at what it left.

use crate::design::tests::{central_hc, test_paths, write_dir};
use crate::design::{
    DesignFeedbackBatch, Which, assign_design, change_design, choose_design, done_design,
    new_design, open_design, publish_design, read_artboard, show_design, undo_design, wait_designs,
};
use crate::hc::HcClient;
use crate::paths::Paths;
use anyhow::Result;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const ID: &str = "login-new";
const OP_ENV: &str = "VESAPA_GALAXY_TEST_OP";
const ROOT_ENV: &str = "VESAPA_GALAXY_TEST_ROOT";
const HC_ENV: &str = "VESAPA_GALAXY_TEST_HC";
const KILL_ENV: &str = "VESAPA_GALAXY_TEST_KILL_AT";

fn a() -> Vec<String> {
    vec!["01-a.html".to_string()]
}

/// The design that `op` starts from.
fn setup(op: &str, tmp: &TempDir, hc: &HcClient) -> Paths {
    let paths = test_paths(tmp);
    if op == "new" {
        return paths;
    }
    new_design(&paths, hc, ID, "atlas-api", "Kills").unwrap();
    let first = [
        ("01-a.html", "A", "<p>a1</p>"),
        ("02-b.html", "B", "<p>b1</p>"),
    ];
    write_dir(&tmp.path().join("v1"), &first);
    if op == "publish-first" {
        return paths;
    }
    publish_design(&paths, hc, ID, &tmp.path().join("v1")).unwrap();
    change_design(&paths, hc, ID, &a(), false).unwrap();
    let second = [
        ("01-a.html", "A2", "<p>a2</p>"),
        ("02-b.html", "B", "<p>b1</p>"),
    ];
    write_dir(&tmp.path().join("v2"), &second);
    publish_design(&paths, hc, ID, &tmp.path().join("v2")).unwrap();
    choose_design(&paths, hc, ID, Some("01-a.html")).unwrap();
    // One more change of the first one and a new one, for the publish that is killed.
    let third = [
        ("01-a.html", "A3", "<p>a3</p>"),
        ("02-b.html", "B", "<p>b1</p>"),
        ("03-c.html", "C", "<p>c1</p>"),
    ];
    write_dir(&tmp.path().join("v3"), &third);
    if op == "publish" {
        change_design(&paths, hc, ID, &a(), true).unwrap();
    }
    paths
}

fn run(op: &str, root: &Path, paths: &Paths, hc: &HcClient) -> Result<()> {
    match op {
        "new" => new_design(paths, hc, ID, "atlas-api", "Kills").map(drop),
        "publish-first" => publish_design(paths, hc, ID, &root.join("v1")).map(drop),
        "publish" => publish_design(paths, hc, ID, &root.join("v3")).map(drop),
        "change" => change_design(paths, hc, ID, &a(), true).map(drop),
        "undo" => undo_design(paths, hc, ID, "01-a.html").map(drop),
        "choose" => choose_design(paths, hc, ID, Some("02-b.html")).map(drop),
        "done" => done_design(paths, hc, ID).map(drop),
        "wait" => wait_designs(
            paths,
            hc,
            &[],
            Some(2.0),
            |batches: &[DesignFeedbackBatch]| {
                fs::write(root.join("printed"), serde_json::to_vec(batches)?)?;
                Ok(())
            },
        )
        .map(drop),
        other => panic!("unknown op {other}"),
    }
}

/// What the commands tell about the design, without the times. It reopens a finished design to
/// read its artboards.
fn state(paths: &Paths, hc: &HcClient) -> Value {
    if !paths.design_dir(ID).unwrap().join("design.json").exists() {
        return Value::Null;
    }
    let shown = show_design(paths, ID).unwrap();
    let mut design = serde_json::to_value(&shown.design).unwrap();
    let mut answers = serde_json::to_value(&shown.answers).unwrap();
    design.as_object_mut().unwrap().remove("since");
    for board in design["artboards"].as_array_mut().unwrap() {
        board.as_object_mut().unwrap().remove("changed_at");
    }
    for answer in answers.as_array_mut().unwrap() {
        answer.as_object_mut().unwrap().remove("at");
    }
    if !shown.design.active {
        open_design(paths, hc, ID).unwrap();
    }
    let files: Vec<Value> = shown
        .design
        .artboards
        .iter()
        .map(|board| {
            let read = |which| {
                read_artboard(paths, ID, &board.file, which)
                    .ok()
                    .map(|(bytes, _)| String::from_utf8(bytes).unwrap())
            };
            let current = read(Which::Current).expect("the current version is there");
            json!([current, read(Which::Previous)])
        })
        .collect();
    json!({ "design": design, "answers": answers, "files": files })
}

/// Nothing under `artboards/` but the current and previous versions.
fn assert_no_leftovers(paths: &Paths) {
    let dir = paths.design_dir(ID).unwrap();
    let Ok(entries) = fs::read_dir(dir.join("artboards")) else {
        return;
    };
    let raw: Value = serde_json::from_slice(&fs::read(dir.join("design.json")).unwrap()).unwrap();
    let mut named = std::collections::BTreeSet::new();
    for board in raw["artboards"].as_array().unwrap() {
        let stem = board["file"].as_str().unwrap().trim_end_matches(".html");
        for which in ["current", "previous"] {
            if let Some(version) = board[which]["version"].as_u64() {
                named.insert(format!("{stem}.{version}.html"));
            }
        }
    }
    let found: std::collections::BTreeSet<String> = entries
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(found, named);
}

/// The next commands work, whatever the kill left.
fn carry_on(paths: &Paths, root: &Path, hc: &HcClient) {
    if show_design(paths, ID).is_err() {
        new_design(paths, hc, ID, "atlas-api", "Kills").unwrap();
    }
    open_design(paths, hc, ID).unwrap();
    assign_design(paths, hc, ID, "designer-a").unwrap();
    if show_design(paths, ID).unwrap().design.artboards.is_empty() {
        let first = [("01-a.html", "A", "<p>a9</p>")];
        write_dir(&root.join("next"), &first);
        publish_design(paths, hc, ID, &root.join("next")).unwrap();
    } else {
        change_design(paths, hc, ID, &a(), false).unwrap();
        undo_design(paths, hc, ID, "01-a.html").unwrap();
    }
    assert_no_leftovers(paths);
}

/// Kills `op` at each of its steps, and returns how many it has.
fn kill_everywhere(op: &str) -> usize {
    let hc = central_hc();
    let (before, after) = {
        let tmp = TempDir::new().unwrap();
        let paths = setup(op, &tmp, &hc);
        let before = state(&paths, &hc);
        let tmp = TempDir::new().unwrap();
        let paths = setup(op, &tmp, &hc);
        run(op, tmp.path(), &paths, &hc).unwrap();
        (before, state(&paths, &hc))
    };
    assert_ne!(before, after, "{op} changes nothing");

    for at in 1.. {
        let tmp = TempDir::new().unwrap();
        let paths = setup(op, &tmp, &hc);
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "design::kill_tests::test_kill_child",
                "--nocapture",
            ])
            .env(OP_ENV, op)
            .env(ROOT_ENV, tmp.path())
            .env(HC_ENV, hc.bin())
            .env(KILL_ENV, at.to_string())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&child.stderr);
        if child.status.success() {
            assert_eq!(state(&paths, &hc), after, "{op} without a kill");
            assert_no_leftovers(&paths);
            return at - 1;
        }
        assert_eq!(child.status.code(), Some(86), "{op}, step {at}: {said}");

        let left = state(&paths, &hc);
        assert!(
            left == before || left == after,
            "{op}, step {at} ({said}): neither before nor after:\n{left:#}"
        );
        if op == "wait" && left == after {
            assert!(
                tmp.path().join("printed").exists(),
                "read but never printed"
            );
        }
        if left == before && !before.is_null() {
            run(op, tmp.path(), &paths, &hc).unwrap_or_else(|e| panic!("{op} again, {at}: {e:#}"));
            assert_eq!(state(&paths, &hc), after, "{op} again after step {at}");
        }
        carry_on(&paths, tmp.path(), &hc);
    }
    unreachable!()
}

#[test]
fn test_kill_child() {
    let Ok(op) = std::env::var(OP_ENV) else {
        return;
    };
    let root = std::path::PathBuf::from(std::env::var(ROOT_ENV).unwrap());
    let paths = Paths::resolve(
        Some(root.join("cfg")),
        Some(root.join("data")),
        Some(root.clone()),
    )
    .unwrap();
    let hc = HcClient::new(std::env::var(HC_ENV).unwrap());
    run(&op, &root, &paths, &hc).unwrap();
}

#[test]
fn test_kill_at_every_step_of_new() {
    assert!(kill_everywhere("new") >= 3);
}

#[test]
fn test_kill_at_every_step_of_publish() {
    assert!(kill_everywhere("publish-first") >= 4);
    assert!(kill_everywhere("publish") >= 4);
}

#[test]
fn test_kill_at_every_step_of_change() {
    assert!(kill_everywhere("change") >= 2);
}

#[test]
fn test_kill_at_every_step_of_undo() {
    assert!(kill_everywhere("undo") >= 3);
}

#[test]
fn test_kill_at_every_step_of_choose() {
    assert!(kill_everywhere("choose") >= 2);
}

#[test]
fn test_kill_at_every_step_of_wait() {
    assert!(kill_everywhere("wait") >= 3);
}

#[test]
fn test_kill_at_every_step_of_done() {
    assert!(kill_everywhere("done") >= 2);
}
