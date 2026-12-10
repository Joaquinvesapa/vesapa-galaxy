//! Markdown for assistant replies (S9): pulldown-cmark events rendered into
//! pre-wrapped ratatui lines with Noir tokens.
//!
//! Single newlines are kept as line breaks (chat replies are written that
//! way), links show their URL after the text so any terminal can open it,
//! and an unclosed code fence renders as code, so a streaming reply never
//! flickers between prose and code.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::highlight;
use crate::ui::noir;

/// A run of text with one style.
type Seg = (String, Style);

/// Rendered messages kept per (text, width) so a redraw does not re-parse and
/// re-highlight the whole history; cleared wholesale when it grows past this.
const CACHE_MAX: usize = 256;

/// Rendered lines shared between the cache and a frame.
pub type Rendered = Rc<Vec<Line<'static>>>;

thread_local! {
    static CACHE: RefCell<HashMap<(u64, usize), Rendered>> = RefCell::new(HashMap::new());
}

/// [`render`] memoized per text and width.
pub fn render_cached(text: &str, width: usize) -> Rendered {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    let key = (hasher.finish(), width);
    if let Some(hit) = CACHE.with(|cache| cache.borrow().get(&key).cloned()) {
        return hit;
    }
    let lines = Rc::new(render(text, width));
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, Rc::clone(&lines));
    });
    lines
}

/// Renders `text` as markdown wrapped to `width` columns.
pub fn render(text: &str, width: usize) -> Vec<Line<'static>> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut renderer = Renderer::new(width.max(1));
    for event in Parser::new_ext(without_partial_fence(text), options) {
        renderer.event(event);
    }
    renderer.finish()
}

/// Drops a trailing line of one or two backticks/tildes after a fence: it is
/// a closing fence still arriving, and would otherwise flash as a code line.
fn without_partial_fence(text: &str) -> &str {
    let Some(idx) = text.rfind('\n') else {
        return text;
    };
    let (head, last) = (&text[..idx], text[idx + 1..].trim());
    let partial = matches!(last.len(), 1 | 2)
        && (last.chars().all(|c| c == '`') || last.chars().all(|c| c == '~'));
    if partial && (head.contains("```") || head.contains("~~~")) {
        head
    } else {
        text
    }
}

enum Container {
    Quote,
    Item { marker: String, first: bool },
}

struct Table {
    aligns: Vec<Alignment>,
    rows: Vec<Vec<Vec<Seg>>>,
    row: Vec<Vec<Seg>>,
}

struct Renderer {
    width: usize,
    out: Vec<Line<'static>>,
    /// Inline text of the block being built.
    inline: Vec<Seg>,
    modifiers: Vec<Modifier>,
    /// Open links: destination and where their text starts in `inline`.
    links: Vec<(String, usize)>,
    containers: Vec<Container>,
    /// Next number of each open list (`None` for bullets).
    lists: Vec<Option<u64>>,
    heading: bool,
    image: bool,
    /// A blank line goes before the next block.
    pending_blank: bool,
    /// Open code block: language and body.
    code: Option<(String, String)>,
    table: Option<Table>,
}

fn fg(color: ratatui::style::Color) -> Style {
    Style::default().fg(color)
}

impl Renderer {
    fn new(width: usize) -> Self {
        Self {
            width,
            out: Vec::new(),
            inline: Vec::new(),
            modifiers: Vec::new(),
            links: Vec::new(),
            containers: Vec::new(),
            lists: Vec::new(),
            heading: false,
            image: false,
            pending_blank: false,
            code: None,
            table: None,
        }
    }

    fn finish(mut self) -> Vec<Line<'static>> {
        self.flush_inline();
        if self.out.is_empty() {
            self.out.push(Line::default());
        }
        self.out
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => {
                if let Some((_, body)) = &mut self.code {
                    body.push_str(&text);
                } else {
                    let style = if self.image {
                        fg(noir::SUBTLE).add_modifier(Modifier::ITALIC)
                    } else {
                        self.inline_style()
                    };
                    self.push(&text, style);
                }
            }
            Event::Code(text) => {
                let style = self.inline_style().fg(noir::FOAM).bg(noir::OVERLAY);
                self.push(&text, style);
            }
            Event::Html(text) | Event::InlineHtml(text) => self.push(&text, fg(noir::MUTED)),
            Event::SoftBreak | Event::HardBreak => self.push("\n", self.inline_style()),
            Event::Rule => {
                self.flush_inline();
                self.begin_block();
                let rule = "─".repeat(self.avail());
                self.emit_line(vec![(rule, fg(noir::MUTED))]);
                self.pending_blank = true;
            }
            Event::TaskListMarker(done) => {
                self.push(if done { "[x] " } else { "[ ] " }, fg(noir::SUBTLE));
            }
            Event::FootnoteReference(label) => {
                self.push(&format!("[^{label}]"), fg(noir::MUTED));
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph | Tag::HtmlBlock => self.begin_block(),
            Tag::Heading { .. } => {
                self.begin_block();
                self.heading = true;
            }
            Tag::BlockQuote(_) => {
                self.flush_inline();
                self.begin_block();
                self.containers.push(Container::Quote);
            }
            Tag::CodeBlock(kind) => {
                self.flush_inline();
                self.begin_block();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_string()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.flush_inline();
                if !self.in_item() {
                    self.begin_block();
                }
                self.lists.push(start);
            }
            Tag::Item => {
                self.flush_inline();
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let marker = format!("{n}. ");
                        *n += 1;
                        marker
                    }
                    _ => "• ".to_string(),
                };
                self.containers.push(Container::Item {
                    marker,
                    first: true,
                });
            }
            Tag::Table(aligns) => {
                self.flush_inline();
                self.begin_block();
                self.table = Some(Table {
                    aligns,
                    rows: Vec::new(),
                    row: Vec::new(),
                });
            }
            Tag::TableCell => self.inline.clear(),
            Tag::Emphasis => self.modifiers.push(Modifier::ITALIC),
            Tag::Strong => self.modifiers.push(Modifier::BOLD),
            Tag::Strikethrough => self.modifiers.push(Modifier::CROSSED_OUT),
            Tag::Link { dest_url, .. } => {
                self.links.push((dest_url.to_string(), self.inline.len()));
            }
            Tag::Image { .. } => {
                self.push("▣ ", fg(noir::SUBTLE));
                self.image = true;
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::HtmlBlock => {
                self.flush_inline();
                self.pending_blank = true;
            }
            TagEnd::Heading(_) => {
                self.flush_inline();
                self.heading = false;
                self.pending_blank = true;
            }
            TagEnd::BlockQuote(_) => {
                self.flush_inline();
                self.containers.pop();
                self.pending_blank = true;
            }
            TagEnd::CodeBlock => {
                if let Some((lang, body)) = self.code.take() {
                    self.emit_code(&lang, &body);
                }
                self.pending_blank = true;
            }
            TagEnd::List(_) => {
                self.flush_inline();
                self.lists.pop();
                if !self.in_item() {
                    self.pending_blank = true;
                }
            }
            TagEnd::Item => {
                self.flush_inline();
                self.containers.pop();
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.inline);
                if let Some(table) = &mut self.table {
                    table.row.push(cell);
                }
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    let row = std::mem::take(&mut table.row);
                    table.rows.push(row);
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.emit_table(table);
                }
                self.pending_blank = true;
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.modifiers.pop();
            }
            TagEnd::Link => {
                if let Some((dest, start)) = self.links.pop() {
                    let label: String = self.inline[start.min(self.inline.len())..]
                        .iter()
                        .map(|(text, _)| text.as_str())
                        .collect();
                    let shown = dest.is_empty()
                        || dest.starts_with('#')
                        || dest.starts_with("mailto:")
                        || label == dest;
                    if !shown {
                        self.push(&format!(" ({dest})"), fg(noir::MUTED));
                    }
                }
            }
            TagEnd::Image => self.image = false,
            _ => {}
        }
    }

    fn in_item(&self) -> bool {
        self.containers
            .iter()
            .any(|c| matches!(c, Container::Item { .. }))
    }

    fn in_quote(&self) -> bool {
        self.containers
            .iter()
            .any(|c| matches!(c, Container::Quote))
    }

    fn inline_style(&self) -> Style {
        let mut style = if self.heading {
            fg(noir::IRIS).add_modifier(Modifier::BOLD)
        } else if self.in_quote() {
            fg(noir::SUBTLE)
        } else {
            fg(noir::TEXT)
        };
        for modifier in &self.modifiers {
            style = style.add_modifier(*modifier);
        }
        if !self.links.is_empty() {
            style = style.fg(noir::BLUE).add_modifier(Modifier::UNDERLINED);
        }
        style
    }

    fn push(&mut self, text: &str, style: Style) {
        push_seg(&mut self.inline, text, style);
    }

    fn prefix_width(&self) -> usize {
        self.containers
            .iter()
            .map(|c| match c {
                Container::Quote => 2,
                Container::Item { marker, .. } => marker.width(),
            })
            .sum()
    }

    fn avail(&self) -> usize {
        self.width.saturating_sub(self.prefix_width()).max(1)
    }

    /// Emits the pending blank line between blocks (quote bars kept).
    fn begin_block(&mut self) {
        if !std::mem::take(&mut self.pending_blank) || self.out.is_empty() {
            return;
        }
        let bars: String = self
            .containers
            .iter()
            .map(|c| match c {
                Container::Quote => "┃ ".to_string(),
                Container::Item { marker, .. } => " ".repeat(marker.width()),
            })
            .collect();
        let bars = bars.trim_end().to_string();
        self.out.push(if bars.is_empty() {
            Line::default()
        } else {
            Line::from(Span::styled(bars, fg(noir::MUTED)))
        });
    }

    /// Emits one content line behind the container prefixes (quote bars,
    /// list markers on an item's first line, hanging indent after it).
    fn emit_line(&mut self, segs: Vec<Seg>) {
        let mut spans = Vec::new();
        for container in &mut self.containers {
            match container {
                Container::Quote => spans.push(Span::styled("┃ ", fg(noir::MUTED))),
                Container::Item { marker, first } => {
                    if std::mem::take(first) {
                        spans.push(Span::styled(marker.clone(), fg(noir::SUBTLE)));
                    } else {
                        spans.push(Span::raw(" ".repeat(marker.width())));
                    }
                }
            }
        }
        spans.extend(
            segs.into_iter()
                .map(|(text, style)| Span::styled(text, style)),
        );
        self.out.push(Line::from(spans));
    }

    fn flush_inline(&mut self) {
        let mut segs = std::mem::take(&mut self.inline);
        while let Some((text, _)) = segs.last_mut() {
            let trimmed = text.trim_end_matches('\n').len();
            text.truncate(trimmed);
            if text.is_empty() {
                segs.pop();
            } else {
                break;
            }
        }
        if segs.is_empty() {
            return;
        }
        for line in wrap_segs(&segs, self.avail()) {
            self.emit_line(line);
        }
    }

    /// A fenced block on a `surface` slab: `╭─ lang ─…`, `│ code`, `╰──…`.
    fn emit_code(&mut self, lang: &str, body: &str) {
        let avail = self.avail().max(4);
        let slab = Style::default().bg(noir::SURFACE);
        let frame = slab.fg(noir::MUTED);
        let mut top = vec![("╭".to_string(), frame)];
        if lang.is_empty() {
            top.push(("─".repeat(avail - 1), frame));
        } else {
            let label = truncate_str(lang, avail.saturating_sub(5).max(1));
            let fill = avail.saturating_sub(label.width() + 4);
            top.push(("─ ".to_string(), frame));
            top.push((label, slab.fg(noir::SUBTLE)));
            top.push((format!(" {}", "─".repeat(fill)), frame));
        }
        self.emit_line(top);

        let code_width = avail - 2;
        let mut lines = highlight::highlight(lang, &body.replace('\t', "    "));
        if lines.is_empty() {
            lines.push(Vec::new());
        }
        for line in lines {
            let segs: Vec<Seg> = line
                .into_iter()
                .map(|(text, style)| (text, style.bg(noir::SURFACE)))
                .collect();
            for mut row in split_width(&segs, code_width) {
                let pad = code_width.saturating_sub(segs_width(&row));
                row.insert(0, ("│ ".to_string(), frame));
                row.push((" ".repeat(pad), slab));
                self.emit_line(row);
            }
        }
        self.emit_line(vec![(format!("╰{}", "─".repeat(avail - 1)), frame)]);
    }

    /// A table with thin borders; columns shrink (cells end in `…`) to fit.
    fn emit_table(&mut self, table: Table) {
        let columns = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        let mut widths = vec![1; columns];
        for row in &table.rows {
            for (idx, cell) in row.iter().enumerate() {
                widths[idx] = widths[idx].max(segs_width(cell));
            }
        }
        let total = |widths: &[usize]| widths.iter().sum::<usize>() + 3 * columns + 1;
        while total(&widths) > self.avail() {
            let (idx, widest) = widths
                .iter()
                .copied()
                .enumerate()
                .max_by_key(|(_, w)| *w)
                .expect("at least one column");
            if widest <= 3 {
                break;
            }
            widths[idx] -= 1;
        }

        let border = fg(noir::MUTED);
        let rule = |left: &str, mid: &str, right: &str| {
            let inner: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
            vec![(format!("{left}{}{right}", inner.join(mid)), border)]
        };
        self.emit_line(rule("┌", "┬", "┐"));
        for (row_idx, row) in table.rows.iter().enumerate() {
            let mut segs = vec![("│".to_string(), border)];
            for (col, width) in widths.iter().enumerate() {
                let mut cell = truncate_segs(row.get(col).map_or(&[][..], Vec::as_slice), *width);
                if row_idx == 0 {
                    for (_, style) in &mut cell {
                        *style = style.add_modifier(Modifier::BOLD);
                    }
                }
                let pad = width - segs_width(&cell).min(*width);
                let (left, right) = match table.aligns.get(col) {
                    Some(Alignment::Right) => (pad, 0),
                    Some(Alignment::Center) => (pad / 2, pad - pad / 2),
                    _ => (0, pad),
                };
                segs.push((" ".repeat(left + 1), Style::default()));
                segs.extend(cell);
                segs.push((" ".repeat(right + 1), Style::default()));
                segs.push(("│".to_string(), border));
            }
            self.emit_line(segs);
            if row_idx == 0 && table.rows.len() > 1 {
                self.emit_line(rule("├", "┼", "┤"));
            }
        }
        self.emit_line(rule("└", "┴", "┘"));
    }
}

/// Appends `text`, merging with the previous run when the style matches.
fn push_seg(segs: &mut Vec<Seg>, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    match segs.last_mut() {
        Some((last, last_style)) if *last_style == style => last.push_str(text),
        _ => segs.push((text.to_string(), style)),
    }
}

fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

fn segs_width(segs: &[Seg]) -> usize {
    segs.iter().map(|(text, _)| text.width()).sum()
}

fn truncate_str(text: &str, max: usize) -> String {
    if text.width() <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        if used + char_width(c) + 1 > max {
            break;
        }
        used += char_width(c);
        out.push(c);
    }
    out.push('…');
    out
}

/// Cuts styled runs to `max` columns, ending in `…` when something was cut.
fn truncate_segs(segs: &[Seg], max: usize) -> Vec<Seg> {
    if segs_width(segs) <= max {
        return segs.to_vec();
    }
    let mut out = Vec::new();
    let mut used = 0;
    let mut last_style = Style::default();
    'outer: for (text, style) in segs {
        last_style = *style;
        for c in text.chars() {
            if used + char_width(c) + 1 > max {
                break 'outer;
            }
            used += char_width(c);
            push_seg(&mut out, &c.to_string(), *style);
        }
    }
    push_seg(&mut out, "…", last_style);
    out
}

/// Hard-splits styled runs into rows of at most `width` columns.
fn split_width(segs: &[Seg], width: usize) -> Vec<Vec<Seg>> {
    let width = width.max(1);
    let mut rows = vec![Vec::new()];
    let mut used = 0;
    for (text, style) in segs {
        for c in text.chars() {
            let w = char_width(c);
            if used + w > width && used > 0 {
                rows.push(Vec::new());
                used = 0;
            }
            push_seg(rows.last_mut().expect("a row"), &c.to_string(), *style);
            used += w;
        }
    }
    rows
}

enum Token {
    Word(Vec<Seg>),
    Space(Style),
    Break,
}

fn tokenize(segs: &[Seg]) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut word: Vec<Seg> = Vec::new();
    for (text, style) in segs {
        for c in text.chars() {
            if c == '\n' || c.is_whitespace() {
                if !word.is_empty() {
                    tokens.push(Token::Word(std::mem::take(&mut word)));
                }
                tokens.push(if c == '\n' {
                    Token::Break
                } else {
                    Token::Space(*style)
                });
            } else {
                push_seg(&mut word, &c.to_string(), *style);
            }
        }
    }
    if !word.is_empty() {
        tokens.push(Token::Word(word));
    }
    tokens
}

/// Greedy word wrap of styled runs; spaces at a wrap point are dropped and
/// words wider than `width` are hard-split.
fn wrap_segs(segs: &[Seg], width: usize) -> Vec<Vec<Seg>> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut line: Vec<Seg> = Vec::new();
    let mut used = 0;
    let mut spaces: Vec<Style> = Vec::new();
    for token in tokenize(segs) {
        match token {
            Token::Break => {
                lines.push(std::mem::take(&mut line));
                used = 0;
                spaces.clear();
            }
            Token::Space(style) => {
                if used > 0 {
                    spaces.push(style);
                }
            }
            Token::Word(word) => {
                let word_width = segs_width(&word);
                if used > 0 && used + spaces.len() + word_width > width {
                    lines.push(std::mem::take(&mut line));
                    used = 0;
                } else {
                    for style in &spaces {
                        push_seg(&mut line, " ", *style);
                        used += 1;
                    }
                }
                spaces.clear();
                let mut pieces = split_width(&word, width).into_iter().peekable();
                while let Some(piece) = pieces.next() {
                    used += segs_width(&piece);
                    for (text, style) in piece {
                        push_seg(&mut line, &text, style);
                    }
                    if pieces.peek().is_some() {
                        lines.push(std::mem::take(&mut line));
                        used = 0;
                    }
                }
            }
        }
    }
    lines.push(line);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::noir;
    use ratatui::style::{Modifier, Style};
    use unicode_width::UnicodeWidthStr;

    fn plain(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    /// Style of the first span whose text contains `needle`.
    fn style_of(lines: &[Line], needle: &str) -> Style {
        lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.contains(needle))
            .map(|span| span.style)
            .unwrap_or_else(|| panic!("no span with {needle:?} in {:?}", plain(lines)))
    }

    #[test]
    fn bold_italic_and_strikethrough_use_real_styles() {
        let lines = render("a **bold** and *it* and ~~gone~~", 80);
        assert_eq!(plain(&lines), ["a bold and it and gone"]);
        assert!(
            style_of(&lines, "bold")
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert!(
            style_of(&lines, "it")
                .add_modifier
                .contains(Modifier::ITALIC)
        );
        assert!(
            style_of(&lines, "gone")
                .add_modifier
                .contains(Modifier::CROSSED_OUT)
        );
        assert_eq!(style_of(&lines, "a ").fg, Some(noir::TEXT));
    }

    #[test]
    fn inline_code_is_foam_on_a_subtle_background_without_backticks() {
        let lines = render("run `cargo test` now", 80);
        assert_eq!(plain(&lines), ["run cargo test now"]);
        let code = style_of(&lines, "cargo test");
        assert_eq!((code.fg, code.bg), (Some(noir::FOAM), Some(noir::OVERLAY)));
    }

    #[test]
    fn headings_are_bold_iris_with_a_blank_line_before() {
        let lines = render("intro\n## Title\nbody", 80);
        assert_eq!(plain(&lines), ["intro", "", "Title", "", "body"]);
        let title = style_of(&lines, "Title");
        assert_eq!(title.fg, Some(noir::IRIS));
        assert!(title.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn single_newlines_are_kept_as_line_breaks() {
        let lines = render("line one\nline two", 80);
        assert_eq!(plain(&lines), ["line one", "line two"]);
    }

    #[test]
    fn paragraphs_wrap_and_keep_styles_across_wrapped_words() {
        let lines = render("**alpha beta gamma**", 11);
        assert_eq!(plain(&lines), ["alpha beta", "gamma"]);
        assert!(
            style_of(&lines, "gamma")
                .add_modifier
                .contains(Modifier::BOLD)
        );
    }

    #[test]
    fn bullet_lists_keep_a_hanging_indent_on_wrap() {
        let lines = render("- alpha beta gamma delta\n- two", 14);
        assert_eq!(plain(&lines), ["• alpha beta", "  gamma delta", "• two"]);
        assert_eq!(style_of(&lines, "•").fg, Some(noir::SUBTLE));
    }

    #[test]
    fn numbered_and_nested_lists_indent_under_their_marker() {
        let lines = render("1. one\n2. two\n   - inner item\n3. three", 80);
        assert_eq!(
            plain(&lines),
            ["1. one", "2. two", "   • inner item", "3. three"]
        );
    }

    #[test]
    fn task_list_items_show_their_check_state() {
        let lines = render("- [x] done\n- [ ] todo", 80);
        assert_eq!(plain(&lines), ["• [x] done", "• [ ] todo"]);
    }

    #[test]
    fn fenced_code_blocks_have_a_frame_a_language_label_and_a_surface_slab() {
        let lines = render("```rust\nfn main() {}\n```", 24);
        let text = plain(&lines);
        assert_eq!(text.len(), 3, "{text:?}");
        assert!(text[0].starts_with("╭─ rust ─"), "{text:?}");
        assert!(text[1].starts_with("│ fn main() {}"), "{text:?}");
        assert!(text[2].starts_with("╰──"), "{text:?}");
        for (line, row) in lines.iter().zip(&text) {
            assert_eq!(row.width(), 24, "the slab spans the width: {row:?}");
            assert!(
                line.spans.iter().all(|s| s.style.bg == Some(noir::SURFACE)),
                "{line:?}"
            );
        }
        assert_eq!(style_of(&lines, "rust").fg, Some(noir::SUBTLE));
        assert_eq!(style_of(&lines, "│").fg, Some(noir::MUTED));
    }

    #[test]
    fn code_blocks_are_highlighted_with_the_noir_theme() {
        let lines = render("```rust\nfn main() { let s = \"hi\"; }\n```", 60);
        assert_eq!(style_of(&lines, "fn").fg, Some(noir::IRIS), "keyword");
        assert_eq!(style_of(&lines, "hi").fg, Some(noir::GOLD), "string");

        // Unknown languages keep the label and fall back to plain text.
        let lines = render("```nope\nfn main() {}\n```", 60);
        assert!(plain(&lines)[0].starts_with("╭─ nope ─"));
        assert_eq!(style_of(&lines, "fn main").fg, Some(noir::TEXT));
    }

    #[test]
    fn long_code_lines_wrap_inside_the_frame() {
        let lines = render("```\nabcdefghij\n```", 8);
        let text = plain(&lines);
        assert_eq!(text[0], "╭───────");
        assert_eq!(&text[1..3], ["│ abcdef", "│ ghij  "]);
    }

    #[test]
    fn an_unclosed_fence_while_streaming_renders_as_code_without_flicker() {
        let partial = "Here:\n```rust\nlet x = 1;";
        let text = plain(&render(partial, 30));
        assert_eq!(text[0], "Here:");
        assert!(text[2].starts_with("╭─ rust ─"), "{text:?}");
        assert!(text[3].starts_with("│ let x = 1;"), "{text:?}");

        // A closing fence that is still arriving never shows up as code.
        assert_eq!(render(&format!("{partial}\n`"), 30), render(partial, 30));
        assert_eq!(render(&format!("{partial}\n``"), 30), render(partial, 30));
        // Once closed, the text after it is prose again.
        let closed = plain(&render(&format!("{partial}\n```\ndone"), 30));
        assert_eq!(closed.last().map(String::as_str), Some("done"));
    }

    #[test]
    fn tables_are_aligned_with_thin_borders() {
        let lines = render("| a | bb |\n|---|---:|\n| 1 | 2 |", 80);
        assert_eq!(
            plain(&lines),
            [
                "┌───┬────┐",
                "│ a │ bb │",
                "├───┼────┤",
                "│ 1 │  2 │",
                "└───┴────┘",
            ]
        );
        assert!(style_of(&lines, "bb").add_modifier.contains(Modifier::BOLD));
        assert_eq!(style_of(&lines, "┌").fg, Some(noir::MUTED));
    }

    #[test]
    fn wide_tables_truncate_cells_with_an_ellipsis() {
        let lines = render(
            "| name | description |\n|---|---|\n| w1 | a very long description that will not fit |",
            30,
        );
        let text = plain(&lines);
        assert!(text.iter().all(|row| row.width() <= 30), "{text:?}");
        assert!(text.iter().any(|row| row.contains('…')), "{text:?}");
        assert!(text[3].starts_with("│ w1 "), "{text:?}");
    }

    #[test]
    fn blockquotes_carry_a_muted_bar_on_every_line() {
        let lines = render("> quoted alpha beta\n>\n> second", 14);
        assert_eq!(plain(&lines), ["┃ quoted alpha", "┃ beta", "┃", "┃ second"]);
        assert_eq!(style_of(&lines, "┃").fg, Some(noir::MUTED));
        assert_eq!(style_of(&lines, "quoted").fg, Some(noir::SUBTLE));
    }

    #[test]
    fn links_are_underlined_and_show_their_url() {
        let lines = render("see [docs](https://x.dev/a) or <https://x.dev>", 80);
        assert_eq!(
            plain(&lines),
            ["see docs (https://x.dev/a) or https://x.dev"]
        );
        let link = style_of(&lines, "docs");
        assert_eq!(link.fg, Some(noir::BLUE));
        assert!(link.add_modifier.contains(Modifier::UNDERLINED));
        assert_eq!(style_of(&lines, "(https://x.dev/a)").fg, Some(noir::MUTED));
    }

    #[test]
    fn rules_span_the_width() {
        let lines = render("a\n\n---\n\nb", 6);
        assert_eq!(plain(&lines), ["a", "", "──────", "", "b"]);
    }

    #[test]
    fn empty_text_still_yields_one_line() {
        assert_eq!(plain(&render("", 10)), [""]);
    }
}
