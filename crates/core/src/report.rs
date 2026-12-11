//! Runtime-agnostic worker reporting contract, tolerant Markdown parser,
//! and priority-budgeted wake formatting.
//!
//! Works identically across `gentle-shell`, `vesapa-pi`, and future `claude-code`
//! adapters because workers emit normal human-readable Markdown using standard
//! `SpawnSpec::append_system_prompt` instructions (no worker MCP overhead and no
//! raw JSON output that would degrade direct worker views).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Shared reporting contract appended to every worker's system prompt via
/// `SpawnSpec::append_system_prompt`.
pub const WORKER_REPORT_INSTRUCTIONS: &str = "\
# Reporting Contract\n\
\n\
When finishing a delegated task (or pausing with open questions), structure your final response using these level-2 Markdown headings (omit empty optional sections and keep the executive handoff concise and scannable):\n\
\n\
## Status\n\
One word: `completed`, `needs_decision`, `blocked`, or `partial`.\n\
\n\
## Summary\n\
2-4 concise bullets with the key outcome or recommendation.\n\
\n\
## Decisions Needed\n\
(Include only when human input or choices are required; number each decision clearly with concrete options and tradeoffs.)\n\
\n\
## Findings / Changes\n\
Key verified findings, files modified or inspected (`path:line`), and test or verification results.\n\
\n\
## Next Steps\n\
Concrete follow-up actions or task plan, if applicable.\n\
\n\
## Artifacts\n\
Paths to any files or long documents written to disk, if applicable.\n\
\n\
## Details\n\
(Optional) Put lengthy explanations, large tables, code snippets, or full walkthroughs here so the executive sections above stay compact (~1500-2500 chars total). For very large deliverables (full specs or audits), prefer writing a file and referencing it under `## Artifacts`.";

/// Normalized outcome status parsed from a worker's `## Status` section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    Completed,
    NeedsDecision,
    Blocked,
    Partial,
}

impl ReportStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::NeedsDecision => "needs_decision",
            Self::Blocked => "blocked",
            Self::Partial => "partial",
        }
    }
}

/// Semantic category for a parsed Markdown report section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionKind {
    Status,
    Summary,
    DecisionsNeeded,
    Findings,
    NextSteps,
    Artifacts,
    Details,
    Other,
}

impl SectionKind {
    pub const fn canonical_id(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Summary => "summary",
            Self::DecisionsNeeded => "decisions_needed",
            Self::Findings => "findings",
            Self::NextSteps => "next_steps",
            Self::Artifacts => "artifacts",
            Self::Details => "details",
            Self::Other => "other",
        }
    }

    pub const fn is_canonical_handoff(self) -> bool {
        matches!(
            self,
            Self::Status
                | Self::Summary
                | Self::DecisionsNeeded
                | Self::Findings
                | Self::NextSteps
                | Self::Artifacts
        )
    }

    /// Priority rank used when budgeting a structured report into a bounded wake prompt.
    /// Lower numbers are preserved first so critical decisions and summaries are never
    /// starved by long findings or verbose details.
    const fn wake_priority(self) -> u8 {
        match self {
            Self::Status => 0,
            Self::Summary => 1,
            Self::DecisionsNeeded => 2,
            Self::Artifacts => 3,
            Self::NextSteps => 4,
            Self::Findings => 5,
            Self::Other => 6,
            Self::Details => 7,
        }
    }

    /// Canonical display order when rendering a structured report into a wake prompt.
    const fn display_order(self) -> u8 {
        match self {
            Self::Status => 0,
            Self::Summary => 1,
            Self::DecisionsNeeded => 2,
            Self::Findings => 3,
            Self::NextSteps => 4,
            Self::Artifacts => 5,
            Self::Other => 6,
            Self::Details => 7,
        }
    }
}

/// One parsed Markdown section inside a worker response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportSection {
    pub id: String,
    pub title: String,
    pub kind: SectionKind,
    pub content: String,
    pub char_count: usize,
}

/// Lightweight metadata descriptor for a section (omits raw body text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportSectionMeta {
    pub id: String,
    pub title: String,
    pub kind: SectionKind,
    pub char_count: usize,
}

/// Parsed structured representation of a worker assistant response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerReport {
    pub structured: bool,
    pub status: Option<ReportStatus>,
    pub summary: Option<String>,
    pub decisions_needed: Option<String>,
    pub findings: Option<String>,
    pub next_steps: Option<String>,
    pub artifacts: Option<String>,
    pub details: Option<String>,
    pub sections: Vec<ReportSection>,
    pub total_chars: usize,
}

/// Result of formatting a worker response for inclusion in a Central wake prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeRender {
    pub body: String,
    pub structured: bool,
    pub report_status: Option<ReportStatus>,
    pub truncated: bool,
    pub total_chars: usize,
    /// Exact char offset into the trimmed raw message for unstructured truncation,
    /// allowing lossless continuation via `agent_result(offset=...)`.
    pub next_offset: Option<usize>,
    /// Section IDs that were omitted or only partially included in the wake body.
    pub omitted_sections: Vec<String>,
}

/// A single character-indexed page sliced from text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPage {
    pub text: String,
    pub offset: usize,
    pub returned_chars: usize,
    pub total_chars: usize,
    pub has_more: bool,
    pub next_offset: Option<usize>,
}

impl WorkerReport {
    /// Returns lightweight section metadata without section body text.
    pub fn section_metadata(&self) -> Vec<ReportSectionMeta> {
        self.sections
            .iter()
            .map(|s| ReportSectionMeta {
                id: s.id.clone(),
                title: s.title.clone(),
                kind: s.kind,
                char_count: s.char_count,
            })
            .collect()
    }

    /// Finds a section by exact ID, original title (case-insensitive), or canonical alias.
    pub fn find_section(&self, query: &str) -> Option<&ReportSection> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        let q_lower = q.to_ascii_lowercase();
        let q_slug = slugify_heading(q);

        if let Some(sec) = self
            .sections
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(&q_lower) || s.id == q_slug)
        {
            return Some(sec);
        }

        if let Some(sec) = self
            .sections
            .iter()
            .find(|s| s.title.trim().eq_ignore_ascii_case(q))
        {
            return Some(sec);
        }

        let target_kind = classify_heading(q);
        if target_kind != SectionKind::Other {
            return self.sections.iter().find(|s| s.kind == target_kind);
        }

        None
    }

    /// Produces a concise 1-3 line summary (<= `max_chars`) suitable for
    /// `workers.latest_summary` and compact notices.
    ///
    /// When the response is structured, extracts the `Summary` (or `Decisions Needed` /
    /// `Findings`) body instead of raw Markdown headings, and prefixes actionable
    /// statuses (`[needs_decision]`, `[blocked]`).
    pub fn concise_summary(&self, raw: &str, max_lines: usize, max_chars: usize) -> String {
        if !self.structured {
            return summarize_lines(raw, max_lines, max_chars);
        }

        let source = self
            .summary
            .as_deref()
            .or(self.decisions_needed.as_deref())
            .or(self.findings.as_deref())
            .or(self.next_steps.as_deref())
            .unwrap_or(raw);

        let cleaned = strip_leading_list_markers(source);
        let prefix = match self.status {
            Some(ReportStatus::NeedsDecision) => "[needs_decision] ",
            Some(ReportStatus::Blocked) => "[blocked] ",
            _ => "",
        };

        if prefix.is_empty() {
            summarize_lines(&cleaned, max_lines, max_chars)
        } else {
            let combined = format!("{prefix}{cleaned}");
            summarize_lines(&combined, max_lines, max_chars)
        }
    }
}

/// Parses a worker assistant response into a [`WorkerReport`].
///
/// Tolerates heading levels (`##`, `###`), optional numbering (`## 1. Summary`),
/// trailing colons, bold titles, English/Spanish aliases, and ignores headings
/// inside fenced code blocks (`` ``` `` or `~~~`).
pub fn parse_worker_report(raw: &str) -> WorkerReport {
    let trimmed = raw.trim();
    let total_chars = trimmed.chars().count();
    if trimmed.is_empty() {
        return WorkerReport {
            structured: false,
            status: None,
            summary: None,
            decisions_needed: None,
            findings: None,
            next_steps: None,
            artifacts: None,
            details: None,
            sections: Vec::new(),
            total_chars: 0,
        };
    }

    let mut raw_sections: Vec<(String, SectionKind, Vec<&str>)> = Vec::new();
    let mut preamble_lines: Vec<&str> = Vec::new();
    let mut current: Option<(String, SectionKind, Vec<&str>)> = None;

    let mut active_fence: Option<(char, usize)> = None;

    for line in trimmed.lines() {
        if let Some((fence_char, fence_len)) = active_fence {
            if is_closing_fence(line, fence_char, fence_len) {
                active_fence = None;
            }
            if let Some((_, _, ref mut buf)) = current {
                buf.push(line);
            } else {
                preamble_lines.push(line);
            }
            continue;
        }

        if let Some(fence) = parse_opening_fence(line) {
            active_fence = Some(fence);
            if let Some((_, _, ref mut buf)) = current {
                buf.push(line);
            } else {
                preamble_lines.push(line);
            }
            continue;
        }

        if let Some(heading_title) = parse_markdown_heading(line) {
            if let Some(finished) = current.take() {
                raw_sections.push(finished);
            }
            let kind = classify_heading(&heading_title);
            current = Some((heading_title, kind, Vec::new()));
            continue;
        }

        if let Some((_, _, ref mut buf)) = current {
            buf.push(line);
        } else {
            preamble_lines.push(line);
        }
    }

    if let Some(finished) = current.take() {
        raw_sections.push(finished);
    }

    let has_canonical_handoff = raw_sections
        .iter()
        .any(|(_, kind, _)| kind.is_canonical_handoff());

    if !has_canonical_handoff {
        return WorkerReport {
            structured: false,
            status: None,
            summary: None,
            decisions_needed: None,
            findings: None,
            next_steps: None,
            artifacts: None,
            details: None,
            sections: Vec::new(),
            total_chars,
        };
    }

    let mut sections = Vec::new();
    let mut used_ids: HashMap<String, usize> = HashMap::new();

    let preamble_text = preamble_lines.join("\n").trim().to_string();
    if !preamble_text.is_empty() {
        let char_count = preamble_text.chars().count();
        used_ids.insert("preamble".to_string(), 1);
        sections.push(ReportSection {
            id: "preamble".to_string(),
            title: "Preamble".to_string(),
            kind: SectionKind::Other,
            content: preamble_text,
            char_count,
        });
    }

    let mut status: Option<ReportStatus> = None;
    let mut summary_parts: Vec<String> = Vec::new();
    let mut decisions_parts: Vec<String> = Vec::new();
    let mut findings_parts: Vec<String> = Vec::new();
    let mut next_steps_parts: Vec<String> = Vec::new();
    let mut artifacts_parts: Vec<String> = Vec::new();
    let mut details_parts: Vec<String> = Vec::new();

    for (title, kind, body_lines) in raw_sections {
        let content = body_lines.join("\n").trim().to_string();
        if content.is_empty() {
            continue;
        }
        let base_id = if kind == SectionKind::Other {
            let slug = slugify_heading(&title);
            if slug.is_empty() {
                "section".to_string()
            } else {
                slug
            }
        } else {
            kind.canonical_id().to_string()
        };
        let count = used_ids.entry(base_id.clone()).or_insert(0);
        *count += 1;
        let id = if *count == 1 {
            base_id
        } else {
            format!("{base_id}_{count}")
        };

        match kind {
            SectionKind::Status => {
                if status.is_none() {
                    status = parse_report_status(&content);
                }
            }
            SectionKind::Summary => summary_parts.push(content.clone()),
            SectionKind::DecisionsNeeded => decisions_parts.push(content.clone()),
            SectionKind::Findings => findings_parts.push(content.clone()),
            SectionKind::NextSteps => next_steps_parts.push(content.clone()),
            SectionKind::Artifacts => artifacts_parts.push(content.clone()),
            SectionKind::Details => details_parts.push(content.clone()),
            SectionKind::Other => {}
        }

        let char_count = content.chars().count();
        sections.push(ReportSection {
            id,
            title,
            kind,
            content,
            char_count,
        });
    }

    let structured = sections.iter().any(|s| s.kind.is_canonical_handoff());
    if !structured {
        return WorkerReport {
            structured: false,
            status: None,
            summary: None,
            decisions_needed: None,
            findings: None,
            next_steps: None,
            artifacts: None,
            details: None,
            sections: Vec::new(),
            total_chars,
        };
    }

    WorkerReport {
        structured: true,
        status,
        summary: join_non_empty(summary_parts),
        decisions_needed: join_non_empty(decisions_parts),
        findings: join_non_empty(findings_parts),
        next_steps: join_non_empty(next_steps_parts),
        artifacts: join_non_empty(artifacts_parts),
        details: join_non_empty(details_parts),
        sections,
        total_chars,
    }
}

/// Renders a worker's assistant message for a Central wake prompt within `max_chars`.
///
/// - If the entire response fits within `max_chars`, returns it unchanged (`truncated = false`).
/// - For structured reports exceeding `max_chars`, budgets sections by priority so
///   `Status`, `Summary`, `Decisions Needed`, `Artifacts`, and `Next Steps` are preserved
///   ahead of verbose `Findings` or `Details`. `Details` is omitted first so Central can
///   pull it on demand via `agent_result(section="details")`.
/// - For unstructured text exceeding `max_chars`, clips on a clean newline/word boundary
///   and reports `next_offset` for lossless continuation via `agent_result(offset=...)`.
pub fn render_for_wake(raw: &str, max_chars: usize) -> WakeRender {
    let trimmed = raw.trim();
    let report = parse_worker_report(trimmed);
    let total_chars = report.total_chars;

    if total_chars == 0 {
        return WakeRender {
            body: String::new(),
            structured: false,
            report_status: None,
            truncated: false,
            total_chars: 0,
            next_offset: None,
            omitted_sections: Vec::new(),
        };
    }

    if total_chars <= max_chars {
        return WakeRender {
            body: trimmed.to_string(),
            structured: report.structured,
            report_status: report.status,
            truncated: false,
            total_chars,
            next_offset: None,
            omitted_sections: Vec::new(),
        };
    }

    if !report.structured {
        let (head, consumed) = clip_at_boundary(trimmed, max_chars);
        let body = format!("{head}…");
        return WakeRender {
            body,
            structured: false,
            report_status: None,
            truncated: true,
            total_chars,
            next_offset: Some(consumed),
            omitted_sections: Vec::new(),
        };
    }

    // Priority-budgeted rendering of structured sections.
    let mut indices: Vec<usize> = (0..report.sections.len()).collect();
    indices.sort_by_key(|&idx| (report.sections[idx].kind.wake_priority(), idx));

    let mut chosen: Vec<(usize, String)> = Vec::new();
    let mut omitted_sections: Vec<String> = Vec::new();
    let mut remaining = max_chars;
    const MIN_PARTIAL_SECTION_CHARS: usize = 160;

    for idx in indices {
        let sec = &report.sections[idx];
        let header = if sec.id == "preamble" {
            String::new()
        } else {
            format!("## {}\n", sec.title)
        };
        let full_block = format!("{header}{}", sec.content);
        let sep_cost = if chosen.is_empty() { 0 } else { 2 };
        let full_cost = sep_cost + full_block.chars().count();

        if full_cost <= remaining {
            remaining -= full_cost;
            chosen.push((idx, full_block));
            continue;
        }

        // Never spend wake budget on a half-cut `Details` section when over budget;
        // Central can pull it cleanly by section name via `agent_result`.
        if sec.kind == SectionKind::Details {
            omitted_sections.push(sec.id.clone());
            continue;
        }

        let overhead = sep_cost + header.chars().count() + 1; // +1 for trailing ellipsis
        if remaining > overhead + MIN_PARTIAL_SECTION_CHARS {
            let content_budget = remaining - overhead;
            let (head, _) = clip_at_boundary(&sec.content, content_budget);
            if !head.is_empty() {
                let partial_block = format!("{header}{head}…");
                let used = sep_cost + partial_block.chars().count();
                remaining = remaining.saturating_sub(used);
                chosen.push((idx, partial_block));
                omitted_sections.push(format!("{} (partial)", sec.id));
                continue;
            }
        }

        omitted_sections.push(sec.id.clone());
    }

    if chosen.is_empty() {
        let (head, consumed) = clip_at_boundary(trimmed, max_chars);
        return WakeRender {
            body: format!("{head}…"),
            structured: true,
            report_status: report.status,
            truncated: true,
            total_chars,
            next_offset: Some(consumed),
            omitted_sections,
        };
    }

    // Reorder selected sections into natural reading order.
    chosen.sort_by_key(|(idx, _)| (report.sections[*idx].kind.display_order(), *idx));
    let body = chosen
        .into_iter()
        .map(|(_, block)| block)
        .collect::<Vec<_>>()
        .join("\n\n");

    WakeRender {
        body,
        structured: true,
        report_status: report.status,
        truncated: !omitted_sections.is_empty(),
        total_chars,
        next_offset: None,
        omitted_sections,
    }
}

/// Slices a UTF-8 string by character offset and maximum character count without loss.
pub fn paginate_chars(text: &str, offset: usize, max_chars: usize) -> TextPage {
    let total_chars = text.chars().count();
    if offset >= total_chars || max_chars == 0 {
        return TextPage {
            text: String::new(),
            offset,
            returned_chars: 0,
            total_chars,
            has_more: false,
            next_offset: None,
        };
    }

    let page: String = text.chars().skip(offset).take(max_chars).collect();
    let returned_chars = page.chars().count();
    let has_more = offset.saturating_add(returned_chars) < total_chars;
    let next_offset = has_more.then_some(offset + returned_chars);

    TextPage {
        text: page,
        offset,
        returned_chars,
        total_chars,
        has_more,
        next_offset,
    }
}

/// Clips `text` to at most `max_chars` characters, preferring a nearby paragraph,
/// line, or word boundary inside the trailing 20% window so prose is not cut mid-word.
/// Returns `(clipped_slice, consumed_char_count)` where `consumed_char_count` is the exact
/// starting char offset for lossless continuation.
fn clip_at_boundary(text: &str, max_chars: usize) -> (&str, usize) {
    if max_chars == 0 {
        return ("", 0);
    }

    let mut byte_at_limit = text.len();
    let mut char_count = 0usize;
    let mut char_byte_positions: Vec<(usize, char)> = Vec::new();

    for (byte_idx, ch) in text.char_indices() {
        if char_count == max_chars {
            byte_at_limit = byte_idx;
            break;
        }
        char_byte_positions.push((byte_idx, ch));
        char_count += 1;
    }

    if char_count < max_chars || byte_at_limit == text.len() {
        return (text, char_count);
    }

    let min_keep = (max_chars * 4) / 5;
    let prefix = &text[..byte_at_limit];

    // 1. Prefer a double newline (paragraph break) within [min_keep .. max_chars].
    if let Some(para_byte) = prefix.rfind("\n\n") {
        let chars_before = prefix[..para_byte].chars().count();
        if chars_before >= min_keep {
            return (&prefix[..para_byte], chars_before);
        }
    }

    // 2. Next prefer a single newline.
    if let Some(nl_byte) = prefix.rfind('\n') {
        let chars_before = prefix[..nl_byte].chars().count();
        if chars_before >= min_keep {
            return (&prefix[..nl_byte], chars_before);
        }
    }

    // 3. Next prefer whitespace so we do not slice a word in half.
    if let Some((_, &(ws_byte, _))) = char_byte_positions
        .iter()
        .enumerate()
        .rev()
        .find(|&(idx, &(_, ch))| idx >= min_keep && ch.is_whitespace())
    {
        let chars_before = prefix[..ws_byte].chars().count();
        if chars_before >= min_keep {
            return (&prefix[..ws_byte], chars_before);
        }
    }

    (prefix, char_count)
}

fn parse_opening_fence(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

fn is_closing_fence(line: &str, fence_char: char, min_len: usize) -> bool {
    let trimmed = line.trim();
    if trimmed.len() < min_len {
        return false;
    }
    trimmed.chars().all(|c| c == fence_char) && trimmed.chars().count() >= min_len
}

fn parse_markdown_heading(line: &str) -> Option<String> {
    let trimmed = line.trim();
    // Accept ATX headings ## or ### (avoid `# ` document titles and `####` sub-sub-headings).
    let rest = trimmed
        .strip_prefix("### ")
        .or_else(|| trimmed.strip_prefix("## "))?;
    let cleaned = rest.trim().trim_end_matches('#').trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

fn normalize_heading_key(title: &str) -> String {
    let mut s = title.trim().to_string();
    // Strip optional leading numbering such as "1. " or "2) ".
    let digit_prefix_len = s.chars().take_while(|c| c.is_ascii_digit()).count();
    if digit_prefix_len > 0 {
        let rest = &s[digit_prefix_len..];
        if let Some(after) = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')')) {
            s = after.trim_start().to_string();
        }
    }
    // Strip surrounding emphasis markers and trailing punctuation.
    let s = s
        .trim_matches(['*', '_', '`', ':', '-', ' '])
        .to_lowercase();

    // Collapse internal whitespace and replace diacritics commonly used in Spanish headings.
    let replaced = s
        .replace(['á', 'à'], "a")
        .replace(['é', 'è'], "e")
        .replace(['í', 'ì'], "i")
        .replace(['ó', 'ò'], "o")
        .replace(['ú', 'ù'], "u")
        .replace('ñ', "n");
    replaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn classify_heading(title: &str) -> SectionKind {
    let norm = normalize_heading_key(title);
    match norm.as_str() {
        "status" | "estado" | "outcome" | "resultado" => SectionKind::Status,
        "summary" | "executive summary" | "resumen" | "recomendacion" | "recommendation"
        | "tldr" | "tl;dr" => SectionKind::Summary,
        "decisions needed"
        | "decision needed"
        | "decisions"
        | "open questions"
        | "questions"
        | "questions / decisions"
        | "decisiones necesarias"
        | "decisiones"
        | "decisiones pendientes"
        | "preguntas"
        | "preguntas abiertas"
        | "blockers"
        | "bloqueos" => SectionKind::DecisionsNeeded,
        "findings / changes"
        | "findings and changes"
        | "findings"
        | "changes"
        | "key findings"
        | "changes made"
        | "verification"
        | "hallazgos / cambios"
        | "hallazgos y cambios"
        | "hallazgos"
        | "cambios"
        | "cambios realizados" => SectionKind::Findings,
        "next steps" | "next step" | "plan" | "task plan" | "action plan" | "proximos pasos"
        | "plan de tareas" | "pasos siguientes" => SectionKind::NextSteps,
        "artifacts" | "artefactos" | "files" | "deliverables" | "archivos" => {
            SectionKind::Artifacts
        }
        "details" | "detailed analysis" | "full details" | "appendix" | "detalles"
        | "analisis detallado" | "anexo" => SectionKind::Details,
        _ => SectionKind::Other,
    }
}

fn slugify_heading(title: &str) -> String {
    let norm = normalize_heading_key(title);
    let mut slug = String::with_capacity(norm.len());
    let mut prev_underscore = false;
    for ch in norm.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            prev_underscore = false;
        } else if !prev_underscore && !slug.is_empty() {
            slug.push('_');
            prev_underscore = true;
        }
    }
    slug.trim_end_matches('_').to_string()
}

fn parse_report_status(content: &str) -> Option<ReportStatus> {
    let first_line = content.lines().find(|l| !l.trim().is_empty())?.trim();
    let cleaned = first_line.trim_start_matches(['-', '*', '•', ' ']).trim();
    let first_token = cleaned
        .split(|c: char| c.is_whitespace() || matches!(c, ':' | '(' | '—' | ','))
        .find(|t| !t.is_empty())?
        .trim_matches(['`', '*', '_', '.', '!'])
        .to_ascii_lowercase();

    match first_token.as_str() {
        "completed" | "complete" | "done" | "completado" | "listo" => Some(ReportStatus::Completed),
        "needs_decision" | "needs-decision" | "needs_input" | "needs-input" | "decision_needed" => {
            Some(ReportStatus::NeedsDecision)
        }
        "blocked" | "bloqueado" => Some(ReportStatus::Blocked),
        "partial" | "parcial" | "in_progress" | "in-progress" => Some(ReportStatus::Partial),
        _ => None,
    }
}

fn join_non_empty(parts: Vec<String>) -> Option<String> {
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

fn strip_leading_list_markers(text: &str) -> String {
    text.lines()
        .map(|l| {
            let trimmed = l.trim();
            trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("• "))
                .unwrap_or(trimmed)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn summarize_lines(text: &str, max_lines: usize, max_chars: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(max_lines)
        .collect();
    let joined = lines.join(" | ");
    if max_chars <= 1 {
        return joined.chars().take(max_chars).collect();
    }
    let mut chars = joined.chars();
    let head: String = chars.by_ref().take(max_chars - 1).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_canonical_structured_report_and_ignores_headings_inside_code_fences() {
        let raw = "\
## Status
`needs_decision`

## Summary
- Recommend a new `vesapa-galaxy` launcher binary.
- Missing daemon lockfile can leave stale `daemon.json`.

## Decisions Needed
1. Should `vesapa-galaxy` auto-start the daemon?
2. Keep default port 4390?

## Findings / Changes
Inspected `crates/daemon/src/main.rs:29-55`.
```markdown
## Status
completed

## Decisions Needed
Fake heading inside a code fence must be ignored.
```

## Next Steps
- Implement lockfile check.

## Artifacts
- `odd/tasks/launcher.md`

## Details
Long walkthrough here.
";

        let report = parse_worker_report(raw);
        assert!(report.structured);
        assert_eq!(report.status, Some(ReportStatus::NeedsDecision));
        assert!(report.summary.as_deref().unwrap().contains("vesapa-galaxy"));
        assert!(
            report
                .decisions_needed
                .as_deref()
                .unwrap()
                .contains("auto-start")
        );
        assert!(
            !report
                .decisions_needed
                .as_deref()
                .unwrap()
                .contains("Fake heading"),
            "headings inside fenced code blocks must not overwrite real sections"
        );
        assert!(
            report
                .findings
                .as_deref()
                .unwrap()
                .contains("Fake heading inside a code fence"),
            "fenced code block stays inside Findings / Changes"
        );
        assert_eq!(
            report.artifacts.as_deref(),
            Some("- `odd/tasks/launcher.md`")
        );
        assert_eq!(report.details.as_deref(), Some("Long walkthrough here."));

        let summary = report.concise_summary(raw, 3, 240);
        assert!(
            summary.starts_with("[needs_decision] Recommend a new `vesapa-galaxy`"),
            "concise summary should extract Summary + actionable status, got: {summary}"
        );
        assert!(!summary.contains("## Status"));
    }

    #[test]
    fn parses_spanish_and_numbered_heading_aliases() {
        let raw = "\
### 1. Estado:
completado

## 2. Resumen
- Todo verificado en tests.

## 3. Preguntas abiertas
- ¿Confirmamos borrar la rama vieja?

## 4. Plan de tareas
- Mergear PR.
";
        let report = parse_worker_report(raw);
        assert!(report.structured);
        assert_eq!(report.status, Some(ReportStatus::Completed));
        assert_eq!(
            report.decisions_needed.as_deref(),
            Some("- ¿Confirmamos borrar la rama vieja?")
        );
        assert_eq!(report.next_steps.as_deref(), Some("- Mergear PR."));
        assert!(report.find_section("decisions_needed").is_some());
        assert!(report.find_section("questions").is_some());
        assert!(report.find_section("plan").is_some());
    }

    #[test]
    fn unstructured_plain_text_stays_unstructured_and_paginates_losslessly() {
        let raw = "Paragraph one with several words.\n\nParagraph two has even more details about the system and architecture.\n\nParagraph three closes the note.";
        let report = parse_worker_report(raw);
        assert!(!report.structured);
        assert!(report.sections.is_empty());

        let rendered = render_for_wake(raw, 60);
        assert!(rendered.truncated);
        assert!(!rendered.structured);
        let next = rendered.next_offset.expect("next_offset for plain text");
        let rest = paginate_chars(raw, next, 500);
        assert!(!rest.has_more);

        let prefix: String = raw.chars().take(next).collect();
        assert_eq!(format!("{prefix}{}", rest.text), raw);
    }

    #[test]
    fn wake_render_preserves_decisions_and_next_steps_even_with_huge_findings_and_details() {
        let huge_findings = (0..80)
            .map(|i| format!("- Finding {i}: inspected crate module and verified invariants."))
            .collect::<Vec<_>>()
            .join("\n");
        let huge_details = "Detailed trace line with lots of raw explanation.\n".repeat(120);

        let raw = format!(
            "## Status\nneeds_decision\n\n\
             ## Summary\n- Add a single `vesapa-galaxy` launcher binary.\n\n\
             ## Findings / Changes\n{huge_findings}\n\n\
             ## Decisions Needed\n1. Should the launcher spawn the daemon detached?\n2. Keep port 4390?\n\n\
             ## Next Steps\n- Implement lockfile + health check.\n\n\
             ## Artifacts\n- `odd/tasks/launcher.md`\n\n\
             ## Details\n{huge_details}"
        );

        let rendered = render_for_wake(&raw, 1_400);
        assert!(rendered.structured);
        assert!(rendered.truncated);
        assert_eq!(rendered.report_status, Some(ReportStatus::NeedsDecision));
        assert!(
            rendered.body.contains("## Decisions Needed")
                && rendered
                    .body
                    .contains("Should the launcher spawn the daemon detached?"),
            "Decisions Needed must never be dropped when Findings/Details are huge:\n{}",
            rendered.body
        );
        assert!(
            rendered.body.contains("## Next Steps") && rendered.body.contains("Implement lockfile"),
            "Next Steps must be preserved:\n{}",
            rendered.body
        );
        assert!(
            rendered.body.contains("## Artifacts")
                && rendered.body.contains("odd/tasks/launcher.md"),
            "Artifacts must be preserved:\n{}",
            rendered.body
        );
        assert!(
            !rendered.body.contains("## Details"),
            "Details must be omitted first when over budget"
        );
        assert!(
            rendered.omitted_sections.iter().any(|s| s == "details"),
            "omitted_sections should list details: {:?}",
            rendered.omitted_sections
        );
    }

    #[test]
    fn paginate_chars_handles_multibyte_utf8_cleanly() {
        let text = "Ñandú — decisión rápida ✅ con tildes y código.";
        let p1 = paginate_chars(text, 0, 15);
        assert!(p1.has_more);
        let p2 = paginate_chars(text, p1.next_offset.unwrap(), 15);
        assert!(p2.has_more);
        let p3 = paginate_chars(text, p2.next_offset.unwrap(), 50);
        assert!(!p3.has_more);
        assert_eq!(p3.next_offset, None);
        assert_eq!(format!("{}{}{}", p1.text, p2.text, p3.text), text);
    }
}
