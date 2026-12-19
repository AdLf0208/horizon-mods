//! Turns bot floods away from a Horizon dedicated server: connection throttles, join checks,
//! chat limits and a client brand check. Off until `config/anti_bot.toml` says `enabled = true`.
mod checks;
mod config;
mod guard;
mod verified;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use mod_api::{
    ConfigFileError, ConfigPath, ConnectionAcceptedEvent, ConsoleLevel, Flow, Hooks,
    PlayerClientLoadedWorldEvent, PlayerCommandEvent, PlayerLoggedInEvent, PlayerLoggedOutEvent,
    PlayerLoginStartEvent, ServerChatEvent, ServerHost, ServerListPingEvent, ServerStartedEvent,
    ServerStoppingEvent, ServerTickEvent, ServerTickPhase, Text,
};

use config::{Config, seconds};
use guard::{Closed, Guard, Refusal};
use verified::Verified;

const ID: &str = "anti_bot";
const STORE: &str = "verified.json";
const CORRUPT: &str = "verified.corrupt.json";
/// How long a client may take to load the world before the brand check stops waiting for that.
const LOAD_TICKS: u32 = 600;

/// Time since the mod was first asked anything.
fn now() -> Duration {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Counters {
    blocked: u64,
    throttled: u64,
    lockdown: u64,
    names: u64,
    ping: u64,
    reconnect: u64,
    barred: u64,
    chat: u64,
    brand: u64,
}

impl Counters {
    fn line(self) -> String {
        format!(
            "closed on accept: {} throttled, {} from blocked addresses; logins refused: {} name, \
             {} ping, {} reconnect, {} lockdown, {} barred; chat and commands refused: {}; no brand: {}",
            self.throttled,
            self.blocked,
            self.names,
            self.ping,
            self.reconnect,
            self.lockdown,
            self.barred,
            self.chat,
            self.brand
        )
    }
}

struct Session {
    address: IpAddr,
    name: String,
    joined: Duration,
    /// The brand check is passed, or does not apply.
    passed: bool,
    /// Ticks left for the brand to show up; loading the world shortens it.
    brand_ticks: Option<u32>,
    remembered: bool,
    messages: VecDeque<Duration>,
    said: VecDeque<(Duration, u64)>,
    commands: VecDeque<Duration>,
}

/// What a tick has to do through the host, done once the lock is released: a kick or a command
/// calls back into the mod.
#[derive(Default)]
struct Actions {
    kicks: Vec<(u128, String)>,
    bans: Vec<IpAddr>,
    log: Vec<String>,
    save: Option<Vec<u8>>,
}

struct Runtime {
    config: Config,
    guard: Guard,
    verified: Verified,
    sessions: HashMap<u128, Session>,
    /// Lower-case names of operators and whitelisted players, as the server folder lists them.
    trusted: HashSet<String>,
    directory: PathBuf,
    trusted_read: Duration,
    counters: Counters,
    reported: Counters,
    /// Players whose own offences got them barred, kicked at the next tick.
    pending_kicks: Vec<(u128, String)>,
    attack_reported: bool,
    ticks: u64,
}

impl Runtime {
    fn new(config: Config, verified: Verified) -> Self {
        Self {
            guard: Guard::new(&config),
            config,
            verified,
            sessions: HashMap::new(),
            trusted: HashSet::new(),
            directory: PathBuf::new(),
            trusted_read: Duration::ZERO,
            counters: Counters::default(),
            reported: Counters::default(),
            pending_kicks: Vec::new(),
            attack_reported: false,
            ticks: 0,
        }
    }

    /// Reads `ops.json` and `whitelist.json` again, at most every five seconds. Asked at login
    /// too, as an empty server pauses its ticks.
    fn refresh_trusted(&mut self, now: Duration) {
        if now.saturating_sub(self.trusted_read) >= Duration::from_secs(5) {
            self.trusted_read = now;
            self.trusted = trusted_names(&self.directory, &self.config);
        }
    }

    fn bypassed(&self, address: IpAddr, name: &str) -> bool {
        self.config.bypass.address(address) || self.trusted.contains(&name.to_ascii_lowercase())
    }

    /// Whether a new connection is closed.
    fn accept(&mut self, address: IpAddr, now: Duration, unix: u64) -> bool {
        if self.config.bypass.address(address) {
            return false;
        }
        let verified = &self.verified;
        let known = || verified.has_address(address, unix);
        match self.guard.connection(&self.config, address, now, known) {
            Some(Closed::Blocked) => self.counters.blocked += 1,
            Some(Closed::Throttled) => self.counters.throttled += 1,
            None => return false,
        }
        true
    }

    /// The message a login is refused with.
    fn login(&mut self, address: IpAddr, name: &str, now: Duration, unix: u64) -> Option<String> {
        self.refresh_trusted(now);
        if self.bypassed(address, name) {
            return None;
        }
        let verified = self.config.verified.enabled && self.verified.contains(address, name, unix);
        let refusal = self
            .guard
            .login(&self.config, address, name, verified, now)?;
        match refusal {
            Refusal::Lockdown => self.counters.lockdown += 1,
            Refusal::Name => self.counters.names += 1,
            Refusal::Ping => self.counters.ping += 1,
            Refusal::Reconnect => self.counters.reconnect += 1,
            Refusal::Barred => self.counters.barred += 1,
        }
        Some(refusal.message(&self.config).to_owned())
    }

    fn joined(&mut self, player: u128, name: &str, address: IpAddr, now: Duration, unix: u64) {
        let known = self.bypassed(address, name)
            || (self.config.verified.enabled && self.verified.contains(address, name, unix));
        let passed = known || !self.config.brand.enabled;
        let brand_ticks = self.config.brand.ticks.saturating_add(LOAD_TICKS);
        self.sessions.insert(
            player,
            Session {
                address,
                name: name.to_owned(),
                joined: now,
                passed,
                brand_ticks: (!passed).then_some(brand_ticks),
                remembered: false,
                messages: VecDeque::new(),
                said: VecDeque::new(),
                commands: VecDeque::new(),
            },
        );
    }

    fn loaded_world(&mut self, player: u128) {
        let ticks = self.config.brand.ticks;
        if let Some(left) = self
            .sessions
            .get_mut(&player)
            .and_then(|session| session.brand_ticks.as_mut())
        {
            *left = (*left).min(ticks);
        }
    }

    /// Whether a chat message, or a command (`command` true), is refused.
    fn spam(&mut self, player: u128, text: &str, command: bool, now: Duration) -> bool {
        let chat = &self.config.chat;
        let Some(session) = self.sessions.get_mut(&player) else {
            return false;
        };
        if !chat.enabled
            || self.config.bypass.address(session.address)
            || self.trusted.contains(&session.name.to_ascii_lowercase())
        {
            return false;
        }
        let repeats = !command || checks::is_message_command(text);
        let allowed = if command {
            checks::within_rate(
                &mut session.commands,
                chat.commands,
                seconds(chat.commands_per_seconds),
                now,
            )
        } else {
            checks::within_rate(
                &mut session.messages,
                chat.messages,
                seconds(chat.per_seconds),
                now,
            )
        } && (!repeats
            || checks::not_repeated(
                &mut session.said,
                text,
                chat.duplicates,
                seconds(chat.duplicate_seconds),
                now,
            ));
        if !allowed {
            self.counters.chat += 1;
            let name = session.name.clone();
            if self.guard.strike_player(&self.config, &name, now) {
                session.remembered = true;
                self.verified.remove(session.address, &name);
                self.pending_kicks
                    .push((player, self.config.block.message.clone()));
            }
        }
        !allowed
    }

    /// One server tick. `brand` asks the game for a player's client brand.
    fn tick(
        &mut self,
        brand: impl Fn(u128) -> Option<String>,
        now: Duration,
        unix: u64,
    ) -> Actions {
        self.ticks += 1;
        let mut actions = Actions::default();
        let mut no_brand = Vec::new();
        for (&player, session) in &mut self.sessions {
            let Some(ticks) = session.brand_ticks else {
                continue;
            };
            if brand(player).is_some_and(|brand| !brand.is_empty()) {
                session.passed = true;
                session.brand_ticks = None;
            } else if ticks == 0 {
                session.brand_ticks = None;
                no_brand.push((player, session.name.clone()));
            } else {
                session.brand_ticks = Some(ticks - 1);
            }
        }
        for (player, name) in no_brand {
            self.counters.brand += 1;
            self.guard.strike_player(&self.config, &name, now);
            actions
                .kicks
                .push((player, self.config.brand.message.clone()));
        }
        actions.kicks.append(&mut self.pending_kicks);
        // Players on an address that got blocked leave at once.
        for address in std::mem::take(&mut self.guard.new_blocks) {
            actions.log.push(format!(
                "blocked {address} for {} s",
                self.config.block.seconds
            ));
            let mut trusted_here = false;
            for (&player, session) in &mut self.sessions {
                if session.address != address {
                    continue;
                }
                if self.trusted.contains(&session.name.to_ascii_lowercase()) {
                    trusted_here = true;
                    continue;
                }
                // Whoever was on a blocked address has to pass again.
                self.verified.remove(address, &session.name);
                session.remembered = true;
                actions
                    .kicks
                    .push((player, self.config.block.message.clone()));
            }
            if self.config.block.ban_ip {
                if trusted_here || self.verified.has_address(address, unix) {
                    actions.log.push(format!(
                        "not running ban-ip for {address}: a known player uses it"
                    ));
                } else {
                    actions.bans.push(address);
                }
            }
        }
        if self.ticks.is_multiple_of(20) {
            self.remember(now, unix);
            let attack = self.guard.attack(now);
            if attack != self.attack_reported {
                self.attack_reported = attack;
                actions.log.push(
                    if attack {
                        "attack mode on"
                    } else {
                        "attack mode off"
                    }
                    .into(),
                );
            }
            if self.verified.changed {
                self.verified.changed = false;
                actions.save = Some(self.verified.to_json(unix));
            }
        }
        if self.ticks.is_multiple_of(200) && self.counters != self.reported {
            self.reported = self.counters;
            actions
                .log
                .push(format!("since start, {}", self.counters.line()));
        }
        actions
    }

    /// Players who passed and stayed long enough are remembered.
    fn remember(&mut self, now: Duration, unix: u64) {
        let verified = &self.config.verified;
        if !verified.enabled {
            return;
        }
        for (&player, session) in &mut self.sessions {
            if session.passed
                && !session.remembered
                && now.saturating_sub(session.joined) >= seconds(verified.after_seconds)
            {
                session.remembered = true;
                self.verified.insert(
                    session.address,
                    &session.name,
                    player,
                    unix.saturating_add(verified.days.saturating_mul(86_400)),
                    verified.max_entries,
                );
            }
        }
    }

    fn status(&self, now: Duration) -> Vec<Text> {
        let (attack_colour, attack_label) = match (self.guard.forced, self.guard.attack(now)) {
            (true, _) => ("yellow", "on (forced)"),
            (false, true) => ("yellow", "on"),
            (false, false) => ("green", "off"),
        };
        let tracked = format!("{} tracked", self.guard.tracked());
        let blocked = format!("{} blocked", self.guard.blocked(now));
        let verified = format!("{} verified", self.verified.len());
        let trusted = format!("{} trusted", self.trusted.len());
        let counters = format!("Since start: {}", self.counters.line());
        vec![
            bold_gold("Anti-Bot"),
            parts(&[
                ("gray", "  Attack mode: "),
                (attack_colour, attack_label),
                ("dark_gray", " · "),
                ("white", &tracked),
                ("dark_gray", " · "),
                ("white", &blocked),
                ("dark_gray", " · "),
                ("white", &verified),
                ("dark_gray", " · "),
                ("white", &trusted),
            ]),
            coloured(format!("  {counters}"), "dark_gray"),
        ]
    }
}

/// The names in `ops.json` or `whitelist.json`.
fn listed_names(file: &Path) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Entry {
        name: String,
    }
    std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<Entry>>(&bytes).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|entry| entry.name.to_ascii_lowercase())
        .collect()
}

fn trusted_names(directory: &Path, config: &Config) -> HashSet<String> {
    let mut names = HashSet::new();
    if config.bypass.operators {
        names.extend(listed_names(&directory.join("ops.json")));
    }
    if config.bypass.whitelist {
        names.extend(listed_names(&directory.join("whitelist.json")));
    }
    names
}

#[derive(Default)]
struct AntiBot {
    /// Whether `runtime` holds an enabled configuration, so an off mod takes no lock.
    on: AtomicBool,
    runtime: Mutex<Option<Runtime>>,
}

impl AntiBot {
    fn lock(&self) -> MutexGuard<'_, Option<Runtime>> {
        self.runtime.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn with<R>(&self, f: impl FnOnce(&mut Runtime) -> R) -> Option<R> {
        if !self.on.load(Ordering::Relaxed) {
            return None;
        }
        self.lock().as_mut().map(f)
    }

    /// Reads the configuration and starts counting afresh. The verified players, the sessions and
    /// a forced attack mode are kept.
    fn configure(&self, host: &mut dyn ServerHost) -> Result<bool, String> {
        let config =
            Config::load(host).map_err(|error| format!("config/anti_bot.toml: {error}"))?;
        let on = config.enabled;
        let path = ConfigPath::new(STORE).expect("static data name");
        let verified = match host.data_files().read(&path) {
            Ok(bytes) => Verified::from_json(&bytes, unix_now()).unwrap_or_else(|error| {
                // Players only have to pass the checks again, so a bad file is no reason to stay off.
                let aside = ConfigPath::new(CORRUPT).expect("static data name");
                let moved = host.data_files().write(&aside, &bytes).is_ok();
                log(
                    host,
                    ConsoleLevel::Warn,
                    &format!(
                        "{STORE} could not be read ({error}); starting with no verified players{}",
                        if moved {
                            format!(", the file is kept as {CORRUPT}")
                        } else {
                            String::new()
                        }
                    ),
                );
                Verified::default()
            }),
            Err(ConfigFileError::NotFound) => Verified::default(),
            Err(error) => return Err(format!("{STORE}: {error}")),
        };
        let directory = host.instance_dir();
        let trusted = trusted_names(&directory, &config);
        let mut slot = self.lock();
        let mut runtime = Runtime::new(config, verified);
        runtime.trusted = trusted;
        runtime.directory = directory;
        runtime.trusted_read = now();
        if let Some(previous) = slot.take() {
            runtime.guard.forced = previous.guard.forced;
            // While it was off nobody was watched, so what it still holds is stale.
            if previous.config.enabled {
                runtime.sessions = previous.sessions;
            }
        }
        *slot = Some(runtime);
        self.on.store(on, Ordering::Relaxed);
        Ok(on)
    }

    fn save(host: &mut dyn ServerHost, bytes: &[u8]) {
        let path = ConfigPath::new(STORE).expect("static data name");
        if let Err(error) = host.data_files().write(&path, bytes) {
            log(
                host,
                ConsoleLevel::Warn,
                &format!("cannot save {STORE}: {error}"),
            );
        }
    }

    fn command(&self, host: &mut dyn ServerHost, words: &[String]) -> Vec<Text> {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["antibot"] | ["antibot", "help"] => vec![
                bold_gold("Anti-Bot"),
                help_row(
                    "/antibot status",
                    "/antibot status",
                    true,
                    "show attack mode and traffic counters",
                ),
                help_row(
                    "/antibot attack on",
                    "/antibot attack on",
                    false,
                    "force attack mode on",
                ),
                help_row(
                    "/antibot attack off",
                    "/antibot attack off",
                    false,
                    "end attack mode",
                ),
                help_row(
                    "/antibot reload",
                    "/antibot reload",
                    false,
                    "reload config/anti_bot.toml",
                ),
            ],
            ["antibot", "reload"] => match self.configure(host) {
                Ok(true) => vec![parts(&[("gray", "Anti-Bot reloaded: "), ("green", "on")])],
                Ok(false) => vec![parts(&[("gray", "Anti-Bot reloaded: "), ("yellow", "off")])],
                Err(error) => vec![coloured(
                    format!("Anti-Bot kept the previous configuration: {error}"),
                    "red",
                )],
            },
            ["antibot", rest @ ..] => {
                let mut slot = self.lock();
                let Some(runtime) = slot.as_mut().filter(|r| r.config.enabled) else {
                    return vec![parts(&[
                        ("yellow", "Anti-Bot is off"),
                        ("dark_gray", " — "),
                        ("gray", "set enabled = true in config/anti_bot.toml"),
                    ])];
                };
                match rest {
                    ["attack", "on"] => {
                        runtime.guard.forced = true;
                        vec![parts(&[
                            ("gray", "Anti-Bot attack mode: "),
                            ("yellow", "on (forced)"),
                        ])]
                    }
                    ["attack", "off"] => {
                        runtime.guard.end_attack();
                        vec![parts(&[
                            ("gray", "Anti-Bot attack mode: "),
                            ("green", "off"),
                        ])]
                    }
                    _ => runtime.status(now()),
                }
            }
            _ => Vec::new(),
        }
    }
}

fn bold_gold(text: impl Into<String>) -> Text {
    let mut style = mod_api::text::TextStyle::default();
    style.color = Some("gold".into());
    style.bold = Some(true);
    Text::literal(text.into()).with_style(style)
}

fn help_row(syntax: &str, cmd: &str, run: bool, desc: &str) -> Text {
    let mut cmd_style = mod_api::text::TextStyle::default();
    cmd_style.color = Some("white".into());
    cmd_style.click = Some(if run {
        mod_api::text::TextClick::RunCommand(cmd.into())
    } else {
        mod_api::text::TextClick::SuggestCommand(cmd.into())
    });
    cmd_style.hover = Some(mod_api::text::TextHover::Text(Box::new(Text::literal(
        if run {
            "Click to run"
        } else {
            "Click to pre-fill"
        },
    ))));
    Text::literal("  ")
        .append(Text::literal(syntax).with_style(cmd_style))
        .append(coloured(" — ", "dark_gray"))
        .append(coloured(desc, "gray"))
}

fn coloured(text: impl Into<String>, colour: &str) -> Text {
    let mut style = mod_api::text::TextStyle::default();
    style.color = Some(colour.to_owned());
    Text::literal(text.into()).with_style(style)
}

fn parts(spans: &[(&str, &str)]) -> Text {
    let mut root = Text::literal("");
    for (colour, text) in spans {
        root = root.append(coloured(*text, colour));
    }
    root
}

fn log(host: &mut dyn ServerHost, level: ConsoleLevel, line: &str) {
    let _ = host.messages().console_log(ID, level, line);
}

#[mod_api::horizon_mod]
impl Hooks for AntiBot {
    fn server_started(&self, host: &mut dyn ServerHost, event: &mut ServerStartedEvent) {
        if !event.dedicated {
            return;
        }
        match self.configure(host) {
            Ok(on) => log(host, ConsoleLevel::Info, if on { "on" } else { "off" }),
            Err(error) => log(host, ConsoleLevel::Error, &format!("off, {error}")),
        }
    }

    fn server_stopping(&self, host: &mut dyn ServerHost, _: &mut ServerStoppingEvent) {
        let bytes = self.with(|runtime| runtime.verified.to_json(unix_now()));
        if let Some(bytes) = bytes {
            Self::save(host, &bytes);
        }
    }

    fn connection_accepted(&self, event: &mut ConnectionAcceptedEvent<'_>) -> Flow {
        let Ok(address) = event.address.parse() else {
            return Flow::Continue;
        };
        match self.with(|runtime| runtime.accept(address, now(), unix_now())) {
            Some(true) => Flow::Cancel,
            _ => Flow::Continue,
        }
    }

    fn server_list_ping(
        &self,
        _: &mut dyn ServerHost,
        event: &mut ServerListPingEvent<'_>,
    ) -> Flow {
        if let Ok(address) = event.address.parse() {
            self.with(|runtime| {
                if runtime.config.ping.enabled {
                    runtime.guard.ping(&runtime.config, address, now());
                }
            });
        }
        Flow::Continue
    }

    fn player_login_start(&self, event: &mut PlayerLoginStartEvent<'_>) -> Flow {
        // An integrated server's own player has no address.
        let Ok(address) = event.address.parse() else {
            return Flow::Continue;
        };
        match self
            .with(|runtime| runtime.login(address, event.name, now(), unix_now()))
            .flatten()
        {
            Some(message) => {
                *event.reason = Some(Text::literal(message));
                Flow::Cancel
            }
            None => Flow::Continue,
        }
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        // A fake player has no address and is not watched.
        let address = host
            .player(event.player)
            .and_then(|player| player.address(host))
            .and_then(|address| address.parse().ok());
        if let Some(address) = address {
            self.with(|runtime| {
                runtime.joined(event.player, event.name, address, now(), unix_now());
            });
        }
    }

    fn player_logged_out(&self, _: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        self.with(|runtime| runtime.sessions.remove(&event.player));
    }

    fn player_client_loaded_world(
        &self,
        _: &mut dyn ServerHost,
        event: &mut PlayerClientLoadedWorldEvent<'_>,
    ) {
        self.with(|runtime| runtime.loaded_world(event.player));
    }

    fn server_chat(&self, _: &mut dyn ServerHost, event: &mut ServerChatEvent<'_>) -> Flow {
        let refused = self.with(|runtime| {
            runtime
                .spam(event.player, event.raw_text, false, now())
                .then(|| runtime.config.chat.message.clone())
        });
        match refused.flatten() {
            Some(message) => {
                event.replies.push(Text::literal(message));
                Flow::Cancel
            }
            None => Flow::Continue,
        }
    }

    fn player_command(&self, _: &mut dyn ServerHost, event: &mut PlayerCommandEvent<'_>) -> Flow {
        let refused = self.with(|runtime| {
            runtime
                .spam(event.player, event.command, true, now())
                .then(|| runtime.config.chat.message.clone())
        });
        match refused.flatten() {
            Some(message) => {
                event.replies.push(Text::literal(message));
                Flow::Cancel
            }
            None => Flow::Continue,
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        let actions = self.with(|runtime| {
            runtime.refresh_trusted(now());
            let brand = |player| {
                host.player(player)
                    .and_then(|player| player.client_brand(&*host))
            };
            runtime.tick(brand, now(), unix_now())
        });
        let Some(actions) = actions else {
            return;
        };
        for line in actions.log {
            log(host, ConsoleLevel::Info, &line);
        }
        for (player, message) in actions.kicks {
            if let Some(player) = host.player(player) {
                let _ = player.disconnect(host, Text::literal(message));
            }
        }
        for address in actions.bans {
            let result = host
                .commands()
                .run_command_with_output(&format!("ban-ip {address} AntiBot"));
            if !result.success {
                log(
                    host,
                    ConsoleLevel::Warn,
                    &format!("ban-ip {address} failed: {}", result.feedback.join(" ")),
                );
            }
        }
        if let Some(bytes) = actions.save {
            Self::save(host, &bytes);
        }
    }

    fn register_commands(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        for usage in [
            "antibot",
            "antibot help",
            "antibot status",
            "antibot attack on",
            "antibot attack off",
            "antibot reload",
        ] {
            event.commands.push(mod_api::Command::op(usage, 3));
        }
    }

    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> Flow {
        let lines = self.command(host, &event.command.literals);
        if lines.is_empty() {
            return Flow::Continue;
        }
        for line in lines {
            let _ = host.commands().feedback(line);
        }
        Flow::Cancel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHARED: &str = "203.0.113.5";

    fn runtime(source: &str) -> Runtime {
        Runtime::new(Config::parse(source).unwrap(), Verified::default())
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn at(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn no_brand(_: u128) -> Option<String> {
        None
    }

    fn kicked(actions: &Actions) -> Vec<u128> {
        let mut players: Vec<u128> = actions.kicks.iter().map(|(player, _)| *player).collect();
        players.sort_unstable();
        players
    }

    /// Closes enough connections from `address` to block it.
    fn block(runtime: &mut Runtime, address: IpAddr) {
        while runtime.guard.new_blocks.is_empty() {
            runtime.accept(address, at(0), 0);
        }
    }

    const BLOCKING: &str = "[throttle]\nper_ip_burst = 1\nper_ip_per_second = 0.001\n\
                            [block]\nstrikes = 2\nban_ip = true\n";

    #[test]
    fn a_client_without_a_brand_is_kicked_once_its_wait_is_over() {
        let mut runtime = runtime("[brand]\nticks = 2");
        runtime.joined(1, "Alex", ip(SHARED), at(0), 0);
        runtime.loaded_world(1);
        assert!(kicked(&runtime.tick(no_brand, at(1), 0)).is_empty());
        assert!(kicked(&runtime.tick(no_brand, at(2), 0)).is_empty());
        let actions = runtime.tick(no_brand, at(3), 0);
        assert_eq!(actions.kicks, [(1, runtime.config.brand.message.clone())]);
    }

    #[test]
    fn a_client_that_names_its_brand_is_never_kicked() {
        let mut runtime = runtime("[brand]\nticks = 1");
        runtime.joined(1, "Alex", ip(SHARED), at(0), 0);
        runtime.loaded_world(1);
        let vanilla = |_| Some("vanilla".to_owned());
        for t in 1..10 {
            assert!(kicked(&runtime.tick(vanilla, at(t), 0)).is_empty());
        }
    }

    #[test]
    fn a_blocked_address_kicks_everyone_on_it_except_operators() {
        let mut runtime = runtime(BLOCKING);
        let address = ip(SHARED);
        runtime.trusted.insert("op".into());
        runtime.joined(1, "Op", address, at(0), 0);
        runtime.joined(2, "Guest", address, at(0), 0);
        runtime.joined(3, "Elsewhere", ip("198.51.100.1"), at(0), 0);
        block(&mut runtime, address);
        let actions = runtime.tick(|_| Some("vanilla".into()), at(0), 0);
        assert_eq!(kicked(&actions), [2]);
    }

    #[test]
    fn ban_ip_runs_for_a_blocked_address_nobody_known_uses() {
        let mut runtime = runtime(BLOCKING);
        let address = ip(SHARED);
        block(&mut runtime, address);
        assert_eq!(runtime.tick(no_brand, at(0), 0).bans, [address]);
    }

    #[test]
    fn ban_ip_is_skipped_when_an_operator_or_verified_player_uses_the_address() {
        let address = ip(SHARED);
        let mut with_operator = runtime(BLOCKING);
        with_operator.trusted.insert("op".into());
        with_operator.joined(1, "Op", address, at(0), 0);
        block(&mut with_operator, address);
        assert!(with_operator.tick(no_brand, at(0), 0).bans.is_empty());

        let mut with_verified = runtime(BLOCKING);
        block(&mut with_verified, address);
        with_verified
            .verified
            .insert(address, "Regular", 9, 1000, 10);
        let actions = with_verified.tick(no_brand, at(0), 500);
        assert!(actions.bans.is_empty());
        assert!(
            actions
                .log
                .iter()
                .any(|line| line.contains("not running ban-ip"))
        );
    }

    #[test]
    fn a_spammer_is_kicked_alone_and_their_shared_address_stays_open() {
        let mut runtime = runtime("[chat]\nmessages = 1\n[block]\nstrikes = 2");
        let address = ip(SHARED);
        runtime.joined(1, "Spammer", address, at(0), 0);
        runtime.joined(2, "Friend", address, at(0), 0);
        assert!(!runtime.spam(1, "a", false, at(0)));
        assert!(runtime.spam(1, "b", false, at(0)));
        assert!(runtime.tick(no_brand, at(0), 0).kicks.is_empty());
        assert!(runtime.spam(1, "c", false, at(0)));
        let actions = runtime.tick(|_| Some("vanilla".into()), at(0), 0);
        assert_eq!(kicked(&actions), [1]);
        assert!(actions.bans.is_empty());
        assert_eq!(runtime.guard.blocked(at(0)), 0);
        assert!(!runtime.spam(2, "hello", false, at(0)));
        assert_eq!(
            runtime.login(address, "Spammer", at(1), 0),
            Some(runtime.config.block.message.clone())
        );
        assert_eq!(runtime.login(address, "Friend", at(1), 0), None);
    }

    #[test]
    fn operators_may_spam_and_never_collect_strikes() {
        let mut runtime = runtime("[chat]\nmessages = 1\n[block]\nstrikes = 2");
        runtime.trusted.insert("op".into());
        runtime.joined(1, "Op", ip(SHARED), at(0), 0);
        for _ in 0..10 {
            assert!(!runtime.spam(1, "same", false, at(0)));
        }
        assert!(runtime.tick(no_brand, at(0), 0).kicks.is_empty());
    }

    #[test]
    fn connections_from_a_verified_address_are_closed_but_never_block_it() {
        let mut runtime = runtime("[throttle]\nper_ip_burst = 1\nper_ip_per_second = 0.001");
        let address = ip(SHARED);
        runtime.verified.insert(address, "Regular", 9, 1000, 10);
        for _ in 0..30 {
            runtime.accept(address, at(0), 500);
        }
        assert!(runtime.guard.new_blocks.is_empty());
        assert!(runtime.accept(address, at(0), 500), "still throttled");
    }

    #[test]
    fn a_proxy_on_a_local_address_is_left_alone_unless_the_config_says_otherwise() {
        let throttled = "[throttle]\nper_ip_burst = 1\nper_ip_per_second = 0.001\n";
        for proxy in ["127.0.0.1", "10.0.0.2", "::1", "::ffff:192.168.1.4"] {
            let mut open = runtime(throttled);
            for _ in 0..30 {
                assert!(!open.accept(ip(proxy), at(0), 0), "{proxy}");
            }
            let mut strict = runtime(&format!("{throttled}[bypass]\nlocal = false\n"));
            strict.accept(ip(proxy), at(0), 0);
            assert!(
                strict.accept(ip(proxy), at(0), 0),
                "{proxy} with local = false"
            );
        }
    }

    #[test]
    fn a_one_letter_name_joins_by_default() {
        let mut runtime = runtime("");
        assert_eq!(runtime.login(ip(SHARED), "Q", at(0), 0), None);
        assert_eq!(runtime.login(ip(SHARED), "ab", at(1), 0), None);
    }
}
