//! `config/chat_guard.toml`. Without the file everything is at these defaults.
use serde::Deserialize;

use super::score::Ladder;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: Enabled,
    pub log: LogFile,
    pub words: Words,
    pub names: Names,
    pub rate: Rate,
    pub similar: Similar,
    pub caps: Caps,
    pub flood: Flood,
    pub ads: Ads,
    pub unicode: Unicode,
    pub join: Join,
    pub punish: Punish,
    pub staff: Staff,
    pub commands: Commands,
}

/// A switch that is on when left out.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(transparent)]
pub struct Enabled(pub bool);

impl Default for Enabled {
    fn default() -> Self {
        Self(true)
    }
}

/// The refusal log, relative to the server's folder; empty keeps none.
#[derive(Clone, Debug, Deserialize)]
#[serde(transparent)]
pub struct LogFile(pub String);

impl Default for LogFile {
    fn default() -> Self {
        Self("logs/chat-guard.log".into())
    }
}

/// A section with its own defaults.
macro_rules! section {
    ($(#[$meta:meta])* $name:ident { $($(#[$field_meta:meta])* $field:ident: $type:ty = $default:expr),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name { $($(#[$field_meta])* pub $field: $type,)* }

        impl Default for $name {
            fn default() -> Self {
                Self { $($field: $default,)* }
            }
        }
    };
}

/// What a match in an extra list does.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Refused, and counts as a hit.
    Block,
    /// Sent with the word replaced by `***`.
    Censor,
    /// Sent; staff are told.
    Alert,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraList {
    /// Relative to the server's folder.
    pub file: String,
    pub action: Action,
}

section!(Words {
    default_list: bool = true,
    lists: Vec<ExtraList> = Vec::new(),
});

section!(Names { check: bool = true });

section!(Rate {
    enabled: bool = true,
    messages: u32 = 5,
    per_seconds: u32 = 5,
});

section!(Similar {
    enabled: bool = true,
    threshold: f64 = 0.9,
    lines: usize = 4,
    repeats: usize = 2,
    players: usize = 4,
    seconds: u32 = 60,
    min_chars: usize = 8,
});

section!(Caps {
    enabled: bool = true,
    min_letters: usize = 10,
    max_percent: u32 = 70,
});

section!(Flood {
    enabled: bool = true,
    max_repeat: usize = 8,
});

section!(Ads {
    enabled: bool = true,
    allow: Vec<String> = ["minecraft.net", "minecraft.wiki"].map(String::from).to_vec(),
    // Endings that are also English words (`in`, `it`, `me`, `is`, `at`...) are left out.
    tlds: Vec<String> = [
        "com", "net", "org", "gg", "io", "xyz", "co", "dev", "de", "uk", "ru", "fr", "nl", "pl",
        "br", "eu", "info", "biz", "online", "site", "club", "pro", "host", "space", "store", "tv",
        "cc", "tk", "ml", "ga", "cf", "shop", "live", "app",
    ]
    .map(String::from)
    .to_vec(),
});

section!(Unicode {
    enabled: bool = true,
    max_combining: usize = 3,
    bidi: bool = true,
    private_use: bool = true,
});

section!(Join {
    chat_seconds: u32 = 3,
    links_seconds: u32 = 60,
});

section!(
    /// One ladder for each kind of hit.
    Punish {
        words: Ladder = Ladder::WORDS,
        spam: Ladder = Ladder::SPAM,
        ads: Ladder = Ladder::ADS,
    }
);

section!(Staff {
    /// The operator level that holds `chat-guard.bypass` by default: it skips every check but
    /// the words. Read when the server starts (the node's default can't change while it runs);
    /// a role can grant the node to anyone.
    bypass_level: u8 = 2,
});

/// A command that carries a message, and how many arguments come before it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageCommand {
    pub name: String,
    pub skip: usize,
}

section!(Commands {
    messages: Vec<MessageCommand> = [
        ("msg", 1),
        ("tell", 1),
        ("w", 1),
        ("me", 0),
        ("say", 0),
        ("teammsg", 0),
        ("tm", 0),
        ("pc", 0),
    ]
    .map(|(name, skip)| MessageCommand {
        name: name.into(),
        skip,
    })
    .to_vec(),
});

pub const MAX_SIMILAR_LINES: usize = 50;
pub const MAX_SIMILAR_SECONDS: u32 = 3600;

impl Settings {
    pub fn parse(text: &str) -> Result<Self, String> {
        let settings: Self = toml::from_str(text).map_err(|error| error.to_string())?;
        settings.check()?;
        Ok(settings)
    }

    fn check(&self) -> Result<(), String> {
        self.check_ladders()?;
        if self.rate.enabled && (self.rate.messages == 0 || self.rate.per_seconds == 0) {
            return Err("rate.messages and rate.per_seconds must be 1 or more".into());
        }
        if !(self.similar.threshold > 0.0 && self.similar.threshold <= 1.0) {
            return Err("similar.threshold must be above 0 and at most 1".into());
        }
        // Each line is compared with the player's remembered lines, and the server's recent
        // lines are kept this long: the bounds keep both small.
        if self.similar.lines > MAX_SIMILAR_LINES {
            return Err(format!("similar.lines must be at most {MAX_SIMILAR_LINES}"));
        }
        if self.similar.seconds > MAX_SIMILAR_SECONDS {
            return Err(format!("similar.seconds must be at most {MAX_SIMILAR_SECONDS}"));
        }
        Ok(())
    }

    /// The punishment ladders' own rules.
    pub fn check_ladders(&self) -> Result<(), String> {
        for (name, ladder) in [
            ("words", &self.punish.words),
            ("spam", &self.punish.spam),
            ("ads", &self.punish.ads),
        ] {
            ladder
                .check()
                .map_err(|error| format!("punish.{name}: {error}"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Settings;

    #[test]
    fn what_is_remembered_for_repeats_is_bounded() {
        assert!(Settings::parse("[similar]\nlines = 50\nseconds = 3600").is_ok());
        assert!(Settings::parse("[similar]\nlines = 1000000").is_err());
        assert!(Settings::parse("[similar]\nseconds = 4000000000").is_err());
    }
}
