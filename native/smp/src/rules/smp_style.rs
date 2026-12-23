//! Unified multi-span & clickable chat design system for all SMP commands.
//!
//! Hierarchy:
//! - Headers / section titles: Bold Gold (`gold`, bold)
//! - Subjects: Bold White (`white`, bold)
//! - Help rows: `  ` + clickable White command (`SuggestCommand` / `RunCommand`) + Dark Gray ` — ` + Gray description
//! - Structured data: Gray label, crisp White or semantic-accent value (`green` Buy/▲, `gold` Sell/coins, `red` ▼/error), Dark Gray metadata
//! - Inline action buttons: Bold Green `[Label]` (`RunCommand` + hover)
//! - Confirmations: Green; Warnings: Gold; Secondary info: Gray; Errors: Red

use super::smp_economy::Out;

pub const GOLD: &str = "gold";
pub const WHITE: &str = "white";
pub const YELLOW: &str = "yellow";
pub const AQUA: &str = "aqua";
pub const GREEN: &str = "green";
pub const GRAY: &str = "gray";
pub const DARK_GRAY: &str = "dark_gray";
pub const RED: &str = "red";

pub fn time_left(seconds: u64) -> String {
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

/// Unified UI icon dictionary shared across all SMP menus so paired/linked
/// buttons and shared concepts always use the exact same item icon.
pub mod icons {
    pub const CLAIM: &str = "minecraft:chest";
    pub const MINE: &str = "minecraft:player_head";
    pub const NAV: &str = "minecraft:arrow";
    pub const CLOSE: &str = "minecraft:barrier";
    pub const FILLER: &str = "minecraft:gray_stained_glass_pane";
    pub const HELP: &str = "minecraft:book";
    pub const MONEY: &str = "minecraft:gold_ingot";
    pub const CONFIRM: &str = "minecraft:lime_concrete";
    pub const REJECT: &str = "minecraft:red_concrete";
}

#[derive(Clone, Debug, PartialEq)]
pub enum SpanClick {
    Run(String),
    Suggest(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub color: &'static str,
    pub bold: bool,
    pub click: Option<(SpanClick, String)>,
}

impl Span {
    pub fn new(text: impl Into<String>, color: &'static str) -> Self {
        Self {
            text: text.into(),
            color,
            bold: false,
            click: None,
        }
    }

    pub fn bold(text: impl Into<String>, color: &'static str) -> Self {
        Self {
            text: text.into(),
            color,
            bold: true,
            click: None,
        }
    }

    pub fn run(mut self, cmd: impl Into<String>, hover: impl Into<String>) -> Self {
        self.click = Some((SpanClick::Run(cmd.into()), hover.into()));
        self
    }

    pub fn suggest(mut self, cmd: impl Into<String>, hover: impl Into<String>) -> Self {
        self.click = Some((SpanClick::Suggest(cmd.into()), hover.into()));
        self
    }
}

/// The default chest has 160 pixels between its title insets. Keep the
/// page number visible when shortening a long item name or search.
pub fn money_title(label: &str, balance: i64) -> String {
    fn width(c: char) -> usize {
        match c {
            'i' | '.' | ',' | ':' | '!' | '|' => 2,
            'l' => 3,
            ' ' | 't' | 'I' | '[' | ']' => 4,
            'f' | 'k' | '(' | ')' => 5,
            '@' | '~' => 7,
            '·' => 4,
            _ if c.is_ascii() => 6,
            _ => 10,
        }
    }
    let wallet = format!("{}c", super::smp_board::compact(balance));
    let label = label.strip_suffix(" · 1/1").unwrap_or(label);
    let (name, page) = match label.rsplit_once(" · ") {
        Some((name, page))
            if page.contains('/') && page.chars().all(|c| c.is_ascii_digit() || c == '/') =>
        {
            (name, format!(" · {page}"))
        }
        _ => (label, String::new()),
    };
    let available = 160usize.saturating_sub(wallet.chars().chain(page.chars()).map(width).sum());
    let mut name = name.to_owned();
    let mut used: usize = name.chars().map(width).sum();
    if used + 8 > available {
        while used + 14 > available && !name.is_empty() {
            used -= width(name.pop().unwrap());
        }
        name.push_str("...");
        used += 6;
    }
    let pad = " ".repeat((available.saturating_sub(used) / 4).max(2));
    format!("{name}{page}{pad}{wallet}")
}

pub fn trade_item(count: u32, id: &str) -> Span {
    Span::bold(
        format!("{count} × {}", super::smp_market::title_name(id)),
        WHITE,
    )
}

pub fn rich(spans: Vec<Span>) -> Out {
    Out::Rich(spans)
}

/// Bold Gold section header (e.g. `Market`, `Order Book`, `Your Claims`).
pub fn header(text: impl Into<String>) -> Out {
    Out::Rich(vec![Span::bold(text, GOLD)])
}

/// Bold White subject header (e.g. `Diamond`).
pub fn subject(text: impl Into<String>) -> Out {
    Out::Rich(vec![Span::bold(text, WHITE)])
}

pub fn ok(text: impl Into<String>) -> Out {
    Out::Styled(text.into(), GREEN)
}

pub fn info(text: impl Into<String>) -> Out {
    Out::Styled(text.into(), GRAY)
}

pub fn muted(text: impl Into<String>) -> Out {
    Out::Styled(text.into(), DARK_GRAY)
}

pub fn warn(text: impl Into<String>) -> Out {
    Out::Styled(text.into(), GOLD)
}

pub fn error(text: impl Into<String>) -> Out {
    Out::Error(text.into())
}

/// Inline clickable action button: ` [Label]` in Bold Green.
pub fn button(label: &str, cmd: impl Into<String>, hover: impl Into<String>) -> Span {
    Span::bold(format!("[{label}]"), GREEN).run(cmd, hover)
}

/// A confirmation/status line followed by an inline clickable `[Label]` button.
pub fn line_with_button(
    text: impl Into<String>,
    color: &'static str,
    label: &str,
    cmd: impl Into<String>,
    hover: impl Into<String>,
) -> Out {
    Out::Rich(vec![
        Span::new(text, color),
        Span::new(" ", DARK_GRAY),
        button(label, cmd, hover),
    ])
}

/// Structured key/value line: Gray label, crisp value, optional Dark Gray detail.
pub fn kv(
    label: &str,
    value: impl Into<String>,
    value_color: &'static str,
    detail: Option<String>,
) -> Out {
    let mut spans = vec![
        Span::new(format!("  {label} "), GRAY),
        Span::new(value, value_color),
    ];
    if let Some(d) = detail {
        spans.push(Span::new(d, DARK_GRAY));
    }
    Out::Rich(spans)
}

/// A help entry with explicit click behavior.
pub struct HelpRow<'a> {
    pub cmd: &'a str,
    pub desc: &'a str,
    pub suggest: Option<&'a str>,
}

impl<'a> HelpRow<'a> {
    pub const fn run(cmd: &'a str, desc: &'a str) -> Self {
        Self {
            cmd,
            desc,
            suggest: None,
        }
    }

    pub const fn suggest(cmd: &'a str, prefill: &'a str, desc: &'a str) -> Self {
        Self {
            cmd,
            desc,
            suggest: Some(prefill),
        }
    }
}

fn help_line(cmd: &str, desc: &str, explicit_suggest: Option<&str>) -> Out {
    let cmd_span = if let Some(prefill) = explicit_suggest {
        Span::new(cmd, WHITE).suggest(prefill, "Click to pre-fill")
    } else if cmd.contains(['<', '[', '|']) {
        let prefix: Vec<&str> = cmd
            .split_whitespace()
            .take_while(|w| !w.contains(['<', '[', '|']))
            .collect();
        let prefill = format!("{} ", prefix.join(" "));
        Span::new(cmd, WHITE).suggest(prefill, "Click to pre-fill")
    } else {
        Span::new(cmd, WHITE).run(cmd, "Click to run")
    };
    Out::Rich(vec![
        Span::new("  ", DARK_GRAY),
        cmd_span,
        Span::new(" — ", DARK_GRAY),
        Span::new(desc, GRAY),
    ])
}

/// Multi-span clickable help block:
/// Bold Gold title, indented White clickable commands (` — ` Dark Gray, Gray description),
/// optional Dark Gray footer note.
pub fn help(title: &str, entries: &[(&str, &str)], note: Option<&str>) -> Vec<Out> {
    let mut out = Vec::with_capacity(entries.len() + 1 + usize::from(note.is_some()));
    out.push(header(title));
    for (cmd, desc) in entries {
        out.push(help_line(cmd, desc, None));
    }
    if let Some(note) = note {
        out.push(muted(format!("  {note}")));
    }
    out
}

/// Multi-span clickable help block with explicit `RunCommand` / `SuggestCommand` per row.
pub fn help_rows(title: &str, rows: &[HelpRow<'_>], note: Option<&str>) -> Vec<Out> {
    let mut out = Vec::with_capacity(rows.len() + 1 + usize::from(note.is_some()));
    out.push(header(title));
    for row in rows {
        out.push(help_line(row.cmd, row.desc, row.suggest));
    }
    if let Some(note) = note {
        out.push(muted(format!("  {note}")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_builds_bold_gold_header_and_clickable_white_commands() {
        let lines = help(
            "Market",
            &[
                ("/sell", "Open the sell box."),
                ("/buy <item> [count]", "Buy from the market."),
            ],
            Some("Prices update live."),
        );
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], Out::Rich(vec![Span::bold("Market", GOLD)]));
        let Out::Rich(run_row) = &lines[1] else {
            panic!("{:?}", lines[1]);
        };
        assert_eq!(run_row[1].text, "/sell");
        assert_eq!(run_row[1].color, WHITE);
        assert_eq!(
            run_row[1].click,
            Some((SpanClick::Run("/sell".into()), "Click to run".into()))
        );
        assert_eq!(run_row[2].color, DARK_GRAY);
        assert_eq!(run_row[3].color, GRAY);

        let Out::Rich(suggest_row) = &lines[2] else {
            panic!("{:?}", lines[2]);
        };
        assert_eq!(suggest_row[1].text, "/buy <item> [count]");
        assert_eq!(
            suggest_row[1].click,
            Some((
                SpanClick::Suggest("/buy ".into()),
                "Click to pre-fill".into()
            ))
        );
        assert_eq!(
            lines[3],
            Out::Styled("  Prices update live.".into(), DARK_GRAY)
        );
    }
}
