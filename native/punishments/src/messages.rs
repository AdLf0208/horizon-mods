//! `config/punishments/messages.toml`: every line a player or the console reads, with `&` colour
//! codes and `{name}` placeholders. The file replaces any of them.

use std::collections::BTreeMap;

const DEFAULT_MESSAGES: &[(&str, &str)] = &[
    (
        "help",
        "&6Punishments Commands\n&e/punish <player> [template] [-s] &7· open menu or apply ladder template\n&e/ban <player> [reason] &7/ &e/tempban <player> <duration> [reason] &7· ban a player\n&e/ban-ip <player|ip> [reason] &7/ &e/pardon-ip <ip> &7· IP bans\n&e/unban <player> [reason] &7/ &e/pardon <player> &7· lift a ban\n&e/mute <player> [reason] &7/ &e/tempmute <player> <duration> [reason] &7/ &e/unmute <player> &7· mutes\n&e/warn <player> [reason] &7/ &e/kick <player> [reason] &7· warn or kick\n&e/history <player> [page] &7· &e/banlist [players|ips] &7· &e/mutelist &7· &e/punishments purge <player>",
    ),
    ("no-permission", "&cYou don't have permission to do that."),
    (
        "no-silent",
        "&cYou don't have permission to punish silently (-s).",
    ),
    (
        "not-dedicated",
        "&cPunishments work on dedicated servers only.",
    ),
    ("needs-player", "&cOnly a player can do this."),
    (
        "unknown-player",
        "&cNo player named {player} has played here.",
    ),
    ("not-online", "&c{player} isn't online."),
    (
        "bad-duration",
        "&c{duration} isn't a duration: write it like 30m, 12h, 7d or 1d12h.",
    ),
    (
        "bad-address",
        "&c{address} is neither an IP address nor a player with a known address.",
    ),
    ("usage", "&6Usage: &e{usage}"),
    ("self", "&cYou can't punish yourself."),
    (
        "rank",
        "&cYou can't punish {player}: their rank isn't below yours.",
    ),
    (
        "rank-lift",
        "&cYou can't lift a punishment of {player}: their rank isn't below yours.",
    ),
    (
        "rank-address",
        "&cYou can't act on {address}: {player} plays from it, and their rank isn't below yours.",
    ),
    (
        "broken",
        "&cThe punishments file didn't load ({error}), so no mute or warning can be made or lifted until it is fixed and the server restarted. A copy of it was kept beside it. Kicks and bans still work, unrecorded.",
    ),
    (
        "broken-notice",
        "&c[Punishments] punishments.json didn't load ({error}): mutes aren't enforced and no mute or warning can be made or lifted until it is fixed and the server restarted. A copy of it was kept beside it. Kicks and bans still work, unrecorded.",
    ),
    (
        "broken-notice-last-good",
        "&c[Punishments] punishments.json didn't load ({error}): the mutes of the last file that loaded are enforced, and no mute or warning can be made or lifted until it is fixed and the server restarted. A copy of it was kept beside it. Kicks and bans still work, unrecorded.",
    ),
    ("cap-too-long", "&cYou can {kind} for at most {max}."),
    (
        "ban-unrecorded",
        "&c{player} is banned, but the ban couldn't be added to the history: {error}",
    ),
    (
        "kick-unrecorded",
        "&c{player} is kicked, but the kick couldn't be added to the history: {error}",
    ),
    ("kick-failed", "&cThe server didn't kick {player}."),
    (
        "address-unknown",
        "&cThe punishments file didn't load, so not every player on {address} is known: until it is fixed, only the console, command blocks and level-4 operators can ban or pardon an address.",
    ),
    (
        "lift-unrecorded",
        "&cThe ban of {player} is lifted, but the history couldn't be saved: {error}",
    ),
    (
        "cap-unreadable",
        "&cYour time limit to {kind} couldn't be read, so nothing was done.",
    ),
    (
        "rank-unreadable",
        "&cYour rank couldn't be read (or this source has none), so nothing was done.",
    ),
    (
        "cap-permanent",
        "&cYou can't {kind} for good: your longest is {max}.",
    ),
    ("already-banned", "&c{player} is already banned."),
    ("already-ip-banned", "&c{address} is already banned."),
    (
        "already-muted",
        "&c{player} is already muted (#{id}); /unmute first.",
    ),
    ("not-banned", "&c{player} isn't banned."),
    ("not-ip-banned", "&c{address} isn't banned."),
    ("not-muted", "&c{player} isn't muted."),
    ("failed", "&cThe server refused it: {error}."),
    ("default-reason", "No reason given"),
    ("permanent", "permanently"),
    ("for", "for {duration}"),
    // What everyone hears (when `broadcast` is on and -s isn't given).
    (
        "public-ban",
        "&c{player} was banned {time} by {staff}: &f{reason}",
    ),
    (
        "public-ip-ban",
        "&c{player} was IP-banned {time} by {staff}: &f{reason}",
    ),
    (
        "public-mute",
        "&c{player} was muted {time} by {staff}: &f{reason}",
    ),
    (
        "public-warn",
        "&e{player} was warned by {staff}: &f{reason}",
    ),
    (
        "public-kick",
        "&c{player} was kicked by {staff}: &f{reason}",
    ),
    ("public-unban", "&a{player} was unbanned by {staff}."),
    ("public-unban-ip", "&a{player} was unbanned by {staff}."),
    ("public-unmute", "&a{player} was unmuted by {staff}."),
    // What holders of punishments.notify hear instead: the line above with its ID.
    ("staff", "&8[&c#{id}&8] {silent}{line}"),
    ("staff-lift", "&8[Staff] {silent}{line}"),
    ("silent-tag", "&7[Silent] "),
    // The punished player.
    (
        "you-muted",
        "&cYou were muted {time} by {staff}: &f{reason} &8(#{id})",
    ),
    (
        "you-warned",
        "&eYou were warned by {staff}: &f{reason} &8(#{id})",
    ),
    ("you-unmuted", "&aYou were unmuted."),
    (
        "chat-muted",
        "&cYou are muted ({left}): &f{reason} &8(#{id})",
    ),
    (
        "ban-screen",
        "&cYou are banned from this server.\n\n&7Reason: &f{reason}\n&7Ban ID: &f{id}\n&7{time}\n\n&e{appeal}",
    ),
    (
        "ip-ban-screen",
        "&cYour address is banned from this server.\n\n&7Reason: &f{reason}\n&7Ban ID: &f{id}\n&7{time}\n\n&e{appeal}",
    ),
    ("screen-left", "Time left: &f{left}"),
    ("screen-permanent", "This ban is permanent."),
    ("screen-no-id", "none"),
    (
        "kick-screen",
        "&cYou were kicked from this server.\n\n&7Reason: &f{reason}",
    ),
    // Lists.
    ("banlist-empty", "&7There are no bans."),
    ("banlist-header", "&7There are {count} ban(s):"),
    (
        "banlist-line",
        "&f{id} &c{player} &7by {staff}, {time}: &f{reason}",
    ),
    ("mutelist-empty", "&7Nobody is muted."),
    ("mutelist-header", "&7{count} muted player(s):"),
    (
        "mutelist-line",
        "&f#{id} &c{player} &7by {staff}, {time}: &f{reason}",
    ),
    ("left", "{left} left"),
    ("history-empty", "&7{player} has no punishments."),
    (
        "history-header",
        "&f----- &cHistory of {player} &7(page {page}/{pages}) &f-----",
    ),
    (
        "history-line",
        "&f#{id} &c{kind}{template} &7{date} by {staff}{time}: &f{reason}{state}",
    ),
    ("history-template", " ({template})"),
    ("state-active", " &a(active)"),
    ("state-ended", " &7(ended)"),
    ("state-lifted", " &7(lifted by {staff})"),
    ("purged", "&aRemoved {count} punishment(s) of {player}."),
    // /punish.
    (
        "templates-empty",
        "&7No templates: add them to config/punishments/punishments.toml.",
    ),
    ("templates-header", "&7Templates for {player}:"),
    ("templates-line", "&f{template}&7: {reason}, next: {step}"),
    ("unknown-template", "&cThere's no template {template}."),
    ("step-warn", "warning"),
    ("step-kick", "kick"),
    ("step-mute", "mute {time}"),
    ("step-ban", "ban {time}"),
    ("menu-title", "Punish {player}"),
    ("menu-template", "&e{template}"),
    ("menu-reason", "&7Reason: &f{reason}"),
    ("menu-offences", "&7Past offences: &f{count}"),
    ("menu-next", "&7Next: &c{step}"),
    ("menu-click", "&eClick to punish"),
    ("menu-previous-page", "&fPrevious page · {page}"),
    ("menu-next-page", "&fNext page · {page}"),
    ("menu-close", "&fBack to Game"),
    (
        "imported",
        "Imported {mutes} mute(s) and {bans} temporary ban(s) from before the mod.",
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
            lines: DEFAULT_MESSAGES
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

    /// The line `key` with its `{name}`s filled in. `&` colour codes stay for `text.rs`.
    pub fn get(&self, key: &str, args: &[(&str, &str)]) -> String {
        let template = self.lines.get(key).map_or(key, String::as_str);
        // One pass over the template, so a value that itself reads `{id}` is never filled in.
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let tail = &rest[open..];
            let filled = tail.find('}').and_then(|close| {
                let name = &tail[1..close];
                args.iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, value)| (close, *value))
            });
            match filled {
                Some((close, value)) => {
                    out.push_str(value);
                    rest = &tail[close + 1..];
                }
                None => {
                    out.push('{');
                    rest = &tail[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_filled_in_once_and_never_read_as_a_placeholder() {
        let messages = Messages::parse("ban-screen = \"{reason} / {id}\"").unwrap();
        // A reason that reads `{id}` stays as written; an unknown `{x}` stays too.
        assert_eq!(
            messages.get("ban-screen", &[("reason", "{id} {x}"), ("id", "#5")]),
            "{id} {x} / #5"
        );
    }
}
