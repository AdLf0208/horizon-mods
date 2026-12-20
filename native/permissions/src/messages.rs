//! `config/permissions/messages.toml`: every line a player reads, with `&` colour codes and
//! `{name}` placeholders. The file replaces any of them.

use std::collections::BTreeMap;

const DEFAULT_MESSAGES: &[(&str, &str)] = &[
    ("prefix", "&3Permissions &7| "),
    ("name-format", crate::affix::DEFAULT_FORMAT),
    ("no-permission", "&cYou don't have permission to do that."),
    (
        "not-running",
        "&cPermissions runs on dedicated servers only.",
    ),
    (
        "broken-config",
        "&cpermissions.toml didn't load ({error}); fix it and run /perm reload. Nothing is saved until then.",
    ),
    (
        "help",
        "&6Permissions Commands\n&e/perm user <player> info|menu &7· a player's roles and nodes\n&e/perm user <player> parent add|remove <role> &7· give or take a role\n&e/perm user <player> parent addtemp <role> <duration> &7· a role for a while\n&e/perm user <player> promote|demote <track> &7· move along a track\n&e/perm user <player> permission set <node> [true|false] &7· set a player's node\n&e/perm user <player> permission settemp <node> [true|false] <duration> &7· temporary node\n&e/perm user <player> permission unset|check <node> &7· remove or check a node\n&e/perm user <player> meta set|unset|setprefix|setsuffix ... &7· a player's values\n&e/perm role <role> create|delete|info|menu|setweight|parent|permission|meta ... &7· roles\n&e/perm track <track> create|delete|info|append|insert|remove ... &7· tracks\n&e/perm roles &7· &e/perm tracks &7· &e/perm tree [filter] &7· &e/perm log [page] &7· &e/perm info &7· &e/perm reload",
    ),
    ("needs-player", "&cOnly a player can do this."),
    (
        "unknown-player",
        "&cNo player named {player} has played here.",
    ),
    ("unknown-role", "&cThere's no role {role}."),
    ("unknown-track", "&cThere's no track {track}."),
    (
        "bad-node",
        "&c{node} isn't a node name (letters, digits, _ and -, separated by dots; or a.b.*, or *).",
    ),
    ("bad-value", "&cExpected true or false, not {value}."),
    (
        "bad-duration",
        "&c{duration} isn't a duration: write it like 30m, 12h, 7d or 1d12h.",
    ),
    (
        "bad-name",
        "&cRole and track names are lowercase letters, digits, _ and -.",
    ),
    (
        "duration-too-long",
        "&c{duration} is too long: a temporary role or node lasts 100 years at most.",
    ),
    (
        "grant-not-held",
        "&cYou can't grant {node}: you don't have it yourself.",
    ),
    (
        "meta-not-held",
        "&cYou can't set or give typed values ({what}): that needs {node}.",
    ),
    (
        "grant-role-not-held",
        "&cYou can't give {role}: it grants {node} (itself or through a role it inherits), which you don't have yourself.",
    ),
    (
        "broken-user",
        "&c{player}'s file didn't load ({error}); fix it and run /perm reload. Nothing of theirs is changed until then.",
    ),
    ("bad-usage", "&cUsage: {usage}"),
    (
        "rank-player",
        "&cYou can't change {player}: their weight ({weight}) isn't below yours ({own}).",
    ),
    (
        "rank-role",
        "&cYou can't change or give {role}: its weight ({weight}) isn't below yours ({own}).",
    ),
    (
        "rank-weight",
        "&cYou can't set a weight of {weight}: it isn't below yours ({own}).",
    ),
    ("undeclared", "&eNote: no mod has declared {node} yet."),
    ("user-header", "&f----- &3{player} &7({uuid}) &f-----"),
    ("user-roles", "&7Roles: &f{roles}"),
    ("user-nodes", "&7Own nodes: &f{nodes}"),
    ("user-meta", "&7Values: &f{meta}"),
    (
        "user-weight",
        "&7Weight: &f{weight}&7, prefix: &f{prefix}&7, suffix: &f{suffix}",
    ),
    ("user-oplevel", "&7Operator level: &f{level}"),
    ("none", "none"),
    ("set", "&a{target}: {node} set to {value}{until}."),
    ("unset", "&a{target}: {node} removed."),
    ("not-set", "&c{target} has no {node} of their own."),
    ("until", " for {duration}"),
    (
        "check",
        "&7{player} &f{node}&7: &f{value} &7(roles say {roles}; operator level {level})",
    ),
    ("check-value", "&7{player} &f{node}&7: &f{value}"),
    ("check-unknown", "&c{node} isn't declared by any mod."),
    ("parent-added", "&a{target} now inherits {role}{until}."),
    ("parent-removed", "&a{target} no longer inherits {role}."),
    ("parent-already", "&c{target} already has {role}."),
    ("parent-missing", "&c{target} doesn't have {role}."),
    (
        "parent-cycle",
        "&c{role} already inherits {target}: that would be a loop.",
    ),
    (
        "promoted",
        "&a{player} promoted on {track}: {from} -> {to}.",
    ),
    ("demoted", "&a{player} demoted on {track}: {from} -> {to}."),
    ("track-top", "&c{player} is already at the top of {track}."),
    ("track-bottom", "&c{player} isn't on {track}."),
    (
        "track-ambiguous",
        "&c{player} holds more than one role of {track}: {roles}.",
    ),
    ("meta-set", "&a{target}: {key} set to {value}."),
    ("meta-unset", "&a{target}: {key} removed."),
    (
        "cleared",
        "&a{target}'s own roles, nodes and values were removed.",
    ),
    ("role-created", "&aRole {role} created, weight {weight}."),
    ("role-exists", "&cRole {role} already exists."),
    ("role-deleted", "&aRole {role} deleted."),
    ("role-weight", "&aRole {role} now weighs {weight}."),
    (
        "role-header",
        "&f----- &3Role {role} &7(weight {weight}) &f-----",
    ),
    ("role-parents", "&7Inherits: &f{parents}"),
    ("role-nodes", "&7Nodes: &f{nodes}"),
    (
        "role-meta",
        "&7Values: &f{meta}&7, prefix: &f{prefix}&7, suffix: &f{suffix}",
    ),
    ("roles-header", "&f----- &3Roles &f-----"),
    ("roles-line", "&f{role} &7weight {weight}{parents}"),
    ("track-created", "&aTrack {track} created."),
    ("track-exists", "&cTrack {track} already exists."),
    ("track-deleted", "&aTrack {track} deleted."),
    ("track-changed", "&aTrack {track}: {roles}."),
    ("track-has", "&cTrack {track} already has {role}."),
    ("track-lacks", "&cTrack {track} doesn't have {role}."),
    ("tracks-header", "&f----- &3Tracks &f-----"),
    ("tracks-line", "&f{track}&7: {roles}"),
    ("tree-header", "&f----- &3Declared nodes{filter} &f-----"),
    ("tree-line", "&f{node} &7{type}, default {default}"),
    (
        "tree-footer",
        "&7Nodes are listed once the server has asked about them (joins, commands) or a role names them.",
    ),
    (
        "log-header",
        "&f----- &3Permission changes, page {page}/{pages} &f-----",
    ),
    ("log-empty", "&7No changes yet."),
    (
        "info",
        "&7Handler &f{handler}&7: {selected}. &f{roles}&7 roles, &f{tracks}&7 tracks, &f{users}&7 players with their own settings.",
    ),
    ("info-selected", "&aselected"),
    (
        "info-unselected",
        "&cnot selected: set permission-handler=permissions in server.properties",
    ),
    ("reloaded", "&apermissions.toml and messages.toml reloaded."),
    ("reload-failed", "&cpermissions.toml didn't load: {error}"),
    (
        "save-failed",
        "&cNothing was changed: the change couldn't be saved ({error}).",
    ),
    ("menu-empty", "&7No roles or direct permissions"),
    ("menu-user-title", "{player}'s permissions"),
    ("menu-role-title", "Role {role}"),
    ("menu-previous", "&fPrevious page · {page}"),
    ("menu-next", "&fNext page · {page}"),
    ("menu-close", "&fBack to Game"),
    ("menu-role", "&bRole {role}"),
    ("menu-granted", "&a{node}"),
    ("menu-negated", "&c-{node}"),
    ("menu-expires", "&7expires in {duration}"),
    ("menu-inherited", "&7inherited, not changed here"),
    ("menu-toggle", "&7Click: grant / negate"),
    ("menu-remove", "&7Shift-click: remove"),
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
    fn messages_override_by_key() {
        let messages = Messages::parse("unknown-role = \"&cNo {role} here\"").unwrap();
        assert_eq!(
            messages.get("unknown-role", &[("role", "vip")]),
            "&cNo vip here"
        );
        assert!(Messages::parse("unknown-rol = \"x\"").is_err());
    }
}
