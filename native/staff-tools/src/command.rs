//! The mod's commands: each usage behind its node and, for the built-in handler, the node's
//! default level.

use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, NodeCommand, ServerHost,
};

use crate::invsee::Kind;
use crate::state::{self, Actor};
use crate::{actions, invrestore, invsee_glue, lag, menu, modes, perm};

const USAGES: &[(&str, &str)] = &[
    ("vanish", perm::VANISH),
    ("vanish list", perm::VANISH),
    ("invsee <player:player_name>", perm::INVSEE),
    ("endersee <player:player_name>", perm::ENDERSEE),
    ("invrestore <player:player_name> list", perm::INVRESTORE),
    ("invrestore <player:player_name>", perm::INVRESTORE),
    ("invrestore <player:player_name> force", perm::INVRESTORE),
    (
        "invrestore <player:player_name> <index:integer>",
        perm::INVRESTORE,
    ),
    (
        "invrestore <player:player_name> <index:integer> force",
        perm::INVRESTORE,
    ),
    ("report <player:player_name> <reason:text>", perm::REPORT),
    ("reports", perm::REPORTS),
    ("reports menu", perm::REPORTS),
    ("reports <page:integer>", perm::REPORTS),
    ("freeze <player:player_name>", perm::FREEZE),
    ("unfreeze <player:player_name>", perm::FREEZE),
    ("freeze list", perm::FREEZE),
    ("sc", perm::CHAT),
    ("sc <message:text>", perm::CHAT),
    ("socialspy", perm::SOCIALSPY),
    ("staffmode", perm::MODE),
    ("hotchunks", perm::LAG),
    ("hotchunks <filter:word>", perm::LAG),
    ("staff lastpos <player:player_name>", perm::LASTPOS),
    ("staff log", perm::LOG),
    ("staff log <player:player_name>", perm::LOG),
    ("staff log <player:player_name> <page:integer>", perm::LOG),
    ("staff purge <player:player_name>", perm::PURGE),
    ("staff lag", perm::LAG),
    ("staff lag chunks", perm::LAG),
    ("staff lag chunks <filter:word>", perm::LAG),
    ("staff lag profile", perm::LAG),
    ("staff lag profile <seconds:integer>", perm::LAG),
    ("staff lag report", perm::LAG),
    ("staff lag stop", perm::LAG),
];

pub fn usages(commands: &mut Vec<NodeCommand>) {
    for (usage, node) in USAGES {
        commands.push(Command::op(usage, perm::level(node)).with_node(&perm::node(node)));
    }
}

fn word<'a>(invocation: &'a CommandInvocation, name: &str) -> Option<&'a str> {
    match invocation.argument(name)? {
        CommandArgumentValue::String(s) => Some(s),
        _ => None,
    }
}

fn integer(invocation: &CommandInvocation, name: &str) -> Option<i32> {
    match invocation.argument(name)? {
        CommandArgumentValue::Integer(n) => Some(*n),
        _ => None,
    }
}

fn page(invocation: &CommandInvocation) -> usize {
    match invocation.argument("page") {
        Some(CommandArgumentValue::Integer(page)) => usize::try_from(*page).unwrap_or(1).max(1),
        _ => 1,
    }
}

fn snapshot_index(invocation: &CommandInvocation) -> Option<u64> {
    match invocation.argument("index") {
        Some(CommandArgumentValue::Integer(index)) => Some(u64::try_from(*index).unwrap_or(0)),
        _ => None,
    }
}

/// The player the `player` argument names, or an answer that there is none.
fn target(
    host: &mut dyn ServerHost,
    actor: &Actor,
    invocation: &CommandInvocation,
) -> Option<(u128, String)> {
    let name = word(invocation, "player")?;
    let found = state::find_player(host, name);
    if found.is_none() {
        actor.answer(host, "unknown-player", &[("player", name)]);
    }
    found
}

/// Runs the mod's command: false for another mod's.
pub fn run(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> bool {
    let literals: Vec<&str> = invocation.literals.iter().map(String::as_str).collect();
    let known = USAGES.iter().any(|(usage, _)| {
        let own: Vec<&str> = usage
            .split(' ')
            .filter(|w| !w.starts_with(['<', '[']))
            .collect();
        own == literals
    });
    if !known || state::with(|_| ()).is_none() {
        return false;
    }
    let actor = Actor::of(host, source);
    let actor = &actor;
    match literals.as_slice() {
        ["vanish"] => actions::vanish_command(host, actor, false),
        ["vanish", "list"] => actions::vanish_command(host, actor, true),
        [root @ ("invsee" | "endersee")] => {
            let kind = if *root == "invsee" {
                Kind::Player
            } else {
                Kind::Ender
            };
            if let Some((uuid, name)) = target(host, actor, invocation) {
                invsee_glue::ask(host, actor, uuid, &name, kind);
            }
        }
        ["invrestore", "list"] => {
            if let Some((uuid, name)) = target(host, actor, invocation) {
                invrestore::list(host, actor, uuid, &name);
            }
        }
        ["invrestore"] => {
            if let Some((uuid, name)) = target(host, actor, invocation) {
                invrestore::restore(host, actor, uuid, &name, snapshot_index(invocation), false);
            }
        }
        ["invrestore", "force"] => {
            if let Some((uuid, name)) = target(host, actor, invocation) {
                invrestore::restore(host, actor, uuid, &name, snapshot_index(invocation), true);
            }
        }
        ["report"] => {
            if let Some((uuid, name)) = target(host, actor, invocation) {
                let reason = word(invocation, "reason").unwrap_or_default();
                actions::report(host, actor, uuid, &name, reason);
            }
        }
        ["reports"] => actions::reports(host, actor, page(invocation)),
        ["reports", "menu"] => match actor.uuid {
            Some(uuid) => {
                state::with(|s| s.report_menus_pending.push((uuid, 1)));
            }
            None => actor.answer(host, "needs-player", &[]),
        },
        ["freeze", "list"] => actions::freeze_list(host, actor),
        ["freeze"] => {
            if let Some((uuid, name)) = target(host, actor, invocation) {
                actions::set_frozen(host, actor, uuid, &name, true);
            }
        }
        ["unfreeze"] => {
            // A frozen player who has renamed since is found by UUID or the name they had.
            let word = word(invocation, "player").unwrap_or_default();
            let frozen =
                state::with(|s| s.freeze.as_ref().ok().and_then(|f| f.find(word))).flatten();
            if let Some((uuid, name)) = frozen.or_else(|| target(host, actor, invocation)) {
                actions::set_frozen(host, actor, uuid, &name, false);
            }
        }
        ["sc"] => match word(invocation, "message") {
            Some(text) => {
                actions::staff_chat(host, &actor.name, text);
                if actor.uuid.is_none() && actor.bypass {
                    actor.answer(
                        host,
                        "chat-format",
                        &[("player", &actor.name), ("message", text)],
                    );
                }
            }
            None => actions::toggle_chat(host, actor),
        },
        ["socialspy"] => actions::toggle_spy(host, actor),
        ["staffmode"] => modes::toggle(host, actor),
        ["staff", "lastpos"] => {
            if let Some((uuid, name)) = target(host, actor, invocation) {
                actions::last_position(host, actor, uuid, &name);
            }
        }
        ["staff", "log"] => {
            let name = word(invocation, "player");
            let found = name.and_then(|n| state::find_player(host, n));
            match (name, found) {
                (None, _) => actions::staff_log(host, actor, None, page(invocation)),
                (Some(_), Some((uuid, _))) => {
                    actions::staff_log(host, actor, Some(uuid), page(invocation));
                }
                // `/staff log 2`: a page, when no player has that name.
                (Some(n), None) => match n.parse() {
                    Ok(n) => actions::staff_log(host, actor, None, n),
                    Err(_) => actor.answer(host, "unknown-player", &[("player", n)]),
                },
            }
        }
        ["staff", "purge"] => {
            if let Some((uuid, name)) = target(host, actor, invocation) {
                actions::purge(host, actor, uuid, &name);
            }
        }
        ["hotchunks"] | ["staff", "lag"] | ["staff", "lag", "chunks"] => {
            lag::hotchunks(host, source, actor, word(invocation, "filter"));
        }
        ["staff", "lag", "profile"] => {
            lag::profile_start(host, source, actor, integer(invocation, "seconds"));
        }
        ["staff", "lag", "report"] => lag::profile_report(host, source, actor),
        ["staff", "lag", "stop"] => lag::profile_stop(host, source, actor),
        _ => {}
    }
    true
}

/// Opens queued report menus for players local to `(host, level)` once the asking command is over.
pub fn open_menus_in_level(host: &mut dyn ServerHost, level: mod_api::LevelRef) {
    let pending = state::with(|s| std::mem::take(&mut s.report_menus_pending)).unwrap_or_default();
    if pending.is_empty() {
        return;
    }
    let mut ready = Vec::new();
    let mut keep = Vec::new();
    for (viewer, page) in pending {
        if let Some(player) = host.player(viewer)
            && state::is_local_player(host, player)
            && player.level(host) == Some(level)
        {
            ready.push((viewer, page));
        } else {
            keep.push((viewer, page));
        }
    }
    if !keep.is_empty() {
        state::with(|s| s.report_menus_pending.extend(keep));
    }
    for (viewer, page) in ready {
        menu::open_reports(host, viewer, page);
    }
}

/// Drops queued report menus for players who disconnected before their region opened them,
/// and opens any for viewers local to the global host (single-threaded fallback).
pub fn open_menus(host: &mut dyn ServerHost) {
    let pending = state::with(|s| std::mem::take(&mut s.report_menus_pending)).unwrap_or_default();
    if pending.is_empty() {
        return;
    }
    let mut ready = Vec::new();
    let mut keep = Vec::new();
    for (viewer, page) in pending {
        match host.player(viewer) {
            None => {}
            Some(player) if state::is_local_player(host, player) => ready.push((viewer, page)),
            Some(_) => keep.push((viewer, page)),
        }
    }
    if !keep.is_empty() {
        state::with(|s| s.report_menus_pending.extend(keep));
    }
    for (viewer, page) in ready {
        menu::open_reports(host, viewer, page);
    }
}
