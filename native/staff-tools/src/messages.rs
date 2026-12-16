//! Every line a player reads, in English, with `&` colour codes and `{name}` placeholders.
//! `config/staff_tools/messages.toml` replaces any of them.

use std::collections::BTreeMap;

use mod_api::Text;

const DEFAULTS: &[(&str, &str)] = &[
    ("no-permission", "&cYou don't have permission to do that."),
    ("needs-player", "&cOnly a player can do this."),
    (
        "unknown-player",
        "&cNo player named {player} has played here.",
    ),
    ("not-self", "&cYou can't do that to yourself."),
    (
        "rank",
        "&cYou can't act on {player}: their rank isn't below yours.",
    ),
    // Vanish.
    (
        "vanish-on",
        "&bYou vanished: other players can't see you, in the Tab list or the world; staff still can.",
    ),
    ("vanish-off", "&bYou are visible again."),
    ("vanish-staff-on", "&7[Staff] {player} vanished."),
    ("vanish-staff-off", "&7[Staff] {player} is visible again."),
    ("vanish-subtitle", "&bVanished: only staff see you"),
    ("vanish-list", "&7Vanished: &f{players}"),
    ("vanish-none", "&7Nobody is vanished."),
    (
        "vanish-broken",
        "&c/vanish is off: vanish.json can't be read (see the server log).",
    ),
    // Invsee.
    ("invsee-own", "&cThat is your own inventory."),
    (
        "invsee-staff-mode",
        "&c{player} is in staff mode: their real inventory is saved away.",
    ),
    (
        "invsee-failed",
        "&cCan't open {player}'s inventory: {error}.",
    ),
    ("invsee-nothing-moved", "&cNothing moved: {error}."),
    ("invsee-title", "{player}'s inventory"),
    ("endersee-title", "{player}'s ender chest"),
    ("invsee-close", "&cClose"),
    ("invsee-offhand", "&7Off hand →"),
    (
        "invsee-info-online",
        "&e{player} (online): click theirs to take, yours to give",
    ),
    (
        "invsee-info-offline",
        "&e{player} (offline, their saved file): click theirs to take, yours to give",
    ),
    (
        "invsee-info-busy",
        "&c{player}: {error} (nothing moves now)",
    ),
    ("invsee-summary", "&7[Staff] {line}"),
    // Invrestore.
    (
        "invrestore-none",
        "&7No death snapshots saved for {player}.",
    ),
    (
        "invrestore-list-header",
        "&6Death snapshots for {player}, newest first ({count} saved):",
    ),
    (
        "invrestore-list-row",
        "&e#{index} &7{time} UTC ({ago} ago) &f{items} items, lvl {xp}{cause}{status} &bat {where} &7(click)",
    ),
    (
        "invrestore-not-found",
        "&cNo death snapshot #{index} saved for {player}.",
    ),
    (
        "invrestore-offline",
        "&c{player} must be online to restore their inventory and XP.",
    ),
    (
        "invrestore-dead",
        "&c{player} is currently dead: wait until they respawn to restore their inventory.",
    ),
    (
        "invrestore-staff-mode",
        "&c{player} is in staff mode: their real inventory is saved away.",
    ),
    (
        "invrestore-not-empty",
        "&c{player}'s inventory isn't empty ({count} stack(s)). Have them empty it or run /invrestore {player} {index} force to replace it.",
    ),
    (
        "invrestore-already-restored",
        "&cDeath #{index} for {player} was already restored by {staff}. Run /invrestore {player} {index} force to restore it again.",
    ),
    (
        "invrestore-queued",
        "&7Queued restore of {player}'s death #{index} on their region...",
    ),
    (
        "invrestore-replaced",
        "&eYour queued restore for {player} was replaced by {staff}.",
    ),
    (
        "invrestore-purged",
        "&cRestore for {player} was cancelled because their death history was purged.",
    ),
    (
        "invrestore-timeout",
        "&cRestore for {player} timed out: they may have disconnected.",
    ),
    (
        "invrestore-done",
        "&aRestored {player}'s death #{index} ({items} stack(s), lvl {xp}) &7from &b{where} &7(click).",
    ),
    (
        "invrestore-skipped",
        "&eNote: {count} slot(s) could not be restored and were left unchanged.",
    ),
    (
        "invrestore-player",
        "&aYour inventory and XP were restored by {staff}.",
    ),
    (
        "invrestore-player-partial",
        "&eYour inventory and XP were partially restored by {staff} ({count} slot(s) could not be restored).",
    ),
    (
        "invrestore-staff",
        "&7[Staff] {staff} restored {player}'s death #{index} ({items} stack(s), lvl {xp}).",
    ),
    (
        "invrestore-xp-failed",
        "&cRestored {player}'s inventory, but XP could not be restored and rollback failed ({error}).",
    ),
    ("invrestore-failed", "&cRestore failed: {error}."),
    // Reports.
    ("report-off", "&c/report is turned off on this server."),
    ("report-reason", "&cSay why: /report <player> <reason>"),
    ("report-self", "&cYou can't report yourself."),
    ("report-wait", "&cWait {time} before your next report."),
    (
        "report-busy",
        "&cThe server has had many reports lately: try again in {time}.",
    ),
    (
        "report-sent",
        "&aThanks, your report on {player} was sent to the staff.",
    ),
    (
        "report-no-staff",
        "&7No staff member is on right now: they will read it when they are.",
    ),
    (
        "report-failed",
        "&cYour report couldn't be saved: please tell a staff member.",
    ),
    ("report-alert", "&6[Report] &f{line}"),
    ("report-line", "{by} reported {player}: {reason}{at}"),
    ("reports-none", "&7No reports."),
    (
        "reports-header",
        "&6Reports, newest first (page {page} of {pages}):",
    ),
    ("reports-row", "&7{time} &f{line}"),
    (
        "reports-day",
        "&6{count} player report(s) in the last 24 hours: /reports",
    ),
    ("reports-menu-title", "Reports ({page}/{pages})"),
    ("reports-menu-name", "&e{by} &7→ &c{player}"),
    ("reports-menu-time", "&7{time} UTC"),
    ("reports-menu-reason", "&f{reason}"),
    ("reports-menu-at", "&8{at}"),
    ("menu-previous", "&ePrevious page"),
    ("menu-next", "&eNext page"),
    ("menu-close", "&cClose"),
    // Last positions.
    (
        "lastpos-online",
        "&f{player} is on now: &b{where} &7(click)",
    ),
    (
        "lastpos-left",
        "&f{player} last left {time} UTC ({ago} ago) at &b{where} &7(click)",
    ),
    ("lastpos-none", "&7No logoff of {player} kept yet."),
    (
        "lastpos-broken",
        "&cLast positions are off: last_positions.json can't be read (see the server log).",
    ),
    // Freeze.
    ("freeze-done", "&b{player} is frozen."),
    ("freeze-already", "&c{player} is already frozen."),
    ("freeze-not", "&c{player} isn't frozen."),
    ("freeze-list", "&7Frozen: &f{players}"),
    ("freeze-none", "&7Nobody is frozen."),
    ("unfreeze-done", "&b{player} is no longer frozen."),
    ("freeze-failed", "&cThe freeze couldn't be saved: {error}"),
    (
        "freeze-broken",
        "&c/freeze is off: frozen.json can't be read (see the server log).",
    ),
    (
        "frozen-you",
        "&cYou are frozen by staff. Leaving doesn't lift it.",
    ),
    ("frozen-bar", "&cFrozen by staff"),
    (
        "frozen-command",
        "&cYou are frozen: you can't use that command.",
    ),
    ("unfrozen-you", "&aYou are no longer frozen."),
    ("freeze-staff", "&7[Staff] {staff} froze {player}."),
    ("unfreeze-staff", "&7[Staff] {staff} unfroze {player}."),
    ("frozen-left", "&c[Staff] {player} left while frozen."),
    (
        "frozen-joined",
        "&e[Staff] {player} joined and is still frozen.",
    ),
    // Staff chat and social spy.
    ("chat-format", "&3[Staff] &b{player}&7: &f{message}"),
    (
        "chat-on",
        "&aStaff chat on: what you say goes to the staff only.",
    ),
    ("chat-off", "&eStaff chat off."),
    (
        "chat-lost",
        "&cStaff chat is off now, and your message wasn't sent.",
    ),
    ("spy-format", "&8[Spy] &7{from} → {to}: {message}"),
    ("spy-on", "&aSocial spy on."),
    ("spy-off", "&eSocial spy off."),
    // Staff mode.
    (
        "mode-on",
        "&aStaff mode on. Your inventory is saved, and you can fly.",
    ),
    ("peek-title", "Container (silent view)"),
    ("mode-off", "&eStaff mode off. Your inventory is back."),
    (
        "mode-restored",
        "&aYour inventory from before staff mode is back.",
    ),
    ("mode-failed", "&cStaff mode: {error}. Nothing changed."),
    ("kit-vanish", "&bVanish"),
    ("kit-vanish-lore", "&7Right-click to vanish or appear"),
    ("kit-freeze", "&9Freeze"),
    (
        "kit-freeze-lore",
        "&7Right-click a player to freeze or unfreeze them",
    ),
    ("kit-invsee", "&6Inventory"),
    (
        "kit-invsee-lore",
        "&7Right-click a player to see their inventory",
    ),
    ("kit-teleport", "&dRandom teleport"),
    (
        "kit-teleport-lore",
        "&7Right-click to go to a random player",
    ),
    ("teleport-nobody", "&7There's nobody else to go to."),
    ("teleport-done", "&7Teleported to {player}."),
    // Staff log and purge.
    ("log-none", "&7Nothing in the staff log."),
    (
        "log-header",
        "&6Staff log, newest first (page {page} of {pages}):",
    ),
    (
        "log-row",
        "&7{time} &f{staff} &b{action} &f{target} &7{detail}",
    ),
    ("log-failed", "&cThe staff log can't be written: {error}"),
    (
        "purge-own",
        "&aStaff tools: removed {count} entries about {player}.",
    ),
    ("purge-ran", "&a/{command}: done. &7{output}"),
    ("purge-error", "&c/{command} failed: {output}"),
    ("purge-failed", "&cStaff tools' own purge failed: {error}"),
];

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

    fn template<'a>(&'a self, key: &'a str) -> &'a str {
        self.lines.get(key).map_or(key, String::as_str)
    }

    /// The chat line `key` with its placeholders filled in. Values are text, never colour codes.
    pub fn text(&self, key: &str, args: &[(&str, &str)]) -> Text {
        crate::text::line(self.template(key), args)
    }

    /// The same without colours, for the console, the log and menu titles.
    pub fn plain(&self, key: &str, args: &[(&str, &str)]) -> String {
        crate::text::plain(self.template(key), args)
    }
}
