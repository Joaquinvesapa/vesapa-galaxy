//! Context-usage formatting (S11): token counts, model names and the
//! percent the meter shows. Pure text; colors are picked in `ui`.

use orchestrator_protocol::ContextUsage;

/// Meter cells drawn next to the numbers.
pub const METER_CELLS: usize = 8;

/// How full the context window is, for the meter color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Normal,
    /// 65% or more.
    High,
    /// 85% or more.
    Critical,
}

/// Compact token count: `850`, `1.5k`, `42k`, `1M`, `1.2M`; `—` when unknown.
pub fn format_tokens(tokens: Option<u64>) -> String {
    let Some(n) = tokens else {
        return "—".to_string();
    };
    if n >= 1_000_000 {
        if n % 1_000_000 == 0 {
            format!("{}M", n / 1_000_000)
        } else {
            format!("{:.1}M", n as f64 / 1_000_000.0)
        }
    } else if n >= 10_000 {
        format!("{}k", (n as f64 / 1_000.0).round() as u64)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// The model id without its provider prefix (`anthropic/claude-x` → `claude-x`);
/// `None` when blank.
pub fn model_short(model: &str) -> Option<String> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return None;
    }
    let short = match trimmed.rsplit_once('/') {
        Some((_, name)) if !name.is_empty() => name,
        _ => trimmed,
    };
    Some(short.to_string())
}

/// `claude-sonnet-5-5·low` when both model and thinking are known, else short model name.
pub fn model_with_thinking(model: Option<&str>, thinking: Option<&str>) -> Option<String> {
    let short = model.and_then(model_short)?;
    match thinking.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => Some(format!("{short}·{t}")),
        None => Some(short),
    }
}

/// Compact USD cost label (`$0.04`, `$1.25`), `None` when zero or absent.
pub fn cost_label(usage: &ContextUsage) -> Option<String> {
    let cost = usage.totals.as_ref()?.cost_usd;
    if !cost.is_finite() || cost <= 0.0 {
        return None;
    }
    if cost >= 0.01 {
        Some(format!("${cost:.2}"))
    } else {
        Some(format!("${cost:.3}"))
    }
}

/// Percent of the window in use: the daemon's `percent`, else `tokens / window`.
pub fn percent(usage: &ContextUsage) -> Option<f64> {
    if let Some(p) = usage.percent.filter(|p| p.is_finite()) {
        return Some(p);
    }
    let tokens = usage.tokens?;
    (usage.context_window > 0).then(|| tokens as f64 / usage.context_window as f64 * 100.0)
}

pub fn level(percent: Option<f64>) -> Level {
    match percent {
        Some(p) if p >= 85.0 => Level::Critical,
        Some(p) if p >= 65.0 => Level::High,
        _ => Level::Normal,
    }
}

/// Filled meter cells out of [`METER_CELLS`]; any usage above 0 fills one.
pub fn filled_cells(percent: Option<f64>) -> usize {
    let Some(p) = percent.filter(|p| *p > 0.0) else {
        return 0;
    };
    let cells = (p.min(100.0) / 100.0 * METER_CELLS as f64).round() as usize;
    cells.clamp(1, METER_CELLS)
}

fn percent_label(usage: &ContextUsage) -> Option<String> {
    percent(usage).map(|p| format!("{}%", p.round() as i64))
}

fn used_of_limit(usage: &ContextUsage) -> String {
    format!(
        "{}/{}",
        format_tokens(usage.tokens),
        format_tokens(Some(usage.context_window))
    )
}

/// `42k/200k 21%` (`—/200k` when the count is unknown).
pub fn numbers(usage: &ContextUsage) -> String {
    match percent_label(usage) {
        Some(p) => format!("{} {p}", used_of_limit(usage)),
        None => used_of_limit(usage),
    }
}

/// `42k/200k·21%`, for drawer rows.
pub fn short(usage: &ContextUsage) -> String {
    match percent_label(usage) {
        Some(p) => format!("{}·{p}", used_of_limit(usage)),
        None => used_of_limit(usage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(tokens: Option<u64>, window: u64, percent: Option<f64>) -> ContextUsage {
        ContextUsage {
            tokens,
            context_window: window,
            percent,
            model: None,
            thinking_level: None,
            totals: None,
        }
    }

    #[test]
    fn token_counts_are_compact() {
        assert_eq!(format_tokens(None), "—");
        assert_eq!(format_tokens(Some(0)), "0");
        assert_eq!(format_tokens(Some(850)), "850");
        assert_eq!(format_tokens(Some(1_500)), "1.5k");
        assert_eq!(format_tokens(Some(9_999)), "10.0k");
        assert_eq!(format_tokens(Some(42_400)), "42k");
        assert_eq!(format_tokens(Some(200_000)), "200k");
        assert_eq!(format_tokens(Some(1_000_000)), "1M");
        assert_eq!(format_tokens(Some(1_200_000)), "1.2M");
    }

    #[test]
    fn model_names_drop_the_provider_and_blank_is_none() {
        assert_eq!(
            model_short("anthropic/claude-sonnet-4").as_deref(),
            Some("claude-sonnet-4")
        );
        assert_eq!(model_short(" gpt-5 ").as_deref(), Some("gpt-5"));
        assert_eq!(model_short("trailing/").as_deref(), Some("trailing/"));
        assert_eq!(model_short("  "), None);
    }

    #[test]
    fn percent_prefers_the_daemon_value_then_computes_it() {
        assert_eq!(percent(&usage(Some(1), 100, Some(21.4))), Some(21.4));
        assert_eq!(percent(&usage(Some(50_000), 200_000, None)), Some(25.0));
        assert_eq!(percent(&usage(None, 200_000, None)), None);
        assert_eq!(percent(&usage(Some(5), 0, None)), None);
        assert_eq!(percent(&usage(Some(5), 100, Some(f64::NAN))), Some(5.0));
    }

    #[test]
    fn levels_turn_at_65_and_85_percent() {
        assert_eq!(level(None), Level::Normal);
        assert_eq!(level(Some(64.9)), Level::Normal);
        assert_eq!(level(Some(65.0)), Level::High);
        assert_eq!(level(Some(84.9)), Level::High);
        assert_eq!(level(Some(85.0)), Level::Critical);
    }

    #[test]
    fn meter_fills_proportionally_and_shows_any_use() {
        assert_eq!(filled_cells(None), 0);
        assert_eq!(filled_cells(Some(0.0)), 0);
        assert_eq!(filled_cells(Some(0.4)), 1);
        assert_eq!(filled_cells(Some(25.0)), 2);
        assert_eq!(filled_cells(Some(50.0)), 4);
        assert_eq!(filled_cells(Some(100.0)), METER_CELLS);
        assert_eq!(filled_cells(Some(140.0)), METER_CELLS);
    }

    #[test]
    fn numbers_and_short_forms() {
        let u = usage(Some(42_000), 200_000, Some(21.0));
        assert_eq!(numbers(&u), "42k/200k 21%");
        assert_eq!(short(&u), "42k/200k·21%");
        let unknown = usage(None, 200_000, None);
        assert_eq!(numbers(&unknown), "—/200k");
        assert_eq!(short(&unknown), "—/200k");
    }
}
