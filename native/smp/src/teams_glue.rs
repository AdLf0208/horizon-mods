//! Teams in the game (rules in smp_teams.rs): the commands, the clickable invitation, a team home's teleport
//! through the places, the claims' team trust, the friendly-fire check of the attack hook, the team prefix before
//! members' names in chat and the Tab list, and team chat. A chat
//! line is queued by the command or the chat hook and delivered at the end of the tick, where the server's word list
//! (`[chat_filter]`) is in reach: inside a player's hook it is not.

use super::{Smp, bodies};
use crate::{
    command_line::Usage,
    host::{Game, NativeServerPlayer},
    perm_glue,
    smp_economy::{Out, Player},
    smp_nick,
    smp_perm::May,
    smp_switch::{self, Part},
    smp_teams::{self, Act, Ctx},
    text::{self, Text, TextExt},
};
use mod_api::text::{TextClick, TextHover};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, RwLock};

/// Chat lines waiting for the end of the tick: (the sender's team when they said it, sender, text).
static CHAT: Mutex<Vec<(u64, u128, String)>> = Mutex::new(Vec::new());
/// The most lines kept for one tick.
const MAX: usize = 64;

/// What the name format hooks read. They get no host, and may run while the SMP's own state is locked (a nickname
/// or a Tab refresh asks for the name again), so the prefixes are kept here.
#[derive(Default)]
struct Tags {
    /// Whether prefixes were on when `teams` was worked out.
    on: bool,
    /// The team name each member shows, members who are off included.
    teams: HashMap<u128, String>,
    /// The players on, by name in lowercase: the chat hook is told only a name.
    players: HashMap<String, u128>,
}

static TAGS: RwLock<Option<Tags>> = RwLock::new(None);

fn with_tags<R>(f: impl FnOnce(&mut Tags) -> R) -> R {
    let mut tags = TAGS.write().unwrap_or_else(|e| e.into_inner());
    f(tags.get_or_insert_with(Tags::default))
}

/// A player is joining: before their join line, which already shows the prefix.
pub(crate) fn joining(uuid: u128, name: &str) {
    with_tags(|t| t.players.insert(name.to_ascii_lowercase(), uuid));
}

/// A player left (their leave line is written by now).
pub(crate) fn gone(uuid: u128) {
    with_tags(|t| t.players.retain(|_, u| *u != uuid));
}

/// The world closed: the next one has its own teams.
pub(super) fn closed() {
    *TAGS.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// `shown` after the team prefix of the player with this UUID, or None when they show none.
pub(crate) fn tagged(uuid: u128, shown: &Text) -> Option<Text> {
    let tags = TAGS.read().unwrap_or_else(|e| e.into_inner());
    let team = tags.as_ref()?.teams.get(&uuid)?;
    // Side by side, so the name keeps its own colour, hover and click.
    Some(
        Text::literal("")
            .append(Text::literal(format!("[{team}] ")).with_color(text::AQUA))
            .append(shown.clone()),
    )
}

/// [`tagged`] for the player on with this name.
pub(crate) fn tagged_name(name: &str, shown: &Text) -> Option<Text> {
    let uuid = {
        let tags = TAGS.read().unwrap_or_else(|e| e.into_inner());
        *tags.as_ref()?.players.get(&name.to_ascii_lowercase())?
    };
    tagged(uuid, shown)
}

/// Works the prefixes out again when the teams or the switches changed; the players whose prefix did.
fn renew_tags(smp: &mut Smp) -> HashSet<u128> {
    let on = smp.switches.on(Part::Teams);
    let rules = &smp.name_rules;
    let Ok(teams) = &mut smp.teams else {
        return HashSet::new();
    };
    let on = on && teams.config.enabled && teams.config.prefixes;
    if !teams.take_tags_changed() && on == with_tags(|t| t.on) {
        return HashSet::new();
    }
    // A name founded before a word was blocked isn't put before everyone.
    let now = if on {
        teams.tags(|n| smp_nick::word_refused(rules, "team name", n).is_none())
    } else {
        HashMap::new()
    };
    with_tags(|t| {
        t.on = on;
        let old = std::mem::replace(&mut t.teams, now);
        old.keys()
            .chain(t.teams.keys())
            .filter(|&u| old.get(u) != t.teams.get(u))
            .copied()
            .collect()
    })
}

/// Once a second: the prefixes that changed, sent again in the Tab list. Chat asks for each line.
pub(super) fn sync_tags(game: &mut Game<'_>, smp: &mut Smp, players: &[NativeServerPlayer]) {
    let changed = renew_tags(smp);
    for p in players.iter().filter(|p| changed.contains(&p.uuid)) {
        game.native_refresh_tab_name(p.uuid);
    }
}

/// The teams' command usages, for every player's command tree.
pub(super) fn usages(commands: &mut Vec<Usage>) {
    for usage in [
        "team",
        "team create <name:word>",
        "team rename <name:word>",
        "team invite <player:player_name>",
        "team accept [team:word]",
        "team deny [team:word]",
        "team leave",
        "team kick <player:player_name>",
        "team promote <player:player_name>",
        "team demote <player:player_name>",
        "team transfer <player:player_name>",
        "team disband",
        "team disband confirm",
        "team info [team:word]",
        "team help",
        "team list",
        "team list <filter:word>",
        "team search <name:word> [page:integer]",
        "team pvp on",
        "team pvp off",
        "team prefix on",
        "team prefix off",
        "team chat <message:text>",
        "team home [name:word]",
        "team homes",
        "team sethome <name:word>",
        "team delhome <name:word>",
        "tc",
        "tc <message:text>",
        "th [name:word]",
        "claim trust-team true",
        "claim trust-team false",
    ] {
        commands.push(Usage::new(usage));
    }
    for (usage, may) in [
        ("teamspy", May::TeamSpy),
        ("smpadmin team <name:word>", May::AdminTeams),
        (
            "smpadmin team <name:word> transfer <player:player_name>",
            May::AdminTeams,
        ),
        ("smpadmin team <name:word> disband", May::AdminTeams),
    ] {
        commands.push(Usage::node(usage, may));
    }
}

/// A team command (`/team`, `/tc`, `/th`, `/teamspy`, `/smpadmin team`, `/claim trust-team`) of `me`.
pub(super) fn command(
    game: &mut Game<'_>,
    smp: &mut Smp,
    me: &Player,
    players: &[NativeServerPlayer],
    hidden: &[u128],
    now: i64,
    line: &str,
) -> Vec<Out> {
    let Ok(teams) = &mut smp.teams else {
        return vec![Out::Error(
            "Teams are off: teams.json can't be read (see the server log).".into(),
        )];
    };
    let words: Vec<&str> = line.split_whitespace().collect();
    let claim = words.first() == Some(&"claim");
    // `/claim` is the claims' command word, so `/claim trust-team` reaches here with teams off.
    if claim && !smp.switches.on(Part::Teams) {
        return vec![smp_switch::refusal(Part::Teams)];
    }
    if claim && !smp.claims.as_ref().is_ok_and(|c| c.config.enabled) {
        return vec![Out::Error("Claims are off on this server.".into())];
    }
    // Hidden players are out of reach, as for `/tpa`.
    let seen: Vec<NativeServerPlayer> = players
        .iter()
        .filter(|p| !hidden.contains(&p.uuid))
        .cloned()
        .collect();
    let bodies = bodies(&seen);
    let economy = smp.economy.as_ref().ok();
    let find = |n: &str| {
        let on = players.iter().find(|p| p.name.eq_ignore_ascii_case(n));
        on.map(|p| (p.uuid, p.name.clone()))
            .or_else(|| economy?.find(n).map(|(u, a)| (u, a.name.clone())))
    };
    let name_of = |u: u128| {
        let on = players.iter().find(|p| p.uuid == u).map(|p| p.name.clone());
        on.or_else(|| economy?.name_of(u).map(str::to_owned))
            .unwrap_or_else(|| crate::smp_store::uuid_string(u))
    };
    let rules = &smp.name_rules;
    let refused = |n: &str| smp_nick::word_refused(rules, "team name", n);
    let ctx = Ctx {
        bodies: &bodies,
        find: &find,
        name_of: &name_of,
        refused: &refused,
        now,
    };
    let Some((mut out, acts)) = teams.command(me, &ctx, line) else {
        return Vec::new();
    };
    for act in acts {
        match act {
            Act::Go { place, name, team } => {
                let body = bodies.iter().find(|b| b.uuid == me.uuid);
                match (&mut smp.places, body) {
                    _ if !smp.switches.on(Part::Places) => {
                        out.push(smp_switch::refusal(Part::Places))
                    }
                    (Ok(p), Some(body)) => out.extend(p.team_home(body, place, name, team, now)),
                    (Ok(_), None) => out.push(Out::Error("You are not in the world.".into())),
                    (Err(_), _) => out.push(Out::Error(
                        "Homes and warps are off: their file can't be read (see the server log)."
                            .into(),
                    )),
                }
            }
            Act::Invite {
                to,
                from,
                team,
                seconds,
            } => invite(game, to, &from, &team, seconds),
            Act::Chat(text) => {
                if let Some(k) = smp.teams.as_ref().ok().and_then(|t| t.team_serial(me.uuid)) {
                    queue(k, me.uuid, &text);
                }
            }
        }
    }
    sync_trust(smp);
    out
}

/// The invitation line, with its buttons.
fn invite(game: &mut Game<'_>, to: u128, from: &str, team: &str, seconds: i64) {
    let button = |label: &str, color: &str, command: String, hover: &str| {
        let mut t = Text::literal(label).with_color(color).bold();
        t.style.click = Some(TextClick::RunCommand(command));
        t.style.hover = Some(TextHover::Text(Box::new(Text::literal(hover))));
        t
    };
    let line = Text::literal(format!(
        "{from} invites you to join the team {team} ({seconds} s to answer): "
    ))
    .with_color(text::GOLD)
    .append(button(
        "[Accept]",
        text::GREEN,
        format!("/team accept {team}"),
        "Click to join",
    ))
    .append(Text::literal(" "))
    .append(button(
        "[Deny]",
        text::RED,
        format!("/team deny {team}"),
        "Click to turn it down",
    ));
    game.native_tell(to, line);
}

/// Gives the claims the pairs the teams trust: none while teams are off.
pub(super) fn sync_trust(smp: &mut Smp) {
    let Ok(teams) = &mut smp.teams else {
        return;
    };
    let on = teams.config.enabled && smp.switches.on(Part::Teams);
    if teams.take_trust_changed() || on != smp.team_trust_on {
        smp.team_trust_on = on;
        if let Ok(claims) = &mut smp.claims {
            claims.set_team_trust(if on {
                teams.trust_pairs()
            } else {
                HashSet::new()
            });
        }
        super::reconcile_homes(smp);
    }
}

/// A line for the end of the tick.
fn queue(team: u64, from: u128, text: &str) {
    let mut lines = CHAT.lock().unwrap_or_else(|e| e.into_inner());
    if lines.len() < MAX {
        lines.push((team, from, text.to_owned()));
        super::BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A player's chat line (`server_chat`): taken for their team when their chat is switched to it. True when
/// taken, and the public chat doesn't get it. While Teams is off the line is still taken, never made public, and
/// the sender's chat goes back to public with a word.
pub(super) fn chat_heard(
    s: &mut super::Smp,
    from: u128,
    text: &str,
    replies: &mut Vec<Text>,
) -> bool {
    let on = s.switches.on(Part::Teams);
    let Ok(teams) = &mut s.teams else {
        return false;
    };
    if !teams.chatting(from) {
        return false;
    }
    if !(on && teams.config.enabled) {
        teams.stop_chat(from);
        replies.push(
            Text::literal(
                "Teams are off for now: that line wasn't sent, and your chat is public again.",
            )
            .with_color(text::RED),
        );
        return true;
    }
    if let Some(k) = teams.team_serial(from) {
        queue(k, from, text);
    }
    true
}

/// Each tick: the chat lines queued are delivered, and once a second the invitations nobody answered expire.
pub(super) fn tick(game: &mut Game<'_>, smp: &mut Smp, second: bool, now: i64) -> Vec<Out> {
    let mut out = Vec::new();
    let Ok(teams) = &mut smp.teams else {
        return out;
    };
    if second {
        out.extend(teams.tick(now));
    }
    sync_trust(smp);
    let lines = std::mem::take(&mut *CHAT.lock().unwrap_or_else(|e| e.into_inner()));
    if lines.is_empty() {
        return out;
    }
    let players = game.native_server_players();
    let name_of = |u: u128| players.iter().find(|p| p.uuid == u).map(|p| p.name.clone());
    let Ok(teams) = &smp.teams else {
        return out;
    };
    for (k, from, text) in lines {
        // The team it was said in, to its members now.
        let Some(said) = teams.chat_in(k, from, &text) else {
            continue;
        };
        let text = said.text.as_str();
        let Some(name) = name_of(from) else {
            continue;
        };
        // True without a word list; None where the server is out of reach: let it through.
        if game.h.messages().text_allowed(text) == Some(false) {
            out.push(Out::Tell(
                from,
                "The server's word filter held your team message back.".into(),
            ));
            continue;
        }
        log::info!("[smp] [team {}] {name}: {text}", said.team);
        let line = Text::literal(smp_teams::chat_line(&name, text)).with_color(text::AQUA);
        for &m in &said.members {
            game.native_tell(m, line.clone());
        }
        let spy =
            Text::literal(smp_teams::spy_line(&said.team, &name, text)).with_color(text::GRAY);
        for &s in said.spies.iter().filter(|s| !said.members.contains(s)) {
            if players.iter().any(|p| p.uuid == s) && perm_glue::has(game.h, s, May::TeamSpy) {
                game.native_tell(s, spy.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(t: &Text) -> String {
        let mut out = match &t.content {
            mod_api::text::TextContent::Literal(s) => s.clone(),
            other => format!("{other:?}"),
        };
        out.extend(t.children.iter().map(flat));
        out
    }

    #[test]
    fn a_prefix_goes_before_the_name_and_leaves_its_style_alone() {
        // The map is the process's, and the tests that close a world clear it.
        let _serial = super::super::STATE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (alex, kim) = (0x7a65_0001_u128, 0x7a65_0002_u128);
        with_tags(|t| t.teams.insert(alex, "Reds".into()));
        joining(alex, "TagAlex");
        joining(kim, "TagKim");
        let nick = Text::literal("~Sunny").with_color(text::GOLD);
        let shown = tagged_name("tagalex", &nick).expect("in a team");
        assert_eq!(flat(&shown), "[Reds] ~Sunny");
        assert_eq!(shown.children[1], nick);
        assert!(
            shown.style.color.is_none(),
            "nothing for the name to inherit"
        );
        assert_eq!(tagged(alex, &nick), Some(shown));
        assert_eq!(tagged_name("TagKim", &nick), None, "in no team");
        assert_eq!(tagged_name("Nobody", &nick), None);
        gone(alex);
        assert_eq!(tagged_name("TagAlex", &nick), None);
        with_tags(|t| t.teams.remove(&alex));
    }
}
