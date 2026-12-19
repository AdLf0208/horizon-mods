//! `config/punishments/punishments.toml`: the ban screen's appeal text, what a mute blocks, the
//! public broadcast, and the `/punish` templates with their ladders. Written with the defaults
//! at the first start.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::duration;
use crate::model::{Step, StepKind};

pub const DEFAULT: &str = r#"# Punishments: settings, and the templates /punish offers.

# The last lines of the ban screen.
appeal = "Appeal on Discord with /appeal, or at playhorizon.dev/hub/appeal"

# Commands a muted player can't use (the first word, or the first words, without the slash).
muted-commands = ["msg", "tell", "w", "me", "teammsg", "tm", "say", "pc", "tc", "team chat"]

# Whether a punishment is announced to every player. Staff holding punishments.notify always
# see it, with its ID; -s keeps it among them.
broadcast = true

# Each template is a ladder: a player's first punishment from it takes the first step, the
# second the next one, and so on; past the end, the last step again. A step is a warn, mute,
# kick or ban, with a duration (10m, 1h, 1d, 2w, 1mo...) or none for good.
[templates.spam]
reason = "Spam"
icon = "minecraft:paper"
ladder = [
    { type = "mute", duration = "10m" },
    { type = "mute", duration = "1h" },
    { type = "mute", duration = "1d" },
    { type = "mute", duration = "7d" },
]

[templates.language]
reason = "Inappropriate language"
icon = "minecraft:writable_book"
ladder = [
    { type = "warn" },
    { type = "mute", duration = "1h" },
    { type = "mute", duration = "1d" },
    { type = "ban", duration = "3d" },
]

[templates.advertising]
reason = "Advertising"
icon = "minecraft:oak_sign"
ladder = [
    { type = "mute", duration = "1h" },
    { type = "ban", duration = "1d" },
    { type = "ban" },
]

[templates.griefing]
reason = "Griefing"
icon = "minecraft:tnt"
ladder = [
    { type = "ban", duration = "3d" },
    { type = "ban", duration = "14d" },
    { type = "ban" },
]

[templates.cheating]
reason = "Cheating"
icon = "minecraft:diamond_sword"
ladder = [
    { type = "ban", duration = "30d" },
    { type = "ban" },
]
"#;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    #[serde(default = "appeal")]
    pub appeal: String,
    #[serde(default = "muted_commands")]
    pub muted_commands: Vec<String>,
    #[serde(default = "yes")]
    pub broadcast: bool,
    #[serde(default)]
    pub templates: BTreeMap<String, Template>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub reason: String,
    #[serde(default = "icon")]
    pub icon: String,
    pub ladder: Vec<Step>,
}

fn appeal() -> String {
    "Appeal on Discord with /appeal, or at playhorizon.dev/hub/appeal".to_owned()
}

fn muted_commands() -> Vec<String> {
    [
        "msg",
        "tell",
        "w",
        "me",
        "teammsg",
        "tm",
        "say",
        "pc",
        "tc",
        "team chat",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn yes() -> bool {
    true
}

fn icon() -> String {
    "minecraft:paper".to_owned()
}

impl Default for Config {
    fn default() -> Self {
        Self::parse(DEFAULT).expect("the default config parses")
    }
}

impl Config {
    /// Reads the file; a template with an empty ladder, a bad duration or a duration on a warn or
    /// kick is refused, naming it.
    pub fn parse(source: &str) -> Result<Self, String> {
        let config: Config = toml::from_str(source).map_err(|e| e.to_string())?;
        for (name, template) in &config.templates {
            if template.ladder.is_empty() {
                return Err(format!("templates.{name}: the ladder is empty"));
            }
            for step in &template.ladder {
                match (&step.duration, step.kind) {
                    (Some(_), StepKind::Warn | StepKind::Kick) => {
                        return Err(format!(
                            "templates.{name}: a {} has no duration",
                            step.kind.kind().name()
                        ));
                    }
                    (Some(d), _) if duration::parse(d).is_none() => {
                        return Err(format!("templates.{name}: {d} isn't a duration"));
                    }
                    _ => {}
                }
            }
        }
        Ok(config)
    }

    /// Whether a muted player may not run `command`: an entry is its first word (a `minecraft:`
    /// prefix dropped), or its first words (`team chat`).
    pub fn blocks(&self, command: &str) -> bool {
        let mut words = command.split_whitespace();
        let root = words.next().unwrap_or_default();
        let root = root.strip_prefix("minecraft:").unwrap_or(root);
        let words: Vec<&str> = std::iter::once(root).chain(words).collect();
        self.muted_commands.iter().any(|c| {
            let entry: Vec<&str> = c.split_whitespace().collect();
            !entry.is_empty()
                && entry.len() <= words.len()
                && entry
                    .iter()
                    .zip(&words)
                    .all(|(e, w)| e.eq_ignore_ascii_case(w))
        })
    }
}

/// A step's duration: None for good.
pub fn step_millis(step: &Step) -> Option<i64> {
    step.duration
        .as_deref()
        .and_then(duration::parse)
        .and_then(duration::Duration::millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_muted_player_is_stopped_from_the_listed_commands_only() {
        let config = Config::default();
        assert!(config.blocks("msg Bob hi"));
        assert!(config.blocks("minecraft:tell Bob hi"));
        assert!(config.blocks("ME waves"));
        assert!(!config.blocks("home"));
        assert!(!config.blocks("msgx"));
        assert!(config.blocks("team chat meet at base"));
        assert!(config.blocks("tc meet at base"));
        assert!(
            !config.blocks("team invite Bob"),
            "only team chat, not the rest of /team"
        );
        assert!(Config::parse("[templates.x]\nreason = \"x\"\nladder = []").is_err());
        assert!(
            Config::parse(
                "[templates.x]\nreason = \"x\"\nladder = [{ type = \"warn\", duration = \"1h\" }]"
            )
            .is_err()
        );
    }
}
