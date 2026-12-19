//! The commands, shaped as LiteBans': `/ban`, `/tempban`, `/ban-ip`, `/unban` (`/pardon`),
//! `/pardon-ip`, `/banlist`, `/mute`, `/tempmute`, `/unmute`, `/mutelist`, `/warn`, `/kick`,
//! `/history`, `/punish` and `/punishments purge`. Vanilla's `kick`, `ban`, `ban-ip`, `pardon`,
//! `pardon-ip` and `banlist` are taken over and keep vanilla's argument order; bans are written
//! to vanilla's lists. A standalone `-s` anywhere in a line keeps the punishment among staff.

use std::sync::Mutex;

use mod_api::text::{TextClick, TextHover, TextStyle};
use mod_api::{
    Command, CommandArgumentError, CommandArgumentKind, CommandArgumentType, CommandArgumentValue,
    CommandInvocation, CommandSender, CommandSource, CommandSuggestion, LoginBan, NodeCommand,
    PlayerRef, ServerHost, Text,
};

use crate::duration::{self, Duration};
use crate::model::{self, CapRefusal, Kind, Lifted, Record, Target};
use crate::{menu, perm, store, text};

/// The vanilla roots this mod takes over on a dedicated server.
pub const VANILLA_ROOTS: [&str; 6] = ["kick", "ban", "ban-ip", "pardon", "pardon-ip", "banlist"];

const USAGES: &[(&str, &str)] = &[
    (perm::KICK, "kick <player:player_name> [reason:text]"),
    (perm::KICK, "kick"),
    (perm::BAN, "ban <player:player_name> [reason:text]"),
    (perm::BAN, "ban"),
    (
        perm::BAN,
        "tempban <player:player_name> <duration:word> [reason:text]",
    ),
    (perm::BAN, "tempban"),
    (perm::BAN_IP, "ban-ip <target:word> [reason:text]"),
    (perm::BAN_IP, "ban-ip"),
    (perm::UNBAN, "pardon <player:player_name>"),
    (perm::UNBAN, "pardon"),
    (perm::UNBAN, "unban <player:player_name> [reason:text]"),
    (perm::UNBAN, "unban"),
    (perm::UNBAN_IP, "pardon-ip <address:word>"),
    (perm::UNBAN_IP, "pardon-ip"),
    (perm::BANLIST, "banlist"),
    (perm::BANLIST, "banlist players"),
    (perm::BANLIST, "banlist ips"),
    (perm::WARN, "warn <player:player_name> [reason:text]"),
    (perm::WARN, "warn"),
    (perm::MUTE, "mute <player:player_name> [reason:text]"),
    (perm::MUTE, "mute"),
    (
        perm::MUTE,
        "tempmute <player:player_name> <duration:word> [reason:text]",
    ),
    (perm::MUTE, "tempmute"),
    (perm::UNMUTE, "unmute <player:player_name> [reason:text]"),
    (perm::UNMUTE, "unmute"),
    (perm::MUTELIST, "mutelist"),
    (perm::HISTORY, "history <player:player_name> [page:integer]"),
    (perm::HISTORY, "history"),
    (
        perm::PUNISH,
        "punish <player:player_name> [template:punishments:template] [flag:word]",
    ),
    (perm::PUNISH, "punish"),
    (perm::PURGE, "punishments purge <player:player_name>"),
];

/// Completes configured punishment template names from live config.
pub struct TemplateArgument;

impl CommandArgumentType for TemplateArgument {
    fn kind(&self) -> CommandArgumentKind {
        CommandArgumentKind::Word
    }

    fn parse(&self, input: &str) -> Result<String, CommandArgumentError> {
        Ok(input.to_owned())
    }

    fn suggest(&self, _: Option<&CommandSender>, prefix: &str) -> Vec<CommandSuggestion> {
        store::with(|s| {
            s.config
                .templates
                .keys()
                .filter(|name| name.starts_with(prefix))
                .map(CommandSuggestion::new)
                .collect()
        })
        .unwrap_or_default()
    }
}

/// Each usage behind its node and, for the built-in handler, the node's default level.
pub fn usages(commands: &mut Vec<NodeCommand>) {
    for (node, usage) in USAGES {
        commands.push(Command::op(usage, perm::level(node)).with_node(&perm::node(node)));
    }
}

pub fn help_usages(commands: &mut Vec<Command>) {
    commands.push(Command::new("punishments"));
    commands.push(Command::new("punishments help"));
}

/// The node a root (and its first literal) needs.
fn node_of(literals: &[&str]) -> Option<&'static str> {
    Some(match literals {
        ["kick", ..] => perm::KICK,
        ["ban" | "tempban", ..] => perm::BAN,
        ["ban-ip", ..] => perm::BAN_IP,
        ["pardon" | "unban", ..] => perm::UNBAN,
        ["pardon-ip", ..] => perm::UNBAN_IP,
        ["banlist", ..] => perm::BANLIST,
        ["warn", ..] => perm::WARN,
        ["mute" | "tempmute", ..] => perm::MUTE,
        ["unmute", ..] => perm::UNMUTE,
        ["mutelist", ..] => perm::MUTELIST,
        ["history", ..] => perm::HISTORY,
        ["punish", ..] => perm::PUNISH,
        ["punishments", "purge", ..] => perm::PURGE,
        _ => return None,
    })
}

pub fn message(key: &str, args: &[(&str, &str)]) -> String {
    store::with(|s| s.say(key, args)).unwrap_or_else(|| key.to_owned())
}

/// Who a reply goes to outside a command (a menu click): that player, in chat.
static ANSWER_TO: Mutex<Option<u128>> = Mutex::new(None);

/// Runs `f` with its replies told to the player `to` instead of a command's feedback.
pub fn answer_player<R>(to: Option<u128>, f: impl FnOnce() -> R) -> R {
    *ANSWER_TO.lock().unwrap_or_else(|e| e.into_inner()) = to;
    let out = f();
    *ANSWER_TO.lock().unwrap_or_else(|e| e.into_inner()) = None;
    out
}

pub fn reply(host: &mut dyn ServerHost, line: &str) {
    let to = *ANSWER_TO.lock().unwrap_or_else(|e| e.into_inner());
    for l in line.lines() {
        match to.and_then(|uuid| host.player(uuid)) {
            Some(player) => {
                let _ = player.tell(host, text::line(l));
            }
            None => {
                let _ = host.commands().feedback(text::line(l));
            }
        }
    }
}

fn say(host: &mut dyn ServerHost, key: &str, args: &[(&str, &str)]) {
    reply(host, &message(key, args));
}

/// The words of the arguments, in order, a greedy text split at spaces; each standalone `-s`
/// (lower case: `-S` or `-sx` are reason words) taken out.
fn words(inv: &CommandInvocation) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    for arg in &inv.arguments {
        match &arg.value {
            CommandArgumentValue::String(s) | CommandArgumentValue::Custom { value: s, .. } => {
                out.extend(s.split_whitespace().map(str::to_owned));
            }
            CommandArgumentValue::Integer(i) => out.push(i.to_string()),
            _ => {}
        }
    }
    let before = out.len();
    out.retain(|w| w != "-s");
    let silent = out.len() != before;
    (out, silent)
}

/// Who punishes, as the records and vanilla's lists name them: a player's name, `Server` for the
/// console (vanilla's name for it), `@` for a command block.
pub fn actor_name(host: &dyn ServerHost, source: &CommandSource) -> String {
    match source {
        CommandSource::Player { player, .. } => player
            .name(host)
            .unwrap_or_else(|| model::uuid_dashed(player.uuid())),
        CommandSource::CommandBlock { .. } | CommandSource::CommandBlockMinecart { .. } => {
            "@".into()
        }
        _ => "Server".into(),
    }
}

fn source_uuid(source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
    }
}

/// A player named in a command.
#[derive(Clone, Debug)]
pub struct Who {
    pub uuid: u128,
    pub name: String,
    pub online: Option<PlayerRef>,
}

fn online_by_name(host: &dyn ServerHost, name: &str) -> Option<(PlayerRef, String)> {
    host.players().server_players().into_iter().find_map(|p| {
        let shown = p.name(host)?;
        shown.eq_ignore_ascii_case(name).then_some((p, shown))
    })
}

/// A player by name: online, else one this mod has seen, else the server's user cache.
pub fn find(host: &dyn ServerHost, name: &str) -> Option<Who> {
    if let Some((player, shown)) = online_by_name(host, name) {
        return Some(Who {
            uuid: player.uuid(),
            name: shown,
            online: Some(player),
        });
    }
    if let Some((uuid, shown)) = store::with(|s| s.data.find_name(name)).flatten() {
        return Some(Who {
            uuid,
            name: shown,
            online: None,
        });
    }
    host.profile_by_name(name).map(|p| Who {
        uuid: p.uuid,
        name: p.name,
        online: None,
    })
}

/// `for 1d 2h` or `permanently`.
fn time_text(millis: Option<i64>) -> String {
    match millis {
        Some(m) => message("for", &[("duration", &duration::format(m))]),
        None => message("permanent", &[]),
    }
}

/// A reason as a line shows it. It is player-written text, so its `&` codes stay as typed.
fn reason_text(reason: Option<&str>) -> String {
    reason.map_or_else(|| message("default-reason", &[]), text::escape)
}

/// The ban screen a refused or kicked player sees: ID, reason, time left, the appeal text.
pub fn ban_screen(ip: bool, id: Option<u64>, reason: Option<&str>, expires: Option<i64>) -> String {
    let now = duration::now();
    let time = match expires {
        Some(end) => message(
            "screen-left",
            &[("left", &duration::format(end.saturating_sub(now)))],
        ),
        None => message("screen-permanent", &[]),
    };
    let id = id.map_or_else(|| message("screen-no-id", &[]), |id| format!("#{id}"));
    let appeal = store::with(|s| s.config.appeal.clone()).unwrap_or_default();
    message(
        if ip { "ip-ban-screen" } else { "ban-screen" },
        &[
            ("reason", &reason_text(reason)),
            ("id", &id),
            ("time", &time),
            ("appeal", &appeal),
        ],
    )
}

/// The text a dedicated server's refused login shows, for `player_login_refused`.
pub fn login_screen(ban: &LoginBan) -> Text {
    let now = duration::now();
    let line = match ban {
        LoginBan::Player(entry) => {
            let id =
                store::with(|s| s.data.active(Kind::Ban, entry.uuid, now).map(|r| r.id)).flatten();
            ban_screen(false, id, entry.reason.as_deref(), entry.expires)
        }
        LoginBan::Ip(entry) => {
            let id = store::with(|s| s.data.active_ip(&entry.address, now).map(|r| r.id)).flatten();
            ban_screen(true, id, entry.reason.as_deref(), entry.expires)
        }
        _ => ban_screen(false, None, None, None),
    };
    text::line(&line)
}

/// Tells staff (holders of `punishments.notify`: the line with its ID) and, unless it is silent
/// or `broadcast` is off, every other player. The one who acted gets the staff line as their
/// reply.
fn announce(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    id: Option<u64>,
    silent: bool,
    public: &str,
) {
    let tag = if silent {
        message("silent-tag", &[])
    } else {
        String::new()
    };
    let staff = match id {
        Some(id) => message(
            "staff",
            &[("id", &id.to_string()), ("silent", &tag), ("line", public)],
        ),
        None => message("staff-lift", &[("silent", &tag), ("line", public)]),
    };
    let broadcast = store::with(|s| s.config.broadcast).unwrap_or(true) && !silent;
    let actor = source_uuid(source);
    let notify = perm::holders(host, perm::NOTIFY);
    for player in host.players().server_players() {
        let uuid = player.uuid();
        if Some(uuid) == actor {
            continue;
        }
        let line = if notify.contains(&uuid) {
            &staff
        } else if broadcast {
            public
        } else {
            continue;
        };
        let _ = player.tell(host, text::line(line));
    }
    if !matches!(source, CommandSource::Console { .. }) {
        log::info!("[punishments] {}", text::plain(&staff));
    }
    reply(host, &staff);
}

/// What a punishment is: of whom, how long, why.
pub struct Request {
    pub kind: Kind,
    pub who: Who,
    /// None: for good (bans and mutes).
    pub millis: Option<i64>,
    pub reason: Option<String>,
    pub silent: bool,
    pub template: Option<String>,
}

/// When the data file didn't load: tells the other holders of `punishments.notify` that someone
/// tried, and gives the line that refuses the actor. None when the file is fine.
fn broken_refusal(host: &mut dyn ServerHost, source: &CommandSource) -> Option<String> {
    let (error, key) =
        store::with(|s| s.broken.clone().map(|e| (e, s.broken_notice()))).flatten()?;
    let notice = message(key, &[("error", &error)]);
    let actor = source_uuid(source);
    for uuid in perm::holders(host, perm::NOTIFY) {
        if Some(uuid) != actor
            && let Some(player) = host.player(uuid)
        {
            let _ = player.tell(host, text::line(&notice));
        }
    }
    log::error!("[punishments] refused a command: the data file didn't load ({error})");
    Some(message("broken", &[("error", &error)]))
}

/// Whether a command runs while the history can't be read or written: the ones the engine carries
/// out (its ban lists and kicks), so staff can still act; what they do is then unrecorded, and
/// they are told. Mutes, warnings, the history and the menu live only in the mod's file.
fn runs_while_broken(node: &str) -> bool {
    matches!(
        node,
        perm::KICK | perm::BAN | perm::BAN_IP | perm::UNBAN | perm::UNBAN_IP | perm::BANLIST
    )
}

/// Whether a punishment of this kind happens even when its record can't be saved: a kick or ban
/// is the engine's, a mute or warning exists only as the record.
fn acts_unrecorded(kind: Kind) -> bool {
    matches!(kind, Kind::Kick | Kind::Ban)
}

/// Checks and applies a punishment of a player; the line to answer when refused.
pub fn punish(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    req: Request,
) -> Result<(), String> {
    punish_with(host, source, req, &mut |host, player, screen| {
        player.disconnect(host, screen).unwrap_or(false)
    })
}

/// `punish`, kicking through `kick` (whether the server took the disconnect), so a test can have
/// it refused.
fn punish_with(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    req: Request,
    kick: &mut dyn FnMut(&mut dyn ServerHost, PlayerRef, Text) -> bool,
) -> Result<(), String> {
    let who = &req.who;
    if !acts_unrecorded(req.kind)
        && let Some(line) = broken_refusal(host, source)
    {
        return Err(line);
    }
    if req.silent && !perm::allowed(host, source, perm::SILENT) {
        return Err(message("no-silent", &[]));
    }
    if source_uuid(source) == Some(who.uuid) {
        return Err(message("self", &[]));
    }
    if !perm::may_punish(host, source, who.uuid) {
        return Err(message("rank", &[("player", &who.name)]));
    }
    let cap_node = match req.kind {
        Kind::Ban | Kind::IpBan => Some(perm::MAX_BAN),
        Kind::Mute => Some(perm::MAX_MUTE),
        _ => None,
    };
    if let Some(node) = cap_node {
        let verb = if req.kind == Kind::Mute {
            "mute"
        } else {
            "ban"
        };
        let Some(cap) = perm::cap(host, source, node) else {
            return Err(message("cap-unreadable", &[("kind", verb)]));
        };
        match model::check_cap(cap, req.millis) {
            Ok(()) => {}
            Err(CapRefusal::TooLong(max)) => {
                return Err(message(
                    "cap-too-long",
                    &[("kind", verb), ("max", &duration::format(max))],
                ));
            }
            Err(CapRefusal::Permanent(max)) => {
                return Err(message(
                    "cap-permanent",
                    &[("kind", verb), ("max", &duration::format(max))],
                ));
            }
        }
    }
    let now = duration::now();
    if req.kind == Kind::Kick && who.online.is_none() {
        return Err(message("not-online", &[("player", &who.name)]));
    }
    if req.kind == Kind::Ban && host.ban_entry(who.uuid).is_some() {
        return Err(message("already-banned", &[("player", &who.name)]));
    }
    if req.kind == Kind::Mute
        && let Some(id) = store::with(|s| s.data.mute(who.uuid, now).map(|r| r.id)).flatten()
    {
        return Err(message(
            "already-muted",
            &[("player", &who.name), ("id", &id.to_string())],
        ));
    }
    let by = actor_name(host, source);
    let mut until = req.millis.map(|m| now + m);
    let reason = req.reason.as_deref();
    // A ban is the engine's first: its accepted entry, written to vanilla's list, is the ban the
    // login check enforces, so the record is made from it, and only once it is there. (The
    // engine's own kick then goes first; the mod's screen shows at the next login.)
    if req.kind == Kind::Ban {
        match host.ban_player(who.uuid, &who.name, reason, &by, until) {
            Ok(entry) => until = entry.expires,
            Err(e) => return Err(message("failed", &[("error", &format!("{e:?}"))])),
        }
    }
    // A kick is the engine's: it goes into the history (and counts toward a template's ladder)
    // only once the server took it.
    if req.kind == Kind::Kick
        && let Some(player) = who.online
    {
        let screen = message("kick-screen", &[("reason", &reason_text(reason))]);
        if !kick(host, player, text::line(&screen)) {
            log::warn!("[punishments] the server didn't kick {}", who.name);
            return Err(message("kick-failed", &[("player", &who.name)]));
        }
    }
    // The address their last login came from (`player_logged_in` keeps it).
    let address =
        store::with(|s| s.data.seen(who.uuid).and_then(|seen| seen.address.clone())).flatten();
    let record = Record {
        id: 0,
        kind: req.kind,
        uuid: Some(who.uuid),
        name: who.name.clone(),
        address,
        reason: req.reason.clone(),
        by: by.clone(),
        created: now,
        until,
        template: req.template.clone(),
        silent: req.silent,
        lifted: None,
        imported: false,
    };
    // Saved before anything else happens: a mute or warning that wasn't saved isn't made. A ban
    // stands in vanilla's list and a kick has happened; only their history is missing, and told.
    let (id, unrecorded) = match store::with(|s| s.try_commit(|data| data.add(record))) {
        Some(Ok(id)) => (Some(id), None),
        Some(Err(e)) if req.kind == Kind::Ban => {
            log::warn!("[punishments] {} is banned, unrecorded: {e}", who.name);
            return Err(message(
                "ban-unrecorded",
                &[("player", &who.name), ("error", &e)],
            ));
        }
        Some(Err(e)) if acts_unrecorded(req.kind) => (None, Some(e)),
        Some(Err(e)) => return Err(message("failed", &[("error", &e)])),
        None => return Err(message("not-dedicated", &[])),
    };
    match req.kind {
        Kind::Ban => {
            if let Some(player) = who.online {
                let screen = ban_screen(false, id, reason, until);
                let _ = player.disconnect(host, text::line(&screen));
            }
        }
        // Kicked above, before the record.
        Kind::Kick => {}
        Kind::Mute | Kind::Warn => {
            if let Some(player) = who.online {
                let key = if req.kind == Kind::Mute {
                    "you-muted"
                } else {
                    "you-warned"
                };
                let line = message(
                    key,
                    &[
                        ("time", &time_text(req.millis)),
                        ("staff", &by),
                        ("reason", &reason_text(reason)),
                        ("id", &id.map(|i| i.to_string()).unwrap_or_default()),
                    ],
                );
                let _ = player.tell(host, text::line(&line));
            }
        }
        Kind::IpBan => unreachable!("address bans go through ban_ip"),
    }
    let public = message(
        &format!("public-{}", req.kind.name()),
        &[
            ("player", &who.name),
            ("time", &time_text(req.millis)),
            ("staff", &by),
            ("reason", &reason_text(reason)),
        ],
    );
    announce(host, source, id, req.silent, &public);
    if let Some(e) = unrecorded {
        log::warn!("[punishments] {} was kicked, unrecorded: {e}", who.name);
        say(
            host,
            "kick-unrecorded",
            &[("player", &who.name), ("error", &e)],
        );
    }
    Ok(())
}

/// Saves `change` to the data (staged, kept only once written); the line refusing it otherwise.
fn commit<R>(change: impl FnOnce(&mut model::Data) -> R) -> Result<R, String> {
    match store::with(|s| s.commit(change)) {
        Some(Ok(out)) => Ok(out),
        Some(Err(e)) => Err(message("failed", &[("error", &e)])),
        None => Err(message("not-dedicated", &[])),
    }
}

/// Runs one of the mod's commands; false when it isn't one.
pub fn run(host: &mut dyn ServerHost, source: &CommandSource, inv: &CommandInvocation) -> bool {
    let lits: Vec<&str> = inv.literals.iter().map(String::as_str).collect();
    if matches!(lits.as_slice(), ["punishments"] | ["punishments", "help"]) {
        let allowed = perm::NODES
            .iter()
            .any(|(node, _)| perm::allowed(host, source, node));
        if allowed {
            send_help(host);
        } else {
            say(host, "no-permission", &[]);
        }
        return true;
    }
    let Some(node) = node_of(&lits) else {
        return false;
    };
    if !perm::allowed(host, source, node) {
        say(host, "no-permission", &[]);
        return true;
    }
    if store::with(|s| s.dedicated) != Some(true) {
        say(host, "not-dedicated", &[]);
        return true;
    }
    // Without its file a mute or warning made now would be lost, so only the engine's own actions
    // run (unrecorded, and said so).
    if !runs_while_broken(node)
        && let Some(line) = broken_refusal(host, source)
    {
        reply(host, &line);
        return true;
    }
    let (words, silent) = words(inv);
    let outcome = match lits.as_slice() {
        ["ban", ..] => punish_words(host, source, Kind::Ban, false, &words, silent),
        ["tempban", ..] => punish_words(host, source, Kind::Ban, true, &words, silent),
        ["mute", ..] => punish_words(host, source, Kind::Mute, false, &words, silent),
        ["tempmute", ..] => punish_words(host, source, Kind::Mute, true, &words, silent),
        ["warn", ..] => punish_words(host, source, Kind::Warn, false, &words, silent),
        ["kick", ..] => punish_words(host, source, Kind::Kick, false, &words, silent),
        ["ban-ip", ..] => ban_ip(host, source, &words, silent),
        ["pardon" | "unban", ..] => unban(host, source, &words, silent),
        ["pardon-ip", ..] => unban_ip(host, source, &words, silent),
        ["unmute", ..] => unmute(host, source, &words, silent),
        ["banlist", rest @ ..] => {
            banlist(host, rest.first().copied());
            Ok(())
        }
        ["mutelist", ..] => {
            mutelist(host);
            Ok(())
        }
        ["history", ..] => history(host, &words),
        ["punish", ..] => punish_menu(host, source, &words, silent),
        ["punishments", "purge", ..] => purge(host, source, &words),
        _ => return false,
    };
    if let Err(line) = outcome {
        reply(host, &line);
    }
    true
}

fn send_help(host: &mut dyn ServerHost) {
    let mut title_style = TextStyle::default();
    title_style.color = Some("gold".into());
    title_style.bold = Some(true);
    let _ = host
        .commands()
        .feedback(Text::literal("Punishments").with_style(title_style));
    let rows = [
        (
            "/punish <player> [template] [-s]",
            "/punish ",
            false,
            "open punish menu or apply a ladder template",
        ),
        (
            "/ban <player> [reason]",
            "/ban ",
            false,
            "permanently ban a player",
        ),
        (
            "/tempban <player> <duration> [reason]",
            "/tempban ",
            false,
            "temporarily ban a player",
        ),
        (
            "/ban-ip <player|ip> [reason]",
            "/ban-ip ",
            false,
            "ban an IP address (or /pardon-ip)",
        ),
        (
            "/unban <player> [reason]",
            "/unban ",
            false,
            "lift a player's ban (alias: /pardon)",
        ),
        (
            "/mute <player> [reason]",
            "/mute ",
            false,
            "permanently mute a player",
        ),
        (
            "/tempmute <player> <duration> [reason]",
            "/tempmute ",
            false,
            "temporarily mute a player",
        ),
        (
            "/unmute <player> [reason]",
            "/unmute ",
            false,
            "lift a player's mute",
        ),
        (
            "/warn <player> [reason]",
            "/warn ",
            false,
            "record and deliver a warning",
        ),
        (
            "/kick <player> [reason]",
            "/kick ",
            false,
            "disconnect a player",
        ),
        (
            "/history <player> [page]",
            "/history ",
            false,
            "view a player's punishment history",
        ),
        (
            "/banlist",
            "/banlist",
            true,
            "list active player and IP bans",
        ),
        ("/mutelist", "/mutelist", true, "list active mutes"),
        (
            "/punishments purge <player>",
            "/punishments purge ",
            false,
            "delete a player's punishment history",
        ),
    ];
    for (syntax, cmd, run, desc) in rows {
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
        let line = Text::literal("  ")
            .append(Text::literal(syntax).with_style(cmd_style))
            .append(Text::literal(" — ").with_style(sep_style))
            .append(Text::literal(desc).with_style(desc_style));
        let _ = host.commands().feedback(line);
    }
}

fn usage_of(root: &str) -> String {
    let raw = USAGES
        .iter()
        .find(|(_, u)| u.split(' ').next() == Some(root))
        .map(|(_, u)| *u)
        .unwrap_or(root);
    let clean: Vec<String> = raw
        .split(' ')
        .map(|tok| {
            if let Some(inner) = tok.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
                format!("<{}>", inner.split(':').next().unwrap_or(inner))
            } else if let Some(inner) = tok.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                format!("[{}]", inner.split(':').next().unwrap_or(inner))
            } else {
                tok.to_owned()
            }
        })
        .collect();
    format!("/{}", clean.join(" "))
}

/// `/ban`, `/tempban`, `/mute`, `/tempmute`, `/warn`, `/kick`: the player, a duration (required by
/// the temporary forms; for `/ban` and `/mute` a first reason word that reads as one, as on
/// LiteBans), then the reason.
fn punish_words(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    kind: Kind,
    temporary: bool,
    words: &[String],
    silent: bool,
) -> Result<(), String> {
    let root = match (kind, temporary) {
        (Kind::Ban, true) => "tempban",
        (Kind::Mute, true) => "tempmute",
        (k, _) => k.name(),
    };
    let Some((name, mut rest)) = words.split_first() else {
        return Err(message("usage", &[("usage", &usage_of(root))]));
    };
    let mut millis = None;
    if kind.lasts() {
        match rest.first().map(|w| (w, duration::parse(w))) {
            Some((_, Some(d))) => {
                millis = d.millis();
                rest = &rest[1..];
            }
            Some((w, None)) if temporary => {
                return Err(message("bad-duration", &[("duration", w)]));
            }
            None if temporary => {
                return Err(message("usage", &[("usage", &usage_of(root))]));
            }
            _ => {}
        }
    }
    let who = find(host, name).ok_or_else(|| message("unknown-player", &[("player", name)]))?;
    let reason = (!rest.is_empty()).then(|| rest.join(" "));
    punish(
        host,
        source,
        Request {
            kind,
            who,
            millis,
            reason,
            silent,
            template: None,
        },
    )
}

/// `/ban-ip <address|player> [reason]`, as vanilla's: every player on the address is kicked.
fn ban_ip(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    words: &[String],
    silent: bool,
) -> Result<(), String> {
    let Some((target, mut rest)) = words.split_first() else {
        return Err(message("usage", &[("usage", &usage_of("ban-ip"))]));
    };
    let mut millis = None;
    if let Some(d) = rest.first().and_then(|w| duration::parse(w)) {
        millis = d.millis();
        rest = &rest[1..];
    }
    let reason = (!rest.is_empty()).then(|| rest.join(" "));
    let (address, who) = if target.parse::<std::net::IpAddr>().is_ok() {
        (target.clone(), None)
    } else {
        let who =
            find(host, target).ok_or_else(|| message("unknown-player", &[("player", target)]))?;
        let address = who.online.and_then(|p| p.address(host)).or_else(|| {
            store::with(|s| s.data.seen(who.uuid).and_then(|seen| seen.address.clone())).flatten()
        });
        let address = address.ok_or_else(|| message("bad-address", &[("address", target)]))?;
        (address, Some(who))
    };
    if silent && !perm::allowed(host, source, perm::SILENT) {
        return Err(message("no-silent", &[]));
    }
    if let Some(who) = &who
        && source_uuid(source) == Some(who.uuid)
    {
        return Err(message("self", &[]));
    }
    if let Some(line) = address_protected(host, source, &address, who.as_ref()) {
        return Err(line);
    }
    let Some(cap) = perm::cap(host, source, perm::MAX_BAN) else {
        return Err(message("cap-unreadable", &[("kind", "ban")]));
    };
    match model::check_cap(cap, millis) {
        Ok(()) => {}
        Err(CapRefusal::TooLong(max)) => {
            return Err(message(
                "cap-too-long",
                &[("kind", "ban"), ("max", &duration::format(max))],
            ));
        }
        Err(CapRefusal::Permanent(max)) => {
            return Err(message(
                "cap-permanent",
                &[("kind", "ban"), ("max", &duration::format(max))],
            ));
        }
    }
    if host.ip_ban_entry(&address).is_some() {
        return Err(message("already-ip-banned", &[("address", &address)]));
    }
    let now = duration::now();
    let by = actor_name(host, source);
    // The engine's ban first: it keeps the canonical address and kicks everyone on it, in any
    // spelling. The record takes the address and end of the entry it wrote.
    if let Err(e) = host.ban_ip(&address, reason.as_deref(), &by, millis.map(|m| now + m)) {
        return Err(message("failed", &[("error", &format!("{e:?}"))]));
    }
    let (address, until) = match host.ip_ban_entry(&address) {
        Some(entry) => (entry.address, entry.expires),
        None => (address.clone(), millis.map(|m| now + m)),
    };
    let record = Record {
        id: 0,
        kind: Kind::IpBan,
        uuid: who.as_ref().map(|w| w.uuid),
        name: who
            .as_ref()
            .map_or_else(|| address.clone(), |w| w.name.clone()),
        address: Some(address.clone()),
        reason: reason.clone(),
        by: by.clone(),
        created: now,
        until,
        template: None,
        silent,
        lifted: None,
        imported: false,
    };
    let id = match store::with(|s| s.try_commit(|data| data.add(record))) {
        Some(Ok(id)) => id,
        Some(Err(e)) => {
            log::warn!("[punishments] {address} is banned, unrecorded: {e}");
            return Err(message(
                "ban-unrecorded",
                &[("player", &address), ("error", &e)],
            ));
        }
        None => return Err(message("not-dedicated", &[])),
    };
    let shown = who.as_ref().map_or(address.as_str(), |w| w.name.as_str());
    let public = message(
        "public-ip-ban",
        &[
            ("player", shown),
            ("time", &time_text(millis)),
            ("staff", &by),
            ("reason", &reason_text(reason.as_deref())),
        ],
    );
    announce(host, source, Some(id), silent, &public);
    Ok(())
}

/// Every player an address is known for, who may be hit by an action on it: those online from
/// it now, those this mod saw log in from it or punished on it, and `named`.
fn players_on(host: &dyn ServerHost, address: &str, named: Option<&Who>) -> Vec<(u128, String)> {
    let mut out: Vec<(u128, String)> = Vec::new();
    let mut add = |uuid: u128, name: String| {
        if !out.iter().any(|(u, _)| *u == uuid) {
            out.push((uuid, name));
        }
    };
    if let Some(who) = named {
        add(who.uuid, who.name.clone());
    }
    for player in host.players().server_players() {
        if player
            .address(host)
            .is_some_and(|a| model::same_address(&a, address))
            && let Some(name) = player.name(host)
        {
            add(player.uuid(), name);
        }
    }
    for (uuid, name) in store::with(|s| s.data.known_on(address)).unwrap_or_default() {
        add(uuid, name);
    }
    out
}

/// Rank protection for an action on an address (a ban or its lifting): the line refusing it when
/// the actor is among the players on it, or any of them has a rank that isn't below theirs.
fn address_protected(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    address: &str,
    named: Option<&Who>,
) -> Option<String> {
    if let Some(line) = inventory_refusal(host, source, address) {
        return Some(line);
    }
    let players = players_on(host, address, named);
    if let Some(actor) = source_uuid(source)
        && players.iter().any(|(u, _)| *u == actor)
        && !matches!(source, CommandSource::Player { permission, .. } if permission.level() >= 4)
    {
        return Some(message("self", &[]));
    }
    perm::protected_among(host, source, &players).map(|why| refusal_of(&why, address))
}

/// While the file didn't load, the players known on an address are those of the last copy that
/// did (or none), so rank protection can't be proven for an offline player on it: an address ban
/// or its lifting is left to the console, command blocks and level-4 operators. A file that loaded
/// but can't be written keeps the full inventory and the ordinary check.
fn inventory_refusal(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    address: &str,
) -> Option<String> {
    let lost = store::with(|s| s.broken.is_some()) == Some(true);
    (lost && !perm::bypasses_rank(host, source))
        .then(|| message("address-unknown", &[("address", address)]))
}

/// The line refusing an action on `address` for rank protection.
fn refusal_of(why: &model::Protected, address: &str) -> String {
    match why {
        model::Protected::Player(player) => {
            message("rank-address", &[("address", address), ("player", player)])
        }
        model::Protected::OwnRank => message("rank-unreadable", &[]),
    }
}

fn lifted(host: &dyn ServerHost, source: &CommandSource, reason: &[String]) -> Lifted {
    Lifted {
        by: actor_name(host, source),
        at: duration::now(),
        reason: (!reason.is_empty()).then(|| reason.join(" ")),
    }
}

/// `/unban` and vanilla's `/pardon`: by the name on the ban list, else any player known.
fn unban(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    words: &[String],
    silent: bool,
) -> Result<(), String> {
    let Some((name, rest)) = words.split_first() else {
        return Err(message("usage", &[("usage", &usage_of("unban"))]));
    };
    if silent && !perm::allowed(host, source, perm::SILENT) {
        return Err(message("no-silent", &[]));
    }
    let listed = host
        .bans()
        .into_iter()
        .find(|b| b.name.eq_ignore_ascii_case(name))
        .map(|b| (b.uuid, b.name));
    let (uuid, shown) = match listed {
        Some(found) => found,
        None => {
            let who = find(host, name)
                .ok_or_else(|| message("not-banned", &[("player", name.as_str())]))?;
            (who.uuid, who.name)
        }
    };
    if host.ban_entry(uuid).is_none() {
        return Err(message("not-banned", &[("player", &shown)]));
    }
    if !perm::may_punish(host, source, uuid) {
        return Err(message("rank-lift", &[("player", &shown)]));
    }
    if !host.unban_player(uuid) {
        return Err(message("not-banned", &[("player", &shown)]));
    }
    let lift = lifted(host, source, rest);
    // The engine's list is lifted already: a history that can't be saved is told, not hidden.
    if let Err(e) =
        commit(|data| data.lift(Kind::Ban, Target::Player(uuid), &lift, duration::now()))
    {
        log::warn!("[punishments] the ban of {shown} is lifted, unrecorded: {e}");
        say(
            host,
            "lift-unrecorded",
            &[("player", &shown), ("error", &e)],
        );
    }
    let public = message("public-unban", &[("player", &shown), ("staff", &lift.by)]);
    announce(host, source, None, silent, &public);
    Ok(())
}

/// `/pardon-ip <address>`.
fn unban_ip(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    words: &[String],
    silent: bool,
) -> Result<(), String> {
    let Some((address, rest)) = words.split_first() else {
        return Err(message("usage", &[("usage", &usage_of("pardon-ip"))]));
    };
    if silent && !perm::allowed(host, source, perm::SILENT) {
        return Err(message("no-silent", &[]));
    }
    if host.ip_ban_entry(address).is_none() {
        return Err(message("not-ip-banned", &[("address", address)]));
    }
    if let Some(line) = inventory_refusal(host, source, address) {
        return Err(line);
    }
    let on_it = players_on(host, address, None);
    if let Some(why) = perm::protected_among(host, source, &on_it) {
        return Err(refusal_of(&why, address));
    }
    if !host.unban_ip(address) {
        return Err(message("not-ip-banned", &[("address", address)]));
    }
    let lift = lifted(host, source, rest);
    if let Err(e) = commit(|data| {
        data.lift(
            Kind::IpBan,
            Target::Address(address),
            &lift,
            duration::now(),
        )
    }) {
        log::warn!("[punishments] the ban of {address} is lifted, unrecorded: {e}");
        say(
            host,
            "lift-unrecorded",
            &[("player", address), ("error", &e)],
        );
    }
    let public = message(
        "public-unban-ip",
        &[("player", address), ("staff", &lift.by)],
    );
    announce(host, source, None, silent, &public);
    Ok(())
}

fn unmute(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    words: &[String],
    silent: bool,
) -> Result<(), String> {
    let Some((name, rest)) = words.split_first() else {
        return Err(message("usage", &[("usage", &usage_of("unmute"))]));
    };
    if silent && !perm::allowed(host, source, perm::SILENT) {
        return Err(message("no-silent", &[]));
    }
    let who = find(host, name).ok_or_else(|| message("unknown-player", &[("player", name)]))?;
    let now = duration::now();
    if store::with(|s| s.data.mute(who.uuid, now).is_none()) == Some(true) {
        return Err(message("not-muted", &[("player", &who.name)]));
    }
    if !perm::may_punish(host, source, who.uuid) {
        return Err(message("rank-lift", &[("player", &who.name)]));
    }
    let lift = lifted(host, source, rest);
    // Saved first: an unmute a restart would undo isn't made.
    let count =
        commit(|data| data.lift(Kind::Mute, Target::Player(who.uuid), &lift, duration::now()))?;
    if count == 0 {
        return Err(message("not-muted", &[("player", &who.name)]));
    }
    if let Some(player) = who.online {
        let _ = player.tell(host, text::line(&message("you-unmuted", &[])));
    }
    let public = message(
        "public-unmute",
        &[("player", &who.name), ("staff", &lift.by)],
    );
    announce(host, source, None, silent, &public);
    Ok(())
}

/// When a punishment ends, for lists: `3d 4h left` or `permanently`.
fn left_text(until: Option<i64>, now: i64) -> String {
    match until {
        Some(end) => message(
            "left",
            &[("left", &duration::format(end.saturating_sub(now)))],
        ),
        None => message("permanent", &[]),
    }
}

/// `/banlist [players|ips]`: vanilla's lists, with the mod's IDs.
fn banlist(host: &mut dyn ServerHost, which: Option<&str>) {
    let now = duration::now();
    let mut lines = Vec::new();
    if which != Some("ips") {
        for ban in host.bans() {
            let id = store::with(|s| s.data.active(Kind::Ban, ban.uuid, now).map(|r| r.id))
                .flatten()
                .map_or_else(String::new, |id| format!("#{id}"));
            lines.push(message(
                "banlist-line",
                &[
                    ("id", &id),
                    ("player", &ban.name),
                    ("staff", &ban.source),
                    ("time", &left_text(ban.expires, now)),
                    ("reason", &reason_text(ban.reason.as_deref())),
                ],
            ));
        }
    }
    if which != Some("players") {
        for ban in host.ip_bans() {
            let id = store::with(|s| s.data.active_ip(&ban.address, now).map(|r| r.id))
                .flatten()
                .map_or_else(String::new, |id| format!("#{id}"));
            lines.push(message(
                "banlist-line",
                &[
                    ("id", &id),
                    ("player", &ban.address),
                    ("staff", &ban.source),
                    ("time", &left_text(ban.expires, now)),
                    ("reason", &reason_text(ban.reason.as_deref())),
                ],
            ));
        }
    }
    if lines.is_empty() {
        say(host, "banlist-empty", &[]);
        return;
    }
    say(
        host,
        "banlist-header",
        &[("count", &lines.len().to_string())],
    );
    for line in lines {
        reply(host, &line);
    }
}

fn mutelist(host: &mut dyn ServerHost) {
    let now = duration::now();
    let mutes: Vec<Record> = store::with(|s| {
        let mut seen = std::collections::HashSet::new();
        s.data
            .records
            .iter()
            .rev()
            .filter(|r| r.kind == Kind::Mute && r.active(now) && seen.insert(r.uuid))
            .cloned()
            .collect()
    })
    .unwrap_or_default();
    if mutes.is_empty() {
        say(host, "mutelist-empty", &[]);
        return;
    }
    say(
        host,
        "mutelist-header",
        &[("count", &mutes.len().to_string())],
    );
    for r in mutes {
        let line = message(
            "mutelist-line",
            &[
                ("id", &r.id.to_string()),
                ("player", &r.name),
                ("staff", &r.by),
                ("time", &left_text(r.until, now)),
                ("reason", &reason_text(r.reason.as_deref())),
            ],
        );
        reply(host, &line);
    }
}

const HISTORY_PAGE: usize = 8;

fn history(host: &mut dyn ServerHost, words: &[String]) -> Result<(), String> {
    let Some(name) = words.first() else {
        return Err(message("usage", &[("usage", &usage_of("history"))]));
    };
    let who = find(host, name).ok_or_else(|| message("unknown-player", &[("player", name)]))?;
    let page: usize = words
        .get(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(1)
        .max(1);
    let now = duration::now();
    let records: Vec<Record> =
        store::with(|s| s.data.history(who.uuid).into_iter().cloned().collect())
            .unwrap_or_default();
    if records.is_empty() {
        say(host, "history-empty", &[("player", &who.name)]);
        return Ok(());
    }
    let pages = records.len().div_ceil(HISTORY_PAGE);
    let page = page.min(pages);
    say(
        host,
        "history-header",
        &[
            ("player", &who.name),
            ("page", &page.to_string()),
            ("pages", &pages.to_string()),
        ],
    );
    for r in records
        .iter()
        .skip((page - 1) * HISTORY_PAGE)
        .take(HISTORY_PAGE)
    {
        let template = r
            .template
            .as_ref()
            .map(|t| message("history-template", &[("template", t)]))
            .unwrap_or_default();
        let time = if r.kind.lasts() {
            format!(
                " {}",
                time_text(r.until.map(|end| end.saturating_sub(r.created)))
            )
        } else {
            String::new()
        };
        let state = match (&r.lifted, r.kind.lasts()) {
            (Some(l), _) => message("state-lifted", &[("staff", &l.by)]),
            (None, true) if r.active(now) => message("state-active", &[]),
            (None, true) => message("state-ended", &[]),
            (None, false) => String::new(),
        };
        let line = message(
            "history-line",
            &[
                ("id", &r.id.to_string()),
                ("kind", r.kind.name()),
                ("template", &template),
                ("date", &duration::date(r.created)),
                ("staff", &r.by),
                ("time", &time),
                ("reason", &reason_text(r.reason.as_deref())),
                ("state", &state),
            ],
        );
        reply(host, &line);
    }
    Ok(())
}

/// The words a template's next step for a player reads as: `mute for 1h`.
pub fn step_text(step: &model::Step) -> String {
    let time = time_text(crate::config::step_millis(step));
    match step.kind {
        model::StepKind::Warn => message("step-warn", &[]),
        model::StepKind::Kick => message("step-kick", &[]),
        model::StepKind::Mute => message("step-mute", &[("time", &time)]),
        model::StepKind::Ban => message("step-ban", &[("time", &time)]),
    }
}

/// Applies a template's next step to a player; the line to answer when refused.
pub fn apply_template(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    who: Who,
    name: &str,
    silent: bool,
) -> Result<(), String> {
    let template = store::with(|s| s.config.templates.get(name).cloned())
        .flatten()
        .ok_or_else(|| message("unknown-template", &[("template", name)]))?;
    let offences = store::with(|s| s.data.offences(who.uuid, name)).unwrap_or(0);
    let step = model::ladder_step(&template.ladder, offences)
        .cloned()
        .ok_or_else(|| message("unknown-template", &[("template", name)]))?;
    // Each step still needs the node of what it does.
    let node = match step.kind {
        model::StepKind::Warn => perm::WARN,
        model::StepKind::Mute => perm::MUTE,
        model::StepKind::Kick => perm::KICK,
        model::StepKind::Ban => perm::BAN,
    };
    if !perm::allowed(host, source, node) {
        return Err(message("no-permission", &[]));
    }
    punish(
        host,
        source,
        Request {
            kind: step.kind.kind(),
            who,
            millis: match step.duration.as_deref().and_then(duration::parse) {
                Some(Duration::Millis(m)) => Some(m),
                _ => None,
            },
            reason: Some(template.reason.clone()),
            silent,
            template: Some(name.to_owned()),
        },
    )
}

/// `/punish <player> [template]`: a player without a template gets the menu, the console the list.
fn punish_menu(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    words: &[String],
    silent: bool,
) -> Result<(), String> {
    let Some(name) = words.first() else {
        return Err(message("usage", &[("usage", &usage_of("punish"))]));
    };
    let who = find(host, name).ok_or_else(|| message("unknown-player", &[("player", name)]))?;
    if let Some(template) = words.get(1) {
        return apply_template(host, source, who, template, silent);
    }
    if let CommandSource::Player { player, .. } = source {
        menu::open(host, player.uuid(), who);
        return Ok(());
    }
    let lines: Vec<String> = store::with(|s| {
        s.config
            .templates
            .iter()
            .map(|(t, template)| {
                let offences = s.data.offences(who.uuid, t);
                (t.clone(), template.clone(), offences)
            })
            .collect::<Vec<_>>()
    })
    .unwrap_or_default()
    .into_iter()
    .map(|(t, template, offences)| {
        let step = model::ladder_step(&template.ladder, offences)
            .map(step_text)
            .unwrap_or_default();
        message(
            "templates-line",
            &[
                ("template", &t),
                ("reason", &template.reason),
                ("step", &step),
            ],
        )
    })
    .collect();
    if lines.is_empty() {
        say(host, "templates-empty", &[]);
    } else {
        say(host, "templates-header", &[("player", &who.name)]);
        for line in lines {
            reply(host, &line);
        }
    }
    Ok(())
}

fn purge(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    words: &[String],
) -> Result<(), String> {
    let Some(name) = words.first() else {
        return Err(message("usage", &[("usage", &usage_of("punishments"))]));
    };
    let who = find(host, name).ok_or_else(|| message("unknown-player", &[("player", name)]))?;
    // Removing the history removes a running mute with it: that is lifting it, which needs the
    // rank `/unmute` needs (a function has none).
    let muted = store::with(|s| s.data.mute(who.uuid, duration::now()).is_some()) == Some(true);
    if muted && !perm::may_punish(host, source, who.uuid) {
        return Err(message("rank-lift", &[("player", &who.name)]));
    }
    let count = commit(|data| data.purge(who.uuid))?;
    say(
        host,
        "purged",
        &[("count", &count.to_string()), ("player", &who.name)],
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{CommandArgument, DimensionKey};

    #[test]
    fn a_kick_the_server_refused_leaves_no_history() {
        use mod_api::PermissionLevel;
        use mod_api::testing::FakeHost;
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = store::scratch("kick-refused");
        let mut state = store::State::open(&dir, Default::default(), Default::default());
        state.dedicated = true;
        store::set(Some(state));
        let mut host = FakeHost::new();
        host.join(7, 7);
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        let request = |host: &mut FakeHost| {
            let host: &mut dyn ServerHost = host;
            Request {
                kind: Kind::Kick,
                who: Who {
                    uuid: 7,
                    name: "Steve".into(),
                    online: host.player(7),
                },
                millis: None,
                reason: None,
                silent: true,
                template: Some("spam".into()),
            }
        };
        let history = || store::with(|s| (s.data.history(7).len(), s.data.offences(7, "spam")));
        let req = request(&mut host);
        let refused = punish_with(&mut host, &console, req, &mut |_, _, _| false);
        assert!(refused.is_err());
        assert_eq!(history(), Some((0, 0)), "a refused kick is no punishment");
        // (An accepted kick then announces to staff through host reads the test host doesn't
        // provide, so it isn't run here.)
        store::set(None);
    }

    #[test]
    fn a_delegated_address_action_is_refused_while_the_players_on_it_are_unknown() {
        use mod_api::PermissionLevel;
        use mod_api::testing::FakeHost;
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = store::scratch("inventory");
        std::fs::write(dir.join(store::FILE), "not json").unwrap();
        let state = store::State::open(&dir, Default::default(), Default::default());
        assert!(state.broken.is_some());
        store::set(Some(state));
        let mut host = FakeHost::new();
        host.join(8, 8);
        let as_player = |host: &mut FakeHost, level: PermissionLevel| {
            let host: &mut dyn ServerHost = host;
            CommandSource::Player {
                player: host.player(8).unwrap(),
                permission: level,
            }
        };
        // A source that doesn't bypass rank. (A level-3 player takes the same path, but its
        // operator level is a host read the test host doesn't provide.)
        let delegated = CommandSource::Function {
            id: mod_api::Identifier::parse("smp:bans").unwrap(),
            permission: PermissionLevel::Owners,
        };
        let owner = as_player(&mut host, PermissionLevel::Owners);
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        assert!(inventory_refusal(&mut host, &delegated, "1.2.3.4").is_some());
        assert!(inventory_refusal(&mut host, &owner, "1.2.3.4").is_none());
        assert!(inventory_refusal(&mut host, &console, "1.2.3.4").is_none());
        // A file that loaded keeps every player it knows: the ordinary rank check decides.
        store::with(|s| s.broken = None);
        assert!(inventory_refusal(&mut host, &delegated, "1.2.3.4").is_none());
        store::set(None);
    }

    #[test]
    fn the_engines_own_actions_run_while_the_history_is_broken() {
        for node in [
            perm::KICK,
            perm::BAN,
            perm::BAN_IP,
            perm::UNBAN,
            perm::UNBAN_IP,
            perm::BANLIST,
        ] {
            assert!(runs_while_broken(node), "{node}");
        }
        for node in [
            perm::MUTE,
            perm::UNMUTE,
            perm::WARN,
            perm::HISTORY,
            perm::PURGE,
        ] {
            assert!(!runs_while_broken(node), "{node}");
        }
        // A kick or ban that can't be recorded still happens; a mute or warning lives only in
        // the history, so it isn't made.
        for kind in [Kind::Kick, Kind::Ban] {
            assert!(acts_unrecorded(kind), "{kind:?}");
        }
        for kind in [Kind::Mute, Kind::Warn] {
            assert!(!acts_unrecorded(kind), "{kind:?}");
        }
    }

    #[test]
    fn only_a_lower_case_standalone_dash_s_makes_a_punishment_silent() {
        let line = |text: &str| {
            let inv = CommandInvocation::new(
                vec!["ban".into()],
                vec![CommandArgument::new(
                    "player".into(),
                    CommandArgumentValue::String(text.into()),
                )],
                DimensionKey::OVERWORLD,
                [0.0; 3],
            );
            words(&inv)
        };
        assert_eq!(
            line("Bob spam -s"),
            (vec!["Bob".into(), "spam".into()], true)
        );
        assert_eq!(
            line("Bob -S -sx a-s"),
            (
                vec!["Bob".into(), "-S".into(), "-sx".into(), "a-s".into()],
                false
            )
        );
    }
}
