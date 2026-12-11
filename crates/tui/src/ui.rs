//! Rendering. Colors come from the Noir design system (`design/system.md`);
//! every status pairs a color with a distinct glyph and a text label.

use orchestrator_protocol::{WorkerRecord, WorkerStatus};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Padding, Paragraph};

use crate::app::{App, ConnectionState, ModelPicker, ModelPickerTarget};
use crate::ask::Choice;
use crate::chat::{ChatEntry, ToolState};
use crate::markdown;
use crate::usage::{self, Level};
use orchestrator_protocol::ContextUsage;

/// Noir palette tokens used by the TUI.
pub mod noir {
    use ratatui::style::Color;

    pub const BASE: Color = Color::Rgb(0x07, 0x04, 0x0e);
    pub const SURFACE: Color = Color::Rgb(0x0f, 0x0a, 0x17);
    pub const OVERLAY: Color = Color::Rgb(0x1a, 0x15, 0x23);
    pub const BORDER: Color = Color::Rgb(0x25, 0x20, 0x2e);
    pub const SELECTION: Color = Color::Rgb(0x38, 0x2f, 0x48);
    pub const TEXT: Color = Color::Rgb(0xe0, 0xde, 0xf4);
    pub const SUBTLE: Color = Color::Rgb(0x90, 0x8c, 0xaa);
    pub const MUTED: Color = Color::Rgb(0x7a, 0x76, 0x94);
    pub const ROSE: Color = Color::Rgb(0xea, 0x9a, 0x97);
    pub const LOVE: Color = Color::Rgb(0xeb, 0x6f, 0x92);
    pub const GOLD: Color = Color::Rgb(0xf6, 0xc1, 0x77);
    pub const GREEN: Color = Color::Rgb(0x8e, 0xcf, 0xa4);
    pub const BLUE: Color = Color::Rgb(0x8e, 0xb1, 0xf1);
    pub const FOAM: Color = Color::Rgb(0x9c, 0xcf, 0xd8);
    pub const IRIS: Color = Color::Rgb(0xc4, 0xa7, 0xe7);
}

/// Visual class of a worker status: glyph + color + label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusBadge {
    pub glyph: &'static str,
    pub label: &'static str,
    pub color: Color,
}

pub fn status_badge(status: WorkerStatus) -> StatusBadge {
    let (glyph, color) = match status {
        WorkerStatus::Starting | WorkerStatus::Running => ("◐", noir::BLUE),
        WorkerStatus::WaitingInput => ("▲", noir::GOLD),
        WorkerStatus::Idle | WorkerStatus::Completed => ("●", noir::GREEN),
        WorkerStatus::Failed => ("■", noir::LOVE),
        WorkerStatus::Stopped | WorkerStatus::Paused | WorkerStatus::HandedOff => {
            ("○", noir::MUTED)
        }
    };
    let label = match status {
        WorkerStatus::Completed => "done",
        other => other.as_str(),
    };
    StatusBadge {
        glyph,
        label,
        color,
    }
}

pub const KEY_HINTS: &str = "Enter send · Shift/Alt+Enter newline · Ctrl+V img · Ctrl+P model · Esc abort · Ctrl+O worker · PgUp/PgDn scroll · Ctrl-R refresh · F1 help · Ctrl-C quit";
/// Key hints while the direct worker view is open.
pub const WORKER_KEY_HINTS: &str = "Enter send to worker · Ctrl+P model · Esc abort/back · Ctrl+O central · Ctrl+K ×2 stop · Shift/Alt+Enter newline · PgUp/PgDn scroll · F1 help · Ctrl-C quit";
/// Key hints while the ask box has the keyboard (S7).
pub const ASK_KEY_HINTS: &str = "↑/↓ j/k choose · Enter answer · Tab/Shift+Tab next question · Esc/Ctrl+] hide · Ctrl+O switch view · Wheel/PgUp/PgDn scroll · F1 help · Ctrl-C quit";

/// The F1 overlay: every key, grouped by where it applies.
pub const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Chat",
        &[
            ("Enter", "Send the message (to the open worker in its view)"),
            (
                "Shift/Alt+Enter",
                "New line (Shift needs the kitty keyboard protocol)",
            ),
            ("Ctrl+V", "Paste: an image is attached, text is typed"),
            (
                "Ctrl+X",
                "Remove the last image (Backspace on an empty composer too)",
            ),
            (
                "Ctrl+P / /model",
                "Select model & thinking level (Central, active worker, or default)",
            ),
            (
                "Esc",
                "Abort the running turn; when idle, clear the composer",
            ),
        ],
    ),
    (
        "Worker view",
        &[
            (
                "Ctrl+O",
                "Open the selected worker; inside it, back to Central",
            ),
            ("Esc", "Abort, else clear, else back to Central"),
            ("Ctrl+K ×2", "Stop the worker (any other key cancels)"),
        ],
    ),
    (
        "Input requests",
        &[
            ("↑/↓ j/k", "Choose an answer"),
            ("Enter", "Answer"),
            ("Tab/Shift+Tab", "Next / previous request"),
            ("Ctrl+] Esc", "Hide the box; Ctrl+] shows it again"),
        ],
    ),
    (
        "View",
        &[
            ("Tab", "Expand / collapse the worker drawer"),
            ("↑/↓", "Select a worker while the drawer is open"),
            ("Wheel PgUp/PgDn", "Scroll the stream"),
            ("Shift+drag", "Select text with the terminal"),
            ("Ctrl-R", "Refresh; while disconnected, reconnect now"),
            ("F1", "Show / hide this help"),
            ("Ctrl-C", "Quit"),
        ],
    ),
];
/// Shown in an `input` request's empty answer field.
pub const ANSWER_PLACEHOLDER: &str = "Type your answer…";
pub const COMPOSER_PLACEHOLDER: &str = "Ask for a task, check status, or direct a worker…";
/// Shown on the banner of the direct worker view.
pub const BACK_HINT: &str = "← Central (Esc · Ctrl+O)";

/// In the worker view, a run of consecutive tool calls longer than this is
/// cut to its newest [`TOOL_RUN_TAIL`] lines under a one-line summary.
const TOOL_RUN_MAX: usize = 4;
const TOOL_RUN_TAIL: usize = 3;

/// Composer rows shown before it scrolls.
const COMPOSER_MAX_LINES: usize = 5;
/// Worker rows shown in the open drawer before it scrolls.
const DRAWER_MAX_ROWS: usize = 8;
/// Question rows shown in the ask box before the text is cut with `…`.
const ASK_MAX_PROMPT_LINES: usize = 6;

/// Layout (design 01, terminal stream): header, direct-worker banner (only
/// while a worker is open), cardless stream, ask box (while an input request
/// has the keyboard; it replaces the drawer) or worker drawer (Tab), status
/// strip, composer, key hints.
pub fn render(frame: &mut Frame, app: &App) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(noir::BASE)),
        area,
    );

    let composer_lines = app
        .composer
        .text()
        .split('\n')
        .count()
        .clamp(1, COMPOSER_MAX_LINES);
    let ask = ask_lines(app, area.width as usize);
    let drawer_height = if let Some((lines, _)) = &ask {
        lines.len() as u16 + 1
    } else if app.drawer_open {
        app.workers.len().clamp(1, DRAWER_MAX_ROWS) as u16 + 1
    } else {
        0
    };
    let [header, banner, stream, drawer, strip, composer, hints] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(u16::from(app.worker_view.is_some())),
        Constraint::Min(1),
        Constraint::Length(drawer_height),
        Constraint::Length(2),
        Constraint::Length(composer_lines as u16 + 2 + u16::from(!app.attachments.is_empty())),
        Constraint::Length(1),
    ])
    .areas(area);

    render_header(frame, header, app);
    if app.worker_view.is_some() {
        render_worker_banner(frame, banner, app);
    }
    render_stream(frame, stream, app);
    render_status_strip(frame, strip, app);
    render_composer(frame, composer, app);
    if let Some((lines, cursor)) = ask {
        render_ask(frame, drawer, lines, cursor);
    } else if app.drawer_open {
        render_workers(frame, drawer, app);
    }
    let key_hints = if app.ask_open() {
        ASK_KEY_HINTS
    } else if app.worker_view.is_some() {
        WORKER_KEY_HINTS
    } else {
        KEY_HINTS
    };
    frame.render_widget(
        Paragraph::new(fit_spans(
            vec![Span::styled(
                format!(" {key_hints}"),
                Style::default().fg(noir::MUTED),
            )],
            hints.width as usize,
        )),
        hints,
    );
    if let Some(picker) = &app.model_picker {
        render_model_picker(frame, area, app, picker);
    }
    if app.help_open {
        render_help(frame, area);
    }
}

/// Centered Noir modal for searching & picking model + thinking effort (`Ctrl+P` / `/model`).
fn render_model_picker(frame: &mut Frame, area: Rect, app: &App, picker: &ModelPicker) {
    let panel = Style::default().bg(noir::SURFACE);
    let width = area.width.saturating_sub(6).clamp(44, 88).min(area.width);
    let height = area.height.saturating_sub(4).clamp(12, 24).min(area.height);
    let popup = Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    };

    let target_title = match &picker.target {
        ModelPickerTarget::Central => "Model · Central".to_string(),
        ModelPickerTarget::Worker { label, .. } => format!("Model · Worker ({label})"),
        ModelPickerTarget::DefaultWorker => "Model · Default for new workers".to_string(),
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(panel.fg(noir::IRIS))
        .title(Span::styled(
            format!(" {target_title} "),
            panel.fg(noir::ROSE).add_modifier(Modifier::BOLD),
        ))
        .style(panel);

    frame.render_widget(Clear, popup);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let [filter_row, list_area, footer_row] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(inner);

    let thinking_disp = picker.thinking.as_deref().unwrap_or("default");
    let query_disp = if picker.query.is_empty() {
        "type to filter models…".to_string()
    } else {
        picker.query.clone()
    };
    let query_style = if picker.query.is_empty() {
        panel.fg(noir::MUTED)
    } else {
        panel.fg(noir::TEXT)
    };
    let filter_lines = vec![
        Line::from(vec![
            Span::styled(" Filter: ", panel.fg(noir::SUBTLE)),
            Span::styled(query_disp, query_style),
            Span::styled("   Thinking: ", panel.fg(noir::SUBTLE)),
            Span::styled(
                format!("[{thinking_disp}]"),
                panel.fg(noir::GOLD).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::styled(
            "─".repeat(filter_row.width as usize),
            panel.fg(noir::BORDER),
        ),
    ];
    frame.render_widget(Paragraph::new(filter_lines).style(panel), filter_row);

    let (current_model, _) = app.target_current_model(&picker.target);
    let filtered = app.filtered_models(&picker.query);
    if filtered.is_empty() {
        let msg = if picker.loading {
            " Loading available models from runtime…"
        } else {
            " No matching models."
        };
        frame.render_widget(
            Paragraph::new(Span::styled(msg, panel.fg(noir::SUBTLE))).style(panel),
            list_area,
        );
    } else {
        let items: Vec<ListItem> = filtered
            .iter()
            .map(|m| {
                let is_active = current_model
                    .as_deref()
                    .is_some_and(|c| c == m.id || c == m.model_id);
                let marker = if is_active { "● " } else { "  " };
                let marker_color = if is_active { noir::GREEN } else { noir::MUTED };
                let ctx = m
                    .context_window
                    .map(|cw| format!(" {}", usage::format_tokens(Some(cw))))
                    .unwrap_or_default();
                let think_badge = if m.supports_thinking { " · think" } else { "" };
                ListItem::new(Line::from(vec![
                    Span::styled(marker, panel.fg(marker_color)),
                    Span::styled(
                        format!("{:<15} ", truncate(&m.provider, 15)),
                        panel.fg(noir::IRIS),
                    ),
                    Span::styled(m.model_id.clone(), panel.fg(noir::TEXT)),
                    Span::styled(format!("{ctx}{think_badge}"), panel.fg(noir::SUBTLE)),
                ]))
            })
            .collect();
        let list = List::new(items)
            .style(panel)
            .highlight_style(Style::default().bg(noir::SELECTION).fg(noir::TEXT))
            .highlight_symbol("▌");
        let mut state =
            ListState::default().with_selected(Some(picker.selected.min(filtered.len() - 1)));
        frame.render_stateful_widget(list, list_area, &mut state);
    }

    let footer_hint = if picker.target == ModelPickerTarget::DefaultWorker {
        " ↑/↓ select · Enter apply · Ctrl+D clear · Tab thinking · ←/→ target · Esc close"
    } else {
        " ↑/↓ select · Enter apply · Tab thinking · ←/→ target · Esc close"
    };
    frame.render_widget(
        Paragraph::new(Span::styled(footer_hint, panel.fg(noir::MUTED))).style(panel),
        footer_row,
    );
}

/// The F1 key list, centered over everything on a `surface` panel.
fn render_help(frame: &mut Frame, area: Rect) {
    let key_width = HELP
        .iter()
        .flat_map(|(_, keys)| keys.iter().map(|(key, _)| key.chars().count()))
        .max()
        .unwrap_or(0);
    let panel = Style::default().bg(noir::SURFACE);
    let mut lines: Vec<Line> = Vec::new();
    for (index, (section, keys)) in HELP.iter().enumerate() {
        if index > 0 {
            lines.push(Line::default());
        }
        lines.push(Line::styled(
            format!(" {section}"),
            panel.fg(noir::IRIS).add_modifier(Modifier::BOLD),
        ));
        for (key, action) in *keys {
            lines.push(Line::from(vec![
                Span::styled(format!("   {key:<key_width$}  "), panel.fg(noir::GOLD)),
                Span::styled((*action).to_string(), panel.fg(noir::TEXT)),
            ]));
        }
    }
    let content_width = lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 2;
    let width = (content_width + 2).min(area.width);
    let height = (lines.len() as u16 + 2).min(area.height);
    let popup = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(panel.fg(noir::BORDER))
        .title(Span::styled(
            " Keys · F1/Esc close ",
            panel.fg(noir::ROSE).add_modifier(Modifier::BOLD),
        ))
        .style(panel);
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

/// Design 01 `.view-banner`: the way back to the central chat, then which
/// worker this is (status badge, label, profile, cwd).
fn render_worker_banner(frame: &mut Frame, area: Rect, app: &App) {
    let bar = Style::default().bg(noir::SURFACE);
    let mut spans = vec![Span::styled(
        format!(" {BACK_HINT}   "),
        bar.fg(noir::ROSE).add_modifier(Modifier::BOLD),
    )];
    if let Some(worker) = app.viewed_worker() {
        let badge = status_badge(worker.status);
        spans.push(Span::styled(
            format!("{} {}  ", badge.glyph, badge.label),
            bar.fg(badge.color),
        ));
        spans.push(Span::styled(
            format!("{}  ", worker.label),
            bar.fg(noir::TEXT).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!("[{}]", worker.profile_id),
            bar.fg(noir::IRIS),
        ));
        if let Some(cwd) = &worker.cwd {
            spans.push(Span::styled(format!("  {cwd}"), bar.fg(noir::SUBTLE)));
        }
    }
    let width = area.width as usize;
    let used = spans_width(&spans);
    let tag = Span::styled("direct worker view ", bar.fg(noir::MUTED));
    let worker_usage = app
        .viewed_worker()
        .and_then(|w| app.worker_usage(&w.id).map(|u| (w, u)));
    // The worker's usage goes right, before the tag; the tag goes first
    // when both do not fit.
    let right = match worker_usage {
        Some((worker, usage)) => {
            let model = usage.model.as_deref().or(worker.model.as_deref());
            let thinking = usage
                .thinking_level
                .as_deref()
                .or(worker.thinking.as_deref());
            let model_label = usage::model_with_thinking(model, thinking);
            let with_tag = width.saturating_sub(used + tag.content.chars().count() + 4);
            match fit_usage(usage, model_label.as_deref(), with_tag, bar) {
                Some(mut fitted) => {
                    fitted.push(Span::styled("  ", bar));
                    fitted.push(tag);
                    fitted
                }
                None => {
                    let mut fitted = fit_usage(
                        usage,
                        model_label.as_deref(),
                        width.saturating_sub(used + 3),
                        bar,
                    )
                    .unwrap_or_default();
                    fitted.push(Span::styled(" ", bar));
                    fitted
                }
            }
        }
        None => {
            let mut fallback = Vec::new();
            if let Some(worker) = app.viewed_worker()
                && let Some(label) =
                    usage::model_with_thinking(worker.model.as_deref(), worker.thinking.as_deref())
            {
                fallback.push(Span::styled(format!("{label}  "), bar.fg(noir::SUBTLE)));
            }
            fallback.push(tag);
            fallback
        }
    };
    let pad = width.saturating_sub(used + spans_width(&right));
    spans.push(Span::styled(" ".repeat(pad.max(2)), bar));
    spans.extend(right);
    frame.render_widget(Paragraph::new(Line::from(spans)).style(bar), area);
}

fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.content.chars().count()).sum()
}

/// Clips `spans` to `width` cells, ending in `…` when anything was cut, so a
/// row never runs into the right edge mid-word.
fn fit_spans(spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    if spans_width(&spans) <= width {
        return Line::from(spans);
    }
    let mut room = width.saturating_sub(1);
    let mut out = Vec::new();
    let mut last_style = Style::default();
    for span in spans {
        if room == 0 {
            break;
        }
        let len = span.content.chars().count();
        last_style = span.style;
        if len <= room {
            room -= len;
            out.push(span);
        } else {
            let cut: String = span.content.chars().take(room).collect();
            out.push(Span::styled(cut, span.style));
            room = 0;
        }
    }
    if width > 0 {
        // Drop trailing blanks and separators so the ellipsis hugs a word.
        if let Some(last) = out.last_mut() {
            let trimmed = last.content.trim_end_matches([' ', '·']).to_string();
            last.content = trimmed.into();
        }
        out.push(Span::styled("…", last_style));
    }
    Line::from(out)
}

/// Horizontal rule in the border color, one row tall.
fn rule(frame: &mut Frame, area: Rect) {
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(area.width as usize),
            Style::default().fg(noir::BORDER),
        )),
        area,
    );
}

fn usage_color(level: Level) -> Color {
    match level {
        Level::Normal => noir::FOAM,
        Level::High => noir::GOLD,
        Level::Critical => noir::LOVE,
    }
}

/// `[model ]▰▰▱▱▱▱▱▱ 42k/200k 21%`: the meter and percent take the fill
/// color (foam, gold from 65%, love from 85%), empty cells stay muted.
fn usage_spans(usage: &ContextUsage, model: Option<&str>, base: Style) -> Vec<Span<'static>> {
    let pct = usage::percent(usage);
    let color = usage_color(usage::level(pct));
    let filled = usage::filled_cells(pct);
    let mut spans = Vec::new();
    if let Some(model) = model.and_then(usage::model_short) {
        spans.push(Span::styled(format!("{model} "), base.fg(noir::SUBTLE)));
    }
    spans.push(Span::styled("▰".repeat(filled), base.fg(color)));
    spans.push(Span::styled(
        "▱".repeat(usage::METER_CELLS - filled),
        base.fg(noir::MUTED),
    ));
    let numbers = usage::numbers(usage);
    match numbers.rsplit_once(' ') {
        Some((counts, pct)) => {
            spans.push(Span::styled(format!(" {counts} "), base.fg(noir::SUBTLE)));
            spans.push(Span::styled(pct.to_string(), base.fg(color)));
        }
        None => spans.push(Span::styled(format!(" {numbers}"), base.fg(noir::SUBTLE))),
    }
    if let Some(cost) = usage::cost_label(usage) {
        spans.push(Span::styled(format!(" {cost}"), base.fg(noir::GOLD)));
    }
    spans
}

/// The widest usage form that fits in `room` cells: with the model, then
/// without it, then the bare numbers.
fn fit_usage(
    usage: &ContextUsage,
    model: Option<&str>,
    room: usize,
    base: Style,
) -> Option<Vec<Span<'static>>> {
    [
        usage_spans(usage, model, base),
        usage_spans(usage, None, base),
        vec![Span::styled(usage::numbers(usage), base.fg(noir::SUBTLE))],
    ]
    .into_iter()
    .find(|spans| spans_width(spans) <= room)
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let (glyph, text, color) = match &app.connection {
        ConnectionState::Connecting { url } => ("◐", format!("connecting to {url}…"), noir::BLUE),
        ConnectionState::Connected { url, auth } => (
            "●",
            format!(
                "daemon {} · protocol v{} · {url}",
                auth.daemon_id, auth.version
            ),
            noir::GREEN,
        ),
        ConnectionState::Failed { message } => ("■", message.clone(), noir::LOVE),
        ConnectionState::Disconnected { reason } => {
            ("○", format!("disconnected: {reason}"), noir::LOVE)
        }
        ConnectionState::Reconnecting {
            attempt,
            delay_ms,
            reason,
        } => (
            "◐",
            format!(
                "reconnecting: attempt {attempt} failed, retry after {}s · Ctrl-R now · {reason}",
                *delay_ms as f64 / 1000.0
            ),
            noir::GOLD,
        ),
    };
    let mut spans = vec![
        Span::styled(
            " vesapa-galaxy ",
            Style::default().fg(noir::ROSE).add_modifier(Modifier::BOLD),
        ),
        Span::styled("orchestrator-tui  ", Style::default().fg(noir::SUBTLE)),
        Span::styled(format!("{glyph} "), Style::default().fg(color)),
    ];
    let width = area.width as usize;
    let fixed = spans_width(&spans);
    // Central's usage sits on the right; the connection text is shortened
    // for it, down to this many cells.
    const MIN_TEXT: usize = 12;
    let right = match app.central_usage.as_ref() {
        Some(usage) => {
            let room = width.saturating_sub(fixed + MIN_TEXT + 3);
            let labeled = |mut spans: Vec<Span<'static>>| {
                spans.insert(
                    0,
                    Span::styled("central · ", Style::default().fg(noir::MUTED)),
                );
                spans
            };
            let base = Style::default();
            let model_label = usage::model_with_thinking(
                usage.model.as_deref().or(app.central_model.as_deref()),
                usage
                    .thinking_level
                    .as_deref()
                    .or(app.central_thinking.as_deref()),
            );
            [
                labeled(usage_spans(usage, model_label.as_deref(), base)),
                labeled(usage_spans(usage, None, base)),
                vec![Span::styled(usage::numbers(usage), base.fg(noir::SUBTLE))],
            ]
            .into_iter()
            .find(|spans| spans_width(spans) <= room)
            .map(|mut right| {
                right.push(Span::raw(" "));
                right
            })
        }
        None => usage::model_with_thinking(
            app.central_model.as_deref(),
            app.central_thinking.as_deref(),
        )
        .map(|label| {
            vec![
                Span::styled("central · ", Style::default().fg(noir::MUTED)),
                Span::styled(format!("{label} "), Style::default().fg(noir::SUBTLE)),
            ]
        }),
    };
    match right {
        Some(right) => {
            let room = width.saturating_sub(fixed + spans_width(&right) + 2);
            let text = truncate(&text, room);
            let pad = width.saturating_sub(fixed + text.chars().count() + spans_width(&right));
            spans.push(Span::styled(text, Style::default().fg(noir::TEXT)));
            spans.push(Span::raw(" ".repeat(pad)));
            spans.extend(right);
        }
        None => spans.push(Span::styled(text, Style::default().fg(noir::TEXT))),
    }
    let [bar, below] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    frame.render_widget(
        Paragraph::new(fit_spans(spans, width)).style(Style::default().bg(noir::SURFACE)),
        bar,
    );
    rule(frame, below);
}

fn render_stream(frame: &mut Frame, area: Rect, app: &App) {
    let width = area.width.saturating_sub(1).max(1) as usize;
    let lines = stream_lines(app, width);
    let height = area.height as usize;
    let max_top = lines.len().saturating_sub(height);
    app.stream_max_scroll
        .set(u16::try_from(max_top).unwrap_or(u16::MAX));
    let top = max_top.saturating_sub(app.stream_scroll as usize);
    let visible: Vec<Line> = lines.into_iter().skip(top).take(height).collect();
    frame.render_widget(Paragraph::new(visible), area);
}

/// Pre-wrapped stream lines, so scrolling can be computed exactly.
fn stream_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let chat = app.active_stream();
    // The worker view keeps thinking and tool noise compact.
    let compact = app.worker_view.is_some();
    if chat.has_more {
        out.push(Line::styled(
            " ··· older messages are not loaded",
            Style::default().fg(noir::MUTED),
        ));
    }
    if chat.entries.is_empty() {
        let (title, note) = match app.viewed_worker() {
            Some(worker) => (
                format!(" {}", worker.label),
                " · isolated worker; write to it below",
            ),
            None if compact => (" Worker".to_string(), " · isolated worker"),
            None => (
                " Central orchestrator".to_string(),
                "  ·  workers run isolated; ask below",
            ),
        };
        out.push(Line::from(vec![
            Span::styled(
                title,
                Style::default().fg(noir::ROSE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(note, Style::default().fg(noir::MUTED)),
        ]));
    }

    let mut previous_was_tool = false;
    // Tool entries before this index belong to the hidden head of a long run.
    let mut hidden_until = 0;
    for (idx, entry) in chat.entries.iter().enumerate() {
        let is_tool = matches!(entry, ChatEntry::Tool { .. });
        if idx < hidden_until {
            continue;
        }
        if !out.is_empty() && !(is_tool && previous_was_tool) {
            out.push(Line::default());
        }
        if compact && is_tool && !previous_was_tool {
            let run = &chat.entries[idx..];
            let len = run
                .iter()
                .take_while(|e| matches!(e, ChatEntry::Tool { .. }))
                .count();
            if len > TOOL_RUN_MAX {
                let hidden = &run[..len - TOOL_RUN_TAIL];
                out.push(hidden_tools_line(hidden));
                hidden_until = idx + hidden.len();
                previous_was_tool = true;
                continue;
            }
        }
        previous_was_tool = is_tool;
        match entry {
            ChatEntry::User { text, images } => push_user_band(&mut out, text, images, width),
            ChatEntry::Assistant(text) => push_markdown(&mut out, text, width),
            ChatEntry::Thinking(text) if compact => out.push(thinking_line(text, width)),
            ChatEntry::Thinking(text) => push_prefixed(
                &mut out,
                text,
                width,
                Span::styled("∴ ", Style::default().fg(noir::MUTED)),
                Style::default()
                    .fg(noir::MUTED)
                    .add_modifier(Modifier::ITALIC),
            ),
            ChatEntry::Tool {
                tool_name,
                args,
                state,
                ..
            } => out.push(tool_line(tool_name, args, state, width)),
            ChatEntry::Notice(text) => push_prefixed(
                &mut out,
                text,
                width,
                Span::styled("◇ ", Style::default().fg(noir::MUTED)),
                Style::default().fg(noir::SUBTLE),
            ),
            ChatEntry::Asked(text) => push_prefixed(
                &mut out,
                &format!("asked: {text}"),
                width,
                Span::styled("▲ ", Style::default().fg(noir::GOLD)),
                Style::default().fg(noir::SUBTLE),
            ),
            ChatEntry::Error(text) => push_prefixed(
                &mut out,
                text,
                width,
                Span::styled("■ ", Style::default().fg(noir::LOVE)),
                Style::default().fg(noir::LOVE),
            ),
        }
    }

    if chat.busy {
        if !out.is_empty() {
            out.push(Line::default());
        }
        out.push(Line::from(vec![
            Span::styled("◐ working…", Style::default().fg(noir::BLUE)),
            Span::styled(" Esc to abort", Style::default().fg(noir::MUTED)),
        ]));
    }
    out
}

/// `··· N earlier tool calls (k failed)` for the hidden head of a tool run.
fn hidden_tools_line(hidden: &[ChatEntry]) -> Line<'static> {
    let failed = hidden
        .iter()
        .filter(|entry| {
            matches!(
                entry,
                ChatEntry::Tool {
                    state: ToolState::Done { is_error: true, .. },
                    ..
                }
            )
        })
        .count();
    let mut spans = vec![Span::styled(
        format!("··· {} earlier tool calls", hidden.len()),
        Style::default().fg(noir::MUTED),
    )];
    if failed > 0 {
        spans.push(Span::styled(
            format!(" ({failed} failed)"),
            Style::default().fg(noir::LOVE),
        ));
    }
    Line::from(spans)
}

/// Thinking on a single line: its newest words, cut on the left with `…`.
fn thinking_line(text: &str, width: usize) -> Line<'static> {
    let style = Style::default()
        .fg(noir::MUTED)
        .add_modifier(Modifier::ITALIC);
    let flat: Vec<char> = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let avail = width.saturating_sub(2).max(1);
    let shown: String = if flat.len() <= avail {
        flat.into_iter().collect()
    } else {
        let tail = &flat[flat.len() - (avail - 1)..];
        std::iter::once('…').chain(tail.iter().copied()).collect()
    };
    Line::from(vec![
        Span::styled("∴ ", Style::default().fg(noir::MUTED)),
        Span::styled(shown, style),
    ])
}

/// Band columns before the text: `▌` + `› `.
const BAND_LEAD: usize = 3;

/// A user turn (design 01 `.turn-user`): a `rose` edge and `›` prompt on an
/// `overlay` band that spans the stream width, so your messages never blend
/// into the assistant's open prose.
/// Image chips (`▣ name · size`) go on one more band row; a message that is
/// only images puts them on the `›` row.
fn push_user_band(out: &mut Vec<Line<'static>>, text: &str, images: &[String], width: usize) {
    let band = Style::default().bg(noir::OVERLAY);
    let images_only = text.is_empty() && !images.is_empty();
    let mut rows: Vec<Vec<Span<'static>>> = if images_only {
        Vec::new()
    } else {
        wrap(text, width.saturating_sub(BAND_LEAD).max(1))
            .into_iter()
            .map(|chunk| vec![Span::styled(chunk, band.fg(noir::TEXT))])
            .collect()
    };
    if !images.is_empty() {
        let mut chips = Vec::new();
        for (idx, label) in images.iter().enumerate() {
            let gap = if idx == 0 { "" } else { "  " };
            chips.push(Span::styled(format!("{gap}▣ "), band.fg(noir::IRIS)));
            chips.push(Span::styled(label.clone(), band.fg(noir::SUBTLE)));
        }
        rows.push(chips);
    }
    for (idx, body) in rows.into_iter().enumerate() {
        let lead = if idx == 0 {
            Span::styled("› ", band.fg(noir::ROSE).add_modifier(Modifier::BOLD))
        } else {
            Span::styled("  ", band)
        };
        let used: usize = BAND_LEAD
            + body
                .iter()
                .map(|s| s.content.chars().count())
                .sum::<usize>();
        let mut spans = vec![Span::styled("▌", band.fg(noir::ROSE)), lead];
        spans.extend(body);
        spans.push(Span::styled(" ".repeat(width.saturating_sub(used)), band));
        out.push(Line::from(spans));
    }
}

/// An assistant reply: `◆` marker, then the markdown rendering (S9),
/// re-rendered on every delta while it streams (cached per text and width).
fn push_markdown(out: &mut Vec<Line<'static>>, text: &str, width: usize) {
    let lines = markdown::render_cached(text, width.saturating_sub(2).max(1));
    for (idx, line) in lines.iter().enumerate() {
        let lead = if idx == 0 {
            Span::styled("◆ ", Style::default().fg(noir::IRIS))
        } else {
            Span::raw("  ")
        };
        let mut spans = Vec::with_capacity(line.spans.len() + 1);
        spans.push(lead);
        spans.extend(line.spans.iter().cloned());
        out.push(Line::from(spans));
    }
}

/// Wraps `text` under a 2-column prefix; continuation lines are indented.
fn push_prefixed(
    out: &mut Vec<Line<'static>>,
    text: &str,
    width: usize,
    prefix: Span<'static>,
    style: Style,
) {
    for (idx, chunk) in wrap(text, width.saturating_sub(2).max(1))
        .into_iter()
        .enumerate()
    {
        let lead = if idx == 0 {
            prefix.clone()
        } else {
            Span::raw("  ")
        };
        out.push(Line::from(vec![lead, Span::styled(chunk, style)]));
    }
}

/// `▸ tool  args ……… result`, with the result right-aligned.
fn tool_line(tool_name: &str, args: &str, state: &ToolState, width: usize) -> Line<'static> {
    let (result, color) = match state {
        ToolState::Running => ("running".to_string(), noir::BLUE),
        ToolState::Done {
            is_error,
            duration_ms,
        } => {
            let label = if *is_error { "failed" } else { "ok" };
            let text = match duration_ms {
                Some(ms) => format!("{label} · {}", format_duration(*ms)),
                None => label.to_string(),
            };
            (text, if *is_error { noir::LOVE } else { noir::GREEN })
        }
    };
    let head = format!("▸ {tool_name}  ");
    let fixed = head.chars().count() + result.chars().count() + 1;
    let args = truncate(args, width.saturating_sub(fixed));
    let pad = width.saturating_sub(fixed + args.chars().count()) + 1;
    Line::from(vec![
        Span::styled("▸ ", Style::default().fg(noir::SUBTLE)),
        Span::styled(format!("{tool_name}  "), Style::default().fg(noir::IRIS)),
        Span::styled(args, Style::default().fg(noir::MUTED)),
        Span::raw(" ".repeat(pad)),
        Span::styled(result, Style::default().fg(color)),
    ])
}

fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

/// Greedy word wrap by char count; words longer than `width` are hard-split.
/// Explicit newlines are kept (an empty text yields one empty line).
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut current = String::new();
        let mut current_len = 0;
        for word in paragraph.split_whitespace() {
            let mut word: Vec<char> = word.chars().collect();
            let needed = if current_len == 0 {
                word.len()
            } else {
                current_len + 1 + word.len()
            };
            if needed <= width {
                if current_len > 0 {
                    current.push(' ');
                    current_len += 1;
                }
                current.extend(word.iter());
                current_len += word.len();
                continue;
            }
            if current_len > 0 {
                lines.push(std::mem::take(&mut current));
            }
            while word.len() > width {
                lines.push(word.drain(..width).collect());
            }
            current = word.iter().collect();
            current_len = word.len();
        }
        lines.push(current);
    }
    lines
}

/// The ask box's lines and, when its answer field is highlighted, the
/// cursor (row, column) inside it.
type AskRender = (Vec<Line<'static>>, Option<(u16, u16)>);

/// The ask box (design 01 `.inline-ask`): a `gold` edge on a `surface`
/// band with who asks, the question, and its choices, the highlighted one
/// marked `›` on `selection`. `None` while no request has the keyboard.
/// Also returns where the cursor goes when the answer field is highlighted.
fn ask_lines(app: &App, width: usize) -> Option<AskRender> {
    if !app.ask_open() {
        return None;
    }
    let prompt = app.focused_prompt()?;
    let (idx, total) = app.prompt_position()?;
    let band = Style::default().bg(noir::SURFACE);
    let edge = || Span::styled("▌ ", band.fg(noir::GOLD));
    let mut lines = Vec::new();

    let mut header = vec![
        edge(),
        Span::styled(
            format!("▲ NEEDS INPUT · {}", app.prompt_owner(&prompt)),
            band.fg(noir::GOLD).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(worker) = prompt
        .worker_id
        .as_ref()
        .and_then(|id| app.workers.iter().find(|w| &w.id == id))
    {
        header.push(Span::styled(
            format!("  [{}]", worker.profile_id),
            band.fg(noir::IRIS),
        ));
    }
    if total > 1 {
        let tag = format!("{}/{total} · Tab next ", idx + 1);
        let used: usize = header.iter().map(|s| s.content.chars().count()).sum();
        let pad = width.saturating_sub(used + tag.chars().count()).max(2);
        header.push(Span::styled(" ".repeat(pad), band));
        header.push(Span::styled(tag, band.fg(noir::MUTED)));
    }
    lines.push(Line::from(header));

    let mut question = wrap(&prompt.prompt, width.saturating_sub(3).max(1));
    if question.len() > ASK_MAX_PROMPT_LINES {
        question.truncate(ASK_MAX_PROMPT_LINES);
        if let Some(last) = question.last_mut() {
            last.push('…');
        }
    }
    for text in question {
        lines.push(Line::from(vec![
            edge(),
            Span::styled(text, band.fg(noir::TEXT)),
        ]));
    }

    let choices = prompt.choices();
    let focused = app.ask.choice.min(choices.len() - 1);
    let mut cursor = None;
    for (i, choice) in choices.iter().enumerate() {
        let on = i == focused;
        let lead = if on {
            Span::styled("› ", band.fg(noir::GOLD).add_modifier(Modifier::BOLD))
        } else {
            Span::styled("  ", band)
        };
        let label_style = if on {
            Style::default().bg(noir::SELECTION).fg(noir::TEXT)
        } else {
            band.fg(noir::SUBTLE)
        };
        // Columns: "▌ " + lead + label.
        let label = match choice {
            Choice::Field => {
                let field = &app.ask.field;
                if field.text().is_empty() {
                    if on {
                        cursor = Some((lines.len() as u16, 4));
                    }
                    Span::styled(ANSWER_PLACEHOLDER, label_style.fg(noir::MUTED))
                } else {
                    let (_, col) = field.cursor_line_col();
                    let avail = width.saturating_sub(5).max(1);
                    let shift = col.saturating_sub(avail - 1);
                    let shown: String = field
                        .text()
                        .replace('\n', " ")
                        .chars()
                        .skip(shift)
                        .take(avail)
                        .collect();
                    if on {
                        cursor = Some((lines.len() as u16, (4 + col - shift) as u16));
                    }
                    Span::styled(shown, label_style.fg(noir::TEXT))
                }
            }
            Choice::Cancel => Span::styled(
                choice.label().to_string(),
                label_style.fg(if on { noir::TEXT } else { noir::LOVE }),
            ),
            other => Span::styled(other.label().to_string(), label_style),
        };
        lines.push(Line::from(vec![edge(), lead, label]));
    }
    Some((lines, cursor))
}

fn render_ask(
    frame: &mut Frame,
    area: Rect,
    lines: Vec<Line<'static>>,
    cursor: Option<(u16, u16)>,
) {
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(noir::BORDER));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(noir::SURFACE)),
        inner,
    );
    if let Some((row, col)) = cursor
        && row < inner.height
    {
        frame.set_cursor_position((
            inner.x + col.min(inner.width.saturating_sub(1)),
            inner.y + row,
        ));
    }
}

fn render_workers(frame: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(noir::BORDER));

    if app.workers.is_empty() {
        let message = match app.connection {
            ConnectionState::Connected { .. } => {
                "No workers yet. Ask the central orchestrator to spawn one."
            }
            _ => "Waiting for the daemon…",
        };
        frame.render_widget(
            Paragraph::new(Span::styled(message, Style::default().fg(noir::SUBTLE))).block(block),
            area,
        );
        return;
    }

    let label_width = app
        .workers
        .iter()
        .map(|w| w.label.chars().count())
        .max()
        .unwrap_or(0)
        .min(32);
    let items: Vec<ListItem> = app
        .workers
        .iter()
        .map(|worker| {
            ListItem::new(worker_line(
                worker,
                app.pending_count(&worker.id),
                app.worker_usage(&worker.id),
                label_width,
                (area.width as usize).saturating_sub(1),
            ))
        })
        .collect();

    let list = List::new(items)
        .block(block)
        .highlight_style(Style::default().bg(noir::SELECTION))
        .highlight_symbol("▌");
    let mut state = ListState::default().with_selected(app.selected_index());
    frame.render_stateful_widget(list, area, &mut state);
}

fn render_composer(frame: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .style(Style::default().bg(noir::SURFACE))
        .padding(Padding::new(1, 1, 1, 1));
    let mut inner = block.inner(area);
    frame.render_widget(block, area);

    if !app.attachments.is_empty() {
        let mut spans = vec![Span::raw(" ")];
        for attachment in &app.attachments {
            spans.push(Span::styled("▣ ", Style::default().fg(noir::IRIS)));
            spans.push(Span::styled(
                attachment.label(),
                Style::default().fg(noir::TEXT),
            ));
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(
            "Ctrl+X remove",
            Style::default().fg(noir::MUTED),
        ));
        let chips = Rect { height: 1, ..inner };
        frame.render_widget(Paragraph::new(Line::from(spans)), chips);
        inner.y += 1;
        inner.height = inner.height.saturating_sub(1);
    }

    let prompt = Span::styled("› ", Style::default().fg(noir::ROSE));
    if app.composer.text().is_empty() {
        let placeholder = match (&app.worker_view, app.viewed_worker()) {
            (Some(_), Some(worker)) => format!("Write directly to {}…", worker.label),
            (Some(_), None) => "Write directly to the worker…".to_string(),
            (None, _) => COMPOSER_PLACEHOLDER.to_string(),
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                prompt,
                Span::styled(placeholder, Style::default().fg(noir::MUTED)),
            ])),
            inner,
        );
        if !app.ask_open() && app.model_picker.is_none() && !app.help_open {
            frame.set_cursor_position((inner.x + 2, inner.y));
        }
        return;
    }

    let (cursor_line, cursor_col) = app.composer.cursor_line_col();
    let rows = inner.height.max(1) as usize;
    let first = (cursor_line + 1).saturating_sub(rows);
    let avail = (inner.width as usize).saturating_sub(2).max(1);
    let shift = cursor_col.saturating_sub(avail - 1);
    let lines: Vec<Line> = app
        .composer
        .text()
        .split('\n')
        .enumerate()
        .skip(first)
        .take(rows)
        .map(|(idx, text)| {
            let lead = if idx == 0 {
                prompt.clone()
            } else {
                Span::raw("  ")
            };
            let visible: String = text.chars().skip(shift).take(avail).collect();
            Line::from(vec![
                lead,
                Span::styled(visible, Style::default().fg(noir::TEXT)),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
    if !app.ask_open() && app.model_picker.is_none() && !app.help_open {
        frame.set_cursor_position((
            inner.x + 2 + (cursor_col - shift) as u16,
            inner.y + (cursor_line - first) as u16,
        ));
    }
}

fn worker_line(
    worker: &WorkerRecord,
    pending: usize,
    usage: Option<&ContextUsage>,
    label_width: usize,
    width: usize,
) -> Line<'static> {
    let badge = status_badge(worker.status);
    let mut spans = vec![
        Span::styled(
            format!(" {} ", badge.glyph),
            Style::default().fg(badge.color),
        ),
        Span::styled(
            format!("{:<13} ", badge.label),
            Style::default().fg(badge.color),
        ),
        Span::styled(
            format!("{:<label_width$}  ", truncate(&worker.label, label_width)),
            Style::default().fg(noir::TEXT),
        ),
        Span::styled(
            format!("[{}]  ", worker.profile_id),
            Style::default().fg(noir::IRIS),
        ),
    ];
    if let Some(usage) = usage {
        let color = usage_color(usage::level(usage::percent(usage)));
        spans.push(Span::styled(
            format!("{}  ", usage::short(usage)),
            Style::default().fg(color),
        ));
    }
    if pending > 0 {
        spans.push(Span::styled(
            format!("▲ {pending} input  "),
            Style::default().fg(noir::GOLD).add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::styled(
        worker
            .latest_summary
            .lines()
            .next()
            .unwrap_or_default()
            .to_string(),
        Style::default().fg(noir::SUBTLE),
    ));
    fit_spans(spans, width)
}

fn render_status_strip(frame: &mut Frame, area: Rect, app: &App) {
    let mut spans = vec![
        Span::styled(" Workers ", Style::default().fg(noir::TEXT)),
        Span::styled(
            format!("({}) ", app.workers.len()),
            Style::default().fg(noir::MUTED),
        ),
    ];
    let stop_armed = app.worker_view.as_ref().is_some_and(|view| view.stop_armed);
    if !stop_armed && !app.ask_open() {
        let here = app.visible_prompts().len();
        let open = app.pending_inputs.len() + app.central_inputs.len();
        let waiting = open.saturating_sub(app.ask.answering.len());
        let marker = if here > 0 {
            Some(format!(" ▲ {here} input pending · Ctrl+] answer "))
        } else if waiting > 0 && app.worker_view.is_some() {
            Some(format!(" ▲ {waiting} input pending · Ctrl+O central "))
        } else {
            None
        };
        if let Some(marker) = marker {
            spans.push(Span::styled(
                marker,
                Style::default().fg(noir::GOLD).add_modifier(Modifier::BOLD),
            ));
        }
    }
    if stop_armed {
        let label = app
            .viewed_worker()
            .map_or("the worker", |w| w.label.as_str());
        spans.push(Span::styled(
            format!(" ▲ Ctrl+K again to stop {label} · any other key cancels"),
            Style::default().fg(noir::GOLD).add_modifier(Modifier::BOLD),
        ));
    } else if let Some(error) = &app.last_error {
        spans.push(Span::styled(
            format!(" ■ {error}"),
            Style::default().fg(noir::LOVE),
        ));
    } else {
        let count =
            |pred: fn(WorkerStatus) -> bool| app.workers.iter().filter(|w| pred(w.status)).count();
        let groups = [
            (
                "▲",
                "waiting",
                count(|s| s == WorkerStatus::WaitingInput),
                noir::GOLD,
            ),
            (
                "◐",
                "working",
                count(|s| matches!(s, WorkerStatus::Starting | WorkerStatus::Running)),
                noir::BLUE,
            ),
            (
                "●",
                "idle/done",
                count(|s| matches!(s, WorkerStatus::Idle | WorkerStatus::Completed)),
                noir::GREEN,
            ),
            (
                "■",
                "failed",
                count(|s| s == WorkerStatus::Failed),
                noir::LOVE,
            ),
        ];
        for (glyph, label, n, color) in groups {
            spans.push(Span::styled(
                format!(" {glyph} "),
                Style::default().fg(color),
            ));
            spans.push(Span::styled(
                format!("{n} {label} "),
                Style::default().fg(noir::SUBTLE),
            ));
        }
    }
    // While the ask box has the keyboard, Tab moves between questions.
    if !app.ask_open() {
        let toggle = if app.drawer_open {
            "Tab collapse · ↑/↓ select"
        } else {
            "Tab expand workers"
        };
        spans.push(Span::styled(
            format!("  {toggle}"),
            Style::default().fg(noir::MUTED),
        ));
    }
    let [above, row] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    rule(frame, above);
    frame.render_widget(Paragraph::new(fit_spans(spans, row.width as usize)), row);
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Renders the app into a plain-text snapshot (one line per terminal row).
pub fn render_to_string(app: &App, width: u16, height: u16) -> String {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
    terminal.draw(|frame| render(frame, app)).expect("draw");
    let buffer = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{pending, worker};
    use crate::client::AuthInfo;
    use orchestrator_protocol::{
        AgentStreamEvent, ChatRole, PendingInputKind, PendingInputRecord, ServerMessage,
    };
    use serde_json::json;

    fn connected_app() -> App {
        let mut app = App::new("ws://127.0.0.1:4390/ws");
        app.on_connected(AuthInfo {
            version: "1".into(),
            daemon_id: "daemon-abc".into(),
        });
        app
    }

    #[test]
    fn badges_pair_glyph_and_label_for_every_status() {
        assert_eq!(status_badge(WorkerStatus::Running).glyph, "◐");
        assert_eq!(
            status_badge(WorkerStatus::WaitingInput).label,
            "waiting_input"
        );
        assert_eq!(status_badge(WorkerStatus::WaitingInput).glyph, "▲");
        assert_eq!(status_badge(WorkerStatus::Completed).label, "done");
        assert_eq!(status_badge(WorkerStatus::Idle).glyph, "●");
        assert_eq!(status_badge(WorkerStatus::Failed).glyph, "■");
        assert_eq!(status_badge(WorkerStatus::Stopped).glyph, "○");
    }

    #[test]
    fn renders_worker_rows_with_status_profile_summary_and_pending_marker() {
        let mut app = connected_app();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("w1", WorkerStatus::WaitingInput, 30),
                worker("w2", WorkerStatus::Completed, 20),
            ],
            pending_inputs: vec![pending("p1", "w1")],
        });
        // The open request takes the keyboard; hidden, the drawer shows again.
        app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        app.drawer_open = true;

        let screen = render_to_string(&app, 160, 14);

        assert!(
            screen.contains("daemon daemon-abc · protocol v1"),
            "{screen}"
        );
        assert!(screen.contains("Workers (2)"), "{screen}");
        let row1 = screen.lines().find(|l| l.contains("label-w1")).unwrap();
        assert!(row1.contains("▲ waiting_input"), "{row1}");
        assert!(row1.contains("[coder]"), "{row1}");
        assert!(row1.contains("▲ 1 input"), "{row1}");
        assert!(row1.contains("summary of w1"), "{row1}");
        assert!(row1.starts_with('▌'), "selected row is highlighted: {row1}");
        let row2 = screen.lines().find(|l| l.contains("label-w2")).unwrap();
        assert!(row2.contains("● done"), "{row2}");
        assert!(screen.contains("1 waiting"), "{screen}");
        assert!(
            screen.contains("▲ 1 input pending · Ctrl+] answer"),
            "{screen}"
        );
        assert!(screen.contains(KEY_HINTS), "{screen}");
    }

    #[test]
    fn renders_empty_state_and_connection_states() {
        let mut app = connected_app();
        app.drawer_open = true;
        let screen = render_to_string(&app, 100, 12);
        assert!(screen.contains("No workers yet."), "{screen}");

        let mut app = App::new("ws://127.0.0.1:4390/ws");
        app.drawer_open = true;
        let screen = render_to_string(&app, 100, 12);
        assert!(
            screen.contains("connecting to ws://127.0.0.1:4390/ws"),
            "{screen}"
        );
        assert!(screen.contains("Waiting for the daemon"), "{screen}");

        let mut app = connected_app();
        app.on_connect_failed("daemon rejected authentication: invalid token");
        let screen = render_to_string(&app, 100, 12);
        assert!(
            screen.contains("■ daemon rejected authentication"),
            "{screen}"
        );
    }

    #[test]
    fn daemon_error_replaces_counts_in_footer() {
        let mut app = connected_app();
        app.apply(ServerMessage::Error {
            code: "invalid_message".into(),
            message: "nope".into(),
        });
        let screen = render_to_string(&app, 100, 12);
        assert!(screen.contains("■ invalid_message: nope"), "{screen}");
    }

    #[test]
    fn long_labels_are_truncated() {
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abc", 4), "abc");
    }

    fn chat_app() -> App {
        let mut app = connected_app();
        app.chat.push_user("spawn a coder for the flaky tests");
        for event in [
            AgentStreamEvent::RunStart,
            AgentStreamEvent::ThinkingDelta {
                delta: "which profile fits".into(),
            },
            AgentStreamEvent::TextDelta {
                delta: "On it.".into(),
            },
            AgentStreamEvent::ToolStart {
                call_id: "c1".into(),
                tool_name: "spawn_worker".into(),
                args: json!({"profile": "coder"}),
            },
            AgentStreamEvent::ToolEnd {
                call_id: "c1".into(),
                tool_name: "spawn_worker".into(),
                is_error: false,
                output: "ok".into(),
                duration_ms: Some(180),
            },
            AgentStreamEvent::ToolStart {
                call_id: "c2".into(),
                tool_name: "bash".into(),
                args: json!({"command": "cargo test"}),
            },
            AgentStreamEvent::ToolEnd {
                call_id: "c2".into(),
                tool_name: "bash".into(),
                is_error: true,
                output: "2 failed".into(),
                duration_ms: Some(1400),
            },
            AgentStreamEvent::ToolStart {
                call_id: "c3".into(),
                tool_name: "read".into(),
                args: json!({"path": "src/lib.rs"}),
            },
            AgentStreamEvent::MessageEnd {
                role: ChatRole::SystemNotice,
                text: "worker w1 completed".into(),
            },
            AgentStreamEvent::Error {
                message: "rate limited".into(),
            },
        ] {
            app.apply(ServerMessage::ChatEvent { event });
        }
        app
    }

    fn line_with<'a>(screen: &'a str, needle: &str) -> &'a str {
        screen
            .lines()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no line with {needle:?} in\n{screen}"))
    }

    #[test]
    fn stream_renders_each_entry_kind_with_its_glyph() {
        let app = chat_app();
        let screen = render_to_string(&app, 80, 30);

        assert!(
            line_with(&screen, "spawn a coder").starts_with("▌› spawn a coder"),
            "{screen}"
        );
        assert!(line_with(&screen, "which profile").contains("∴ which profile fits"));
        assert!(line_with(&screen, "On it.").starts_with("◆ On it."));
        let spawn = line_with(&screen, "spawn_worker");
        assert!(spawn.contains("▸ spawn_worker  coder"), "{spawn}");
        assert!(
            spawn.trim_end().ends_with("ok · 180ms"),
            "result is right-aligned: {spawn}"
        );
        assert!(
            line_with(&screen, "▸ bash")
                .trim_end()
                .ends_with("failed · 1.4s")
        );
        assert!(line_with(&screen, "▸ read").trim_end().ends_with("running"));
        assert!(line_with(&screen, "worker w1 completed").contains("◇ worker w1 completed"));
        assert!(line_with(&screen, "rate limited").contains("■ rate limited"));
        assert!(line_with(&screen, "working…").contains("◐ working… Esc to abort"));
    }

    #[test]
    fn empty_stream_shows_the_orchestrator_banner_and_composer_placeholder() {
        let app = connected_app();
        let screen = render_to_string(&app, 160, 12);
        assert!(screen.contains("Central orchestrator"), "{screen}");
        assert!(
            line_with(&screen, COMPOSER_PLACEHOLDER).contains("› "),
            "{screen}"
        );
        assert!(screen.contains(KEY_HINTS), "{screen}");
        assert!(!screen.contains("working…"), "{screen}");
    }

    #[test]
    fn long_assistant_text_wraps_inside_the_stream() {
        let mut app = connected_app();
        app.apply(ServerMessage::ChatEvent {
            event: AgentStreamEvent::MessageEnd {
                role: ChatRole::Assistant,
                text: "alpha beta gamma delta epsilon zeta eta theta".into(),
            },
        });
        let screen = render_to_string(&app, 24, 12);
        assert!(screen.contains("◆ alpha beta gamma"), "{screen}");
        assert!(screen.contains("  delta epsilon zeta"), "{screen}");
        assert!(screen.contains("  eta theta"), "{screen}");
    }

    fn render_buffer(app: &App, width: u16, height: u16) -> ratatui::buffer::Buffer {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
        terminal.draw(|frame| render(frame, app)).expect("draw");
        terminal.backend().buffer().clone()
    }

    /// Row index and text of the first row containing `needle`.
    fn row_with(buffer: &ratatui::buffer::Buffer, needle: &str) -> (u16, String) {
        (0..buffer.area.height)
            .map(|y| {
                let text: String = (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect();
                (y, text)
            })
            .find(|(_, text)| text.contains(needle))
            .unwrap_or_else(|| panic!("no row with {needle:?}"))
    }

    /// Column of the first cell of `needle` in `text` (one cell per char).
    fn col_of(text: &str, needle: &str) -> u16 {
        text.find(needle)
            .map(|byte| text[..byte].chars().count() as u16)
            .expect("needle in row")
    }

    #[test]
    fn user_turns_sit_on_a_rose_edged_band_apart_from_assistant_text() {
        let mut app = connected_app();
        app.chat.push_user("spawn a coder");
        for event in [
            AgentStreamEvent::MessageEnd {
                role: ChatRole::Assistant,
                text: "On it.".into(),
            },
            AgentStreamEvent::MessageEnd {
                role: ChatRole::SystemNotice,
                text: "worker w1 finished".into(),
            },
        ] {
            app.apply(ServerMessage::ChatEvent { event });
        }
        let (width, height) = (60, 20);
        let buffer = render_buffer(&app, width, height);

        // User turn: rose edge + rose prompt on an `overlay` band spanning the stream.
        let (user, text) = row_with(&buffer, "spawn a coder");
        assert!(text.starts_with("▌› spawn a coder"), "{text}");
        let edge = &buffer[(0, user)];
        assert_eq!(edge.fg, noir::ROSE);
        assert_eq!(edge.bg, noir::OVERLAY);
        assert_eq!(buffer[(1, user)].fg, noir::ROSE);
        assert!(buffer[(1, user)].modifier.contains(Modifier::BOLD));
        let body = &buffer[(col_of(&text, "spawn"), user)];
        assert_eq!((body.fg, body.bg), (noir::TEXT, noir::OVERLAY));
        assert_eq!(
            buffer[(width - 2, user)].bg,
            noir::OVERLAY,
            "the band spans the stream width"
        );

        // Assistant turn: its own marker, open prose on the base background.
        let (assistant, text) = row_with(&buffer, "On it.");
        assert!(text.starts_with("◆ On it."), "{text}");
        assert_eq!(buffer[(0, assistant)].fg, noir::IRIS);
        let prose = &buffer[(col_of(&text, "On"), assistant)];
        assert_eq!((prose.fg, prose.bg), (noir::TEXT, noir::BASE));
        assert_eq!(buffer[(width - 2, assistant)].bg, noir::BASE);
        assert!(
            assistant > user + 1,
            "a blank row separates the user turn from the reply"
        );

        // System notice stays tertiary: muted glyph, subtle text, no band.
        let (notice, text) = row_with(&buffer, "worker w1 finished");
        assert!(text.starts_with("◇ worker w1 finished"), "{text}");
        assert_eq!(buffer[(0, notice)].fg, noir::MUTED);
        let note = &buffer[(col_of(&text, "worker"), notice)];
        assert_eq!((note.fg, note.bg), (noir::SUBTLE, noir::BASE));
    }

    #[test]
    fn assistant_replies_render_markdown_and_user_messages_stay_plain() {
        let mut app = connected_app();
        app.chat.push_user("use **bold** please");
        app.apply(ServerMessage::ChatEvent {
            event: AgentStreamEvent::MessageEnd {
                role: ChatRole::Assistant,
                text: "**Plan**\n- run `cargo test`\n\n```rust\nlet x = 1;\n```".into(),
            },
        });
        let buffer = render_buffer(&app, 50, 24);

        let (_, user) = row_with(&buffer, "please");
        assert!(user.contains("› use **bold** please"), "{user}");

        let (plan, text) = row_with(&buffer, "Plan");
        assert!(text.starts_with("◆ Plan"), "{text}");
        assert!(buffer[(2, plan)].modifier.contains(Modifier::BOLD));
        let (item, text) = row_with(&buffer, "run cargo test");
        assert!(text.starts_with("  • run cargo test"), "{text}");
        assert_eq!(buffer[(col_of(&text, "cargo"), item)].fg, noir::FOAM);
        let (code, text) = row_with(&buffer, "let x = 1;");
        assert!(text.starts_with("  │ let x = 1;"), "{text}");
        assert_eq!(buffer[(4, code)].bg, noir::SURFACE);
        assert!(row_with(&buffer, "╭─ rust").1.starts_with("  ╭─ rust"));
    }

    fn image_attachment(name: &str, size: usize) -> crate::attach::Attachment {
        crate::attach::Attachment {
            name: name.into(),
            mime_type: "image/png".into(),
            bytes: vec![0; size],
        }
    }

    #[test]
    fn composer_shows_attachment_chips_above_the_text() {
        let mut app = connected_app();
        app.attachments = vec![
            image_attachment("captura.png", 1_258_291),
            image_attachment("b.png", 820),
        ];
        app.on_paste("describe these");
        let buffer = render_buffer(&app, 100, 14);
        let (chips, text) = row_with(&buffer, "captura.png");
        assert!(
            text.contains("▣ captura.png · 1.2 MB") && text.contains("▣ b.png · 820 B"),
            "{text}"
        );
        assert!(text.contains("Ctrl+X remove"), "{text}");
        assert_eq!(buffer[(col_of(&text, "▣"), chips)].fg, noir::IRIS);
        let (composer, _) = row_with(&buffer, "› describe these");
        assert_eq!(composer, chips + 1);
    }

    #[test]
    fn user_turns_show_their_image_chips_on_the_band() {
        let mut app = connected_app();
        app.chat
            .push_user_with_images("look", vec!["shot.png · 12 KB".into()]);
        app.chat.push_user_with_images("", vec!["image 1".into()]);
        let buffer = render_buffer(&app, 60, 16);
        let (text_row, _) = row_with(&buffer, "› look");
        let (chips, text) = row_with(&buffer, "shot.png");
        assert_eq!(chips, text_row + 1);
        assert!(text.starts_with("▌  ▣ shot.png · 12 KB"), "{text}");
        assert_eq!(
            buffer[(58, chips)].bg,
            noir::OVERLAY,
            "the band spans the stream width"
        );
        let (_, alone) = row_with(&buffer, "image 1");
        assert!(alone.starts_with("▌› ▣ image 1"), "{alone}");
    }

    #[test]
    fn multiline_user_messages_keep_the_band_on_every_row() {
        let mut app = connected_app();
        app.chat.push_user("first line\nsecond line");
        let buffer = render_buffer(&app, 40, 12);
        let (first, _) = row_with(&buffer, "first line");
        let (second, text) = row_with(&buffer, "second line");
        assert_eq!(second, first + 1);
        assert!(text.starts_with("▌  second line"), "{text}");
        assert_eq!(buffer[(0, second)].fg, noir::ROSE);
        assert_eq!(buffer[(38, second)].bg, noir::OVERLAY);
    }

    #[test]
    fn render_records_the_scroll_limit_so_the_wheel_stops_at_the_top() {
        use ratatui::crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};

        let mut app = connected_app();
        for n in 0..40 {
            app.chat.push_user(format!("message {n:02}"));
        }
        let wheel = |kind| MouseEvent {
            kind,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        let at_bottom = render_to_string(&app, 60, 16);
        for _ in 0..200 {
            app.on_mouse(wheel(MouseEventKind::ScrollUp));
        }
        let at_top = render_to_string(&app, 60, 16);
        assert!(at_top.contains("message 00"), "{at_top}");
        assert_ne!(at_top, at_bottom);

        app.on_mouse(wheel(MouseEventKind::ScrollDown));
        let after_one_tick = render_to_string(&app, 60, 16);
        assert_ne!(
            after_one_tick, at_top,
            "one tick down moves the view right after hitting the top"
        );
    }

    #[test]
    fn stream_follows_the_newest_output_and_page_up_scrolls_back() {
        let mut app = connected_app();
        for n in 0..40 {
            app.chat.push_user(format!("message {n:02}"));
        }
        let screen = render_to_string(&app, 60, 16);
        assert!(screen.contains("message 39"), "{screen}");
        assert!(!screen.contains("message 00"), "{screen}");

        app.stream_scroll = 200;
        let screen = render_to_string(&app, 60, 16);
        assert!(
            screen.contains("message 00"),
            "scroll clamps at the top: {screen}"
        );
        assert!(!screen.contains("message 39"), "{screen}");
    }

    #[test]
    fn drawer_is_collapsed_by_default_and_tab_expands_it_above_the_composer() {
        let mut app = connected_app();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("w1", WorkerStatus::Running, 30),
                worker("w2", WorkerStatus::Completed, 20),
            ],
            pending_inputs: vec![],
        });
        let screen = render_to_string(&app, 100, 16);
        assert!(!screen.contains("label-w1"), "{screen}");
        let strip = line_with(&screen, "Workers (2)");
        assert!(
            strip.contains("1 working") && strip.contains("1 idle/done"),
            "{strip}"
        );
        assert!(strip.contains("Tab expand"), "{strip}");

        app.drawer_open = true;
        let screen = render_to_string(&app, 100, 16);
        let lines: Vec<&str> = screen.lines().collect();
        let row = lines.iter().position(|l| l.contains("label-w1")).unwrap();
        let strip = lines
            .iter()
            .position(|l| l.contains("Workers (2)"))
            .unwrap();
        let composer = lines
            .iter()
            .position(|l| l.contains(COMPOSER_PLACEHOLDER))
            .unwrap();
        assert!(row < strip && strip < composer, "{screen}");
        assert!(lines[strip].contains("Tab collapse"), "{screen}");
    }

    #[test]
    fn header_is_a_surface_bar_ruled_off_from_the_chat() {
        let app = connected_app();
        let buffer = render_buffer(&app, 80, 24);
        assert_eq!(buffer[(0, 0)].bg, noir::SURFACE);
        assert_eq!(buffer[(79, 0)].bg, noir::SURFACE);
        for x in 0..80 {
            assert_eq!(buffer[(x, 1)].symbol(), "─");
            assert_eq!(buffer[(x, 1)].fg, noir::BORDER);
        }
        let screen = render_to_string(&app, 80, 24);
        let header = screen.lines().next().unwrap();
        assert!(header.trim_end().ends_with('…'), "{header}");
    }

    #[test]
    fn bottom_zone_separates_chat_strip_composer_and_hints() {
        let app = connected_app();
        let screen = render_to_string(&app, 80, 24);
        let lines: Vec<&str> = screen.lines().collect();
        let n = lines.len();
        // rule · strip · pad · prompt · pad · hints
        assert!(lines[n - 6].chars().all(|c| c == '─'), "{screen}");
        assert!(lines[n - 5].contains("Workers (0)"), "{screen}");
        assert!(lines[n - 4].trim().is_empty(), "{screen}");
        assert!(lines[n - 3].starts_with(" › "), "{screen}");
        assert!(lines[n - 2].trim().is_empty(), "{screen}");
        assert!(lines[n - 1].contains("Enter send"), "{screen}");
        let buffer = render_buffer(&app, 80, 24);
        for y in [21u16, 20, 22] {
            assert_eq!(buffer[(40, y)].bg, noir::SURFACE);
        }
    }

    #[test]
    fn rows_are_clipped_with_an_ellipsis_at_80_columns() {
        let mut app = connected_app();
        app.drawer_open = true;
        let mut worker = worker("w1", WorkerStatus::Running, 30);
        worker.latest_summary = "a very long summary ".repeat(10);
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![worker],
            pending_inputs: vec![],
        });
        let screen = render_to_string(&app, 80, 24);
        let lines: Vec<&str> = screen.lines().collect();
        let n = lines.len();
        for row in [
            line_with(&screen, "a very long"),
            lines[n - 5],
            lines[n - 1],
        ] {
            assert!(row.trim_end().ends_with('…'), "{screen}");
            assert!(row.chars().count() <= 80, "{screen}");
        }
    }

    #[test]
    fn fit_spans_keeps_short_rows_and_cuts_long_ones() {
        let short = fit_spans(vec![Span::raw("abc")], 5);
        assert_eq!(short.to_string(), "abc");
        let long = fit_spans(vec![Span::raw("abc "), Span::raw("defgh")], 6);
        assert_eq!(long.to_string(), "abc d…");
        let at_blank = fit_spans(vec![Span::raw("abc   xyz")], 6);
        assert_eq!(at_blank.to_string(), "abc…");
        let at_dot = fit_spans(vec![Span::raw("ab · cd")], 6);
        assert_eq!(at_dot.to_string(), "ab…");
        let at_dot = fit_spans(vec![Span::raw("ab · cd")], 6);
        assert_eq!(at_dot.to_string(), "ab…");
    }

    #[test]
    fn composer_shows_typed_multiline_text() {
        let mut app = connected_app();
        app.on_paste("first line\nsecond line");
        let screen = render_to_string(&app, 80, 14);
        assert!(
            line_with(&screen, "first line").contains("› first line"),
            "{screen}"
        );
        assert!(
            line_with(&screen, "second line").starts_with("   second line"),
            "{screen}"
        );
        assert!(!screen.contains(COMPOSER_PLACEHOLDER), "{screen}");
    }

    #[test]
    fn wrap_splits_on_words_and_hard_splits_long_words() {
        assert_eq!(wrap("ab cd ef", 5), ["ab cd", "ef"]);
        assert_eq!(wrap("abcdefg", 3), ["abc", "def", "g"]);
        assert_eq!(wrap("a\n\nb", 5), ["a", "", "b"]);
        assert_eq!(wrap("", 5), [""]);
    }

    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn ctrl(app: &mut App, c: char) {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    }

    /// The central chat of `chat_app`, with worker `w1` open in the direct view.
    fn worker_view_app() -> App {
        let mut app = chat_app();
        let mut record = worker("w1", WorkerStatus::Running, 5);
        record.label = "auth tests".into();
        record.cwd = Some("/home/me/work/pharo-api".into());
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![record],
            pending_inputs: vec![],
        });
        ctrl(&mut app, 'o');
        app
    }

    fn worker_event(app: &mut App, event: AgentStreamEvent) {
        app.apply(ServerMessage::WorkerEvent {
            worker_id: "w1".into(),
            event,
        });
    }

    fn tool(app: &mut App, n: usize, is_error: bool) {
        worker_event(
            app,
            AgentStreamEvent::ToolStart {
                call_id: format!("t{n}"),
                tool_name: "read".into(),
                args: json!({"path": format!("src/file{n}.rs")}),
            },
        );
        worker_event(
            app,
            AgentStreamEvent::ToolEnd {
                call_id: format!("t{n}"),
                tool_name: "read".into(),
                is_error,
                output: String::new(),
                duration_ms: Some(12),
            },
        );
    }

    #[test]
    fn worker_view_replaces_the_central_stream_with_a_way_back() {
        let mut app = worker_view_app();
        let empty = render_to_string(&app, 160, 24);
        assert!(
            line_with(&empty, "auth tests · isolated worker").contains("write to it below"),
            "{empty}"
        );

        app.worker_view
            .as_mut()
            .unwrap()
            .stream
            .push_user("also run clippy");
        worker_event(
            &mut app,
            AgentStreamEvent::TextDelta {
                delta: "Running **clippy** now.".into(),
            },
        );
        let screen = render_to_string(&app, 160, 24);

        let banner = screen.lines().nth(2).unwrap();
        assert!(banner.starts_with(" ← Central (Esc · Ctrl+O)"), "{banner}");
        assert!(
            banner.contains("◐ running  auth tests  [coder]  /home/me/work/pharo-api"),
            "{banner}"
        );
        assert!(
            banner.trim_end().ends_with("direct worker view"),
            "{banner}"
        );
        assert!(
            line_with(&screen, "also run clippy").starts_with("▌› also run clippy"),
            "worker turns reuse the user band: {screen}"
        );
        assert!(
            line_with(&screen, "clippy now").starts_with("◆ Running clippy now."),
            "worker replies are rendered as markdown: {screen}"
        );
        assert!(screen.contains("◐ working… Esc to abort"), "{screen}");
        assert!(
            !screen.contains("spawn a coder") && !screen.contains("On it."),
            "the central chat is hidden: {screen}"
        );
        assert!(
            screen.contains("› Write directly to auth tests…"),
            "{screen}"
        );
        assert!(screen.contains(WORKER_KEY_HINTS), "{screen}");
        assert!(!screen.contains(KEY_HINTS), "{screen}");

        // Back in the central chat nothing of the worker view remains.
        ctrl(&mut app, 'o');
        let screen = render_to_string(&app, 200, 30);
        assert!(screen.contains("▌› spawn a coder"), "{screen}");
        assert!(!screen.contains("← Central"), "{screen}");
        assert!(!screen.contains("also run clippy"), "{screen}");
        assert!(screen.contains(KEY_HINTS), "{screen}");
    }

    #[test]
    fn worker_view_keeps_thinking_and_long_tool_runs_compact() {
        let mut app = worker_view_app();
        worker_event(
            &mut app,
            AgentStreamEvent::ThinkingDelta {
                delta: format!("first thought\n{}the tail", "word ".repeat(60)),
            },
        );
        for n in 1..=6 {
            tool(&mut app, n, n == 2);
        }
        worker_event(
            &mut app,
            AgentStreamEvent::TextDelta {
                delta: "Done.".into(),
            },
        );
        tool(&mut app, 7, false);
        let screen = render_to_string(&app, 80, 30);

        let thinking: Vec<&str> = screen.lines().filter(|l| l.contains('∴')).collect();
        assert_eq!(thinking.len(), 1, "{screen}");
        assert!(thinking[0].starts_with("∴ …"), "{}", thinking[0]);
        assert!(
            thinking[0].trim_end().ends_with("the tail"),
            "{}",
            thinking[0]
        );
        assert!(!screen.contains("first thought"), "{screen}");

        assert!(
            screen.contains("··· 3 earlier tool calls (1 failed)"),
            "{screen}"
        );
        for hidden in 1..=3 {
            assert!(!screen.contains(&format!("file{hidden}.rs")), "{screen}");
        }
        for shown in 4..=7 {
            assert!(screen.contains(&format!("file{shown}.rs")), "{screen}");
        }

        // The central chat shows thinking in full.
        let central = chat_app();
        assert!(render_to_string(&central, 80, 30).contains("∴ which profile fits"));
    }

    #[test]
    fn armed_stop_is_announced_in_the_status_strip() {
        let mut app = worker_view_app();
        ctrl(&mut app, 'k');
        let screen = render_to_string(&app, 120, 20);
        assert!(
            screen.contains("▲ Ctrl+K again to stop auth tests · any other key cancels"),
            "{screen}"
        );
        app.on_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert!(!render_to_string(&app, 120, 20).contains("again to stop"));
    }

    #[test]
    fn key_hints_name_the_worker_view_keys() {
        assert!(KEY_HINTS.contains("Ctrl+O worker"));
        for hint in [
            "Enter send to worker",
            "Esc abort/back",
            "Ctrl+O central",
            "Ctrl+K ×2 stop",
        ] {
            assert!(WORKER_KEY_HINTS.contains(hint), "{hint}");
        }
    }

    // --- needs_input ask box (T5, S7) ---

    fn ask_app() -> App {
        let mut app = connected_app();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("w1", WorkerStatus::WaitingInput, 30),
                worker("w2", WorkerStatus::Running, 20),
            ],
            pending_inputs: vec![],
        });
        app
    }

    fn needs(
        id: &str,
        worker_id: &str,
        kind: PendingInputKind,
        prompt: &str,
        options: &[&str],
    ) -> ServerMessage {
        ServerMessage::WorkerNeedsInput {
            input: PendingInputRecord {
                kind,
                prompt: prompt.into(),
                options: (!options.is_empty())
                    .then(|| options.iter().map(|o| o.to_string()).collect()),
                ..pending(id, worker_id)
            },
        }
    }

    #[test]
    fn the_ask_box_shows_who_asks_the_question_and_its_choices() {
        let mut app = ask_app();
        app.apply(needs(
            "p1",
            "w1",
            PendingInputKind::Confirm,
            "Isolate SQLite per test?",
            &[],
        ));
        let screen = render_to_string(&app, 160, 30);
        assert!(
            screen.contains("▲ NEEDS INPUT · label-w1  [coder]"),
            "{screen}"
        );
        assert!(screen.contains("Isolate SQLite per test?"), "{screen}");
        let approve = line_with(&screen, "Approve");
        assert!(approve.contains("› Approve"), "focused row: {approve}");
        assert!(!line_with(&screen, "Reject").contains('›'), "{screen}");
        assert!(screen.contains("Cancel request"), "{screen}");
        assert!(screen.contains(ASK_KEY_HINTS), "{screen}");
        assert!(!screen.contains(KEY_HINTS), "{screen}");
        assert!(!screen.contains("Tab expand workers"), "{screen}");
        // Below it the composer keeps its draft.
        assert!(screen.contains(COMPOSER_PLACEHOLDER), "{screen}");

        // Down moves the marker; a second request adds a position and Tab hint.
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.apply(ServerMessage::ChatNeedsInput {
            request_id: "c1".into(),
            kind: PendingInputKind::Confirm,
            prompt: "Spawn a reviewer?".into(),
            options: None,
        });
        let screen = render_to_string(&app, 160, 30);
        assert!(
            line_with(&screen, "Reject").contains("› Reject"),
            "{screen}"
        );
        assert!(
            line_with(&screen, "NEEDS INPUT").contains("2/2 · Tab next"),
            "{screen}"
        );
        app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        let screen = render_to_string(&app, 160, 30);
        assert!(screen.contains("▲ NEEDS INPUT · Central"), "{screen}");
        assert!(
            line_with(&screen, "NEEDS INPUT").contains("1/2 · Tab next"),
            "{screen}"
        );
        assert!(screen.contains("Spawn a reviewer?"), "{screen}");
    }

    #[test]
    fn the_ask_box_sits_on_a_gold_edged_surface_band() {
        let mut app = ask_app();
        app.apply(needs("p1", "w1", PendingInputKind::Confirm, "Go?", &[]));
        let buffer = render_buffer(&app, 120, 24);
        let (row, text) = row_with(&buffer, "NEEDS INPUT");
        assert_eq!(buffer[(0, row)].symbol(), "▌");
        assert_eq!(buffer[(0, row)].fg, noir::GOLD);
        assert_eq!(buffer[(col_of(&text, "NEEDS"), row)].fg, noir::GOLD);
        assert_eq!(buffer[(110, row)].bg, noir::SURFACE);
        let (row, text) = row_with(&buffer, "› Approve");
        assert_eq!(buffer[(col_of(&text, "Approve"), row)].bg, noir::SELECTION);
    }

    #[test]
    fn select_lists_options_and_input_shows_a_field_with_the_cursor() {
        let mut app = ask_app();
        app.apply(needs(
            "p1",
            "w1",
            PendingInputKind::Select,
            "Which database?",
            &["sqlite", "postgres"],
        ));
        let screen = render_to_string(&app, 120, 30);
        assert!(
            line_with(&screen, "sqlite").contains("› sqlite"),
            "{screen}"
        );
        assert!(screen.contains("postgres"), "{screen}");
        assert!(screen.contains("Cancel request"), "{screen}");

        let mut app = ask_app();
        app.apply(needs(
            "p1",
            "w1",
            PendingInputKind::Input,
            "Branch name?",
            &[],
        ));
        let screen = render_to_string(&app, 120, 30);
        assert!(screen.contains("› Type your answer…"), "{screen}");
        for c in "feat/x".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        terminal.draw(|frame| render(frame, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let (row, text) = row_with(&buffer, "› feat/x");
        let cursor = terminal.get_cursor_position().unwrap();
        assert_eq!(cursor.y, row, "the cursor is in the answer field");
        assert_eq!(cursor.x, col_of(&text, "feat/x") + 6);
    }

    #[test]
    fn hidden_the_box_leaves_the_stream_and_a_marker_in_the_status_strip() {
        let mut app = ask_app();
        app.apply(needs("p1", "w1", PendingInputKind::Confirm, "Go on?", &[]));
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        let screen = render_to_string(&app, 160, 30);
        assert!(!screen.contains("NEEDS INPUT"), "{screen}");
        assert!(
            screen.contains("▲ 1 input pending · Ctrl+] answer"),
            "{screen}"
        );
        assert!(screen.contains(KEY_HINTS), "{screen}");
    }

    #[test]
    fn the_worker_view_points_to_requests_waiting_elsewhere() {
        let mut app = ask_app();
        app.apply(ServerMessage::ChatNeedsInput {
            request_id: "c1".into(),
            kind: PendingInputKind::Confirm,
            prompt: "Spawn?".into(),
            options: None,
        });
        // Opens w1 (selected), which has no request of its own.
        app.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        let screen = render_to_string(&app, 160, 30);
        assert!(!screen.contains("NEEDS INPUT"), "{screen}");
        assert!(
            screen.contains("▲ 1 input pending · Ctrl+O central"),
            "{screen}"
        );
        assert!(screen.contains(WORKER_KEY_HINTS), "{screen}");
    }

    #[test]
    fn asked_entries_mark_where_a_request_happened() {
        let mut app = connected_app();
        app.apply(ServerMessage::ChatEvent {
            event: AgentStreamEvent::NeedsInput {
                request_id: "c1".into(),
                input_kind: PendingInputKind::Confirm,
                prompt: "Spawn a reviewer?".into(),
                options: None,
            },
        });
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        let screen = render_to_string(&app, 120, 20);
        assert!(screen.contains("▲ asked: Spawn a reviewer?"), "{screen}");
        assert!(!screen.contains("input requested"), "{screen}");
    }

    #[test]
    fn ask_key_hints_name_the_ask_box_keys() {
        for hint in [
            "↑/↓ j/k choose",
            "Enter answer",
            "Tab/Shift+Tab next question",
            "Esc/Ctrl+] hide",
        ] {
            assert!(ASK_KEY_HINTS.contains(hint), "{hint}");
        }
        assert!(ASK_KEY_HINTS.chars().count() < 159);
    }

    fn usage(tokens: u64, model: Option<&str>) -> orchestrator_protocol::ContextUsage {
        orchestrator_protocol::ContextUsage {
            tokens: Some(tokens),
            context_window: 200_000,
            percent: None,
            model: model.map(str::to_string),
            thinking_level: None,
            totals: None,
        }
    }

    /// Foreground of the meter cells in the row holding `needle`.
    fn meter_colors(buffer: &ratatui::buffer::Buffer, needle: &str) -> Vec<(String, Color)> {
        let (y, _) = row_with(buffer, needle);
        (0..buffer.area.width)
            .map(|x| &buffer[(x, y)])
            .filter(|cell| matches!(cell.symbol(), "▰" | "▱"))
            .map(|cell| (cell.symbol().to_string(), cell.fg))
            .collect()
    }

    #[test]
    fn header_shows_central_model_and_a_colored_context_meter() {
        let mut app = connected_app();
        let screen = render_to_string(&app, 160, 10);
        let header = screen.lines().next().unwrap();
        assert!(
            !header.contains("central ·"),
            "no usage, no meter: {header}"
        );
        assert!(!header.contains('▱'), "{header}");

        app.apply(ServerMessage::ChatContextUsage {
            usage: Some(usage(42_000, Some("anthropic/claude-sonnet-4"))),
        });
        let screen = render_to_string(&app, 160, 10);
        let header = screen.lines().next().unwrap();
        assert!(
            header
                .trim_end()
                .ends_with("central · claude-sonnet-4 ▰▰▱▱▱▱▱▱ 42k/200k 21%"),
            "{header}"
        );
        assert!(
            header.contains("● daemon daemon-abc · protocol v1"),
            "{header}"
        );
        let buffer = render_buffer(&app, 160, 10);
        let meter = meter_colors(&buffer, "42k/200k");
        assert_eq!(meter.len(), 8);
        assert_eq!(meter[0], ("▰".to_string(), noir::FOAM));
        assert_eq!(meter[7], ("▱".to_string(), noir::MUTED));
    }

    #[test]
    fn meter_turns_gold_then_love_as_the_window_fills() {
        let mut app = connected_app();
        for (tokens, color) in [(130_000, noir::GOLD), (180_000, noir::LOVE)] {
            app.apply(ServerMessage::ChatContextUsage {
                usage: Some(usage(tokens, None)),
            });
            let buffer = render_buffer(&app, 160, 10);
            let meter = meter_colors(&buffer, "/200k");
            assert!(
                meter
                    .iter()
                    .filter(|(s, _)| s == "▰")
                    .all(|(_, c)| *c == color)
            );
            let (y, text) = row_with(&buffer, "/200k");
            let pct = col_of(&text, "%") - 1;
            assert_eq!(buffer[(pct, y)].fg, color, "{text}");
        }
        let screen = render_to_string(&app, 160, 10);
        assert!(
            screen
                .lines()
                .next()
                .unwrap()
                .contains("central · ▰▰▰▰▰▰▰▱ 180k/200k 90%")
        );
    }

    #[test]
    fn narrow_headers_shorten_the_url_before_the_meter() {
        let mut app = connected_app();
        app.apply(ServerMessage::ChatContextUsage {
            usage: Some(usage(42_000, Some("anthropic/claude-sonnet-4"))),
        });
        let screen = render_to_string(&app, 110, 10);
        let header = screen.lines().next().unwrap();
        assert!(
            header.contains("central · claude-sonnet-4 ▰▰▱▱▱▱▱▱ 42k/200k 21%"),
            "{header}"
        );
        assert!(header.contains("● daemon daemon-abc"), "{header}");
        assert!(header.contains('…'), "{header}");

        let screen = render_to_string(&app, 70, 10);
        let header = screen.lines().next().unwrap();
        assert!(header.contains("42k/200k"), "the numbers stay: {header}");
        assert!(header.contains("● "), "{header}");
        assert!(
            !header.contains("claude-sonnet-4"),
            "the model goes first: {header}"
        );
    }

    #[test]
    fn worker_banner_and_drawer_rows_show_each_worker_usage() {
        let mut app = connected_app();
        let mut w1 = worker("w1", WorkerStatus::Running, 30);
        w1.model = Some("openai/gpt-5".into());
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![w1, worker("w2", WorkerStatus::Idle, 20)],
            pending_inputs: vec![],
        });
        app.apply(ServerMessage::WorkerContextUsage {
            worker_id: "w1".into(),
            usage: usage(12_000, None),
        });
        app.drawer_open = true;
        let screen = render_to_string(&app, 160, 14);
        let row1 = screen.lines().find(|l| l.contains("label-w1")).unwrap();
        assert!(
            row1.contains("[coder]  12k/200k·6%  summary of w1"),
            "{row1}"
        );
        let row2 = screen.lines().find(|l| l.contains("label-w2")).unwrap();
        assert!(
            row2.contains("[coder]  summary of w2"),
            "no usage yet: {row2}"
        );

        app.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        let screen = render_to_string(&app, 160, 14);
        let banner = screen.lines().find(|l| l.contains(BACK_HINT)).unwrap();
        assert!(
            banner.contains("gpt-5 ▰▱▱▱▱▱▱▱ 12k/200k 6%  direct worker view"),
            "model falls back to the worker record: {banner}"
        );
        assert!(!banner.contains("central ·"), "{banner}");

        // The usage's own model wins over the record's.
        app.apply(ServerMessage::WorkerContextUsage {
            worker_id: "w1".into(),
            usage: usage(12_000, Some("openai/gpt-5-mini")),
        });
        let screen = render_to_string(&app, 160, 14);
        let banner = screen.lines().find(|l| l.contains(BACK_HINT)).unwrap();
        assert!(banner.contains("gpt-5-mini ▰▱"), "{banner}");
    }

    #[test]
    fn help_overlay_lists_the_keys_by_context() {
        let mut app = connected_app();
        app.chat.push_user("hello there");
        app.on_key(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
        let screen = render_to_string(&app, 120, 40);
        assert!(screen.contains("Keys · F1/Esc close"), "{screen}");
        for row in [
            "Enter",
            "Send the message",
            "Shift/Alt+Enter",
            "Ctrl+V",
            "Ctrl+O",
            "Ctrl+K ×2",
            "Ctrl+]",
            "Tab",
            "Shift+drag",
            "Ctrl-R",
            "Ctrl-C",
            "F1",
        ] {
            assert!(screen.contains(row), "{row} missing:\n{screen}");
        }
        for section in ["Chat", "Worker view", "Input requests", "View"] {
            assert!(screen.contains(section), "{section} missing:\n{screen}");
        }
        // Small terminals still render without panicking.
        let tiny = render_to_string(&app, 30, 8);
        assert!(tiny.contains("Keys"), "{tiny}");
    }

    #[test]
    fn every_footer_names_f1_help_and_fits_160_columns() {
        for hints in [KEY_HINTS, WORKER_KEY_HINTS, ASK_KEY_HINTS] {
            assert!(hints.contains("F1 help"), "{hints}");
            assert!(hints.chars().count() < 159, "{hints}");
        }
    }

    #[test]
    fn header_shows_the_reconnect_countdown_and_the_way_to_skip_it() {
        let mut app = connected_app();
        app.on_server_event(crate::client::ServerEvent::Closed("connection lost".into()));
        let header = render_to_string(&app, 120, 10)
            .lines()
            .next()
            .unwrap()
            .to_string();
        assert!(
            header.contains("○ disconnected: connection lost"),
            "{header}"
        );

        app.on_link_retrying(
            3,
            std::time::Duration::from_millis(2_000),
            "connection refused".into(),
        );
        let header = render_to_string(&app, 120, 10)
            .lines()
            .next()
            .unwrap()
            .to_string();
        assert!(
            header.contains(
                "◐ reconnecting: attempt 3 failed, retry after 2s · Ctrl-R now · connection refused"
            ),
            "{header}"
        );
        app.on_link_retrying(1, std::time::Duration::from_millis(500), "x".into());
        let header = render_to_string(&app, 120, 10)
            .lines()
            .next()
            .unwrap()
            .to_string();
        assert!(
            header.contains("reconnecting: attempt 1 failed, retry after 0.5s"),
            "{header}"
        );
    }

    #[test]
    fn model_picker_opens_filters_cycles_thinking_and_applies_for_central_and_workers() {
        use orchestrator_protocol::{ClientMessage, ModelInfo};

        let mut app = connected_app();
        let mut w = worker("w1", WorkerStatus::Idle, 10);
        w.label = "refactor".into();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![w],
            pending_inputs: vec![],
        });

        // Ctrl+P opens picker for Central and requests model.list.
        let reqs = app.on_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        assert_eq!(reqs, vec![ClientMessage::ModelList { runtime: None }]);
        assert!(app.model_picker.is_some());

        app.apply(ServerMessage::ModelSnapshot {
            runtime: "gentle-shell".into(),
            models: vec![
                ModelInfo {
                    id: "claude-bridge/claude-sonnet-5-5".into(),
                    provider: "claude-bridge".into(),
                    model_id: "claude-sonnet-5-5".into(),
                    display_name: None,
                    context_window: Some(1_000_000),
                    max_output_tokens: Some(128_000),
                    supports_thinking: true,
                    supports_images: true,
                    thinking_levels: vec![
                        "off".into(),
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                    ],
                },
                ModelInfo {
                    id: "openai-codex/gpt-6-luna".into(),
                    provider: "openai-codex".into(),
                    model_id: "gpt-6-luna".into(),
                    display_name: None,
                    context_window: Some(272_000),
                    max_output_tokens: Some(128_000),
                    supports_thinking: true,
                    supports_images: true,
                    thinking_levels: vec!["low".into(), "medium".into(), "high".into()],
                },
            ],
            central_model: None,
            central_thinking: None,
            default_worker_model: None,
            default_worker_thinking: None,
        });

        let screen = render_to_string(&app, 120, 28);
        assert!(screen.contains("Model · Central"), "{screen}");
        assert!(screen.contains("claude-sonnet-5-5"), "{screen}");
        assert!(screen.contains("gpt-6-luna"), "{screen}");

        // Filter by typing "luna", cycle thinking with Tab, press Enter -> ChatSetModel.
        for ch in "luna".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        let sent = app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            sent,
            vec![ClientMessage::ChatSetModel {
                model: "openai-codex/gpt-6-luna".into(),
                thinking: Some("low".into()),
            }]
        );
        assert!(app.model_picker.is_none());

        // Inside direct worker view, Ctrl+P targets that worker directly -> WorkerSetModel.
        ctrl(&mut app, 'o');
        ctrl(&mut app, 'p');
        let worker_screen = render_to_string(&app, 120, 28);
        assert!(
            worker_screen.contains("Model · Worker (refactor)"),
            "{worker_screen}"
        );
        app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        let worker_sent = app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            worker_sent,
            vec![ClientMessage::WorkerSetModel {
                worker_id: "w1".into(),
                model: "claude-bridge/claude-sonnet-5-5".into(),
                thinking: Some("off".into()),
            }]
        );
    }
}
