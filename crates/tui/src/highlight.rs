//! Syntax highlighting for fenced code blocks: syntect's bundled grammars
//! with an own theme built from the Noir tokens, so code never brings colors
//! from outside the design system.

use std::str::FromStr;
use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};
use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color as ThemeColor, FontStyle, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

use crate::ui::noir;

/// One highlighted source line: text runs with their style.
pub type HighlightedLine = Vec<(String, Style)>;

fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn theme() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(noir_theme)
}

/// Highlights `code` as `lang` (a fence info token such as `rust` or `py`).
/// Unknown or empty languages come back as plain `text` lines.
pub fn highlight(lang: &str, code: &str) -> Vec<HighlightedLine> {
    let plain = Style::default().fg(noir::TEXT);
    let plain_lines = || {
        code.lines()
            .map(|line| vec![(line.to_string(), plain)])
            .collect()
    };
    let Some(syntax) = (!lang.is_empty())
        .then(|| syntaxes().find_syntax_by_token(lang))
        .flatten()
    else {
        return plain_lines();
    };

    let mut highlighter = HighlightLines::new(syntax, theme());
    let mut out = Vec::new();
    for line in LinesWithEndings::from(code) {
        let Ok(ranges) = highlighter.highlight_line(line, syntaxes()) else {
            return plain_lines();
        };
        let runs = ranges
            .into_iter()
            .map(|(style, text)| {
                (
                    text.trim_end_matches(['\n', '\r']).to_string(),
                    to_style(style),
                )
            })
            .filter(|(text, _)| !text.is_empty())
            .collect();
        out.push(runs);
    }
    out
}

fn to_style(style: syntect::highlighting::Style) -> Style {
    let fg = style.foreground;
    let mut out = Style::default().fg(Color::Rgb(fg.r, fg.g, fg.b));
    if style.font_style.contains(FontStyle::BOLD) {
        out = out.add_modifier(Modifier::BOLD);
    }
    if style.font_style.contains(FontStyle::ITALIC) {
        out = out.add_modifier(Modifier::ITALIC);
    }
    out
}

fn color(token: Color) -> ThemeColor {
    match token {
        Color::Rgb(r, g, b) => ThemeColor { r, g, b, a: 0xff },
        _ => ThemeColor::WHITE,
    }
}

/// The Noir code theme: keywords `iris`, functions `rose`, types `foam`,
/// strings `gold`, constants `blue`, comments `muted` italic, punctuation
/// `subtle`, diff lines `green`/`love`; everything else `text`.
fn noir_theme() -> Theme {
    let rules: &[(&str, Color, FontStyle)] = &[
        ("comment", noir::MUTED, FontStyle::ITALIC),
        ("string, constant.character", noir::GOLD, FontStyle::empty()),
        (
            "constant.numeric, constant.language, constant.other",
            noir::BLUE,
            FontStyle::empty(),
        ),
        ("keyword, storage", noir::IRIS, FontStyle::empty()),
        (
            "entity.name.function, support.function, meta.function-call variable.function",
            noir::ROSE,
            FontStyle::empty(),
        ),
        (
            "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, support.type, support.class, entity.other.inherited-class",
            noir::FOAM,
            FontStyle::empty(),
        ),
        ("entity.name.tag", noir::IRIS, FontStyle::empty()),
        (
            "entity.other.attribute-name",
            noir::FOAM,
            FontStyle::empty(),
        ),
        ("punctuation", noir::SUBTLE, FontStyle::empty()),
        ("markup.heading", noir::IRIS, FontStyle::BOLD),
        ("markup.inserted", noir::GREEN, FontStyle::empty()),
        ("markup.deleted", noir::LOVE, FontStyle::empty()),
        ("invalid", noir::LOVE, FontStyle::empty()),
    ];
    Theme {
        name: Some("Noir".into()),
        author: None,
        settings: ThemeSettings {
            foreground: Some(color(noir::TEXT)),
            background: Some(color(noir::SURFACE)),
            ..ThemeSettings::default()
        },
        scopes: rules
            .iter()
            .map(|(scope, fg, font_style)| ThemeItem {
                scope: ScopeSelectors::from_str(scope).expect("valid scope selector"),
                style: StyleModifier {
                    foreground: Some(color(*fg)),
                    background: None,
                    font_style: Some(*font_style),
                },
            })
            .collect(),
    }
}
