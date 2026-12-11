//! The Central in the `noir` layout: a stack `stage` that holds it next to the
//! `work` node.

use anyhow::{Result, anyhow, ensure};
use serde_json::{Value, json};

use super::edits::GUIDE;

/// Path relative to the herdr-app config directory.
pub const LAYOUT_PATH: &str = "layouts/noir.json";

/// The layout with the Central, also when it already had it.
pub fn wrap(json: &str) -> Result<String> {
    let (mut layout, installed) = without_stage(json)?;
    let found = count(&layout, "work");
    ensure!(
        found == 1,
        "{LAYOUT_PATH} does not match: expected 1 `work` node, found {found}; see {GUIDE}"
    );
    if !installed && let Some(work) = find(&mut layout, "work") {
        *work = stage(work.take());
        return print(&layout);
    }
    Ok(json.to_string())
}

/// The layout without the Central, also when it never had it.
pub fn unwrap(json: &str) -> Result<String> {
    match without_stage(json)? {
        (layout, true) => print(&layout),
        (_, false) => Ok(json.to_string()),
    }
}

/// The parsed layout with `work` in place of our stage, and whether it had it.
fn without_stage(json: &str) -> Result<(Value, bool)> {
    let mut layout: Value = serde_json::from_str(json)
        .map_err(|error| anyhow!("invalid JSON in {LAYOUT_PATH}: {error}; see {GUIDE}"))?;
    let mut installed = false;
    if let Some(node) = find(&mut layout, "stage")
        && let Some(work) = work_of(node)
    {
        *node = work;
        installed = true;
    }
    for id in ["stage", "central", "central-tabs", "central-body"] {
        ensure!(
            count(&layout, id) == 0,
            "conflict in {LAYOUT_PATH}: it has a `{id}` node that vesapa-galaxy did not add or that was changed; see {GUIDE}"
        );
    }
    Ok((layout, installed))
}

/// The Central next to `work`.
fn stage(work: Value) -> Value {
    json!({
        "id": "stage",
        "type": "stack",
        "active": "central",
        "children": [
            {
                "id": "central",
                "type": "column",
                "resizable": false,
                "children": [
                    {
                        "id": "central-tabs",
                        "type": "block",
                        "size": { "px": 48 },
                        "window_drag": true,
                        "content": { "mod": "noir-tabs", "props": { "mode": "central" } },
                    },
                    {
                        "id": "central-body",
                        "type": "block",
                        "content": { "mod": "vesapa-orchestrator" },
                    },
                ],
            },
            work,
        ],
    })
}

/// The `work` inside a stage, if it is ours.
fn work_of(node: &Value) -> Option<Value> {
    let work = node.pointer("/children/1")?.clone();
    let mut node = node.clone();
    // Any of the two may be open now.
    node["active"] = json!("central");
    (work["id"] == "work" && node == stage(work.clone())).then_some(work)
}

fn count(node: &Value, id: &str) -> usize {
    let children = node["children"].as_array().into_iter().flatten();
    usize::from(node["id"] == id) + children.map(|child| count(child, id)).sum::<usize>()
}

fn find<'a>(node: &'a mut Value, id: &str) -> Option<&'a mut Value> {
    if node.get("id").is_some_and(|found| found == id) {
        return Some(node);
    }
    let children = node.get_mut("children")?.as_array_mut()?;
    children.iter_mut().find_map(|child| find(child, id))
}

fn print(layout: &Value) -> Result<String> {
    Ok(serde_json::to_string_pretty(layout)? + "\n")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const LAYOUT: &str = include_str!("../../tests/fixtures/herdr-app/vsp/layouts/noir.json");

    fn parse(json: &str) -> Value {
        serde_json::from_str(json).unwrap()
    }

    /// The layout with the Central; fails if there was nothing to add.
    fn wrapped(json: &str) -> String {
        let out = wrap(json).unwrap();
        assert!(out != json, "the Central was not added");
        out
    }

    /// The layout of a machine with other values and keys of its own.
    fn customized() -> String {
        let out = LAYOUT
            .replace("\"gap\": 8", "\"zeta\": 1.5,\n\"alpha\": [],\n\"gap\": 3")
            .replace("\"id\": \"root\"", "\"z\": null,\n\"id\": \"root\"");
        assert!(out.contains("zeta") && out.contains("\"z\""));
        out
    }

    /// Without indentation, to compare a node at different depths.
    fn flat(json: &str) -> String {
        json.lines()
            .map(|line| line.trim().to_string() + "\n")
            .collect()
    }

    /// `edit` applied to the parsed layout.
    fn edited(json: &str, edit: impl FnOnce(&mut Value)) -> String {
        let mut layout = parse(json);
        edit(&mut layout);
        layout.to_string()
    }

    fn push(list: &mut Value, node: Value) {
        list.as_array_mut().unwrap().push(node);
    }

    #[track_caller]
    fn assert_error(result: Result<String>, parts: &[&str]) {
        let Err(error) = result else {
            panic!("no '{}' error", parts[0]);
        };
        let error = error.to_string();
        for part in parts.iter().chain(&[LAYOUT_PATH, GUIDE]) {
            assert!(error.contains(part), "'{part}' not in: {error}");
        }
    }

    #[test]
    fn test_wrap_adds_the_central_next_to_work() {
        let after = json!({ "id": "after", "type": "block" });
        let json = edited(LAYOUT, |l| push(&mut l["children"], after.clone()));
        let (old, new) = (parse(&json), parse(&wrapped(&json)));

        assert_eq!(new["children"].as_array().unwrap().len(), 3);
        assert_eq!(new["children"][0], old["children"][0]);
        assert_eq!(new["children"][2], after);
        assert_eq!(
            new["children"][1],
            json!({
                "id": "stage",
                "type": "stack",
                "active": "central",
                "children": [
                    {
                        "id": "central",
                        "type": "column",
                        "resizable": false,
                        "children": [
                            {
                                "id": "central-tabs",
                                "type": "block",
                                "size": { "px": 48 },
                                "window_drag": true,
                                "content": { "mod": "noir-tabs", "props": { "mode": "central" } },
                            },
                            {
                                "id": "central-body",
                                "type": "block",
                                "content": { "mod": "vesapa-orchestrator" },
                            },
                        ],
                    },
                    old["children"][1],
                ],
            })
        );
    }

    #[test]
    fn test_wrap_keeps_every_other_value_and_the_key_order() {
        for original in [LAYOUT.to_string(), customized()] {
            let at = original.find("    {\n      \"id\": \"work\"").unwrap();
            let (before, work) = original.split_at(at);
            let work = flat(work);
            let work = work.strip_suffix("]\n}\n").unwrap();

            let new = wrapped(&original);
            let rest = flat(&new);
            let rest = rest.strip_prefix(&flat(before)).expect("before work");
            assert!(rest.ends_with(&format!("{work}]\n}}\n]\n}}\n")), "{rest}");
            assert!(new.starts_with("{\n  \""), "{new}");
        }
    }

    #[test]
    fn test_wrap_twice_keeps_the_bytes() {
        for original in [LAYOUT.to_string(), customized()] {
            let once = wrapped(&original);
            assert_eq!(wrap(&once).unwrap(), once);
            // herdr-app or the user may have changed these.
            let other = edited(&once, |l| {
                l["children"][1]["active"] = json!("work");
                push(
                    &mut l["children"][1]["children"][1]["children"],
                    json!({ "id": "extra" }),
                );
            });
            assert_eq!(wrap(&other).unwrap(), other);
            let closed = edited(&once, |l| {
                l["children"][1].as_object_mut().unwrap().remove("active");
            });
            assert_eq!(wrap(&closed).unwrap(), closed);
        }
    }

    #[test]
    fn test_unwrap_restores_every_value() {
        assert_eq!(unwrap(&wrapped(LAYOUT)).unwrap(), LAYOUT);

        let custom = customized();
        assert_eq!(unwrap(&custom).unwrap(), custom);
        let used = edited(&wrapped(&custom), |l| {
            l["children"][1]["active"] = json!("work");
            l["children"][1]["children"][1]["resizable"] = json!(true);
        });
        let expected = edited(&custom, |l| l["children"][1]["resizable"] = json!(true));
        let restored = unwrap(&used).unwrap();
        // As text, the key order counts too.
        assert_eq!(parse(&restored).to_string(), expected);
    }

    #[test]
    fn test_invalid_json_is_an_error() {
        let broken = "{\n  \"id\": \"root\",\n}\n";
        assert_error(wrap(broken), &["invalid JSON", "line 3"]);
        assert_error(unwrap(broken), &["invalid JSON", "line 3"]);
    }

    #[test]
    fn test_missing_work_node_is_an_error() {
        let work = || json!({ "id": "work" });
        for broken in [
            "[]".to_string(),
            LAYOUT.replace("\"id\": \"work\"", "\"id\": \"other\""),
            edited(LAYOUT, |l| push(&mut l["children"], work())),
            edited(LAYOUT, |l| push(&mut l["children"][1]["children"], work())),
            edited(&wrapped(LAYOUT), |l| push(&mut l["children"], work())),
        ] {
            assert_error(wrap(&broken), &["does not match", "`work`"]);
        }
    }

    #[test]
    fn test_foreign_stage_is_a_conflict() {
        let installed = wrapped(LAYOUT);
        let edits: &[fn(&mut Value)] = &[
            |stage| stage["gap"] = json!(8),
            |stage| stage["type"] = json!("row"),
            |stage| stage["children"] = json!([]),
            |stage| stage["children"].as_array_mut().unwrap().reverse(),
            |stage| push(&mut stage["children"], json!({ "id": "third" })),
            |stage| stage["children"][0]["padding"] = json!(4),
            |stage| push(&mut stage["children"][0]["children"], json!({ "id": "x" })),
            |stage| stage["children"][0]["children"][0]["size"]["px"] = json!(40),
            |stage| stage["children"][0]["children"][1]["content"]["mod"] = json!("mine"),
            |stage| stage["children"][1]["id"] = json!("other"),
            |stage| stage["id"] = json!("renamed"),
            |stage| {
                push(
                    &mut stage["children"][1]["children"],
                    json!({ "id": "stage" }),
                )
            },
        ];
        let mut layouts: Vec<_> = edits
            .iter()
            .map(|edit| edited(&installed, |l| edit(&mut l["children"][1])))
            .collect();
        for id in ["stage", "central", "central-tabs", "central-body"] {
            for json in [LAYOUT, &installed] {
                layouts.push(edited(json, |l| {
                    push(&mut l["children"], json!({ "id": id }))
                }));
            }
        }
        for layout in layouts {
            assert_error(wrap(&layout), &["conflict"]);
            assert_error(unwrap(&layout), &["conflict"]);
        }
    }
}
