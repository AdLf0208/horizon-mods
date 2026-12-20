//! `config/blocklog/config.toml` and `config/blocklog/messages.toml`: what is logged, how long it is
//! kept, and every line a player reads.

use std::collections::BTreeMap;

use serde::Deserialize;

/// The command roots logged without their arguments: passwords go through them.
pub const DEFAULT_SKIP_COMMANDS: [&str; 5] = ["login", "register", "l", "reg", "changepassword"];

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    /// Days a row is kept; 0 keeps everything (CoreProtect's default). 30 by default: a busy
    /// server writes hundreds of megabytes a day.
    pub retention_days: u32,
    /// Command roots logged without arguments.
    pub skip_commands: Vec<String>,
    pub log_blocks: bool,
    pub log_containers: bool,
    pub log_clicks: bool,
    pub log_kills: bool,
    pub log_entities: bool,
    pub log_chat: bool,
    pub log_commands: bool,
    pub log_sessions: bool,
    /// Sign text as players write it.
    pub log_signs: bool,
    /// Items players drop and pick up.
    pub log_items: bool,
    /// Fires and TNT players light.
    pub log_ignitions: bool,
    /// What players swap with `/trade`.
    pub log_trades: bool,
    /// Players' deaths.
    pub log_deaths: bool,
    /// Teleports, portals and changes of world, respawns and spawn points.
    pub log_movement: bool,
    /// Block changes that aren't a player's, by cause (`#creeper`, `#fire`, `#water`...).
    pub log_explosions: bool,
    pub log_fire: bool,
    pub log_fluids: bool,
    pub log_pistons: bool,
    /// Mobs changing blocks: endermen, ravagers, withers, sheep, villagers farming.
    pub log_mob_changes: bool,
    /// Leaves decaying, trees and crops growing, ice melting, grass and vines spreading.
    pub log_natural: bool,
    /// Falling blocks (sand, gravel) landing: `#falling_block`. Off when this or `log-mob-changes`
    /// is off, so a configuration written before this key logs as it did.
    pub log_falling_blocks: bool,
    /// Block changes the engine names no cause for (`#unknown`). On new terrain these are most of
    /// the log (water turning into bubble columns, plants placed as chunks generate); without
    /// them such changes can't be looked up or rolled back.
    pub log_unknown: bool,
    /// `/setblock`, `/fill`, `/clone`, functions and command blocks.
    pub log_command_changes: bool,
    /// Other mods' writes (`#<mod id>`).
    pub log_mod_changes: bool,
    /// The radius a player's rollback or restore uses without `r:` or `u:`.
    pub default_radius: i32,
    /// The largest `r:<blocks>` a rollback or restore takes; 0 for no limit. A player's `r:#global`
    /// and `r:#<world>` count as larger than any limit; the console's are always taken.
    pub max_radius: i32,
    /// The most log rows one rollback or restore takes without `#confirm`; 0 for no limit.
    pub max_rollback_rows: usize,
    /// Results per page of a lookup and of an inspection.
    pub lines_per_page: u32,
    /// The most records the writer puts in one transaction.
    pub batch_size: usize,
    /// How long the writer gathers records before it writes them, in milliseconds.
    pub flush_ms: u64,
    /// Time a rollback may spend each tick, in microseconds: it writes batches of chunks until
    /// this is spent (at least one batch a tick), and the rest waits for the next tick.
    pub tick_budget_us: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            retention_days: 30,
            skip_commands: DEFAULT_SKIP_COMMANDS.map(str::to_owned).to_vec(),
            log_blocks: true,
            log_containers: true,
            log_clicks: true,
            log_kills: true,
            log_entities: true,
            log_chat: true,
            log_commands: true,
            log_sessions: true,
            log_signs: true,
            log_items: true,
            log_ignitions: true,
            log_trades: true,
            log_deaths: true,
            log_movement: true,
            log_explosions: true,
            log_fire: true,
            log_fluids: true,
            log_pistons: true,
            log_mob_changes: true,
            log_natural: true,
            log_falling_blocks: true,
            log_unknown: true,
            log_command_changes: true,
            log_mod_changes: true,
            default_radius: 10,
            max_radius: 100,
            max_rollback_rows: 100_000,
            lines_per_page: 7,
            batch_size: 1000,
            flush_ms: 500,
            tick_budget_us: 5000,
        }
    }
}

impl Config {
    pub fn parse(source: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(source).map_err(|e| e.to_string())?;
        if config.lines_per_page == 0 || config.lines_per_page > 45 {
            return Err("lines-per-page: expected 1 to 45".into());
        }
        if config.batch_size == 0 {
            return Err("batch-size: expected at least 1".into());
        }
        if config.default_radius < 0 || config.max_radius < 0 {
            return Err("default-radius and max-radius: expected 0 or more".into());
        }
        Ok(config)
    }

    /// Whether changes of this kind of cause are logged.
    pub fn logs(&self, kind: crate::causes::Kind) -> bool {
        use crate::causes::Kind;
        match kind {
            Kind::Player => self.log_blocks,
            Kind::Unknown => self.log_blocks && self.log_unknown,
            Kind::Explosion => self.log_explosions,
            Kind::Fire => self.log_fire,
            Kind::Fluid => self.log_fluids,
            Kind::Piston => self.log_pistons,
            Kind::Entity => self.log_mob_changes,
            Kind::Natural => self.log_natural,
            Kind::Command => self.log_command_changes,
            Kind::Mod => self.log_mod_changes,
            // Under `log-mob-changes` before this key, which still turns them off with it.
            Kind::FallingBlock => self.log_mob_changes && self.log_falling_blocks,
        }
    }

    /// What the log keeps of a command a player typed (no slash): the whole line, or only its root
    /// when that root is in `skip-commands`.
    pub fn command_text<'a>(&self, line: &'a str) -> &'a str {
        let line = line.trim_start_matches('/');
        let root = line.split_whitespace().next().unwrap_or("");
        // `/minecraft:login` is still `login`.
        let bare = root.rsplit(':').next().unwrap_or(root);
        if self
            .skip_commands
            .iter()
            .any(|skip| skip.eq_ignore_ascii_case(bare))
        {
            root
        } else {
            line
        }
    }
}

/// Every line players and staff read, with `{name}` placeholders. `messages.toml` replaces any of them.
const DEFAULT_MESSAGES: &[(&str, &str)] = &[
    ("prefix", "&3Block Log &7| "),
    ("no-permission", "&cYou don't have permission to do that."),
    ("needs-player", "&cOnly a player can do this."),
    (
        "help",
        "&6Block Log Commands\n&e/co inspect &7· click blocks to see their history\n&e/co lookup u:<player> t:<time> r:<radius> a:<action> b:<blocks> e:<exclude> &7· search the log\n&e/co lookup <page> &7· another page of the last lookup\n&e/co menu [page] &7· the last lookup as a chest menu\n&e/co rollback u:<player> t:<time> r:<radius> a:<action> b:<blocks> e:<exclude> [#preview] [#confirm] [#items] &7· undo changes\n&e/co restore <same parameters> &7· redo what a rollback undid\n&e/co apply &7/ &e/co cancel &7· apply or cancel a preview\n&e/co undo &7· revert your last rollback or restore\n&e/co purge t:<time> u:<player> &7· delete what is older, or a player's rows",
    ),
    (
        "inspect-on",
        "&aInspector enabled. &7Click a block to see its history.",
    ),
    ("inspect-off", "&cInspector disabled."),
    (
        "inspect-header",
        "&f----- &3Block Log &7({x} {y} {z}) &f-----",
    ),
    (
        "lookup-header",
        "&f----- &3Block Log Lookup Results &f-----",
    ),
    ("lookup-searching", "&7Searching the log..."),
    ("lookup-none", "&7No results found."),
    (
        "lookup-no-last",
        "&cNo lookup to page through yet. Run /co lookup first.",
    ),
    (
        "lookup-page",
        "&7Page {page}/{pages}, {total} results. &f/co lookup {next} &7for the next page.",
    ),
    (
        "lookup-last-page",
        "&7Page {page}/{pages}, {total} results.",
    ),
    (
        "lookup-needs-player",
        "&cA radius needs a player; from the console use r:#<world> or r:#global.",
    ),
    (
        "lookup-chat-needs-permission",
        "&cYou don't have permission to look up chat, commands or sessions.",
    ),
    (
        "line-change",
        "&7{ago} &f- &3{user} &f{verb} &3{amount}{material}&f. &7({x} {y} {z}{world})",
    ),
    (
        "line-text",
        "&7{ago} &f- &3{user}&f {verb} &7({x} {y} {z}{world})",
    ),
    ("line-chat", "&7{ago} &f- &3{user}&f: {message}"),
    ("line-command", "&7{ago} &f- &3{user}&f ran &7/{message}"),
    (
        "line-event",
        "&7{ago} &f- &3{user} &f{verb} &7{message} &7({x} {y} {z}{world})",
    ),
    (
        "line-sign",
        "&7{ago} &f- &3{user}&f {verb} &7\"{message}\" &7({x} {y} {z}{world})",
    ),
    ("rolled-back", " &8(rolled back)"),
    ("ago", "{time} ago"),
    ("verb-break", "broke"),
    ("verb-place", "placed"),
    ("verb-click", "clicked"),
    ("verb-remove", "removed"),
    ("verb-add", "added"),
    ("verb-kill", "killed"),
    ("verb-chat", "said"),
    ("verb-command", "ran"),
    ("verb-login", "logged in"),
    ("verb-logout", "logged out"),
    ("verb-sign", "wrote"),
    ("verb-drop", "dropped"),
    ("verb-pickup", "picked up"),
    ("verb-ignite", "lit"),
    ("verb-trade", "traded"),
    ("verb-death", "died"),
    ("verb-teleport", "teleported"),
    ("verb-respawn", "respawned"),
    (
        "bad-action",
        "&cUnknown action \"{word}\". Use block, +block, -block, container, +container, -container, click, kill, chat, command, session or sign.",
    ),
    (
        "bad-radius",
        "&cBad radius \"{word}\". Use r:<blocks>, r:#<world> or r:#global.",
    ),
    (
        "bad-time",
        "&cBad time \"{word}\". Use t:<number><w|d|h|m|s>, like t:2d5h.",
    ),
    ("bad-page", "&cBad page \"{word}\"."),
    (
        "bad-parameter",
        "&cUnknown parameter \"{word}\". See /co help.",
    ),
    ("unknown-user", "&cNo one named \"{user}\" is in the log."),
    (
        "database-error",
        "&cThe block log could not be read: {error}",
    ),
    ("not-running", "&cThe block log isn't running: {error}"),
    (
        "purge-needs-time",
        "&cGive an age or a player: /co purge t:<time> (at least a day) or u:<player>.",
    ),
    (
        "purge-too-recent",
        "&cA purge must keep at least the last day.",
    ),
    ("purge-started", "&7Purging the log ({time})..."),
    ("purge-done", "&aPurge done: {rows} rows deleted."),
    ("purge-failed", "&cPurge failed: {error}"),
    ("rollback-searching", "&7Searching the log..."),
    (
        "rollback-needs-time",
        "&cGive a time: /co {command} t:<time>, like t:2h.",
    ),
    (
        "radius-too-big",
        "&cThe radius can be at most {max}. r:#global and r:#<world> are for the console.",
    ),
    (
        "rollback-too-many",
        "&cThat is {rows} log rows, more than the {max} one rollback takes without confirmation. Narrow it, or add #confirm.",
    ),
    (
        "rollback-busy",
        "&cA rollback or restore is already running. Wait for it to finish.",
    ),
    (
        "items-needs-permission",
        "&cYou don't have permission to move items in a rollback (#items).",
    ),
    (
        "rollback-withheld",
        "&e{count} item stacks or container changes left out: without #items a rollback writes no items, as the ones it would put back may already be in someone's inventory.",
    ),
    ("rollback-none", "&7Nothing to roll back."),
    ("restore-none", "&7Nothing to restore."),
    (
        "rollback-started",
        "&7Rolling back {rows} changes: {blocks} blocks, {items} item stacks, {entities} entities...",
    ),
    (
        "restore-started",
        "&7Restoring {rows} changes: {blocks} blocks, {items} item stacks, {entities} entities...",
    ),
    (
        "rollback-done",
        "&aRollback done: {blocks} blocks, {items} items and {entities} entities in {seconds}s.{skipped}",
    ),
    (
        "restore-done",
        "&aRestore done: {blocks} blocks, {items} items and {entities} entities in {seconds}s.{skipped}",
    ),
    (
        "rollback-skipped",
        " &e{count} left out: a block that holds items now, a container no longer there or too full or too empty, a chunk that didn't load, or a state, item or entity the server doesn't know.",
    ),
    (
        "preview-shown",
        "&7Previewing {blocks} block changes, shown to you only. &f/co apply &7to apply it, &f/co cancel &7to cancel it.",
    ),
    (
        "preview-needs-player",
        "&cOnly a player in the game can preview.",
    ),
    ("preview-none", "&cThere is no preview to apply or cancel."),
    ("preview-cancelled", "&7Preview cancelled."),
    (
        "undo-none",
        "&cThere is no rollback or restore of yours to undo.",
    ),
    ("menu-title", "Block Log {page}/{pages}"),
    ("menu-previous", "&fPrevious page · {page}"),
    ("menu-next", "&fNext page · {page}"),
    ("menu-close", "&fBack to Game"),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipped_commands_keep_only_their_root() {
        let config = Config::default();
        assert_eq!(config.command_text("login hunter2"), "login");
        assert_eq!(config.command_text("/REGISTER a a"), "REGISTER");
        assert_eq!(config.command_text("minecraft:l secret"), "minecraft:l");
        assert_eq!(
            config.command_text("msg Alex meet at spawn"),
            "msg Alex meet at spawn"
        );
    }

    #[test]
    fn config_reads_kebab_keys_and_refuses_bad_values() {
        let config = Config::parse("retention-days = 30\nskip-commands = [\"auth\"]").unwrap();
        assert_eq!(config.retention_days, 30);
        assert_eq!(config.command_text("auth pw"), "auth");
        assert_eq!(config.command_text("login pw"), "login pw");
        assert!(Config::parse("lines-per-page = 0").is_err());
        assert!(Config::parse("retention = 3").is_err());
    }

    #[test]
    fn uncaused_and_falling_block_changes_have_their_own_keys() {
        use crate::causes::describe;
        use mod_api::BlockChangeCause;
        let kind = |cause: BlockChangeCause| {
            describe(&cause, "minecraft:water", "minecraft:sand")
                .unwrap()
                .0
        };
        let unknown = kind(BlockChangeCause::Unknown);
        let player = kind(BlockChangeCause::Player { uuid: 7 });
        let falling = kind(BlockChangeCause::Entity {
            kind: "minecraft:falling_block".into(),
            uuid: 1,
        });
        let enderman = kind(BlockChangeCause::Entity {
            kind: "minecraft:enderman".into(),
            uuid: 2,
        });
        let on = Config::default();
        assert!(on.logs(unknown) && on.logs(player) && on.logs(falling));
        let off = Config::parse("log-unknown = false\nlog-falling-blocks = false").unwrap();
        assert!(!off.logs(unknown));
        assert!(!off.logs(falling));
        assert!(off.logs(player), "a player's change is kept");
        assert!(off.logs(enderman), "other mobs stay under log-mob-changes");
        let no_mobs = Config::parse("log-mob-changes = false").unwrap();
        assert!(
            !no_mobs.logs(falling),
            "an older config without mob changes stays as it was"
        );
    }

    #[test]
    fn messages_override_by_key() {
        let messages = Messages::parse("inspect-on = \"Inspecting, {user}\"").unwrap();
        assert_eq!(
            messages.get("inspect-on", &[("user", "Alex")]),
            "Inspecting, Alex"
        );
        assert_eq!(messages.get("inspect-off", &[]), "&cInspector disabled.");
        assert!(Messages::parse("inspect-of = \"x\"").is_err());
    }
}
