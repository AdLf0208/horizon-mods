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
            send_help(host, actor, source);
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
                " ({}) score {:.1} · {} buried · {} blocks per vein · {x} {y} {z} ",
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

#[cfg(test)]
mod report_tests;

fn evidence(label: &str, detail: String, review: bool) -> Text {
    let mut line = styled(label, if review { "yellow" } else { "gray" }, false);
    line.style.hover = Some(TextHover::Text(Box::new(Text::literal(detail))));
    line
}

pub(crate) fn review_reasons(
    rec: &crate::xray::PlayerRecord,
    threshold: f64,
    now: i64,
) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    if rec.peak_cusum() > 0.0 && rec.peak_cusum() >= threshold {
        reasons.push("frequent buried finds");
    }
    if rec.overworld.pattern.crossed() || rec.nether.pattern.crossed() {
        reasons.push("buried vein pattern");
    }
    if rec.decisions.review() {
        reasons.push("wall choices");
    }
    if rec.aim.repeated(now) {
        reasons.push("repeated aim");
    }
    reasons
}

fn format_dim_line(
    dim: crate::xray::Dimension,
    score: &crate::xray::DimScore,
    viewer_dim: Option<&str>,
    threshold: f64,
) -> Text {
    let ore = match dim {
        crate::xray::Dimension::Overworld => "Diamond",
        crate::xray::Dimension::Nether => "Ancient debris",
    };
    let mut detail = format!(
        "Buried vein score (CUSUM)\nNow {:.1} · Peak {:.1} · Alert {:.1}\n{} rock blocks mined",
        score.cusum, score.max_cusum, threshold, score.rock_broken
    );
    if let Some(rate) = score.blocks_per_buried_vein() {
        detail.push_str(&format!("\n{rate:.1} blocks per buried vein"));
    }
    if !score.pattern.empty() {
        detail.push_str(&format!(
            "\nTerrain review {:.1}/{:.0} bits",
            score.pattern.peak_bits,
            crate::xray::pattern::REVIEW_BITS
        ));
    }
    let mut line = evidence(
        &format!(
            "{ore} · {} buried · {} exposed · peak {:.1}",
            score.buried_veins, score.exposed_veins, score.max_cusum
        ),
        detail,
        score.max_cusum >= threshold || score.pattern.crossed(),
    );
    if let Some(last) = &score.last_vein {
        let same = viewer_dim.is_some_and(|d| d == last.dimension.id());
        line =
            line.append(Text::literal(" "))
                .append(tp_button(last.dimension, last.position, same));
    }
    line
}

fn mining_details(rec: &crate::xray::PlayerRecord, now: i64) -> Vec<Text> {
    let mut lines = Vec::new();
    let report = &rec.decisions;
    let all = &report.score.all;
    let side = &report.side.all;
    if all.trials > 0 || side.trials > 0 {
        let mut detail = format!(
            "Comparable walls with one concealed vein\nAll walls · {}/{} toward ore\nSide walls · {}/{} toward ore\nPeak {:.1}/{:.0} bits for review",
            all.wins,
            all.trials,
            side.wins,
            side.trials,
            report.peak_bits(),
            crate::decision::REVIEW_BITS
        );
        for example in &report.recent {
            let [x, y, z] = example.wall;
            let minutes = now.saturating_sub(example.time).max(0) / 60_000;
            detail.push_str(&format!(
                "\n{} · {} ({} choices) · {} {x} {y} {z} · {minutes}m ago",
                example.ore.label(),
                if example.chosen {
                    "chose ore wall"
                } else {
                    "missed ore wall"
                },
                example.arms,
                example.dim.short()
            ));
        }
        let (label, sample) = if report.side.peak_bits > report.score.peak_bits || all.trials == 0 {
            ("Side walls", side)
        } else {
            ("Wall choices", all)
        };
        lines.push(evidence(
            &format!(
                "{label} · {} of {} toward hidden ore",
                sample.wins, sample.trials
            ),
            detail,
            report.review(),
        ));
    }
    if let Some(last) = report.approaches.front() {
        let mut detail = String::from("Recent routes · excluded from scoring");
        for route in &report.approaches {
            let [x, y, z] = route.start;
            let [a, b, c] = route.end;
            let minutes = now.saturating_sub(route.time).max(0) / 60_000;
            detail.push_str(&format!(
                "\n{} · {} {x} {y} {z} → {a} {b} {c}\n{} rocks · {}° off at start · {minutes}m ago",
                route.ore.label(),
                route.dim.short(),
                route.rocks,
                route.angle
            ));
        }
        lines.push(evidence(
            &format!(
                "Last route · {} through {} blocks · unscored",
                last.ore.label(),
                last.rocks
            ),
            detail,
            false,
        ));
    }
    if !rec.aim.empty() {
        let finds = rec
            .aim
            .finds
            .iter()
            .map(|(ore, count)| format!("{} {count}", ore.label()))
            .collect::<Vec<_>>()
            .join("\n");
        let mut detail = format!("Ore finds\n{finds}");
        let mut hour = 0;
        for hit in rec.aim.recent.iter().rev() {
            let [x, y, z] = hit.pos;
            let age = now.saturating_sub(hit.time);
            if (0..=3_600_000).contains(&age) {
                hour += 1;
            }
            detail.push_str(&format!(
                "\n{} · {x} {y} {z} · {}m ago\n{}° turn · {:.1}° mean error",
                hit.ore.label(),
                age.max(0) / 60_000,
                hit.turn,
                f64::from(hit.error_tenths) / 10.0
            ));
        }
        let count = if hour == 3 {
            "3+".to_string()
        } else {
            hour.to_string()
        };
        lines.push(evidence(
            &format!("Aim matches in the last hour · {count}"),
            detail,
            rec.aim.repeated(now),
        ));
    }
    lines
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
            s.aim.forget(uuid);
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

    let now = crate::store::now_ms();
    if let Some(n) = name {
        let Some((uuid, shown)) = state::find_player(host, n) else {
            actor.answer(host, "unknown-player", &[("player", n)]);
            return;
        };
        let report = state::with(|s| {
            s.xray
                .record(uuid)
                .cloned()
                .map(|r| (r, s.config.xray.alert_threshold))
        })
        .flatten();
        let Some((rec, threshold)) = report else {
            actor.say(
                host,
                styled(&format!("{shown} has no mining data yet."), "gray", false),
            );
            return;
        };
        let reasons = review_reasons(&rec, threshold, now);
        let mut lines = Vec::new();
        for (dim, score) in [
            (crate::xray::Dimension::Overworld, &rec.overworld),
            (crate::xray::Dimension::Nether, &rec.nether),
        ] {
            if score.rock_broken > 0
                || score.last_vein.is_some()
                || score.max_cusum > 0.0
                || score.exposed_veins > 0
                || score.buried_veins > 0
                || !score.pattern.empty()
            {
                lines.push(format_dim_line(
                    dim,
                    score,
                    viewer_dim.as_deref(),
                    threshold,
                ));
            }
        }
        lines.extend(mining_details(&rec, now));
        if lines.is_empty() {
            actor.say(
                host,
                styled(&format!("{shown} has no mining data yet."), "gray", false),
            );
            return;
        }
        let status = if reasons.is_empty() {
            "No review threshold reached".into()
        } else {
            format!("Review · {}", reasons.join(", "))
        };
        actor.say(
            host,
            styled(&shown, "white", true).append(styled(
                &format!(" · {status}"),
                if reasons.is_empty() { "gray" } else { "yellow" },
                false,
            )),
        );
        for line in lines {
            actor.say(host, line);
        }
        actor.say(
            host,
            styled("Hover for mining details.", "dark_gray", false),
        );
        return;
    }
    let (review, ranked) = state::with(|s| {
        let mut review = Vec::new();
        for (id, rec) in &s.xray.players {
            let reasons = review_reasons(rec, s.config.xray.alert_threshold, now);
            if !reasons.is_empty() {
                let name: &str = if rec.name.is_empty() { id } else { &rec.name };
                review.push((name.to_owned(), reasons.join(", ")));
            }
        }
        review.sort_unstable();
        let ranked = s
            .xray
            .ranked()
            .into_iter()
            .take(5)
            .map(|(id, r)| {
                let name = if r.name.is_empty() { id } else { &r.name };
                format!("{name} {:.1}", r.peak_cusum())
            })
            .collect::<Vec<_>>();
        (review, ranked)
    })
    .unwrap_or_default();
    let heading = if review.is_empty() {
        "X-Ray · No review thresholds reached".to_owned()
    } else {
        format!("X-Ray · {} to review", review.len())
    };
    actor.say(host, styled(&heading, "gold", true));
    for (name, reason) in review {
        let mut row = styled(&name, "white", true);
        if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            row.style.click = Some(TextClick::RunCommand(format!("/staff xray {name}")));
            row.style.hover = Some(TextHover::Text(Box::new(Text::literal(
                "Open mining report",
            ))));
        }
        actor.say(
            host,
            row.append(styled(&format!(" · {reason}"), "yellow", false)),
        );
    }
    if !ranked.is_empty() {
        actor.say(
            host,
            styled("Peak buried scores · ", "gray", false).append(styled(
                &ranked.join(" · "),
                "white",
                false,
            )),
        );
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

fn help_lines(mut allowed: impl FnMut(&str) -> bool) -> Vec<Text> {
    let rows = [
        (
            perm::VANISH,
            "/vanish",
            "/vanish",
            true,
            "vanish or become visible again",
        ),
        (
            perm::VANISH,
            "/vanish list",
            "/vanish list",
            true,
            "list vanished players",
        ),
        (
            perm::INVSEE,
            "/invsee <player>",
            "/invsee ",
            false,
            "inspect and edit a player's inventory",
        ),
        (
            perm::ENDERSEE,
            "/endersee <player>",
            "/endersee ",
            false,
            "inspect and edit a player's ender chest",
        ),
        (
            perm::INVRESTORE,
            "/invrestore <player> [list|history|<index>] [force]",
            "/invrestore ",
            false,
            "restore a pre-death snapshot",
        ),
        (
            perm::REPORTS,
            "/reports menu",
            "/reports menu",
            true,
            "open the player reports chest menu",
        ),
        (
            perm::REPORTS,
            "/reports [page]",
            "/reports",
            true,
            "read player reports",
        ),
        (
            perm::FREEZE,
            "/freeze <player>",
            "/freeze ",
            false,
            "hold a player in place",
        ),
        (
            perm::FREEZE,
            "/freeze list",
            "/freeze list",
            true,
            "list frozen players",
        ),
        (
            perm::FREEZE,
            "/unfreeze <player>",
            "/unfreeze ",
            false,
            "release a frozen player",
        ),
        (
            perm::CHAT,
            "/sc [message]",
            "/sc",
            true,
            "toggle or send staff chat",
        ),
        (
            perm::SOCIALSPY,
            "/socialspy",
            "/socialspy",
            true,
            "toggle private message spy",
        ),
        (
            perm::MODE,
            "/staffmode",
            "/staffmode",
            true,
            "toggle staff mode tools",
        ),
        (
            perm::LAG,
            "/hotchunks [filter]",
            "/hotchunks",
            true,
            "inspect loaded chunks by entity or block load",
        ),
        (
            perm::LAG,
            "/staff lag profile [seconds]",
            "/staff lag profile ",
            false,
            "profile chunks, entities, and mods",
        ),
        (
            perm::LAG,
            "/staff lag [chunks [filter]]",
            "/staff lag",
            true,
            "show server load and hot chunks",
        ),
        (
            perm::LAG,
            "/staff lag report",
            "/staff lag report",
            true,
            "read the profiler report",
        ),
        (
            perm::LAG,
            "/staff lag stop",
            "/staff lag stop",
            false,
            "stop profiling",
        ),
        (
            perm::LASTPOS,
            "/staff lastpos <player>",
            "/staff lastpos ",
            false,
            "view a player's last recorded position",
        ),
        (
            perm::LOG,
            "/staff log [player] [page]",
            "/staff log",
            true,
            "read the staff action log",
        ),
        (
            perm::XRAY,
            "/staff xray [player]",
            "/staff xray",
            true,
            "review mining patterns and buried finds",
        ),
        (
            perm::XRAY,
            "/staff xray reset <player>",
            "/staff xray reset ",
            false,
            "reset a player's stored X-ray counters",
        ),
        (
            perm::PURGE,
            "/staff purge <player>",
            "/staff purge ",
            false,
            "purge a player's staff records",
        ),
    ];
    let mut visible = Vec::new();
    for (node, syntax, cmd, run, desc) in rows {
        if allowed(node) {
            visible.push(help_row(syntax, cmd, run, desc));
        }
    }
    visible
}

fn send_help(host: &mut dyn ServerHost, actor: &Actor, source: &CommandSource) {
    let visible = help_lines(|node| match actor.uuid {
        Some(_) if node == perm::LAG => lag::authorized(host, source),
        Some(uuid) => perm::has(host, uuid, node),
        None => source.permission().level() >= perm::level(node),
    });
    if visible.is_empty() {
        actor.answer(host, "no-permission", &[]);
        return;
    }
    let mut title_style = TextStyle::default();
    title_style.color = Some("gold".into());
    title_style.bold = Some(true);
    let _ = host
        .commands()
        .feedback(Text::literal("Staff Tools").with_style(title_style));
    for row in visible {
        let _ = host.commands().feedback(row);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_access_is_distinct_from_reviewing_reports() {
        assert!(help_lines(|node| node == perm::REPORT).is_empty());
        let rows = help_lines(|node| node == perm::REPORTS);
        let commands: Vec<_> = rows.iter().map(|row| row.children[0].plain()).collect();
        assert_eq!(commands, ["/reports menu", "/reports [page]"]);
    }
}
