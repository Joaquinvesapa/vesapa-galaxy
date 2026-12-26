//! Validation helpers and hand-written HTML/CSS safety scan for design artboards.

use crate::design::{ArtboardMeta, FeedbackPoint};
use anyhow::{Result, bail};

pub(crate) const MAX_ARTBOARDS: usize = 6;
pub(crate) const MAX_ARTBOARD_BYTES: u64 = 512 * 1024;
pub(crate) const MIN_ARTBOARD_DIM: u32 = 200;
/// The widest an artboard can be.
pub(crate) const MAX_ARTBOARD_DIM: u32 = 4000;
/// The tallest: a long page is shown whole, as it scrolls.
pub(crate) const MAX_ARTBOARD_HEIGHT: u32 = 12000;
pub(crate) const MAX_FEEDBACK_CHARS: usize = 2000;

/// Validates a project name as used by the map (`atlas-api`, `paper-trail`, etc.).
pub(crate) fn validate_project_name(project: &str) -> Result<()> {
    let trimmed = project.trim();
    if trimmed.is_empty() || trimmed != project {
        bail!(
            "invalid project name {project:?}: must be non-empty without leading or trailing spaces"
        );
    }
    if project.len() > 128 {
        bail!("invalid project name '{project}': length must be at most 128");
    }
    if project == "." || project == ".." || project.contains('/') || project.contains('\\') {
        bail!("invalid project name '{project}': must not contain path separators or traversal");
    }
    if project.chars().any(char::is_control) {
        bail!("invalid project name {project:?}: must not contain control characters");
    }
    Ok(())
}

/// Validates a design brief (non-empty text, no NUL or terminal control characters).
pub(crate) fn validate_brief(brief: &str) -> Result<()> {
    if brief.trim().is_empty() {
        bail!("design --brief must not be empty");
    }
    if brief
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        bail!("design --brief must not contain control characters");
    }
    Ok(())
}

/// Validates an artboard filename of the form `NN-name.html`:
/// two ASCII digits, `-`, 1..=64 characters of `[a-z0-9-_]` starting with `[a-z0-9]`, and `.html`.
pub(crate) fn validate_artboard_filename(name: &str) -> Result<()> {
    let Some(stem) = name.strip_suffix(".html") else {
        bail!(
            "invalid artboard filename '{name}': expected 'NN-name.html' (two digits, dash, lowercase name, .html)"
        );
    };
    let bytes = stem.as_bytes();
    if bytes.len() < 4 || bytes.len() > 67 {
        bail!(
            "invalid artboard filename '{name}': expected 'NN-name.html' with a 1..=64 character name"
        );
    }
    if !bytes[0].is_ascii_digit() || !bytes[1].is_ascii_digit() || bytes[2] != b'-' {
        bail!(
            "invalid artboard filename '{name}': must start with two digits and a dash (e.g. '01-compact.html')"
        );
    }
    let slug = &bytes[3..];
    if !slug[0].is_ascii_lowercase() && !slug[0].is_ascii_digit() {
        bail!(
            "invalid artboard filename '{name}': name after 'NN-' must start with a lowercase letter or digit"
        );
    }
    if !slug
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        bail!(
            "invalid artboard filename '{name}': name after 'NN-' may only use a-z, 0-9, '-', '_'"
        );
    }
    Ok(())
}

/// Validates one entry of `artboards.json`.
pub(crate) fn validate_artboard_meta(meta: &ArtboardMeta) -> Result<()> {
    validate_artboard_filename(&meta.file)?;
    if meta.title.trim().is_empty() {
        bail!(
            "invalid artboards.json entry for '{}': 'title' must not be empty",
            meta.file
        );
    }
    if meta.title.chars().any(char::is_control) {
        bail!(
            "invalid artboards.json entry for '{}': 'title' must not contain control characters",
            meta.file
        );
    }
    if meta.tradeoff.trim().is_empty() {
        bail!(
            "invalid artboards.json entry for '{}': 'tradeoff' must not be empty",
            meta.file
        );
    }
    if meta.tradeoff.chars().any(char::is_control) {
        bail!(
            "invalid artboards.json entry for '{}': 'tradeoff' must not contain control characters",
            meta.file
        );
    }
    if !(MIN_ARTBOARD_DIM..=MAX_ARTBOARD_DIM).contains(&meta.width) {
        bail!(
            "invalid artboards.json entry for '{}': width {} must be between {} and {}",
            meta.file,
            meta.width,
            MIN_ARTBOARD_DIM,
            MAX_ARTBOARD_DIM
        );
    }
    if !(MIN_ARTBOARD_DIM..=MAX_ARTBOARD_HEIGHT).contains(&meta.height) {
        bail!(
            "invalid artboards.json entry for '{}': height {} must be between {} and {}",
            meta.file,
            meta.height,
            MIN_ARTBOARD_DIM,
            MAX_ARTBOARD_HEIGHT
        );
    }
    Ok(())
}

/// Normalizes CRLF to LF and validates user feedback text (<= 2000 chars, allowing `\n` but no
/// other control characters) and optional point (0..=100).
pub(crate) fn normalize_and_validate_feedback_payload(
    text: &str,
    point: Option<FeedbackPoint>,
) -> Result<String> {
    let normalized = text.replace("\r\n", "\n");
    if normalized.chars().count() > MAX_FEEDBACK_CHARS {
        bail!("feedback text exceeds maximum length of {MAX_FEEDBACK_CHARS} characters");
    }
    if normalized.chars().any(|c| c.is_control() && c != '\n') {
        bail!("feedback text must not contain control characters other than newline");
    }
    if let Some(p) = point
        && (!p.x.is_finite()
            || !p.y.is_finite()
            || !(0.0..=100.0).contains(&p.x)
            || !(0.0..=100.0).contains(&p.y))
    {
        bail!(
            "feedback point ({}, {}) is out of range: x and y must be finite numbers between 0 and 100",
            p.x,
            p.y
        );
    }
    Ok(normalized)
}

/// Tags refused wherever their `<name` is written.
const FORBIDDEN_TAGS: [&str; 10] = [
    "script",
    "iframe",
    "object",
    "embed",
    "link",
    "base",
    "frame",
    "frameset",
    "portal",
    "fencedframe",
];

/// Looks at the raw text, before anything is read as HTML: a browser and this scan do not agree on
/// where a comment or a title ends, so a forbidden tag is refused also inside one, and inside
/// `textarea`, `style` or quotes. The name must end there (white space, `/`, `>` or the end of the
/// file), so `<linear` and `<basefont` are other words; `&lt;link` is how to show one as text.
fn refuse_forbidden_tags(file: &str, html: &str) -> Result<()> {
    let bytes = html.as_bytes();
    let after_name = |at: usize, name: &str| {
        let end = at + name.len();
        let named = bytes
            .get(at..end)
            .is_some_and(|b| b.eq_ignore_ascii_case(name.as_bytes()));
        let ends = bytes
            .get(end)
            .is_none_or(|&b| b.is_ascii_whitespace() || b == b'/' || b == b'>');
        (named && ends).then_some(end)
    };
    for (at, _) in html.match_indices('<') {
        for tag in FORBIDDEN_TAGS {
            if after_name(at + 1, tag).is_some() {
                bail!(
                    "refusing artboard '{file}': forbidden <{tag}> tag, also inside a comment or a text (remove it, or write &lt;{tag} to show it as text)"
                );
            }
        }
        if let Some(end) = after_name(at + 1, "meta") {
            let tag = bytes[end..]
                .split(|&b| b == b'>')
                .next()
                .unwrap_or_default();
            if tag
                .windows(b"http-equiv".len())
                .any(|w| w.eq_ignore_ascii_case(b"http-equiv"))
            {
                bail!(
                    "refusing artboard '{file}': forbidden <meta http-equiv> tag, also inside a comment or a text (remove http-equiv, or write &lt;meta to show it as text)"
                );
            }
        }
    }
    Ok(())
}

/// The attributes that make a browser go somewhere or load something. An artboard may write them
/// only empty or with a `#` (a place in itself) in the first two, and as `data:` in the others.
/// `attributeName` is there because an SVG animation can write an `href` later.
const LINK_ATTRIBUTES: [&str; 6] = [
    "href",
    "xlink:href",
    "src",
    "poster",
    "srcset",
    "attributeName",
];

/// A list of what is allowed, looked for in the raw text like the tags: nothing is decoded, so
/// `&#104;ttp:` is refused as any other value, and no comment or title hides one. A link can be
/// followed with the keyboard, which gets a name resolved and a connection opened even where the
/// policy then blocks the page.
fn refuse_links(file: &str, html: &str) -> Result<()> {
    let bytes = html.as_bytes();
    let skip_space = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    for at in 1..bytes.len() {
        // What can stand before the name of an attribute.
        let before = bytes[at - 1];
        if !(before.is_ascii_whitespace() || matches!(before, b'/' | b'"' | b'\'')) {
            continue;
        }
        for name in LINK_ATTRIBUTES {
            let end = at + name.len();
            if !bytes
                .get(at..end)
                .is_some_and(|b| b.eq_ignore_ascii_case(name.as_bytes()))
            {
                continue;
            }
            let equals = skip_space(end);
            if bytes.get(equals) != Some(&b'=') {
                continue;
            }
            let mut start = skip_space(equals + 1);
            let quote = bytes
                .get(start)
                .copied()
                .filter(|&b| b == b'"' || b == b'\'');
            start += usize::from(quote.is_some());
            let length = bytes[start..]
                .iter()
                .position(|&b| match quote {
                    Some(quote) => b == quote,
                    None => b.is_ascii_whitespace() || b == b'>',
                })
                .unwrap_or(bytes.len() - start);
            // Both ends are next to ASCII bytes or at the end, so they are char boundaries.
            let value = &html[start..start + length];
            let allowed = match name {
                "href" | "xlink:href" => value.is_empty() || value.starts_with('#'),
                "srcset" => value.starts_with("data:") && every_candidate_is_data(value),
                "attributeName" => {
                    !value.contains('&') && !value.to_ascii_lowercase().contains("href")
                }
                _ => value.starts_with("data:"),
            };
            if !allowed {
                let shown: String = value.chars().take(80).collect();
                bail!(
                    "refusing artboard '{file}': {name}=\"{shown}\" is not allowed: href and xlink:href may only be empty or start with '#', src, poster and srcset only start with 'data:', written as such with nothing before, and attributeName may not name an href (to show it as text, write {name}&#61;)"
                );
            }
        }
    }
    Ok(())
}

/// Whether every URL of a `srcset` is `data:`, reading the list as a browser does: a URL ends at
/// white space, and what follows up to the next comma describes it.
fn every_candidate_is_data(value: &str) -> bool {
    let mut rest = value;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            return true;
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let (url, after) = rest.split_at(end);
        if !url.starts_with("data:") {
            return false;
        }
        rest = if url.ends_with(',') {
            after
        } else {
            after.split_once(',').map_or("", |(_, next)| next)
        };
    }
}

/// Scans an HTML artboard for forbidden tags, event handlers, and network references.
///
/// Refuses:
/// - the [`FORBIDDEN_TAGS`] and `<meta http-equiv ...>`, wherever written ([`refuse_forbidden_tags`])
/// - any `on...=` attribute
/// - any `href`, `xlink:href`, `src`, `poster` or `srcset` that is not in the list of [`refuse_links`]
/// - `http:`, `https:`, or `//` in CSS `url()` or CSS `@import`
///
/// Allows `xmlns` attributes, plain-text URLs, `data:` URIs, and fragment `#...` references.
pub(crate) fn scan_html_safety(file: &str, html: &str) -> Result<()> {
    refuse_forbidden_tags(file, html)?;
    refuse_links(file, html)?;
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }

        // HTML comment: <!-- ... -->
        if bytes[i..].starts_with(b"<!--") {
            if let Some(end) = find_bytes(&bytes[i + 4..], b"-->") {
                i = i + 4 + end + 3;
                continue;
            }
            break;
        }

        // Closing tag, DOCTYPE, or processing instruction
        if i + 1 >= len {
            break;
        }
        let next = bytes[i + 1];
        if next == b'/' || next == b'!' || next == b'?' {
            i += 2;
            while i < len && bytes[i] != b'>' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }

        if !next.is_ascii_alphabetic() {
            i += 1;
            continue;
        }

        // Parse start tag name
        let name_start = i + 1;
        i = name_start;
        while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':')
        {
            i += 1;
        }
        let tag = html[name_start..i].to_ascii_lowercase();

        // Parse attributes until unquoted '>' or EOF
        let mut self_closing = false;
        while i < len {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len {
                break;
            }
            if bytes[i] == b'>' {
                i += 1;
                break;
            }
            if bytes[i] == b'/' {
                i += 1;
                if i < len && bytes[i] == b'>' {
                    self_closing = true;
                    i += 1;
                    break;
                }
                continue;
            }

            let attr_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'=' | b'>' | b'/')
            {
                i += 1;
            }
            if i == attr_start {
                i += 1;
                continue;
            }
            let attr_name = html[attr_start..i].to_ascii_lowercase();

            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }

            let (has_eq, attr_val) = if i < len && bytes[i] == b'=' {
                i += 1;
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let quote = bytes[i];
                    i += 1;
                    let val_start = i;
                    while i < len && bytes[i] != quote {
                        i += 1;
                    }
                    let val = &html[val_start..i];
                    if i < len {
                        i += 1;
                    }
                    (true, val)
                } else {
                    let val_start = i;
                    while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    (true, &html[val_start..i])
                }
            } else {
                (false, "")
            };

            if tag == "meta" && attr_name == "http-equiv" {
                bail!(
                    "refusing artboard '{file}': forbidden <meta http-equiv> tag (remove http-equiv from <meta>)"
                );
            }

            if has_eq && attr_name.starts_with("on") && attr_name.len() > 2 {
                bail!(
                    "refusing artboard '{file}': forbidden event handler attribute '{attr_name}=' (remove inline JS handlers)"
                );
            }

            if attr_name == "style" {
                scan_css_safety(file, attr_val)?;
            }
        }

        // Scan raw text inside <style>...</style>
        if tag == "style" && !self_closing {
            let css_start = i;
            let css_end = find_closing_style(bytes, i).unwrap_or(len);
            scan_css_safety(file, &html[css_start..css_end])?;
            i = css_end;
            if i < len {
                while i < len && bytes[i] != b'>' {
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
            }
        }
    }

    Ok(())
}

/// Scans CSS text for `url(...)` or `@import` referencing `http:`, `https:`, or `//`.
fn scan_css_safety(file: &str, css: &str) -> Result<()> {
    let bytes = css.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        // Skip CSS comments
        if bytes[i..].starts_with(b"/*") {
            if let Some(end) = find_bytes(&bytes[i + 2..], b"*/") {
                i = i + 2 + end + 2;
                continue;
            }
            break;
        }

        // Skip plain CSS strings outside url() / @import
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let (_, next_i) = read_css_quoted(css, i);
            i = next_i;
            continue;
        }

        // Check `@import`
        if bytes[i] == b'@' && starts_with_ascii_ci(&bytes[i..], b"@import") {
            let after = i + 7;
            if after < len
                && (bytes[after].is_ascii_whitespace()
                    || matches!(bytes[after], b'"' | b'\'' | b'/'))
            {
                let mut j = skip_css_ws_and_comments(bytes, after);
                if starts_with_ascii_ci(&bytes[j..], b"url(") {
                    let (target, next_j) = read_css_url_arg(css, j + 4);
                    if is_network_url(target) {
                        bail!(
                            "refusing artboard '{file}': network reference in CSS @import url({target}) (inline styles instead)"
                        );
                    }
                    i = next_j;
                    continue;
                } else if j < len && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let (target, next_j) = read_css_quoted(css, j);
                    if is_network_url(target) {
                        bail!(
                            "refusing artboard '{file}': network reference in CSS @import \"{target}\" (inline styles instead)"
                        );
                    }
                    j = next_j;
                    i = j;
                    continue;
                }
            }
        }

        // Check `url(`
        let preceded_by_ident = i > 0
            && (bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'-'
                || bytes[i - 1] == b'_');
        if !preceded_by_ident && starts_with_ascii_ci(&bytes[i..], b"url(") {
            let (target, next_i) = read_css_url_arg(css, i + 4);
            if is_network_url(target) {
                bail!(
                    "refusing artboard '{file}': network reference in CSS url({target}) (use data: URIs or local #fragments instead)"
                );
            }
            i = next_i;
            continue;
        }

        i += 1;
    }

    Ok(())
}

fn is_network_url(raw: &str) -> bool {
    let trimmed = raw.trim_matches(|c: char| c.is_ascii_whitespace() || c.is_control());
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http:") || lower.starts_with("https:") || lower.starts_with("//")
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn starts_with_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn find_closing_style(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    while i + 7 <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + 7].eq_ignore_ascii_case(b"style")
            && (i + 7 == bytes.len()
                || bytes[i + 7].is_ascii_whitespace()
                || matches!(bytes[i + 7], b'>' | b'/'))
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn skip_css_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
    let len = bytes.len();
    loop {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            if let Some(end) = find_bytes(&bytes[i + 2..], b"*/") {
                i = i + 2 + end + 2;
                continue;
            }
            return len;
        }
        return i;
    }
}

fn read_css_quoted(css: &str, start: usize) -> (&str, usize) {
    let bytes = css.as_bytes();
    let quote = bytes[start];
    let mut i = start + 1;
    let val_start = i;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return (&css[val_start..i], i + 1);
        }
        i += 1;
    }
    (&css[val_start..], bytes.len())
}

fn read_css_url_arg(css: &str, start: usize) -> (&str, usize) {
    let bytes = css.as_bytes();
    let i = skip_css_ws_and_comments(bytes, start);
    if i >= bytes.len() {
        return ("", bytes.len());
    }
    let (target, mut end) = if bytes[i] == b'"' || bytes[i] == b'\'' {
        read_css_quoted(css, i)
    } else {
        let mut j = i;
        while j < bytes.len() && bytes[j] != b')' && !bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        (&css[i..j], j)
    };
    while end < bytes.len() && bytes[end] != b')' {
        end += 1;
    }
    if end < bytes.len() {
        end += 1;
    }
    (target, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_artboard_filename_cases() {
        for good in ["01-split.html", "02-dark_card.html", "99-v2-compact.html"] {
            assert!(validate_artboard_filename(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "1-a.html",
            "01.html",
            "01-.html",
            "01-Upper.html",
            "01--dash.html",
            "01-a.htm",
            "01-a.html.bak",
            "../01-a.html",
            "sub/01-a.html",
            "artboards.json",
        ] {
            assert!(validate_artboard_filename(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_scan_html_safety_edge_cases() {
        // Allowed
        assert!(
            scan_html_safety(
                "01-ok.html",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><text>https://example.com</text></svg>
                <style>/* https://comment.test */ .a { background: url(data:image/png;base64,AA); content: "https://text.test"; }</style>"#
            )
            .is_ok()
        );

        // Unclosed script tag at EOF
        assert!(scan_html_safety("01-bad.html", "<script src=x").is_err());
        // CSS comment inside url() before network URL
        assert!(
            scan_html_safety(
                "01-bad.html",
                "<style>.a { background: url(/* sneaky */ https://evil.test/x.png); }</style>"
            )
            .is_err()
        );
        // SVG xlink:href network ref
        assert!(
            scan_html_safety(
                "01-bad.html",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><image xlink:href="https://evil.test/x.png"/></svg>"#
            )
            .is_err()
        );
    }

    #[test]
    fn test_scan_refuses_forbidden_tags_wherever_they_are_written() {
        let refused = [
            // Read otherwise by a browser: a short comment, a `--!>` one, and a comment in a title.
            r#"<!--><link rel="prerender" href="x">"#,
            r#"<!--x--!><link rel="prerender" href="x">"#,
            r#"<title><!--</title><link rel="prerender" href="x">"#,
            "<!-- <link> -->",
            "<textarea><link></textarea>",
            "<style>a::after { content: \"<link>\" }</style>",
            r#"<p data-x="<link>">"#,
            "<LiNk rel=x>",
            "<p><link",
            "<link\nrel=x>",
            "<link\trel=x>",
            "<link\r\nrel=x>",
            "<link/rel=x>",
            "<!--><SCRIPT>",
            "<!--><iframe>",
            "<!--><object>",
            "<!--><embed>",
            "<!--><base href=x>",
            "<!--><frame>",
            "<!--><frameset>",
            "<!--><portal>",
            "<!--><fencedframe>",
            r#"<!--><meta http-equiv="refresh" content="0">"#,
            "<!--><META\nHTTP-EQUIV=refresh>",
            "<!--><meta http-equiv=refresh",
        ];
        for html in refused {
            let err = scan_html_safety("01-bad.html", html).expect_err(html);
            assert!(err.to_string().contains("&lt;"), "{html}: {err}");
        }
        // Text written as text, names that only start alike, and a plain meta.
        for html in [
            "<p>&lt;link rel=x&gt; &lt;script&gt; &lt;meta http-equiv&gt;</p>",
            "<p>a <linear gradient, <basefont>, <framed>, <scripts> and < link</p>",
            r#"<meta charset="utf-8"><p>http-equiv</p>"#,
            "<metadata http-equiv></metadata>",
        ] {
            assert!(scan_html_safety("01-ok.html", html).is_ok(), "{html}");
        }
    }

    #[test]
    fn test_scan_allows_only_links_to_the_page_itself_and_data() {
        let refused = [
            r#"<a href="&#104;ttp://h.test/x">"#,
            r#"<a href="&#47;&#47;h.test">"#,
            r#"<a href="ht&#9;tp://h.test">"#,
            r##"<a href="&#35;top">"##,
            r##"<a href=" #top">"##,
            r#"<a href="other.html">"#,
            r#"<A HREF=javascript:x>"#,
            "<a href\n=\n'x'>",
            r#"<a/href=x>"#,
            r#"<a title="t"href=x>"#,
            r#"<!--><a href="http://h.test">"#,
            r#"<title><!--</title><a href="x">"#,
            r#"<svg><a xlink:href="http://h.test">"#,
            r#"<img src="a.png">"#,
            r#"<img src="&#100;ata:image/png;base64,AA">"#,
            r##"<img src="#a">"##,
            r#"<video poster="a.png">"#,
            r#"<img srcset="http://h.test/a 2x">"#,
            r#"<img srcset="data:image/png;base64,AA 1x, http://h.test/a 2x">"#,
            r#"<img srcset="data:image/png;base64,AA 1x,&#104;ttp://h.test/a 2x">"#,
            // SVG can write an `href` later, by animating it.
            r##"<svg><a href="#"><animate attributeName="href" values="http://h.test"/></a></svg>"##,
            r##"<svg><a href="#"><set attributeName=xlink:href to="http://h.test"/></a></svg>"##,
            r##"<svg><a href="#"><animate ATTRIBUTENAME="&#104;ref" to="http://h.test"/></a></svg>"##,
        ];
        for html in refused {
            let err = scan_html_safety("01-bad.html", html).expect_err(html);
            assert!(err.to_string().contains("data:"), "{html}: {err}");
        }
        for html in [
            "<a href>x</a>",
            r#"<a href="">x</a>"#,
            r##"<a href="#top">x</a><a href=#end>y</a><svg><use xlink:href="#i"/></svg>"##,
            r#"<img src="data:image/png;base64,AA" srcset="data:image/png;base64,AA 1x, data:image/png;base64,BB 2x">"#,
            r#"<video poster="data:image/png;base64,AA"></video>"#,
            r#"<div data-src="x" xhref="y">see https://h.test</div>"#,
            r#"<style>a[href^="http"] { color: red }</style>"#,
            r#"<svg><circle r="4"><animate attributeName="opacity" values="0;1" dur="1s"/></circle></svg>"#,
        ] {
            assert!(scan_html_safety("01-ok.html", html).is_ok(), "{html}");
        }
    }

    #[test]
    fn test_artboard_sizes_let_a_page_be_long_but_not_wide() {
        let meta = |width, height| ArtboardMeta {
            file: "01-a.html".to_string(),
            title: "t".to_string(),
            width,
            height,
            tradeoff: "t".to_string(),
        };
        assert!(validate_artboard_meta(&meta(1440, 9000)).is_ok());
        assert!(validate_artboard_meta(&meta(4000, 12000)).is_ok());
        assert!(validate_artboard_meta(&meta(1440, 12001)).is_err());
        assert!(validate_artboard_meta(&meta(4001, 900)).is_err());
    }
}
