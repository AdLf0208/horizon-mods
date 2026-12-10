//! `config/anti_bot.toml`. Everything is off until `enabled = true`; each check then has its own
//! switch, thresholds and refusal message.
use std::{net::IpAddr, time::Duration};

use ipnet::IpNet;
use mod_api::{ConfigFileError, ConfigPath, ServerHost};
use regex::Regex;
use serde::Deserialize;

/// When a join check applies.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    /// Only while attack mode is on.
    #[default]
    Attack,
    Always,
}

impl Mode {
    pub fn applies(self, attack: bool) -> bool {
        self == Self::Always || attack
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Config {
    pub enabled: bool,
    pub throttle: Throttle,
    pub ping: Ping,
    pub reconnect: Reconnect,
    pub names: Names,
    pub chat: Chat,
    pub brand: Brand,
    pub verified: Verified,
    pub bypass: Bypass,
    pub block: Block,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Throttle {
    pub enabled: bool,
    pub per_ip_burst: u32,
    pub per_ip_per_second: f64,
    pub tracked_ips: usize,
    pub joins_per_second: usize,
    pub attack_seconds: u64,
    pub lockdown: bool,
    pub lockdown_message: String,
}

impl Default for Throttle {
    fn default() -> Self {
        Self {
            enabled: true,
            per_ip_burst: 10,
            per_ip_per_second: 1.0,
            tracked_ips: 8192,
            joins_per_second: 8,
            attack_seconds: 60,
            lockdown: false,
            lockdown_message: "The server is under attack. Only known players can join for now."
                .into(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Ping {
    pub enabled: bool,
    pub mode: Mode,
    pub window_seconds: u64,
    pub message: String,
}

impl Default for Ping {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: Mode::Attack,
            window_seconds: 120,
            message: "Add this server to your server list, refresh the list, then join.".into(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Reconnect {
    pub enabled: bool,
    pub mode: Mode,
    pub window_seconds: u64,
    pub message: String,
}

impl Default for Reconnect {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: Mode::Attack,
            window_seconds: 60,
            message: "Join once more to get in.".into(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Names {
    pub enabled: bool,
    /// Names matching this are refused; empty for none.
    pub pattern: String,
    pub min_length: usize,
    pub max_length: usize,
    /// How many of the last names a new one is compared to, in attack mode.
    pub compare_last: usize,
    pub max_distance: usize,
    /// Refuse when this many of them are similar; 0 turns the comparison off.
    pub similar_names: usize,
    pub message: String,
    #[serde(skip)]
    pub regex: Option<Regex>,
}

impl Default for Names {
    fn default() -> Self {
        Self {
            enabled: true,
            pattern: String::new(),
            // Vanilla takes any name of 1 to 16 characters, and old Mojang accounts have 1- and
            // 2-letter names.
            min_length: 1,
            max_length: 16,
            compare_last: 16,
            max_distance: 1,
            similar_names: 3,
            message: "This name can't join right now.".into(),
            regex: None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Chat {
    pub enabled: bool,
    pub messages: usize,
    pub per_seconds: u64,
    /// How often one message may repeat inside `duplicate_seconds`.
    pub duplicates: usize,
    pub duplicate_seconds: u64,
    pub commands: usize,
    pub commands_per_seconds: u64,
    pub message: String,
}

impl Default for Chat {
    fn default() -> Self {
        Self {
            enabled: true,
            messages: 5,
            per_seconds: 5,
            duplicates: 3,
            duplicate_seconds: 30,
            commands: 10,
            commands_per_seconds: 5,
            message: "Slow down.".into(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Brand {
    pub enabled: bool,
    pub ticks: u32,
    pub message: String,
}

impl Default for Brand {
    fn default() -> Self {
        Self {
            enabled: true,
            ticks: 100,
            message: "Your client did not identify itself.".into(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Verified {
    pub enabled: bool,
    pub days: u64,
    /// How long a player must stay before they are remembered.
    pub after_seconds: u64,
    pub max_entries: usize,
}

impl Default for Verified {
    fn default() -> Self {
        Self {
            enabled: true,
            days: 30,
            after_seconds: 60,
            max_entries: 10_000,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Bypass {
    pub operators: bool,
    pub whitelist: bool,
    /// Loopback, private and link-local addresses: a proxy, a tunnel or a container's port forward
    /// hands every player over from one of those, so per-address checks would treat them as one.
    /// The engine's own per-address caps leave them out for the same reason.
    pub local: bool,
    /// Addresses and CIDR ranges nothing here applies to.
    pub addresses: Vec<String>,
    #[serde(skip)]
    pub ranges: Vec<IpNet>,
}

impl Bypass {
    /// Whether nothing here applies to connections from `ip`.
    pub fn address(&self, ip: IpAddr) -> bool {
        (self.local && crate::checks::local_address(ip))
            || crate::checks::in_ranges(ip, &self.ranges)
    }
}

impl Default for Bypass {
    fn default() -> Self {
        Self {
            operators: true,
            whitelist: true,
            local: true,
            addresses: Vec::new(),
            ranges: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Block {
    pub enabled: bool,
    pub strikes: u32,
    pub window_seconds: u64,
    pub seconds: u64,
    /// Also run `ban-ip` on an address when it is blocked.
    pub ban_ip: bool,
    /// What a player already on that address is kicked with.
    pub message: String,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            enabled: true,
            strikes: 10,
            window_seconds: 60,
            seconds: 600,
            ban_ip: false,
            message: "Too many requests from your address. Try again later.".into(),
        }
    }
}

/// The longest any configured time may be (ten years); a larger one is cut to it, so adding it
/// to the clock cannot overflow.
const MAX_SECONDS: u64 = 315_360_000;

pub(crate) fn seconds(value: u64) -> Duration {
    Duration::from_secs(value)
}

impl Config {
    pub fn load(host: &dyn ServerHost) -> Result<Self, String> {
        let path = ConfigPath::new("anti_bot.toml").expect("static config name");
        let bytes = match host.config_files().read(&path) {
            Ok(bytes) => bytes,
            Err(ConfigFileError::NotFound) => return Ok(Self::default()),
            Err(error) => return Err(error.to_string()),
        };
        Self::parse(std::str::from_utf8(&bytes).map_err(|error| error.to_string())?)
    }

    pub fn parse(source: &str) -> Result<Self, String> {
        let mut config: Self = toml::from_str(source).map_err(|error| error.to_string())?;
        let throttle = &config.throttle;
        if throttle.per_ip_burst == 0 {
            return Err("throttle.per_ip_burst: at least 1".into());
        }
        if !(throttle.per_ip_per_second.is_finite() && throttle.per_ip_per_second > 0.0) {
            return Err("throttle.per_ip_per_second: a number above 0".into());
        }
        if !(1..=1_000_000).contains(&throttle.tracked_ips) {
            return Err("throttle.tracked_ips: 1 to 1000000".into());
        }
        if throttle.joins_per_second > 100_000 || config.names.compare_last > 1000 {
            return Err("throttle.joins_per_second or names.compare_last: too large".into());
        }
        for value in [
            &mut config.throttle.attack_seconds,
            &mut config.ping.window_seconds,
            &mut config.reconnect.window_seconds,
            &mut config.chat.per_seconds,
            &mut config.chat.duplicate_seconds,
            &mut config.chat.commands_per_seconds,
            &mut config.verified.after_seconds,
            &mut config.block.window_seconds,
            &mut config.block.seconds,
        ] {
            *value = (*value).min(MAX_SECONDS);
        }
        if !config.names.pattern.is_empty() {
            config.names.regex = Some(
                Regex::new(&config.names.pattern)
                    .map_err(|error| format!("names.pattern: {error}"))?,
            );
        }
        for address in &config.bypass.addresses {
            let range = address
                .parse::<IpNet>()
                .or_else(|_| address.parse::<std::net::IpAddr>().map(IpNet::from))
                .map_err(|_| format!("bypass.addresses: not an address or range: {address}"))?;
            config.bypass.ranges.push(range);
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mod_is_off_until_enabled_and_a_bad_range_is_refused() {
        assert!(!Config::parse("").unwrap().enabled);
        assert!(Config::parse("enabled = true").unwrap().enabled);
        let ranges = Config::parse("[bypass]\naddresses = [\"10.0.0.0/8\", \"::1\"]").unwrap();
        assert_eq!(ranges.bypass.ranges.len(), 2);
        assert!(Config::parse("[bypass]\naddresses = [\"home\"]").is_err());
    }

    #[test]
    fn times_too_large_to_add_to_the_clock_are_cut() {
        let config = Config::parse(
            "[block]\nseconds = 18446744073709551615\nwindow_seconds = 18446744073709551615",
        )
        .unwrap();
        let now = Duration::from_secs(1_000);
        assert_eq!(
            seconds(config.block.seconds),
            Duration::from_secs(315_360_000)
        );
        assert!(now.checked_add(seconds(config.block.seconds)).is_some());
        assert!(
            now.checked_add(seconds(config.block.window_seconds))
                .is_some()
        );
    }

    #[test]
    fn the_example_file_parses_with_the_documented_defaults() {
        let config = Config::parse(include_str!("../examples/anti_bot.toml.example")).unwrap();
        assert!(config.enabled);
        assert_eq!(config.ping.mode, Mode::Attack);
        assert_eq!(config.reconnect.mode, Mode::Attack);
    }
}
