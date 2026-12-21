//! The mod's commands: each usage behind its node and, for the built-in handler, the node's
//! default level.

use mod_api::text::{TextClick, TextHover, TextStyle};
use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, NodeCommand, ServerHost, Text,
};

use crate::invsee::Kind;
use crate::state::{self, Actor};
use crate::{actions, invrestore, invsee_glue, lag, menu, modes, perm};

const USAGES: &[(&str, &str)] = &[
    ("vanish", perm::VANISH),
    ("vanish list", perm::VANISH),
    ("invsee", perm::INVSEE),
    ("invsee <player:player_name>", perm::INVSEE),
    ("endersee", perm::ENDERSEE),
    ("endersee <player:player_name>", perm::ENDERSEE),
    ("invrestore", perm::INVRESTORE),
    ("invrestore <player:player_name> list", perm::INVRESTORE),
    ("invrestore <player:player_name> history", perm::INVRESTORE),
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
    ("report", perm::REPORT),
    ("report <player:player_name> <reason:text>", perm::REPORT),
    ("reports", perm::REPORTS),
    ("reports menu", perm::REPORTS),
    ("reports <page:integer>", perm::REPORTS),
    ("freeze", perm::FREEZE),
    ("freeze <player:player_name>", perm::FREEZE),
    ("unfreeze", perm::FREEZE),
    ("unfreeze <player:player_name>", perm::FREEZE),
    ("freeze list", perm::FREEZE),
    ("sc", perm::CHAT),
    ("sc <message:text>", perm::CHAT),
    ("socialspy", perm::SOCIALSPY),
    ("staffmode", perm::MODE),
    ("hotchunks", perm::LAG),
    ("hotchunks <filter:staff_tools:chunk_filter>", perm::LAG),
    ("staff lastpos <player:player_name>", perm::LASTPOS),
    ("staff log", perm::LOG),
    ("staff log <player:player_name>", perm::LOG),
    ("staff log <player:player_name> <page:integer>", perm::LOG),
    ("staff xray", perm::XRAY),
    ("staff xray <player:player_name>", perm::XRAY),
    ("staff xray reset <player:player_name>", perm::XRAY),
    ("staff purge <player:player_name>", perm::PURGE),
    ("staff lag", perm::LAG),
    ("staff lag chunks", perm::LAG),
    (
        "staff lag chunks <filter:staff_tools:chunk_filter>",
        perm::LAG,
    ),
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

pub fn help_usages(commands: &mut Vec<Command>) {
    commands.push(Command::new("staff"));
    commands.push(Command::new("staff help"));
}

fn word<'a>(invocation: &'a CommandInvocation, name: &str) -> Option<&'a str> {
    match invocation.argument(name)? {
        CommandArgumentValue::String(s) | CommandArgumentValue::Custom { value: s, .. } => Some(s),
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
    let is_help = matches!(literals.as_slice(), ["staff"] | ["staff", "help"]);
    let known = is_help
        || USAGES.iter().any(|(usage, _)| {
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
        ["staff"] | ["staff", "help"] => {
            let allowed = actor.uuid.is_none_or(|uuid| {
                perm::NODES
                    .iter()
                    .any(|(node, level)| *level > 0 && perm::has(host, uuid, node))
            });
            if allowed {
                send_help(host);
            } else {
                actor.answer(host, "no-permission", &[]);
            }
        }
        ["vanish"] => actions::vanish_command(host, actor, false),
        ["vanish", "list"] => actions::vanish_command(host, actor, true),
        [root @ ("invsee" | "endersee")] => {
            if word(invocation, "player").is_none() {
                let (syntax, cmd, desc) = if *root == "invsee" {
                    (
                        "/invsee <player>",
                        "/invsee ",
                        "inspect and edit a player's inventory",
                    )
                } else {
                    (
                        "/endersee <player>",
                        "/endersee ",
                        "inspect and edit a player's ender chest",
                    )
                };
                send_usage(host, syntax, cmd, desc);
                return true;
            }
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
        ["invrestore", "history"] => {
            if let Some((uuid, name)) = target(host, actor, invocation) {
                invrestore::history(host, actor, uuid, &name);
            }
        }
        ["invrestore"] => {
            if word(invocation, "player").is_none() {
                send_usage(
                    host,
                    "/invrestore <player> [list|history|<index>] [force]",
                    "/invrestore ",
                    "restore a pre-death snapshot",
                );
                return true;
            }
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
            if word(invocation, "player").is_none() {
                send_usage(
                    host,
                    "/report <player> <reason>",
                    "/report ",
                    "send a player report to staff",
                );
                return true;
            }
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
            if word(invocation, "player").is_none() {
                send_usage(
                    host,
                    "/freeze <player>",
                    "/freeze ",
                    "freeze a player in place (or /freeze list)",
                );
                return true;
            }
            if let Some((uuid, name)) = target(host, actor, invocation) {
                actions::set_frozen(host, actor, uuid, &name, true);
            }
        }
        ["unfreeze"] => {
            let Some(player_word) = word(invocation, "player") else {
                send_usage(
                    host,
                    "/unfreeze <player>",
                    "/unfreeze ",
                    "release a frozen player",
                );
                return true;
            };
            // A frozen player who has renamed since is found by UUID or the name they had.
            let frozen =
                state::with(|s| s.freeze.as_ref().ok().and_then(|f| f.find(player_word))).flatten();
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
        ["staff", "xray"] => xray(host, actor, invocation, false),
        ["staff", "xray", "reset"] => xray(host, actor, invocation, true),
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

fn styled(text: &str, color: &str, bold: bool) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(color.into());
    if bold {
        style.bold = Some(true);
    }
    Text::literal(text).with_style(style)
}

fn tp_button(dim: crate::xray::Dimension, pos: [i32; 3], same_dim: bool) -> Text {
    let [x, y, z] = pos;
    let mut style = TextStyle::default();
    style.color = Some("green".into());
    style.bold = Some(true);
    if same_dim {
        let cmd = format!("/tp {x} {y} {z}");
        style.click = Some(TextClick::RunCommand(cmd));
        style.hover = Some(TextHover::Text(Box::new(Text::literal(format!(
            "Click to teleport to {x} {y} {z}"
        )))));
    } else {
        let cmd = format!("/execute in {} run tp @s {x} {y} {z}", dim.id());
        style.click = Some(TextClick::SuggestCommand(cmd));
        style.hover = Some(TextHover::Text(Box::new(Text::literal(format!(
            "Click to pre-fill cross-dimension teleport ({})",
            dim.short()
        )))));
    }
    Text::literal("[TP]").with_style(style)
}

pub fn xray_alert_text(
    player_name: &str,
    alert: &crate::xray::Alert,
    rpb: &str,
    same_dim: bool,
) -> Text {
    let [x, y, z] = alert.position;
    styled("[X-Ray] ", "red", true)
        .append(styled(player_name, "white", true))
        .append(styled(
            &format!(
                " ({}) CUSUM {:.1} · {} buried · {} blk/v · {x} {y} {z} ",
                alert.dimension.short(),
                alert.cusum,
                alert.buried_veins,
                rpb
            ),
            "gray",
            false,
        ))
        .append(tp_button(alert.dimension, alert.position, same_dim))
}

fn format_dim_line(
    dim: crate::xray::Dimension,
    score: &crate::xray::DimScore,
    viewer_dim: Option<&str>,
) -> Text {
    let rpb = score
        .blocks_per_buried_vein()
        .map_or_else(|| "-".into(), |v| format!("{v:.1}"));
    let score_color = if score.max_cusum >= 15.0 {
        "red"
    } else if score.max_cusum >= 8.0 {
        "yellow"
    } else {
        "green"
    };
    let mut line = styled(&format!("  {}: ", dim.short()), "gray", false)
        .append(styled(
            &format!("CUSUM {:.1}", score.cusum),
            score_color,
            true,
        ))
        .append(styled(
            &format!(
                " (peak {:.1}) · buried {} · exposed {} · {} blk/v ({} blocks)",
                score.max_cusum, score.buried_veins, score.exposed_veins, rpb, score.rock_broken
            ),
            "gray",
            false,
        ));
    if let Some(last) = &score.last_vein {
        let [x, y, z] = last.position;
        let same = viewer_dim.is_some_and(|d| d == last.dimension.id());
        line = line
            .append(styled(&format!(" · last {x} {y} {z} "), "dark_gray", false))
            .append(tp_button(last.dimension, last.position, same));
    }
    line
}

fn xray(host: &mut dyn ServerHost, actor: &Actor, invocation: &CommandInvocation, reset: bool) {
    let viewer_dim = actor
        .uuid
        .and_then(|u| host.player(u))
        .and_then(|p| p.dimension(host))
        .map(|d| d.to_string());
    let name = word(invocation, "player");
    if reset {
        let Some((uuid, shown)) = name.and_then(|n| state::find_player(host, n)) else {
            if let Some(n) = name {
                actor.answer(host, "unknown-player", &[("player", n)]);
            } else {
                send_usage(
                    host,
                    "/staff xray reset <player>",
                    "/staff xray reset ",
                    "clear a player's stored X-ray counters",
                );
            }
            return;
        };
        let cleared = state::with(|s| {
            let had = s.xray.reset(uuid);
            s.save_xray();
            let _ = s.log.append(&crate::log::Entry {
                time: crate::store::now_ms(),
                by: actor
                    .uuid
                    .map(crate::store::uuid_string)
                    .unwrap_or_default(),
                by_name: actor.name.clone(),
                action: "xray-reset".into(),
                target: crate::store::uuid_string(uuid),
                target_name: shown.clone(),
                detail: String::new(),
            });
            had
        })
        .unwrap_or(false);
        let msg = if cleared {
            format!("Reset X-ray counters for {shown}.")
        } else {
            format!("{shown} had no recorded X-ray counters.")
        };
        actor.say(host, styled(&msg, "green", false));
        return;
    }

    if let Some(n) = name {
        let Some((uuid, shown)) = state::find_player(host, n) else {
            actor.answer(host, "unknown-player", &[("player", n)]);
            return;
        };
        let rec = state::with(|s| s.xray.record(uuid).cloned()).flatten();
        let Some(rec) = rec else {
            actor.say(
                host,
                styled(
                    &format!("{shown} has no underground mining data yet."),
                    "gray",
                    false,
                ),
            );
            return;
        };
        actor.say(
            host,
            styled("X-Ray Report — ", "gold", true).append(styled(&shown, "white", true)),
        );
        actor.say(
            host,
            format_dim_line(
                crate::xray::Dimension::Overworld,
                &rec.overworld,
                viewer_dim.as_deref(),
            ),
        );
        actor.say(
            host,
            format_dim_line(
                crate::xray::Dimension::Nether,
                &rec.nether,
                viewer_dim.as_deref(),
            ),
        );
        return;
    }

    let rows: Vec<(String, crate::xray::PlayerRecord)> = state::with(|s| {
        s.xray
            .ranked()
            .into_iter()
            .take(15)
            .map(|(u, r)| (u.to_owned(), r.clone()))
            .collect()
    })
    .unwrap_or_default();
    if rows.is_empty() {
        actor.say(
            host,
            styled(
                "No players have buried-vein CUSUM scores yet.",
                "gray",
                false,
            ),
        );
        return;
    }
    actor.say(
        host,
        styled("X-Ray Monitor (Buried-Vein CUSUM)", "gold", true),
    );
    for (uuid_str, rec) in rows {
        let shown = if !rec.name.is_empty() {
            rec.name.clone()
        } else {
            uuid_str.clone()
        };
        let (dim, score) = if rec.nether.max_cusum > rec.overworld.max_cusum {
            (crate::xray::Dimension::Nether, &rec.nether)
        } else {
            (crate::xray::Dimension::Overworld, &rec.overworld)
        };
        let rpb = score
            .blocks_per_buried_vein()
            .map_or_else(|| "-".into(), |v| format!("{v:.1}"));
        let color = if score.max_cusum >= 15.0 {
            "red"
        } else if score.max_cusum >= 8.0 {
            "yellow"
        } else {
            "green"
        };
        let mut line = styled("  ", "gray", false)
            .append(styled(&shown, "white", true))
            .append(styled(&format!(" ({}) ", dim.short()), "dark_gray", false))
            .append(styled(&format!("{:.1}", score.max_cusum), color, true))
            .append(styled(
                &format!(
                    " (now {:.1}) · {} buried · {} blk/v",
                    score.cusum, score.buried_veins, rpb
                ),
                "gray",
                false,
            ));
        if let Some(last) = &score.last_vein {
            let same = viewer_dim
                .as_deref()
                .is_some_and(|d| d == last.dimension.id());
            line = line.append(Text::literal(" ")).append(tp_button(
                last.dimension,
                last.position,
                same,
            ));
        }
        actor.say(host, line);
    }
}

fn help_row(syntax: &str, cmd: &str, run: bool, desc: &str) -> Text {
    let mut cmd_style = TextStyle::default();
    cmd_style.color = Some("white".into());
    cmd_style.click = Some(if run {
        TextClick::RunCommand(cmd.into())
    } else {
        TextClick::SuggestCommand(cmd.into())
    });
    cmd_style.hover = Some(TextHover::Text(Box::new(Text::literal(if run {
        "Click to run"
    } else {
        "Click to pre-fill"
    }))));
    let mut sep_style = TextStyle::default();
    sep_style.color = Some("dark_gray".into());
    let mut desc_style = TextStyle::default();
    desc_style.color = Some("gray".into());
    Text::literal("  ")
        .append(Text::literal(syntax).with_style(cmd_style))
        .append(Text::literal(" — ").with_style(sep_style))
        .append(Text::literal(desc).with_style(desc_style))
}

fn send_usage(host: &mut dyn ServerHost, syntax: &str, cmd: &str, desc: &str) {
    let mut title_style = TextStyle::default();
    title_style.color = Some("gold".into());
    title_style.bold = Some(true);
    let _ = host
        .commands()
        .feedback(Text::literal("Usage").with_style(title_style));
    let _ = host.commands().feedback(help_row(syntax, cmd, false, desc));
}

fn send_help(host: &mut dyn ServerHost) {
    let mut title_style = TextStyle::default();
    title_style.color = Some("gold".into());
    title_style.bold = Some(true);
    let _ = host
        .commands()
        .feedback(Text::literal("Staff Tools").with_style(title_style));
    let rows = [
        ("/vanish", "/vanish", true, "hide from non-staff players"),
        (
            "/invsee <player>",
            "/invsee ",
            false,
            "inspect and edit a player's inventory",
        ),
        (
            "/endersee <player>",
            "/endersee ",
            false,
            "inspect and edit a player's ender chest",
        ),
        (
            "/invrestore <player> [list|history|<index>]",
            "/invrestore ",
            false,
            "restore a pre-death snapshot",
        ),
        (
            "/reports menu",
            "/reports menu",
            true,
            "open the player reports chest menu",
        ),
        (
            "/freeze <player>",
            "/freeze ",
            false,
            "hold a player in place (or /unfreeze)",
        ),
        ("/sc [message]", "/sc", true, "toggle or send staff chat"),
        (
            "/socialspy",
            "/socialspy",
            true,
            "toggle private message spy",
        ),
        ("/staffmode", "/staffmode", true, "toggle staff mode tools"),
        (
            "/hotchunks [filter]",
            "/hotchunks",
            true,
            "inspect loaded chunks by entity or block load",
        ),
        (
            "/staff lag profile [seconds]",
            "/staff lag profile ",
            false,
            "profile chunks, entities, and mods",
        ),
        (
            "/staff lastpos <player>",
            "/staff lastpos ",
            false,
            "view a player's last recorded position",
        ),
        (
            "/staff log [player] [page]",
            "/staff log",
            true,
            "read the staff action log",
        ),
        (
            "/staff xray [player]",
            "/staff xray",
            true,
            "inspect live Buried-Vein CUSUM X-ray scores",
        ),
        (
            "/staff xray reset <player>",
            "/staff xray reset ",
            false,
            "reset a player's stored X-ray counters",
        ),
        (
            "/staff purge <player>",
            "/staff purge ",
            false,
            "purge a player's staff records",
        ),
    ];
    for (syntax, cmd, run, desc) in rows {
        let _ = host.commands().feedback(help_row(syntax, cmd, run, desc));
    }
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
