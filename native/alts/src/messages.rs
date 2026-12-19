//! `config/alts/messages.toml`: every line a player or the console reads, with `&` colour codes
//! and `{name}` placeholders. The file replaces any of them.

use std::collections::BTreeMap;

use mod_api::Text;

const DEFAULTS: &[(&str, &str)] = &[
    (
        "help",
        "&6Alts Commands\n&e/alts <player> [page] &7· list accounts sharing an IP with a player\n&e/iphistory <player> [page] &7· view recorded IP history for a player\n&e/alts purge <player|uuid> &7· delete a player's recorded address history",
    ),
    (
        "usage-iphistory",
        "&6Usage: &e/iphistory <player> [page] &7· view recorded IP history for a player",
    ),
    ("no-permission", "&cYou don't have permission to do that."),
    ("not-dedicated", "&cAlts works on dedicated servers only."),
    (
        "unknown-player",
        "&cNo player named {player} has played here.",
    ),
    ("no-addresses", "&7No addresses are recorded for {player}."),
    ("banned-tag", " &c[banned]&f"),
    ("ip-banned-tag", " &c[IP banned]&7"),
    (
        "alts-header",
        "&f----- &cAlts of {player}{banned} &7(page {page}/{pages}) &f-----",
    ),
    (
        "alts-none",
        "&7No other account has shared an address with {player}{banned}&7.",
    ),
    // Without alts.ip.
    (
        "alts-line",
        "&f{player} &7shares an address with {target}{address-banned} &8(last {date})",
    ),
    // With alts.ip; {addresses} is each alts-address, comma-separated.
    ("alts-line-ip", "&f{player}&7: {addresses}"),
    (
        "alts-address",
        "&7{address}{address-banned} &8(last {date})",
    ),
    (
        "iphistory-header",
        "&f----- &cAddresses of {player}{banned} &7(page {page}/{pages}) &f-----",
    ),
    // Without alts.ip.
    (
        "iphistory-line",
        "&7{first} to {last}{address-banned}: {shares}",
    ),
    ("iphistory-shares", "shares an address with &f{players}"),
    ("iphistory-alone", "an address no other account used"),
    // With alts.ip.
    (
        "iphistory-line-ip",
        "&f{address}{address-banned}&7: {first} to {last}{shares}",
    ),
    ("iphistory-shared-with", "&7, shared with &f{players}"),
    (
        "alert-account",
        "&8[&cAlts&8] &f{player} &7shares an address with banned &f{accounts}",
    ),
    (
        "alert-account-ip",
        "&8[&cAlts&8] &f{player} &7shares an address with banned &f{accounts} &8({addresses})",
    ),
    (
        "alert-address",
        "&8[&cAlts&8] &f{player} &7has used a banned address",
    ),
    (
        "alert-address-ip",
        "&8[&cAlts&8] &f{player} &7has used a banned address &8({addresses})",
    ),
    (
        "purged",
        "&aRemoved {player}'s address history ({count} address(es)).",
    ),
    (
        "rank",
        "&cYou can't remove {player}'s history: their rank isn't below yours.",
    ),
    ("purge-failed", "&cCouldn't remove the history: {error}."),
    (
        "purge-ambiguous",
        "&c{count} players are named {player}. Run the command again with the UUID of the one:",
    ),
    (
        "purge-candidate",
        "&7/alts purge {uuid} &8({player}, last seen {date})",
    ),
];

/// The lines, after `messages.toml`.
#[derive(Clone, Debug)]
pub struct Messages {
    lines: BTreeMap<String, String>,
}

impl Default for Messages {
    fn default() -> Self {
        Self {
            lines: DEFAULTS
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }
}

impl Messages {
    /// The defaults with `source`'s lines in their place. An unknown key is refused, so a typo
    /// doesn't pass unnoticed.
    pub fn parse(source: &str) -> Result<Self, String> {
        let overrides: BTreeMap<String, String> =
            toml::from_str(source).map_err(|e| e.to_string())?;
        let mut messages = Self::default();
        for (key, value) in overrides {
            let Some(line) = messages.lines.get_mut(&key) else {
                return Err(format!("{key}: unknown message"));
            };
            *line = value;
        }
        Ok(messages)
    }

    /// The line `key` with its `{name}`s filled in. The colour codes stay for `text`.
    pub fn get(&self, key: &str, args: &[(&str, &str)]) -> String {
        let mut line = self
            .lines
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_owned());
        for (name, value) in args {
            line = line.replace(&format!("{{{name}}}"), value);
        }
        line
    }
}

/// The colour a `&` code names.
fn colour(code: char) -> Option<&'static str> {
    const COLOURS: [&str; 16] = [
        "black",
        "dark_blue",
        "dark_green",
        "dark_aqua",
        "dark_red",
        "dark_purple",
        "gold",
        "gray",
        "dark_gray",
        "blue",
        "green",
        "aqua",
        "red",
        "light_purple",
        "yellow",
        "white",
    ];
    code.to_digit(16).map(|i| COLOURS[i as usize])
}

/// A line's pieces, each with the colour before it.
fn runs(line: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let (mut current, mut piece) = ("white", String::new());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&'
            && let Some(next) = chars.peek().copied().and_then(colour)
        {
            chars.next();
            if !piece.is_empty() {
                out.push((current, std::mem::take(&mut piece)));
            }
            current = next;
            continue;
        }
        piece.push(c);
    }
    if !piece.is_empty() {
        out.push((current, piece));
    }
    out
}

/// The line without its codes, for the log.
pub fn plain(line: &str) -> String {
    runs(line).into_iter().map(|(_, piece)| piece).collect()
}

/// One chat line.
pub fn text(line: &str) -> Text {
    let mut root = Text::literal("");
    for (colour, piece) in runs(line) {
        let mut child = Text::literal(piece);
        child.style.color = Some(colour.to_owned());
        root = root.append(child);
    }
    root
}
