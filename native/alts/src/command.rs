//! `/alts <player> [page]`, `/iphistory <player> [page]` and `/alts purge <player>`.

use mod_api::text::{TextClick, TextHover, TextStyle};
use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, NodeCommand, ServerHost, Text,
};

use crate::history::{self, now};
use crate::messages::{self, Messages};
use crate::{perm, report, with};

const USAGES: [(&str, &str); 7] = [
    (perm::LOOKUP, "alts"),
    (perm::LOOKUP, "alts help"),
    (perm::LOOKUP, "alts <player:player_name> [page:integer]"),
    // staff-tools' `/staff purge` runs this one from the console.
    (perm::PURGE, "alts purge <player:player_name>"),
    (perm::LOOKUP, "iphistory"),
    (perm::LOOKUP, "iphistory help"),
    (
        perm::LOOKUP,
        "iphistory <player:player_name> [page:integer]",
    ),
];

/// Each usage behind its node and, for the built-in handler, the node's default level.
pub fn usages(commands: &mut Vec<NodeCommand>) {
    for (node, usage) in USAGES {
        commands.push(Command::op(usage, perm::level(node)).with_node(&perm::node(node)));
    }
}

fn help_row(syntax: &str, cmd: &str, desc: &str) -> Text {
    let mut cmd_style = TextStyle::default();
    cmd_style.color = Some("white".into());
    cmd_style.click = Some(TextClick::SuggestCommand(cmd.into()));
    cmd_style.hover = Some(TextHover::Text(Box::new(Text::literal(
        "Click to pre-fill",
    ))));
    let mut sep_style = TextStyle::default();
    sep_style.color = Some("dark_gray".into());
    let mut desc_style = TextStyle::default();
    desc_style.color = Some("gray".into());
    Text::literal("  ")
        .append(Text::literal(syntax).with_style(cmd_style))
        .append(Text::literal(" — ").with_style(sep_style))
        .append(Text::literal(desc).with_style(desc_style))
}

fn send_help(host: &mut dyn ServerHost) {
    let mut title_style = TextStyle::default();
    title_style.color = Some("gold".into());
    title_style.bold = Some(true);
    let _ = host
        .commands()
        .feedback(Text::literal("Alts").with_style(title_style));
    let _ = host.commands().feedback(help_row(
        "/alts <player> [page]",
        "/alts ",
        "list accounts sharing an IP with a player",
    ));
    let _ = host.commands().feedback(help_row(
        "/iphistory <player> [page]",
        "/iphistory ",
        "view recorded IP history for a player",
    ));
    let _ = host.commands().feedback(help_row(
        "/alts purge <player|uuid>",
        "/alts purge ",
        "delete a player's recorded address history",
    ));
}

fn send_iphistory_usage(host: &mut dyn ServerHost) {
    let mut title_style = TextStyle::default();
    title_style.color = Some("gold".into());
    title_style.bold = Some(true);
    let _ = host
        .commands()
        .feedback(Text::literal("Usage").with_style(title_style));
    let _ = host.commands().feedback(help_row(
        "/iphistory <player> [page]",
        "/iphistory ",
        "view recorded IP history for a player",
    ));
}

fn reply(host: &mut dyn ServerHost, line: &str) {
    for l in line.lines() {
        let _ = host.commands().feedback(messages::text(l));
    }
}

fn say(host: &mut dyn ServerHost, m: &Messages, key: &str, args: &[(&str, &str)]) {
    reply(host, &m.get(key, args));
}

/// A player by name: online, else one this mod has seen, else the server's user cache.
fn find(host: &dyn ServerHost, name: &str) -> Option<(u128, String)> {
    let online = host.players().server_players().into_iter().find_map(|p| {
        let shown = p.name(host)?;
        shown
            .eq_ignore_ascii_case(name)
            .then_some((p.uuid(), shown))
    });
    online
        .or_else(|| with(|s| s.history.find_name(name)).flatten())
        .or_else(|| host.profile_by_name(name).map(|p| (p.uuid, p.name)))
}

/// Runs one of the mod's commands; false when `inv` isn't one.
pub fn run(host: &mut dyn ServerHost, source: &CommandSource, inv: &CommandInvocation) -> bool {
    let literals: Vec<&str> = inv.literals.iter().map(String::as_str).collect();
    let (node, what) = match literals.as_slice() {
        ["alts", "purge"] => (perm::PURGE, "purge"),
        ["alts", "help"] => (perm::LOOKUP, "help"),
        ["alts"] => (perm::LOOKUP, "alts"),
        ["iphistory", "help"] => (perm::LOOKUP, "iphistory-help"),
        ["iphistory"] => (perm::LOOKUP, "iphistory"),
        _ => return false,
    };
    let m = with(|s| s.messages.clone());
    // No state: not a dedicated server.
    let Some(m) = m else {
        say(host, &Messages::default(), "not-dedicated", &[]);
        return true;
    };
    if !perm::allowed(host, source, node) {
        say(host, &m, "no-permission", &[]);
        return true;
    }
    if what == "help" {
        send_help(host);
        return true;
    }
    if what == "iphistory-help" {
        send_iphistory_usage(host);
        return true;
    }
    let Some(CommandArgumentValue::String(name)) = inv.argument("player") else {
        if what == "iphistory" {
            send_iphistory_usage(host);
        } else {
            send_help(host);
        }
        return true;
    };
    if what == "purge" {
        // A UUID names one player; a name shared by several players must be given as a UUID.
        let (uuid, name) = match history::parse_uuid(name) {
            Some(uuid) => {
                let shown = with(|s| s.history.name_of(uuid)).flatten();
                (uuid, shown.unwrap_or_else(|| history::uuid_dashed(uuid)))
            }
            None => {
                let candidates = with(|s| s.history.find_names(name)).unwrap_or_default();
                if candidates.len() > 1 {
                    say(
                        host,
                        &m,
                        "purge-ambiguous",
                        &[("player", name), ("count", &candidates.len().to_string())],
                    );
                    for (uuid, shown, last) in candidates {
                        say(
                            host,
                            &m,
                            "purge-candidate",
                            &[
                                ("uuid", &history::uuid_dashed(uuid)),
                                ("player", &shown),
                                ("date", &report::date(last)),
                            ],
                        );
                    }
                    return true;
                }
                let Some(found) = find(host, name) else {
                    say(host, &m, "unknown-player", &[("player", name)]);
                    return true;
                };
                found
            }
        };
        if !perm::may_act_on(host, source, uuid) {
            say(host, &m, "rank", &[("player", &name)]);
            return true;
        }
        match with(|s| s.history.purge(uuid)) {
            Some(Ok(count)) => say(
                host,
                &m,
                "purged",
                &[("player", &name), ("count", &count.to_string())],
            ),
            Some(Err(e)) => say(host, &m, "purge-failed", &[("error", &e)]),
            None => {}
        }
        return true;
    }
    let Some((uuid, name)) = find(host, name) else {
        say(host, &m, "unknown-player", &[("player", name)]);
        return true;
    };
    let page = match inv.argument("page") {
        Some(&CommandArgumentValue::Integer(page)) => usize::try_from(page).unwrap_or(1).max(1),
        _ => 1,
    };
    lookup(host, source, &m, what, uuid, &name, page);
    true
}

fn lookup(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    m: &Messages,
    what: &str,
    uuid: u128,
    name: &str,
    page: usize,
) {
    let found = with(|s| {
        let since = s.since(now());
        s.history
            .account(uuid, since)
            .map(|account| (account, s.history.sharing(uuid, since, s.max_alts)))
    })
    .flatten();
    let Some((account, sharing)) = found else {
        return say(host, m, "no-addresses", &[("player", name)]);
    };
    let show_ip = perm::sees_addresses(host, source);
    let alts = report::alts(
        sharing,
        |other| host.ban_entry(other).is_some(),
        |address| host.ip_ban_entry(address).is_some(),
    );
    let lines = if what == "alts" {
        report::alt_lines(m, name, &alts, show_ip)
    } else {
        let own = report::used(account, |address| host.ip_ban_entry(address).is_some());
        report::history_lines(m, &own, &alts, show_ip)
    };
    let banned = if host.ban_entry(uuid).is_some() {
        m.get("banned-tag", &[])
    } else {
        String::new()
    };
    if lines.is_empty() {
        return say(
            host,
            m,
            "alts-none",
            &[("player", name), ("banned", &banned)],
        );
    }
    let pages = lines.len().div_ceil(report::PAGE);
    let page = page.min(pages);
    say(
        host,
        m,
        &format!("{what}-header"),
        &[
            ("player", name),
            ("banned", &banned),
            ("page", &page.to_string()),
            ("pages", &pages.to_string()),
        ],
    );
    for line in lines
        .iter()
        .skip((page - 1) * report::PAGE)
        .take(report::PAGE)
    {
        reply(host, line);
    }
}
