//! What the mod stores: roles and tracks (`permissions.toml`), and each player's own roles, nodes
//! and values (`users/<uuid>.json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A node on a role or a player: granted, or negated (`-node`), until `expires` (Unix seconds) if
/// it is temporary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "GrantForm", into = "GrantForm")]
pub struct Grant {
    pub node: String,
    pub value: bool,
    pub expires: Option<u64>,
}

impl Grant {
    pub fn new(node: &str, value: bool, expires: Option<u64>) -> Self {
        Self {
            node: node.to_owned(),
            value,
            expires,
        }
    }

    /// `node` granted, or `-node` negated.
    #[cfg(test)]
    pub fn from_written(written: &str) -> Self {
        GrantForm::Plain(written.to_owned()).into()
    }

    /// Whether it still counts at `now`.
    pub fn live(&self, now: u64) -> bool {
        self.expires.is_none_or(|t| t > now)
    }

    /// The node as written: `node` or `-node`.
    pub fn written(&self) -> String {
        if self.value {
            self.node.clone()
        } else {
            format!("-{}", self.node)
        }
    }
}

/// A grant in a file: `"node"`, `"-node"`, or `{ node = "-node", expires = 1767225600 }`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum GrantForm {
    Plain(String),
    Timed { node: String, expires: u64 },
}

impl From<GrantForm> for Grant {
    fn from(form: GrantForm) -> Self {
        let (written, expires) = match form {
            GrantForm::Plain(node) => (node, None),
            GrantForm::Timed { node, expires } => (node, Some(expires)),
        };
        match written.strip_prefix('-') {
            Some(node) => Grant::new(node, false, expires),
            None => Grant::new(&written, true, expires),
        }
    }
}

impl From<Grant> for GrantForm {
    fn from(grant: Grant) -> Self {
        let node = grant.written();
        match grant.expires {
            Some(expires) => GrantForm::Timed { node, expires },
            None => GrantForm::Plain(node),
        }
    }
}

/// A value for a non-Boolean node (`permissions.weight` aside): a number or a text, as written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MetaValue {
    Integer(i64),
    Text(String),
}

impl MetaValue {
    /// A value typed in a command: a whole number is a number.
    pub fn parse(written: &str) -> Self {
        written
            .parse()
            .map_or_else(|_| Self::Text(written.to_owned()), Self::Integer)
    }

    pub fn shown(&self) -> String {
        match self {
            Self::Integer(v) => v.to_string(),
            Self::Text(t) => t.clone(),
        }
    }
}

/// A role: its weight (rank), the roles it inherits, its nodes and values.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Role {
    pub weight: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parents: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<Grant>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, MetaValue>,
}

/// A ladder of roles for promote and demote, lowest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Track {
    pub roles: Vec<String>,
}

/// `permissions.toml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub roles: BTreeMap<String, Role>,
    pub tracks: BTreeMap<String, Track>,
}

/// The role everyone holds without being given it, when it exists (LuckPerms' `default` group).
pub const DEFAULT_ROLE: &str = "default";

impl Config {
    pub fn parse(source: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(source).map_err(|e| e.to_string())?;
        for (name, role) in &config.roles {
            if !valid_name(name) {
                return Err(format!(
                    "role \"{name}\": expected a lowercase name of letters, digits, _ and -"
                ));
            }
            for parent in &role.parents {
                if !config.roles.contains_key(parent) {
                    return Err(format!("role \"{name}\": no role \"{parent}\" to inherit"));
                }
            }
        }
        for (name, track) in &config.tracks {
            if let Some(role) = track.roles.iter().find(|r| !config.roles.contains_key(*r)) {
                return Err(format!("track \"{name}\": no role \"{role}\""));
            }
        }
        Ok(config)
    }

    /// The file's text; an error when the roles can't be written, so no file is replaced by a
    /// header alone.
    pub fn write(&self) -> Result<String, String> {
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        Ok(format!("{HEADER}\n{body}"))
    }

    /// The four roles and the `staff` track a server starts with (phase 0's list).
    pub fn defaults() -> Self {
        let role = |weight: i64,
                    parent: Option<&str>,
                    prefix: &str,
                    nodes: &[&str],
                    meta: &[(&str, i64)]| Role {
            weight,
            parents: parent.map(str::to_owned).into_iter().collect(),
            prefix: Some(prefix.to_owned()),
            suffix: None,
            permissions: nodes.iter().map(|n| Grant::new(n, true, None)).collect(),
            meta: meta
                .iter()
                .map(|(k, v)| ((*k).to_owned(), MetaValue::Integer(*v)))
                .collect(),
        };
        let helper = role(
            10,
            None,
            "&a[Helper] ",
            &[
                "staff-tools.chat",
                "staff-tools.reports",
                "staff-tools.vanish.see",
                "punishments.warn",
                "punishments.mute",
                "punishments.unmute",
                "punishments.mutelist",
                "punishments.kick",
                "punishments.history",
                "punishments.notify",
                "blocklog.inspect",
                "blocklog.lookup",
                "chat-guard.bypass",
                "chat-guard.alerts",
            ],
            &[("punishments.max-mute", 3600)],
        );
        let moderator = role(
            20,
            Some("helper"),
            "&9[Mod] ",
            &[
                "punishments.ban",
                "punishments.unban",
                "punishments.banlist",
                "punishments.punish",
                "punishments.silent",
                "staff-tools.vanish",
                "staff-tools.freeze",
                "staff-tools.invsee",
                "staff-tools.endersee",
                "staff-tools.mode",
                "staff-tools.socialspy",
                "staff-tools.lastpos",
                "staff-tools.log",
                "alts.lookup",
                "alts.notify",
                "blocklog.lookup.chat",
                "chat-guard.slowmode",
                "chat-guard.chatlock",
                "chat-guard.clearchat",
            ],
            &[
                ("punishments.max-ban", 604_800),
                ("punishments.max-mute", -1),
            ],
        );
        let admin = role(
            30,
            Some("mod"),
            "&c[Admin] ",
            &[
                "punishments.ban.ip",
                "punishments.unban.ip",
                "alts.ip",
                "blocklog.rollback",
                "blocklog.restore",
                "permissions.view",
                "smp.*",
                "chat-guard.reload",
                "anti-xray.bypass",
            ],
            &[("punishments.max-ban", -1)],
        );
        let owner = role(40, Some("admin"), "&4[Owner] ", &["*"], &[]);
        let roles = [
            ("helper", helper),
            ("mod", moderator),
            ("admin", admin),
            ("owner", owner),
        ]
        .into_iter()
        .map(|(n, r)| (n.to_owned(), r))
        .collect();
        let tracks = [(
            "staff".to_owned(),
            Track {
                roles: ["helper", "mod", "admin", "owner"]
                    .map(str::to_owned)
                    .to_vec(),
            },
        )]
        .into_iter()
        .collect();
        Self { roles, tracks }
    }
}

const HEADER: &str = "# Roles and tracks of the permissions mod. `/perm` edits this file; edit it by hand while the
# server is stopped, or run `/perm reload` after. Nodes: \"node\", \"-node\" (negated), \"smp.*\", \"*\".
# A player has a node when one of their roles grants it OR their operator level meets the node's default.";

/// A role or track name: lowercase ASCII letters, digits, `_` and `-`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 36
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// A role a player holds, until `expires` if it is temporary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Membership {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<u64>,
}

impl Membership {
    pub fn live(&self, now: u64) -> bool {
        self.expires.is_none_or(|t| t > now)
    }
}

/// One player's own file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct User {
    /// The name last seen, for `/perm` lookups and the audit log.
    pub name: String,
    pub roles: Vec<Membership>,
    pub permissions: Vec<Grant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, MetaValue>,
}

impl User {
    /// Whether the file would say nothing.
    pub fn is_empty(&self) -> bool {
        self.roles.is_empty()
            && self.permissions.is_empty()
            && self.prefix.is_none()
            && self.suffix.is_none()
            && self.meta.is_empty()
    }

    /// Drops what has expired at `now`; true when something was.
    pub fn prune(&mut self, now: u64) -> bool {
        let before = self.roles.len() + self.permissions.len();
        self.roles.retain(|m| m.live(now));
        self.permissions.retain(|g| g.live(now));
        before != self.roles.len() + self.permissions.len()
    }

    /// The earliest time something of this player's expires.
    pub fn next_expiry(&self) -> Option<u64> {
        let roles = self.roles.iter().filter_map(|m| m.expires);
        let nodes = self.permissions.iter().filter_map(|g| g.expires);
        roles.chain(nodes).min()
    }
}

/// A UUID as files and logs write it: `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`.
pub fn uuid_string(uuid: u128) -> String {
    let h = format!("{uuid:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

pub fn parse_uuid(text: &str) -> Option<u128> {
    let hex: String = text.chars().filter(|c| *c != '-').collect();
    (hex.len() == 32)
        .then(|| u128::from_str_radix(&hex, 16).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_round_trips() {
        let mut config = Config::defaults();
        let helper = config.roles.get_mut("helper").unwrap();
        helper
            .permissions
            .push(Grant::new("smp.eco", false, Some(1_800_000_000)));
        helper
            .meta
            .insert("smp.title".into(), MetaValue::Text("&eHelper".into()));
        let written = config.write().unwrap();
        assert!(written.contains("\"-smp.eco\""), "{written}");
        assert_eq!(Config::parse(&written).unwrap(), config);

        let user = User {
            name: "Alex".into(),
            roles: vec![Membership {
                role: "mod".into(),
                expires: Some(1_800_000_000),
            }],
            permissions: vec![
                Grant::new("blocklog.purge", true, None),
                Grant::new("smp.eco", false, None),
            ],
            prefix: Some("&d* ".into()),
            suffix: None,
            meta: [("punishments.max-ban".to_owned(), MetaValue::Integer(60))].into(),
        };
        let json = serde_json::to_string(&user).unwrap();
        assert_eq!(serde_json::from_str::<User>(&json).unwrap(), user);
    }

    #[test]
    fn a_config_naming_a_missing_role_is_refused() {
        assert!(Config::parse("[roles.mod]\nparents = [\"helper\"]").is_err());
        assert!(Config::parse("[tracks.staff]\nroles = [\"helper\"]").is_err());
        assert!(Config::parse("[roles.Mod]\nweight = 1").is_err());
    }

    #[test]
    fn uuids_round_trip() {
        let uuid = 0x0123_4567_89ab_cdef_0011_2233_4455_6677_u128;
        assert_eq!(uuid_string(uuid), "01234567-89ab-cdef-0011-223344556677");
        assert_eq!(parse_uuid(&uuid_string(uuid)), Some(uuid));
    }
}
