//! `config/staff_tools/staff_tools.toml`. Every key has a default, so the file is optional.

use serde::Deserialize;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Save private minute summaries for offline activity review.
    pub log_activity: bool,
    pub freeze: Freeze,
    pub staff_mode: StaffMode,
    pub reports: Reports,
    pub purge: Purge,
    pub socialspy: SocialSpy,
    pub xray: Xray,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SocialSpy {
    /// Opt-in: append private messages (`/msg`, `/tell`, `/w`) to `whispers.log` in the mod's
    /// data folder (`0600` on Unix, structured JSONL with timestamp, sender, recipient and
    /// message — no player IPs). Off by default.
    pub log_whispers: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Freeze {
    /// The command roots a frozen player may still use.
    pub allowed_commands: Vec<String>,
    /// A frozen player takes no damage (they couldn't run, and would drop their inventory).
    pub invulnerable: bool,
}

impl Default for Freeze {
    fn default() -> Self {
        Self {
            allowed_commands: ["msg", "tell", "w", "r", "reply", "teammsg", "tm", "report"]
                .map(str::to_owned)
                .to_vec(),
            invulnerable: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StaffMode {
    /// Entering staff mode vanishes (and leaving it appears again).
    pub vanish: bool,
}

impl Default for StaffMode {
    fn default() -> Self {
        Self { vanish: true }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Reports {
    pub enabled: bool,
    /// Between two reports of one player.
    pub cooldown_seconds: i64,
    /// Longer reasons are cut to this many characters.
    pub max_reason: usize,
    /// Reports the whole server takes in an hour, from all players together (0: no limit), so
    /// many accounts can't flood `reports.log` and the staff's chat.
    pub max_per_hour: usize,
}

impl Default for Reports {
    fn default() -> Self {
        Self {
            enabled: true,
            cooldown_seconds: 120,
            max_reason: 200,
            max_per_hour: 60,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Purge {
    /// What `/staff purge <player>` runs after its own logs, each when the server has the
    /// command's `purge`. `{player}` is the name.
    pub commands: Vec<String>,
}

impl Default for Purge {
    fn default() -> Self {
        Self {
            commands: [
                "punishments purge {player}",
                "co purge user:{player}",
                "alts purge {player}",
            ]
            .map(str::to_owned)
            .to_vec(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Xray {
    /// Whether live Buried-Vein Wald CUSUM detection is active.
    pub enabled: bool,
    /// Collect review-only evidence of concealed ore tracking.
    pub aim_enabled: bool,
    /// Matched mining decisions for staff review only.
    pub decisions_enabled: bool,
    /// Optional terrain-adjusted buried-vein review. Independent of staff alerts.
    pub buried_review_enabled: bool,
    /// CUSUM threshold that triggers the first silent staff alert.
    pub alert_threshold: f64,
    /// Additional CUSUM increase required before repeating a staff alert.
    pub repeat_step: f64,
    /// Minimum seconds between alerts for the same player and dimension.
    pub cooldown_seconds: i64,
}

impl Default for Xray {
    fn default() -> Self {
        Self {
            enabled: true,
            aim_enabled: true,
            decisions_enabled: true,
            buried_review_enabled: false,
            alert_threshold: 15.0,
            repeat_step: 15.0,
            cooldown_seconds: 60,
        }
    }
}
