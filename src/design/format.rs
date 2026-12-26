//! Human-readable output formatters for `vesapa-galaxy design ...`.

use crate::design::store::PREVIOUS_DIR;
use crate::design::{
    Design, DesignFeedbackBatch, DesignShow, DesignSummary, FeedbackEntry, FeedbackKind,
    PublishResult,
};
use std::fmt::Write as _;
use std::fs;

pub fn format_designs_table(list: &[DesignSummary], all: bool) -> String {
    if list.is_empty() {
        return if all {
            "No designs.\n".to_string()
        } else {
            "No active designs.\n".to_string()
        };
    }

    let id_w = list.iter().map(|d| d.id.len()).max().unwrap_or(2).max(2);
    let proj_w = list
        .iter()
        .map(|d| d.project.len())
        .max()
        .unwrap_or(7)
        .max(7);
    let des_w = list
        .iter()
        .map(|d| d.designer.as_deref().unwrap_or("-").len())
        .max()
        .unwrap_or(8)
        .max(8);
    let chosen_w = list
        .iter()
        .map(|d| d.chosen.as_deref().unwrap_or("-").len())
        .max()
        .unwrap_or(6)
        .max(6);

    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<id_w$}  {:<proj_w$}  {:<6}  {:<des_w$}  {:>9}  {:<chosen_w$}  {:>7}",
        "ID", "PROJECT", "STATE", "DESIGNER", "ARTBOARDS", "CHOSEN", "WAITING"
    );
    for d in list {
        let state = if d.active { "active" } else { "done" };
        let designer = d.designer.as_deref().unwrap_or("-");
        let chosen = d.chosen.as_deref().unwrap_or("-");
        let _ = writeln!(
            out,
            "{:<id_w$}  {:<proj_w$}  {:<6}  {:<des_w$}  {:>9}  {:<chosen_w$}  {:>7}",
            d.id, d.project, state, designer, d.artboards, chosen, d.waiting
        );
    }
    out
}

pub fn format_design_show(shown: &DesignShow) -> String {
    let d = &shown.design;
    let mut out = String::new();
    let _ = writeln!(out, "Design '{}'", d.id);
    let _ = writeln!(out, "  project:   {}", d.project);
    let _ = writeln!(
        out,
        "  state:     {} (since {})",
        if d.active { "active" } else { "done" },
        d.since
    );
    let _ = writeln!(out, "  dir:       {}", shown.dir.display());
    let _ = writeln!(out, "  designer:  {}", d.designer.as_deref().unwrap_or("-"));
    let _ = writeln!(out, "  chosen:    {}", d.chosen.as_deref().unwrap_or("-"));
    let _ = writeln!(out, "  brief:     {}", d.brief);
    if !d.open_for_change.is_empty() {
        let _ = writeln!(out, "  open:      {}", d.open_for_change.join(", "));
    }
    if d.allow_add {
        let _ = writeln!(out, "  allow_add: yes");
    }

    let _ = writeln!(out, "\nArtboards ({}):", d.artboards.len());
    if d.artboards.is_empty() {
        let _ = writeln!(out, "  (none published yet)");
    } else {
        for ab in &d.artboards {
            let mut tags = Vec::new();
            if d.chosen.as_deref() == Some(ab.file.as_str()) {
                tags.push("chosen");
            }
            if d.open_for_change.iter().any(|f| f == &ab.file) {
                tags.push("open");
            }
            let prev_path = shown.dir.join(PREVIOUS_DIR).join(&ab.file);
            if fs::symlink_metadata(&prev_path).is_ok_and(|m| m.is_file()) {
                tags.push("has previous");
            }
            let suffix = if tags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", tags.join(", "))
            };
            let _ = writeln!(
                out,
                "  {}  {}x{}  v{}  \"{}\" — {}{}",
                ab.file, ab.width, ab.height, ab.version, ab.title, ab.tradeoff, suffix
            );
        }
    }

    let _ = writeln!(
        out,
        "\nAnswers ({} total, {} waiting):",
        shown.answers.len(),
        shown.waiting
    );
    if shown.answers.is_empty() {
        let _ = writeln!(out, "  (none)");
    } else {
        for a in &shown.answers {
            let unread = if a.n > d.seen { " [new]" } else { "" };
            let _ = writeln!(out, "  {}", format_feedback_entry(a, unread, "    "));
        }
    }
    out
}

pub fn format_publish_result(res: &PublishResult) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Published design '{}'", res.id);
    if !res.added.is_empty() {
        let _ = writeln!(out, "  added:     {}", res.added.join(", "));
    }
    if !res.changed.is_empty() {
        let _ = writeln!(out, "  changed:   {}", res.changed.join(", "));
    }
    if !res.unchanged.is_empty() {
        let _ = writeln!(out, "  unchanged: {}", res.unchanged.join(", "));
    }
    if res.chosen_cleared {
        let _ = writeln!(out, "  chosen:    cleared (the chosen artboard changed)");
    }
    out
}

pub fn format_change_result(design: &Design, files: &[String], add: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Updated change permissions for design '{}'", design.id);
    if !files.is_empty() {
        let _ = writeln!(out, "  opened:    {} (previous saved)", files.join(", "));
    }
    if add {
        let _ = writeln!(out, "  allow_add: yes (next publish may add one artboard)");
    }
    out
}

pub fn format_wait_batches(batches: &[DesignFeedbackBatch]) -> String {
    let mut out = String::new();
    for batch in batches {
        for a in &batch.answers {
            let _ = writeln!(
                out,
                "{} ({}) {}",
                batch.id,
                batch.project,
                format_feedback_entry(a, "", "  ")
            );
        }
    }
    out
}

fn format_feedback_entry(a: &FeedbackEntry, tag: &str, continuation_indent: &str) -> String {
    let kind = match a.kind {
        FeedbackKind::Choose => "choose",
        FeedbackKind::Unchoose => "unchoose",
        FeedbackKind::Change => "change",
        FeedbackKind::Done => "done",
        FeedbackKind::Undo => "undo",
    };
    let mut s = format!("#{} {} {}", a.n, a.at, kind);
    if let Some(file) = &a.file {
        let _ = write!(s, " {file}");
    }
    if let (Some(x), Some(y)) = (a.x, a.y) {
        let _ = write!(s, " @({x:.1},{y:.1})");
    }
    if !tag.is_empty() {
        s.push_str(tag);
    }
    if !a.text.is_empty() {
        let mut lines = a.text.split('\n');
        if let Some(first) = lines.next() {
            let _ = write!(s, ": {first}");
        }
        for rest in lines {
            let _ = write!(s, "\n{continuation_indent}{rest}");
        }
    }
    s
}
