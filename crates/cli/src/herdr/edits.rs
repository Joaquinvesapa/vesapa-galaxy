//! Text that the installer inserts in the `noir` mods, always between named
//! markers: removing what is marked gives the original file back.

use anyhow::{Result, bail, ensure};

pub const GUIDE: &str = "docs/herdr-app-install.md";
const BEGIN: &str = "/* vesapa-galaxy:begin ";
const END: &str = "/* vesapa-galaxy:end ";
/// What every marker has, also a damaged one.
const MARKER_TRACES: &[&str] = &["vesapa-galaxy:begin", "vesapa-galaxy:end"];

const IMPORT_OPEN_WORK: &str = r#"import { setShared as vgSetShared } from "herdr";
function vgOpenWork() {
  vgSetShared("noir.central", false);
  run("layout.select", { stack: "stage", child: "work" });
}
"#;

/// A mod file the installer edits.
pub struct ModFile {
    /// Path relative to the herdr-app config directory.
    pub path: &'static str,
    insertions: &'static [Insertion],
    /// Code that outside the markers means the button was added by hand.
    hand_made: &'static [&'static str],
}

/// Text that goes between `before` and `after`, which together appear exactly
/// `count` times in the file.
struct Insertion {
    id: &'static str,
    before: &'static str,
    after: &'static str,
    count: usize,
    text: &'static str,
    style: Style,
}

enum Style {
    /// Whole lines.
    Block,
    /// Part of a line.
    Inline,
}

pub const MOD_FILES: &[ModFile] = &[
    ModFile {
        path: "mods/noir-rail/main.js",
        insertions: &[
            Insertion {
                id: "import",
                before: "import { Inbox } from \"./inbox.js\";\n",
                after: "",
                count: 1,
                text: "import { setShared as vgSetShared } from \"herdr\";\n",
                style: Style::Block,
            },
            Insertion {
                id: "methods",
                before: "",
                after: "  space({ w, i, g }, open, profile) {",
                count: 1,
                text: include_str!("assets/rail_central.js"),
                style: Style::Block,
            },
            Insertion {
                id: "active",
                before: "const on = ",
                after: "w.active;",
                count: 1,
                text: "!this.isCentral() && ",
                style: Style::Inline,
            },
            Insertion {
                id: "select",
                before: "else if (from === i) ",
                after: "run(\"space.select\", { id: w.id });",
                count: 1,
                text: "this.openWork(), ",
                style: Style::Inline,
            },
            Insertion {
                id: "new-in-machine",
                before: "",
                after: "run(\"space.new\", { machine: m ?? \"\" });",
                count: 1,
                text: "this.openWork(); ",
                style: Style::Inline,
            },
            Insertion {
                id: "row",
                before: "",
                after: "      .child(spacesBox)",
                count: 1,
                text: "      .child(this.centralRow(open))\n",
                style: Style::Block,
            },
            Insertion {
                id: "new",
                before: "() => ",
                after: "run(\"space.new\"), open)",
                count: 1,
                text: "this.openWork() || ",
                style: Style::Inline,
            },
        ],
        hand_made: &["centralRow(", "isCentral(", "openWork("],
    },
    ModFile {
        path: "mods/noir-rail/inbox.js",
        insertions: &[
            Insertion {
                id: "import",
                before: "import { agentIcon, agentLabel, cleanTitle } from \"./agents.js\";\n",
                after: "",
                count: 1,
                text: IMPORT_OPEN_WORK,
                style: Style::Block,
            },
            Insertion {
                id: "focus",
                before: "",
                after: "run(\"agent.focus\", { terminal: a.address })",
                count: 3,
                text: "vgOpenWork() || ",
                style: Style::Inline,
            },
        ],
        hand_made: &["child: \"work\"", "vgOpenWork("],
    },
    ModFile {
        path: "mods/noir-tabs/main.js",
        insertions: &[
            Insertion {
                id: "import",
                before: "const MOD = \"noir-tabs\";\n",
                after: "",
                count: 1,
                text: "import { props as vgProps } from \"herdr\";\n",
                style: Style::Block,
            },
            Insertion {
                id: "header",
                before: "",
                after: "    const panel = find(root, \"panel\"), body = find(root, \"panel-body\");",
                count: 1,
                text: include_str!("assets/tabs_central.js"),
                style: Style::Block,
            },
        ],
        hand_made: &["mode === \"central\""],
    },
    ModFile {
        path: "mods/noir-picker/main.js",
        insertions: &[
            Insertion {
                id: "import",
                before: "const MOD = \"noir-picker\";\n",
                after: "",
                count: 1,
                text: IMPORT_OPEN_WORK,
                style: Style::Block,
            },
            Insertion {
                id: "select",
                before: "",
                after: "run(\"space.select\", { id: item.space.id });",
                count: 1,
                text: "vgOpenWork(); ",
                style: Style::Inline,
            },
            Insertion {
                id: "new",
                before: "",
                after: "run(\"space.new\", { machine: item.machine });",
                count: 1,
                text: "vgOpenWork(); ",
                style: Style::Inline,
            },
        ],
        hand_made: &["child: \"work\"", "vgOpenWork("],
    },
];

impl Insertion {
    fn marked(&self) -> String {
        let Self { id, text, .. } = self;
        match self.style {
            Style::Block => format!("{BEGIN}{id} */\n{text}{END}{id} */\n"),
            Style::Inline => format!("{BEGIN}{id} */{text}{END}{id} */"),
        }
    }
}

/// The content with the button, also when it already had it.
pub fn apply(file: &ModFile, content: &str) -> Result<String> {
    let content = strip(file, content)?;
    let mut points = Vec::new();
    for insertion in file.insertions {
        let anchor = format!("{}{}", insertion.before, insertion.after);
        let found = content.match_indices(&anchor).count();
        ensure!(
            found == insertion.count,
            "{} does not match: expected {} of `{}`, found {found}; see {GUIDE}",
            file.path,
            insertion.count,
            anchor.trim_end(),
        );
        for (at, _) in content.match_indices(&anchor) {
            points.push((at + insertion.before.len(), insertion));
        }
    }
    points.sort_by_key(|(at, _)| *at);

    let mut out = String::new();
    let mut done = 0;
    for (at, insertion) in points {
        out.push_str(&content[done..at]);
        out.push_str(&insertion.marked());
        done = at;
    }
    out.push_str(&content[done..]);
    Ok(out)
}

/// The content without the button, also when it never had it.
pub fn strip(file: &ModFile, content: &str) -> Result<String> {
    let Some(out) = strip_marked(content) else {
        bail!(
            "invalid vesapa-galaxy markers in {}; see {GUIDE}",
            file.path
        );
    };
    ensure!(
        !contains_any(&out, file.hand_made),
        "{} was edited by hand: it has a Central button outside the vesapa-galaxy markers; see {GUIDE}",
        file.path,
    );
    Ok(out)
}

/// Removes the marked text; `None` if the markers are unbalanced, nested or
/// damaged.
fn strip_marked(content: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = content;
    while let Some((kept, marked)) = rest.split_once(BEGIN) {
        let (id, marked) = marked.split_once(" */")?;
        let (text, tail) = marked.split_once(&format!("{END}{id} */"))?;
        if contains_any(text, MARKER_TRACES) {
            return None;
        }
        out.push_str(kept);
        rest = match text.starts_with('\n') {
            true => tail.strip_prefix('\n')?,
            false => tail,
        };
    }
    out.push_str(rest);
    (!contains_any(&out, MARKER_TRACES)).then_some(out)
}

fn contains_any(text: &str, parts: &[&str]) -> bool {
    parts.iter().any(|part| text.contains(part))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const RAIL: &str = "mods/noir-rail/main.js";
    const INBOX: &str = "mods/noir-rail/inbox.js";
    const TABS: &str = "mods/noir-tabs/main.js";
    const PICKER: &str = "mods/noir-picker/main.js";

    /// Every anchor, written out here so a changed insertion list is noticed.
    const ANCHORS: &[(&str, &str)] = &[
        (RAIL, "import { Inbox } from \"./inbox.js\";"),
        (RAIL, "  space({ w, i, g }, open, profile) {"),
        (RAIL, "const on = w.active;"),
        (
            RAIL,
            "else if (from === i) run(\"space.select\", { id: w.id });",
        ),
        (RAIL, "run(\"space.new\", { machine: m ?? \"\" });"),
        (RAIL, "      .child(spacesBox)"),
        (RAIL, "() => run(\"space.new\"), open)"),
        (
            INBOX,
            "import { agentIcon, agentLabel, cleanTitle } from \"./agents.js\";",
        ),
        (INBOX, "run(\"agent.focus\", { terminal: a.address })"),
        (TABS, "const MOD = \"noir-tabs\";"),
        (
            TABS,
            "    const panel = find(root, \"panel\"), body = find(root, \"panel-body\");",
        ),
        (PICKER, "const MOD = \"noir-picker\";"),
        (PICKER, "run(\"space.select\", { id: item.space.id });"),
        (PICKER, "run(\"space.new\", { machine: item.machine });"),
    ];

    /// What each kind of hand-made button leaves in its file.
    const HAND_MADE: &[(&str, &str)] = &[
        (RAIL, ".child(this.centralRow(open))"),
        (
            INBOX,
            "run(\"layout.select\", { stack: \"stage\", child: \"work\" });",
        ),
        (TABS, "if (props()?.mode === \"central\") {"),
        (
            PICKER,
            "run(\"layout.select\", { stack: \"stage\", child: \"work\" });",
        ),
    ];

    fn mod_file(path: &str) -> &'static ModFile {
        MOD_FILES.iter().find(|f| f.path == path).unwrap()
    }

    /// The file as it is on each machine, without the Central.
    fn variants(file: &ModFile) -> Vec<String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/herdr-app");
        let found: Vec<_> = ["vsp", "pharo"]
            .iter()
            .filter_map(|machine| std::fs::read_to_string(root.join(machine).join(file.path)).ok())
            .collect();
        assert!(!found.is_empty(), "no fixture for {}", file.path);
        found
    }

    /// Every file with every variant of it.
    fn each_variant(check: impl Fn(&ModFile, &str)) {
        assert_eq!(MOD_FILES.len(), 4);
        for file in MOD_FILES {
            for original in variants(file) {
                check(file, &original);
            }
        }
    }

    #[track_caller]
    fn assert_error(result: Result<String>, parts: &[&str]) {
        let Err(error) = result else {
            panic!("no '{}' error", parts[0]);
        };
        let error = error.to_string();
        for part in parts {
            assert!(error.contains(part), "'{part}' not in: {error}");
        }
    }

    #[test]
    fn test_apply_then_strip_restores_the_original_bytes() {
        each_variant(|file, original| {
            let applied = apply(file, original).unwrap();
            assert!(applied != original, "{} did not change", file.path);
            assert!(strip(file, &applied).unwrap() == original, "{}", file.path);
            assert!(strip(file, original).unwrap() == original, "{}", file.path);
        });
    }

    #[test]
    fn test_apply_only_inserts_marked_text() {
        each_variant(|file, original| {
            let applied = apply(file, original).unwrap();
            let expected = match file.path {
                RAIL => 7,
                INBOX => 4,
                TABS => 2,
                _ => 3,
            };
            // Walks both texts: where they differ there must be an insertion.
            let (mut old, mut new, mut inserted) = (original, applied.as_str(), 0);
            while !new.is_empty() {
                if let Some(marked) = new.strip_prefix("/* vesapa-galaxy:begin ") {
                    let (id, rest) = marked.split_once(" */").unwrap();
                    let end = format!("/* vesapa-galaxy:end {id} */");
                    let (text, rest) = rest.split_once(&end).unwrap();
                    // A block takes whole lines.
                    new = match text.strip_prefix('\n') {
                        Some(_) => rest.strip_prefix('\n').unwrap(),
                        None => rest,
                    };
                    inserted += 1;
                } else {
                    let next = new.chars().next();
                    assert_eq!(old.chars().next(), next, "{}", file.path);
                    let size = next.unwrap().len_utf8();
                    (old, new) = (&old[size..], &new[size..]);
                }
            }
            assert_eq!(old, "");
            assert_eq!(inserted, expected, "{}", file.path);
        });
    }

    #[test]
    fn test_apply_twice_gives_the_same_bytes() {
        each_variant(|file, original| {
            let once = apply(file, original).unwrap();
            assert!(once != original, "{} did not change", file.path);
            assert!(apply(file, &once).unwrap() == once, "{}", file.path);
        });
    }

    #[test]
    fn test_missing_anchor_is_an_error() {
        for (path, anchor) in ANCHORS {
            let file = mod_file(path);
            for original in variants(file) {
                let broken = original.replacen(anchor, "", 1);
                assert!(broken != original, "no {anchor}");
                assert_error(apply(file, &broken), &["does not match", path, anchor]);
            }
        }
    }

    #[test]
    fn test_duplicate_anchor_is_an_error() {
        for (path, anchor) in ANCHORS {
            let file = mod_file(path);
            for original in variants(file) {
                let broken = format!("{original}\n{anchor}\n");
                assert_error(apply(file, &broken), &["does not match", path, anchor]);
            }
        }
    }

    #[test]
    fn test_unbalanced_markers_are_invalid() {
        let file = mod_file(RAIL);
        let original = &variants(file)[0];
        for markers in [
            "/* vesapa-galaxy:begin a */ x",
            "x /* vesapa-galaxy:end a */",
            "/* vesapa-galaxy:begin a */ x /* vesapa-galaxy:end b */",
            "/* vesapa-galaxy:begin a */ /* vesapa-galaxy:begin b */ /* vesapa-galaxy:end b */ /* vesapa-galaxy:end a */",
            "/* vesapa-galaxy:begin a */ /* vesapa-galaxy:begin b */ /* vesapa-galaxy:end a */ /* vesapa-galaxy:end b */",
            "/* vesapa-galaxy:begin a */ /* vesapa-galaxy:begin a */ /* vesapa-galaxy:end a */",
            "/* vesapa-galaxy:begin",
        ] {
            let broken = format!("{original}{markers}\n");
            let parts = ["invalid vesapa-galaxy markers", RAIL];
            assert_error(strip(file, &broken), &parts);
            assert_error(apply(file, &broken), &parts);
        }
    }

    #[test]
    fn test_hand_made_button_is_rejected() {
        for (path, button) in HAND_MADE {
            let file = mod_file(path);
            for original in variants(file) {
                let parts = ["was edited by hand", path, "docs/herdr-app-install.md"];
                let installed = apply(file, &original).unwrap();
                for content in [original, installed] {
                    let edited = format!("{content}{button}\n");
                    assert_error(apply(file, &edited), &parts);
                    assert_error(strip(file, &edited), &parts);
                }
            }
        }
    }
}
