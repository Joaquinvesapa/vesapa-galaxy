//! Rendering. Colors come from the Noir design system (`design/system.md`);
//! every status pairs a color with a distinct glyph and a text label.

use orchestrator_protocol::{WorkerRecord, WorkerStatus};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};

use crate::app::{App, ConnectionState};

/// Noir palette tokens used by the TUI.
pub mod noir {
    use ratatui::style::Color;

    pub const BASE: Color = Color::Rgb(0x07, 0x04, 0x0e);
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

pub const KEY_HINTS: &str = "j/k select · r refresh · q quit";

pub fn render(frame: &mut Frame, app: &App) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(noir::BASE)),
        area,
    );

    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(area);

    render_header(frame, header, app);
    render_workers(frame, body, app);
    render_footer(frame, footer, app);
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
    };
    let line = Line::from(vec![
        Span::styled(
            " vesapa-galaxy ",
            Style::default().fg(noir::ROSE).add_modifier(Modifier::BOLD),
        ),
        Span::styled("orchestrator-tui  ", Style::default().fg(noir::SUBTLE)),
        Span::styled(format!("{glyph} "), Style::default().fg(color)),
        Span::styled(text, Style::default().fg(noir::TEXT)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_workers(frame: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::TOP | Borders::BOTTOM)
        .border_style(Style::default().fg(noir::BORDER))
        .title(Line::from(vec![
            Span::styled(" Workers ", Style::default().fg(noir::TEXT)),
            Span::styled(
                format!("({}) ", app.workers.len()),
                Style::default().fg(noir::MUTED),
            ),
        ]));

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
                label_width,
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

fn worker_line(worker: &WorkerRecord, pending: usize, label_width: usize) -> Line<'static> {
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
    Line::from(spans)
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App) {
    let mut spans = Vec::new();
    if let Some(error) = &app.last_error {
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
    spans.push(Span::styled(
        format!("   {KEY_HINTS}"),
        Style::default().fg(noir::MUTED),
    ));
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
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
    use orchestrator_protocol::ServerMessage;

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

        let screen = render_to_string(&app, 110, 8);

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
        assert!(screen.contains(KEY_HINTS), "{screen}");
    }

    #[test]
    fn renders_empty_state_and_connection_states() {
        let app = connected_app();
        let screen = render_to_string(&app, 100, 6);
        assert!(screen.contains("No workers yet."), "{screen}");

        let app = App::new("ws://127.0.0.1:4390/ws");
        let screen = render_to_string(&app, 100, 6);
        assert!(
            screen.contains("connecting to ws://127.0.0.1:4390/ws"),
            "{screen}"
        );
        assert!(screen.contains("Waiting for the daemon"), "{screen}");

        let mut app = connected_app();
        app.on_connect_failed("daemon rejected authentication: invalid token");
        let screen = render_to_string(&app, 100, 6);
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
        let screen = render_to_string(&app, 100, 6);
        assert!(screen.contains("■ invalid_message: nope"), "{screen}");
    }

    #[test]
    fn long_labels_are_truncated() {
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abc", 4), "abc");
    }
}
