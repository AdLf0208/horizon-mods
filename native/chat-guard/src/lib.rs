//! Chat moderation for a Horizon dedicated server: slurs and other listed words, spam, advertising and
//! broken characters in chat, message commands, signs, books, anvil names and player names, with
//! warnings, mutes and temporary bans. It takes over from Horizon's built-in chat filter; mutes and
//! bans are the server's own. The checks themselves are in `rules`.
mod command;
mod escalate;
mod ignore;
mod legacy;
mod log;
mod messages;
mod perm;
mod rules;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use mod_api::{
    AnvilUpdateEvent, ChatRecipientEvent, Command, CommandArgumentValue, CommandSource,
    ConfigFileError, ConfigPath, ConsoleLevel, Flow, Hooks, HostSide, PermissionGatherNodesEvent,
    PlayerCommandEvent, PlayerEditBookTextEvent, PlayerLoggedInEvent, PlayerLoggedOutEvent,
    PlayerLoginEvent, RegisterCommandsEvent, RegisterNodeCommandsEvent, RunModCommandEvent,
    ServerChatEvent, ServerHost, ServerStartedEvent, ServerTickEvent, ServerTickPhase,
    SignChangedEvent, Text,
};

use mod_api::text::TextStyle;

use escalate::{MuteReply, Outcome};
use ignore::Ignores;
use rules::{
    Lists, Place, Reason, State, Verdict,
    score::{Category, Levels, MuteDisposition, Penalty},
    settings::{Action, Settings},
};

const ID: &str = "chat_guard";
const CONFIG: &str = "chat_guard.toml";
const IGNORES: &str = "ignores.json";
/// The blank lines `/clearchat` sends: the client keeps 100.
const CLEAR_LINES: usize = 100;
/// The largest word list read: a list is read whole, on the thread that runs the command.
const LIST_MAX: u64 = 8 * 1024 * 1024;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(0))
}

fn coloured(text: impl Into<String>, colour: &str) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(colour.to_owned());
    Text::literal(text.into()).with_style(style)
}

fn red(text: impl Into<String>) -> Text {
    coloured(text, "red")
}

fn green(text: impl Into<String>) -> Text {
    coloured(text, "green")
}

fn gray(text: impl Into<String>) -> Text {
    coloured(text, "gray")
}

fn parts(spans: &[(&str, &str)]) -> Text {
    let mut root = Text::literal("");
    for (colour, text) in spans {
        root = root.append(coloured(*text, colour));
    }
    root
}

fn send_lines(host: &mut dyn ServerHost, lines: &[Text]) {
    for line in lines {
        let _ = host.commands().feedback(line.clone());
    }
}

fn bold_gold(text: impl Into<String>) -> Text {
    let mut style = TextStyle::default();
    style.color = Some("gold".into());
    style.bold = Some(true);
    Text::literal(text.into()).with_style(style)
}

fn help_row(syntax: &str, cmd: &str, run: bool, desc: &str) -> Text {
    let mut cmd_style = TextStyle::default();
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

fn help_lines(mut allowed: impl FnMut(&str) -> bool) -> Vec<Text> {
    let mut lines = vec![
        bold_gold("Chat Guard"),
        help_row(
            "/ignore [player]",
            "/ignore ",
            false,
            "hide a player's messages or list ignored players",
        ),
        help_row(
            "/unignore <player>",
            "/unignore ",
            false,
            "stop ignoring a player",
        ),
        help_row(
            "/chatguard ignores",
            "/chatguard ignores",
            true,
            "list players you ignore",
        ),
    ];
    for (node, syntax, cmd, desc) in [
        (
            perm::SLOWMODE,
            "/slowmode [seconds]",
            "/slowmode ",
            "show or set chat slow mode (0 disables)",
        ),
        (
            perm::CHATLOCK,
            "/chatlock",
            "/chatlock",
            "toggle global chat lock",
        ),
        (
            perm::CLEARCHAT,
            "/clearchat",
            "/clearchat",
            "clear chat for online players",
        ),
        (
            perm::RELOAD,
            "/chatguard reload",
            "/chatguard reload",
            "reload chat_guard.toml",
        ),
    ] {
        if allowed(node) {
            lines.push(help_row(syntax, cmd, false, desc));
        }
    }
    lines
}

fn console(host: &mut dyn ServerHost, level: ConsoleLevel, line: &str) {
    let _ = host.messages().console_log(ID, level, line);
}

/// Carries `server.toml`'s `[chat_filter]` into `settings` where `explicit` (`chat_guard.toml`) is
/// silent (`legacy::carry`): the line saying what was carried, None when nothing was. A section
/// that can't be carried is logged, and the settings stay as `chat_guard.toml` has them.
fn carry_legacy(
    host: &mut dyn ServerHost,
    settings: &mut Settings,
    explicit: &toml::Table,
) -> Option<String> {
    let file = host.instance_dir().join("server.toml");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            console(
                host,
                ConsoleLevel::Warn,
                &format!(
                    "cannot read server.toml ({error}): its [chat_filter] settings are not carried; config/{CONFIG} alone applies"
                ),
            );
            return None;
        }
    };
    match legacy::carry(settings, explicit, &text) {
        Ok(lines) if lines.is_empty() => None,
        Ok(lines) => Some(format!(
            "carried from server.toml [chat_filter] (set them in config/{CONFIG} to change them): {}",
            lines.join(", ")
        )),
        Err(error) => {
            console(
                host,
                ConsoleLevel::Warn,
                &format!(
                    "server.toml [chat_filter] was not carried ({error}); config/{CONFIG} alone applies"
                ),
            );
            None
        }
    }
}

/// Tells everyone; a source that is no player gets the line as the command's answer too.
fn announce(host: &mut dyn ServerHost, source: &CommandSource, line: &str) -> Flow {
    let _ = host.messages().broadcast(coloured(line, "yellow"));
    if !matches!(source, CommandSource::Player { .. }) {
        let _ = host.commands().feedback(Text::literal(line));
    }
    Flow::Cancel
}

/// A refusal that is a hit.
#[derive(Clone, Copy)]
struct Hit {
    category: Category,
    penalty: Penalty,
}

/// What the mod keeps while the server runs.
struct Guard {
    /// `enabled` in the configuration.
    on: bool,
    state: State,
    levels: Levels,
    ignores: Ignores,
    /// Why `ignores.json` didn't load: it is left as it is, and the lists can't change until it
    /// is fixed and the server restarted.
    ignores_broken: Option<String>,
    directory: PathBuf,
    /// The players on, by UUID.
    online: HashMap<u128, String>,
    /// Staff alerts for the next tick: `player_command` can reach nobody.
    alerts: Vec<String>,
    /// Players whose anvil name is being refused: every key typed asks again, one line is logged.
    anvil: HashSet<u128>,
    ticks: u64,
}

impl Guard {
    fn new(
        settings: Settings,
        lists: Lists,
        ignores: Result<Ignores, String>,
        directory: PathBuf,
    ) -> Self {
        let (ignores, ignores_broken) = match ignores {
            Ok(ignores) => (ignores, None),
            Err(error) => (Ignores::default(), Some(error)),
        };
        Self {
            on: settings.enabled.0,
            state: State::new(settings, lists),
            levels: Levels::default(),
            ignores,
            ignores_broken,
            directory,
            online: HashMap::new(),
            alerts: Vec::new(),
            anvil: HashSet::new(),
            ticks: 0,
        }
    }

    /// Writes one refused text to the log.
    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        player: u128,
        name: &str,
        place: Place,
        reason: Reason,
        level: u32,
        action: &str,
        text: &str,
    ) -> Result<(), String> {
        let path = &self.state.settings.log.0;
        if path.is_empty() {
            return Ok(());
        }
        let line = log::Entry {
            now: now(),
            name,
            player,
            place: place.name(),
            rule: reason.name(),
            level,
            action,
            text,
        }
        .line();
        log::append(&self.directory.join(path), &line).map_err(|error| format!("{path}: {error}"))
    }

    /// The first of `texts` that is refused, else each one's verdict, with the alert lists heard.
    fn check(
        &mut self,
        player: u128,
        name: &str,
        place: Place,
        texts: &[&str],
    ) -> Result<Vec<Verdict>, (Reason, u32)> {
        let at = now();
        let mut verdicts = Vec::with_capacity(texts.len());
        let mut alerted = false;
        for text in texts {
            if !alerted
                && place != Place::Anvil
                && let Some(list) = self.state.lists.alert(text).map(str::to_owned)
            {
                alerted = true;
                let line = format!(
                    "{name}'s {} matched {list}: {}",
                    place.name(),
                    log::one_line(text, 256)
                );
                // Logged too: no one may be there to read the alert.
                if let Err(error) = self.record(player, name, place, Reason::Word, 0, "alert", text)
                {
                    self.alerts.push(format!("cannot log: {error}"));
                }
                self.alerts.push(line);
            }
            match rules::check(&mut self.state, player, place, text, at) {
                Verdict::Block { reason, score } => return Err((reason, score)),
                verdict => verdicts.push(verdict),
            }
        }
        Ok(verdicts)
    }

    /// Counts a refusal, logs it and queues the staff alert. A chat line or message command from a
    /// player whose mute of ours should still run got past the punishments mod, which drops a
    /// muted player's lines before this mod hears them: an operator lifted the mute and gives the
    /// player a clean start.
    #[allow(clippy::too_many_arguments)]
    fn refuse(
        &mut self,
        player: u128,
        name: &str,
        place: Place,
        reason: Reason,
        score: u32,
        text: &str,
    ) -> (Option<Hit>, Option<String>) {
        let at = now();
        let hit = reason.category().filter(|_| score > 0).map(|category| {
            if matches!(place, Place::Chat | Place::Command) && self.levels.muted(player, at) {
                self.levels.forget(player);
            }
            let ladder = match category {
                Category::Words => self.state.settings.punish.words,
                Category::Spam => self.state.settings.punish.spam,
                Category::Ads => self.state.settings.punish.ads,
            };
            Hit {
                category,
                penalty: self.levels.strike(player, category, &ladder, at),
            }
        });
        let (level, action) = hit.map_or((0, "refused"), |hit| {
            (hit.penalty.level, hit.penalty.name())
        });
        if let Some(hit) = hit
            && hit.penalty.alert
        {
            self.alerts.push(format!(
                "{name}'s {} was refused ({}, hit {level}: {action})",
                place.name(),
                reason.name()
            ));
        }
        let failed = self
            .record(player, name, place, reason, level, action, text)
            .err();
        (hit, failed)
    }
}

#[derive(Default)]
struct ChatGuard {
    guard: Mutex<Option<Guard>>,
}

/// A word list's text: a regular file of at most `LIST_MAX` bytes. The kind is checked before
/// opening (a pipe would block the open) and again on the opened file, and the read itself stops
/// past the limit, whatever the file did in between.
fn read_list(path: &std::path::Path) -> Result<String, String> {
    if !std::fs::metadata(path)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("not a regular file".to_owned());
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a regular file".to_owned());
    }
    read_bounded(file, LIST_MAX)
}

/// At most `limit` bytes of UTF-8 from `reader`; more is an error, found by reading one byte past.
fn read_bounded(reader: impl std::io::Read, limit: u64) -> Result<String, String> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!("more than {limit} bytes"));
    }
    String::from_utf8(bytes).map_err(|_| "not UTF-8".to_owned())
}

/// The word lists `settings` name, read from `directory`, and a warning for each that couldn't
/// be: without a list that may have replaced it, the built-in one holds. The one path for a
/// normal start, a reload and the start on a refused config.
fn load_lists(directory: &std::path::Path, settings: &Settings) -> (Lists, Vec<String>) {
    let mut default_list = settings.words.default_list;
    let mut extra: Vec<(String, Action, String)> = Vec::new();
    let mut warnings = Vec::new();
    for list in &settings.words.lists {
        match read_list(&directory.join(&list.file)) {
            Ok(text) => extra.push((list.file.clone(), list.action, text)),
            Err(error) => {
                default_list = true;
                warnings.push(format!(
                    "cannot read {}: {error}; using the built-in list",
                    list.file
                ));
            }
        }
    }
    (Lists::new(default_list, &extra), warnings)
}

impl ChatGuard {
    fn lock(&self) -> MutexGuard<'_, Option<Guard>> {
        self.guard.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `f` while the mod is on. No host call may be made inside: one may call back.
    fn with<R>(&self, f: impl FnOnce(&mut Guard) -> R) -> Option<R> {
        self.lock().as_mut().filter(|g| g.on).map(f)
    }

    /// Who is on is kept also while the mod is off, so that a reload finds them.
    fn track<R>(&self, f: impl FnOnce(&mut Guard) -> R) -> Option<R> {
        self.lock().as_mut().map(f)
    }

    /// Reads the configuration and the lists. On error the running one stays.
    fn configure(&self, host: &mut dyn ServerHost) -> Result<String, String> {
        let path = ConfigPath::new(CONFIG).expect("static config name");
        let (mut settings, explicit) = match host.config_files().read(&path) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).map_err(|_| "not UTF-8".to_owned())?;
                let settings = Settings::parse(&text)?;
                let explicit: toml::Table = toml::from_str(&text).map_err(|e| e.to_string())?;
                (settings, explicit)
            }
            Err(ConfigFileError::NotFound) => (Settings::default(), toml::Table::new()),
            Err(error) => return Err(error.to_string()),
        };
        let carried = carry_legacy(host, &mut settings, &explicit);
        let directory = host.instance_dir();
        let (lists, warnings) = load_lists(&directory, &settings);
        for warning in warnings {
            console(host, ConsoleLevel::Warn, &warning);
        }
        let on = settings.enabled.0;
        let mut summary = if on {
            format!("on, {} listed words", lists.words())
        } else {
            "off (enabled = false)".to_owned()
        };
        if let Some(carried) = carried {
            summary.push_str(&format!("; {carried}"));
        }
        // The node's default level is fixed when the server starts.
        if settings.staff.bypass_level != perm::declared_bypass_level() {
            summary.push_str(&format!(
                "; staff.bypass_level {} takes effect at the next start (chat-guard.bypass is at level {})",
                settings.staff.bypass_level,
                perm::declared_bypass_level()
            ));
        }
        self.start(host, settings, lists, directory);
        Ok(summary)
    }

    /// Takes a configuration: what happened so far is kept.
    fn start(
        &self,
        host: &mut dyn ServerHost,
        settings: Settings,
        lists: Lists,
        directory: PathBuf,
    ) {
        {
            let mut slot = self.lock();
            if let Some(guard) = slot.as_mut() {
                guard.on = settings.enabled.0;
                guard.state.reconfigure(settings, lists);
                return;
            }
        }
        let path = ConfigPath::new(IGNORES).expect("static data name");
        let ignores = match host.data_files().read(&path) {
            Ok(bytes) => Ignores::from_json(&bytes),
            Err(ConfigFileError::NotFound) => Ok(Ignores::default()),
            Err(error) => Err(error.to_string()),
        }
        .inspect_err(|error| {
            console(
                host,
                ConsoleLevel::Warn,
                &format!(
                    "cannot read {IGNORES} ({error}): it is left as it is, nobody's ignores apply, and /ignore changes nothing until it is fixed and the server restarted"
                ),
            );
        });
        *self.lock() = Some(Guard::new(settings, lists, ignores, directory));
    }

    /// Notes whether the player's operator level puts them above the checks.
    fn refresh_staff(&self, host: &mut dyn ServerHost, player: u128) {
        if self.with(|_| ()).is_none() {
            return;
        }
        let staff = perm::has(host, player, perm::BYPASS);
        self.with(|g| g.state.set_staff(player, staff));
    }

    /// Checks a player's texts. `Ok` holds each one's verdict (none a block); `Err` is a refusal,
    /// its punishment already carried out, with the line to give the sender. `joined` is what the
    /// log shows.
    #[allow(clippy::too_many_arguments)]
    fn hear(
        &self,
        host: &mut dyn ServerHost,
        player: u128,
        name: &str,
        place: Place,
        texts: &[&str],
        joined: &str,
    ) -> Result<Vec<Verdict>, Option<String>> {
        self.refresh_staff(host, player);
        let Some(checked) = self.with(|g| {
            g.check(player, name, place, texts)
                .map_err(|(reason, score)| {
                    let (hit, failed) = g.refuse(player, name, place, reason, score, joined);
                    (reason, hit, failed)
                })
        }) else {
            return Ok(Vec::new());
        };
        checked.map_err(|(reason, hit, failed)| {
            if let Some(failed) = failed {
                console(host, ConsoleLevel::Warn, &format!("cannot log: {failed}"));
            }
            self.punish(host, player, name, place, reason, hit)
        })
    }

    /// Carries out what a hit leads to. Returns the line to give the sender: none when a ban or a
    /// kick took them off the server.
    fn punish(
        &self,
        host: &mut dyn ServerHost,
        player: u128,
        name: &str,
        place: Place,
        reason: Reason,
        hit: Option<Hit>,
    ) -> Option<String> {
        let Some(Hit { category, penalty }) = hit else {
            return Some(messages::refused(place, reason, false));
        };
        let refused = messages::refused(place, reason, penalty.warn);
        let Some(handle) = host.player(player) else {
            return Some(refused);
        };
        let done = |host: &mut dyn ServerHost, what: &str| {
            console(
                host,
                ConsoleLevel::Info,
                &format!("{what} {name} ({}, hit {})", reason.name(), penalty.level),
            );
        };
        let failed = |host: &mut dyn ServerHost, what: &str, why: &str| {
            console(
                host,
                ConsoleLevel::Warn,
                &format!("could not {what} {name} ({}): {why}", reason.name()),
            );
        };
        // What came of it, after the attempt the refusal line named: a log line and, for an
        // alerting hit, a staff alert.
        let outcome = |host: &mut dyn ServerHost, label: String| {
            let failed = self
                .with(|g| {
                    if penalty.alert {
                        g.alerts.push(format!(
                            "{name}: {label} ({}, hit {})",
                            reason.name(),
                            penalty.level
                        ));
                    }
                    g.record(player, name, place, reason, penalty.level, &label, "")
                        .err()
                })
                .flatten();
            if let Some(error) = failed {
                console(
                    host,
                    ConsoleLevel::Warn,
                    &format!("cannot write the log: {error}"),
                );
            }
        };
        // Asked once a hit, and only when it leads to a mute or a ban.
        let punishments = (penalty.mute_until.is_some() || penalty.ban_until.is_some())
            && escalate::plain_name(name)
            && escalate::punishments_installed(host);
        let at = now();
        if let Some(until) = penalty.ban_until {
            let reason_text = messages::ban(category);
            let mut why = None;
            // A command's success says it was handled, not that a ban was made: the live ban
            // list says whether one holds.
            if punishments {
                let command =
                    escalate::run(host, &escalate::ban_line(name, at, until, reason_text));
                let holds = escalate::ban_holds(host.ban_entry(player).as_ref(), until);
                match escalate::ban_result(command, holds) {
                    Ok(()) => {
                        done(host, "banned");
                        outcome(host, Outcome::Verified.label("ban"));
                        return None;
                    }
                    Err(error) => {
                        failed(host, "ban through the punishments mod", &error);
                        why = Some(error);
                    }
                }
            }
            // Without the punishments mod (or when its ban didn't take) the server's own
            // temporary ban.
            if handle.ban_until(host, until, reason_text)
                && escalate::ban_holds(host.ban_entry(player).as_ref(), until)
            {
                done(host, "banned");
                outcome(host, Outcome::Verified.label("ban"));
                return None;
            }
            failed(
                host,
                "ban",
                why.as_deref().unwrap_or("the server refused it"),
            );
            outcome(host, Outcome::Failed.label("ban"));
            let _ = handle.disconnect(host, red(refused));
            return None;
        }
        if let Some(until) = penalty.mute_until {
            // The engine has no mutes of its own: without the punishments mod nothing mutes.
            let command = punishments.then(|| {
                let line = escalate::mute_line(name, at, until, messages::punishment(category));
                escalate::run(host, &line).map(|fb| escalate::classify_mute_feedback(&fb))
            });
            match &command {
                Some(Ok(MuteReply::Confirmed(reply))) => console(
                    host,
                    ConsoleLevel::Info,
                    &format!(
                        "muted {name} ({}, hit {}): {reply}",
                        reason.name(),
                        penalty.level
                    ),
                ),
                Some(Ok(MuteReply::AlreadyMuted(reply))) => console(
                    host,
                    ConsoleLevel::Info,
                    &format!(
                        "{name} is already muted ({}, hit {}): {reply}",
                        reason.name(),
                        penalty.level
                    ),
                ),
                Some(Ok(MuteReply::Unconfirmed)) => console(
                    host,
                    ConsoleLevel::Info,
                    &format!(
                        "asked the punishments mod to mute {name} ({}, hit {}); unconfirmed",
                        reason.name(),
                        penalty.level
                    ),
                ),
                Some(Ok(MuteReply::Refused(reply))) => failed(host, "mute", reply),
                Some(Err(error)) => failed(host, "mute", error),
                None if escalate::plain_name(name) => {
                    failed(host, "mute", "skipped: no punishments mod takes /tempmute");
                }
                None => failed(host, "mute", "skipped: the name can't go into a command"),
            }
            let result = escalate::mute_outcome(command.as_ref());
            outcome(host, result.label("mute"));
            self.with(|g| {
                let window = match category {
                    Category::Words => g.state.settings.punish.words.window_minutes,
                    Category::Spam => g.state.settings.punish.spam.window_minutes,
                    Category::Ads => g.state.settings.punish.ads.window_minutes,
                };
                let disposition = match result {
                    Outcome::Confirmed | Outcome::AlreadyActive => MuteDisposition::Held,
                    Outcome::Unconfirmed => MuteDisposition::Unconfirmed,
                    Outcome::Refused | Outcome::Failed | Outcome::Verified => {
                        MuteDisposition::Failed
                    }
                };
                g.levels
                    .after_mute(player, category, disposition, window, at);
            });
        }
        if penalty.kick {
            if handle
                .disconnect(host, red(refused.clone()))
                .unwrap_or(false)
            {
                done(host, "kicked");
                // The server took the disconnect; nothing checks it after, so it isn't "verified".
                outcome(host, "kicked".to_owned());
                return None;
            }
            failed(host, "kick", "the server refused it");
            outcome(host, Outcome::Failed.label("kick"));
        }
        Some(refused)
    }

    fn send_alerts(&self, host: &mut dyn ServerHost) {
        let Some(alerts) = self.with(|g| std::mem::take(&mut g.alerts)) else {
            return;
        };
        if alerts.is_empty() {
            return;
        }
        for player in host.players().server_players() {
            if perm::has(host, player.uuid(), perm::ALERTS) {
                for alert in &alerts {
                    let _ = player.tell(host, coloured(format!("[Chat Guard] {alert}"), "yellow"));
                }
            }
        }
    }

    /// Writes the ignore lists; whether they were written.
    fn save_ignores(host: &mut dyn ServerHost, bytes: &[u8]) -> bool {
        let path = ConfigPath::new(IGNORES).expect("static data name");
        match host.data_files().write(&path, bytes) {
            Ok(()) => true,
            Err(error) => {
                console(
                    host,
                    ConsoleLevel::Warn,
                    &format!("cannot save {IGNORES}: {error}"),
                );
                false
            }
        }
    }

    /// `/ignore` and `/unignore` for the player who typed it; the line they read. A change is
    /// staged on a copy and kept only once it is written, so what a restart reads back is what
    /// applies.
    fn ignore_command(
        &self,
        host: &mut dyn ServerHost,
        player: u128,
        literal: &str,
        target: Option<&CommandArgumentValue>,
    ) -> Text {
        let other = match target {
            Some(CommandArgumentValue::Player(other)) => {
                other.name(&*host).map(|name| (other.uuid(), name))
            }
            _ => None,
        };
        let unignored = match target {
            Some(CommandArgumentValue::String(name)) => Some(name.as_str()),
            _ => None,
        };
        let Some((line, staged)) = self.with(|g| {
            if g.ignores_broken.is_some() {
                return (
                    red("Ignore lists can't change right now: the server couldn't read them. Staff have been told in the log."),
                    None,
                );
            }
            ignore_change(&g.ignores, player, literal, unignored, other.as_ref())
        }) else {
            return red("Chat Guard is off.");
        };
        if let Some(staged) = staged {
            if !Self::save_ignores(host, &staged.to_json()) {
                return red("Your ignore list couldn't be saved, so it is unchanged.");
            }
            self.with(|g| g.ignores = staged);
        }
        line
    }
}

/// What `/ignore` or `/unignore` does to `ignores`: the line the player reads, and the changed
/// lists when they change. The running lists are left as they are (the caller keeps the change
/// once it is saved).
fn ignore_change(
    ignores: &Ignores,
    player: u128,
    literal: &str,
    unignored: Option<&str>,
    other: Option<&(u128, String)>,
) -> (Text, Option<Ignores>) {
    let mut staged = ignores.clone();
    if literal == "unignore" {
        let Some(name) = unignored else {
            return (
                help_row(
                    "/unignore <player>",
                    "/unignore ",
                    false,
                    "stop ignoring a player",
                ),
                None,
            );
        };
        return match staged.remove(player, name) {
            Some(name) => (
                green(format!("You see {name}'s messages again.")),
                Some(staged),
            ),
            None => (red(format!("You weren't ignoring {name}.")), None),
        };
    }
    let Some((uuid, name)) = other else {
        let names = ignores.names(player);
        return if names.is_empty() {
            (gray("You aren't ignoring anyone."), None)
        } else {
            let joined = names.join(", ");
            (
                parts(&[("gray", "Ignored players: "), ("white", &joined)]),
                None,
            )
        };
    };
    if *uuid == player {
        (red("You can't ignore yourself."), None)
    } else if staged.add(player, *uuid, name) {
        let undo = format!("/unignore {name}");
        let msg = format!("You won't see {name}'s messages. ");
        (
            parts(&[("green", &msg), ("white", &undo), ("gray", " undoes it.")]),
            Some(staged),
        )
    } else {
        (red("Your ignore list is full."), None)
    }
}

#[mod_api::horizon_mod]
impl Hooks for ChatGuard {
    fn server_started(&self, host: &mut dyn ServerHost, event: &mut ServerStartedEvent) {
        if !event.dedicated {
            return;
        }
        match self.configure(host) {
            Ok(summary) => console(host, ConsoleLevel::Info, &summary),
            Err(error) => {
                // A mistake in the file must not leave the server unfiltered.
                console(
                    host,
                    ConsoleLevel::Error,
                    &format!("config/{CONFIG} was refused, using the defaults: {error}"),
                );
                let directory = host.instance_dir();
                let mut settings = Settings::default();
                if let Some(carried) = carry_legacy(host, &mut settings, &toml::Table::new()) {
                    console(host, ConsoleLevel::Info, &carried);
                }
                // The defaults with what `server.toml` carried, its list included.
                let (lists, warnings) = load_lists(&directory, &settings);
                for warning in warnings {
                    console(host, ConsoleLevel::Warn, &warning);
                }
                self.start(host, settings, lists, directory);
            }
        }
    }

    fn player_login(&self, host: &mut dyn ServerHost, event: &mut PlayerLoginEvent<'_>) -> Flow {
        let refused = self.with(|g| {
            if !g.state.settings.names.check {
                return None;
            }
            let (reason, _) = g
                .check(event.player, event.name, Place::Name, &[event.name])
                .err()?;
            let (_, failed) = g.refuse(
                event.player,
                event.name,
                Place::Name,
                reason,
                // A refused name is no hit: the player never got in.
                0,
                event.name,
            );
            Some((reason, failed))
        });
        let Some((reason, failed)) = refused.flatten() else {
            return Flow::Continue;
        };
        if let Some(failed) = failed {
            console(host, ConsoleLevel::Warn, &format!("cannot log: {failed}"));
        }
        *event.reason = Some(red(messages::refused(Place::Name, reason, false)));
        Flow::Cancel
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        self.track(|g| {
            g.online.insert(event.player, event.name.to_owned());
            g.state.joined(event.player, now());
        });
        self.refresh_staff(host, event.player);
    }

    fn player_logged_out(&self, _: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        self.track(|g| {
            g.online.remove(&event.player);
            g.anvil.remove(&event.player);
        });
    }

    /// After the punishments mod, which drops a muted player's lines: this mod hears only what
    /// is let through.
    #[listener(priority = -100)]
    fn server_chat(&self, host: &mut dyn ServerHost, event: &mut ServerChatEvent<'_>) -> Flow {
        let raw = event.raw_text;
        match self.hear(host, event.player, event.username, Place::Chat, &[raw], raw) {
            Ok(verdicts) => {
                if let Some(Verdict::Rewrite { text, .. }) = verdicts.into_iter().next() {
                    *event.message = Text::literal(text);
                }
                Flow::Continue
            }
            Err(notice) => {
                event.replies.extend(notice.map(red));
                Flow::Cancel
            }
        }
    }

    /// After the punishments mod, which refuses a muted player's messages.
    #[listener(priority = -100)]
    fn player_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerCommandEvent<'_>,
    ) -> Flow {
        let command = event.command;
        let Some(parsed) = self
            .with(|g| command::message(command, &g.state.settings.commands.messages))
            .flatten()
        else {
            return Flow::Continue;
        };
        self.refresh_staff(host, event.player);
        // A whisper to someone who ignores the sender is theirs not to get. A target that is no
        // account name (a selector, a UUID, a nickname) may reach anyone: while someone on
        // ignores the sender, it is refused.
        let ignored = parsed.target.filter(|t| *t != "@s").and_then(|target| {
            self.with(|g| {
                if g.state.is_staff(event.player) {
                    return None;
                }
                match g
                    .online
                    .iter()
                    .find(|(_, name)| name.eq_ignore_ascii_case(target))
                {
                    Some((uuid, name)) => {
                        g.ignores.ignores(*uuid, event.player).then(|| name.clone())
                    }
                    None => g
                        .online
                        .keys()
                        .any(|uuid| g.ignores.ignores(*uuid, event.player))
                        .then(|| target.to_owned()),
                }
            })
            .flatten()
        });
        match self.hear(
            host,
            event.player,
            event.name,
            Place::Command,
            &[parsed.text],
            command,
        ) {
            Ok(_) => match ignored {
                Some(name) => {
                    event
                        .replies
                        .push(red(format!("{name} isn't accepting your messages.")));
                    Flow::Cancel
                }
                None => Flow::Continue,
            },
            Err(notice) => {
                event.replies.extend(notice.map(red));
                Flow::Cancel
            }
        }
    }

    /// After the punishments mod, which refuses a muted player's sign text.
    #[listener(priority = -100)]
    fn sign_changed(&self, host: &mut dyn ServerHost, event: &mut SignChangedEvent<'_>) -> Flow {
        let written: Vec<&str> = event
            .lines
            .iter()
            .map(String::as_str)
            .filter(|line| !line.trim().is_empty())
            .collect();
        if written.is_empty() {
            return Flow::Continue;
        }
        // The whole sign first, for a word broken over two lines, then each line.
        let whole = written.join(" ");
        let shown = written.join(" | ");
        let mut texts = vec![whole.as_str()];
        texts.extend(event.lines.iter().map(String::as_str));
        match self.hear(host, event.player, event.name, Place::Sign, &texts, &shown) {
            Ok(verdicts) => {
                for (line, verdict) in event.lines.iter_mut().zip(verdicts.into_iter().skip(1)) {
                    if let Verdict::Rewrite { text, .. } = verdict {
                        *line = text;
                    }
                }
                // A censored word broken over two lines is in no line alone, so no line's
                // rewrite hides it: the sign is refused.
                let after: Vec<&str> = event
                    .lines
                    .iter()
                    .map(String::as_str)
                    .filter(|line| !line.trim().is_empty())
                    .collect();
                let after = after.join(" ");
                if self
                    .with(|g| g.state.lists.censored(&after).is_some())
                    .unwrap_or(false)
                {
                    self.tell(host, event.player, Some(messages::why(Reason::Word)));
                    return Flow::Cancel;
                }
                Flow::Continue
            }
            Err(notice) => {
                self.tell(host, event.player, notice);
                Flow::Cancel
            }
        }
    }

    /// After the punishments mod, which refuses a muted player's book edits.
    #[listener(priority = -100)]
    fn player_edit_book_text(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerEditBookTextEvent<'_>,
    ) -> Flow {
        let texts: Vec<&str> = event
            .title
            .into_iter()
            .chain(event.page_texts.iter().map(String::as_str))
            .collect();
        let shown = texts.join(" | ");
        match self.hear(host, event.player, event.name, Place::Book, &texts, &shown) {
            Ok(_) => Flow::Continue,
            Err(notice) => {
                self.tell(host, event.player, notice);
                Flow::Cancel
            }
        }
    }

    /// After the punishments mod, which refuses a muted player's anvil renames.
    #[listener(priority = -100)]
    fn anvil_update(&self, host: HostSide<'_>, event: &mut AnvilUpdateEvent<'_>) -> Flow {
        let HostSide::Server(host) = host else {
            return Flow::Continue;
        };
        let Some(typed) = event.update.name.clone().filter(|n| !n.trim().is_empty()) else {
            return Flow::Continue;
        };
        let player = event.player;
        let refused = self.with(|g| {
            let name = g.online.get(&player).cloned().unwrap_or_default();
            let Err((reason, _)) = g.check(player, &name, Place::Anvil, &[&typed]) else {
                g.anvil.remove(&player);
                return None;
            };
            // The client renames at every key typed: refused, never a hit, logged once.
            let failed = g
                .anvil
                .insert(player)
                .then(|| g.refuse(player, &name, Place::Anvil, reason, 0, &typed).1)
                .flatten();
            Some((reason, failed))
        });
        let Some((reason, failed)) = refused.flatten() else {
            return Flow::Continue;
        };
        if let Some(failed) = failed {
            console(host, ConsoleLevel::Warn, &format!("cannot log: {failed}"));
        }
        if let Some(handle) = host.player(player) {
            let line = messages::refused(Place::Anvil, reason, false);
            let _ = handle.action_bar(host, red(line));
        }
        Flow::Cancel
    }

    fn chat_recipient(&self, _: &mut dyn ServerHost, event: &mut ChatRecipientEvent<'_>) -> Flow {
        let hidden = self.with(|g| {
            event.sender != event.recipient
                && !g.state.is_staff(event.sender)
                && g.ignores.ignores(event.recipient, event.sender)
        });
        if hidden == Some(true) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        self.send_alerts(host);
        let Some(refresh) = self.with(|g| {
            g.ticks += 1;
            if g.ticks.is_multiple_of(1200) {
                let at = now();
                let online: HashSet<u128> = g.online.keys().copied().collect();
                g.state.prune(&online, at);
                g.levels.prune(at);
            }
            // `/op` and `/deop` are picked up within five seconds.
            if g.ticks.is_multiple_of(100) {
                g.online.keys().copied().collect()
            } else {
                Vec::new()
            }
        }) else {
            return;
        };
        for player in refresh {
            self.refresh_staff(host, player);
        }
    }

    fn permission_gather_nodes(&self, event: &mut PermissionGatherNodesEvent<'_>) {
        perm::declare(event.nodes);
    }

    /// Each staff command behind its node, at the node's default level for the built-in handler.
    fn register_node_commands(
        &self,
        _: &mut dyn ServerHost,
        event: &mut RegisterNodeCommandsEvent<'_>,
    ) {
        for (node, usage) in command::STAFF {
            event
                .commands
                .push(Command::op(usage, perm::level(node)).with_node(&perm::node(node)));
        }
    }

    fn register_commands(&self, _: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        event.commands.push(Command::new("chatguard"));
        event.commands.push(Command::new("chatguard help"));
        event.commands.push(Command::new("chatguard ignores"));
        event.commands.push(Command::new("ignore [player:player]"));
        event.commands.push(Command::new("unignore"));
        event
            .commands
            .push(Command::new("unignore <player:player_name>"));
    }

    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut RunModCommandEvent<'_>,
    ) -> Flow {
        let Some(literal) = event.command.literals.first() else {
            return Flow::Continue;
        };
        let sub = event.command.literals.get(1).map(String::as_str);
        let literal = match (literal.as_str(), sub) {
            ("chatguard", None | Some("help")) => {
                let lines = help_lines(|node| perm::allowed(host, event.source, node));
                send_lines(host, &lines);
                return Flow::Cancel;
            }
            ("chatguard", Some("ignores")) => "ignore",
            ("chatguard", Some("reload")) => "chatguard",
            ("chatguard", _) => return Flow::Continue,
            (root, _) => root,
        };
        // The server gates these by their nodes already; the console and a handler that failed
        // are checked here too.
        if let Some(node) = command::node_of(literal)
            && !perm::allowed(host, event.source, node)
        {
            let _ = host
                .commands()
                .feedback(red("You don't have permission to do that."));
            return Flow::Cancel;
        }
        let reply = match literal {
            "chatguard" => match self.configure(host) {
                Ok(summary) => green(format!("Chat Guard reloaded: {summary}")),
                Err(error) => red(format!(
                    "Chat Guard kept the previous configuration: {error}"
                )),
            },
            "slowmode" => {
                let Some(CommandArgumentValue::Integer(seconds)) =
                    event.command.argument("seconds")
                else {
                    let reply = match self.with(|g| g.state.slow_seconds) {
                        None => red("Chat Guard is off."),
                        Some(0) => parts(&[
                            ("gray", "Slow mode: "),
                            ("red", "off"),
                            ("dark_gray", " — "),
                            ("white", "/slowmode <seconds>"),
                        ]),
                        Some(s) => {
                            let val = format!("1 message / {s}s");
                            parts(&[
                                ("gray", "Slow mode: "),
                                ("green", &val),
                                ("dark_gray", " — "),
                                ("white", "/slowmode 0"),
                                ("gray", " to disable"),
                            ])
                        }
                    };
                    let _ = host.commands().feedback(reply);
                    return Flow::Cancel;
                };
                let seconds = u32::try_from(*seconds).unwrap_or(0).min(3600);
                if self.with(|g| g.state.slow_seconds = seconds).is_none() {
                    red("Chat Guard is off.")
                } else if seconds == 0 {
                    return announce(host, event.source, "Slow mode is off.");
                } else {
                    let line = format!("Slow mode: one message every {seconds} s.");
                    return announce(host, event.source, &line);
                }
            }
            "chatlock" => match self.with(|g| {
                g.state.locked = !g.state.locked;
                g.state.locked
            }) {
                None => red("Chat Guard is off."),
                Some(true) => return announce(host, event.source, "Chat is locked."),
                Some(false) => return announce(host, event.source, "Chat is open again."),
            },
            "clearchat" => {
                if self.with(|_| ()).is_none() {
                    red("Chat Guard is off.")
                } else {
                    for player in host.players().server_players() {
                        for _ in 0..CLEAR_LINES {
                            let _ = player.tell(host, Text::literal(""));
                        }
                    }
                    return announce(host, event.source, "Chat was cleared.");
                }
            }
            "ignore" | "unignore" => {
                let CommandSource::Player { player, .. } = event.source else {
                    let _ = host
                        .commands()
                        .feedback(red("Only players ignore each other."));
                    return Flow::Cancel;
                };
                self.ignore_command(
                    host,
                    player.uuid(),
                    literal,
                    event.command.argument("player"),
                )
            }
            _ => return Flow::Continue,
        };
        let _ = host.commands().feedback(reply);
        Flow::Cancel
    }
}

impl ChatGuard {
    fn tell(&self, host: &mut dyn ServerHost, player: u128, line: Option<String>) {
        if let (Some(line), Some(handle)) = (line, host.player(player)) {
            let _ = handle.tell(host, red(line));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chatlock_access_only_adds_chatlock_to_public_help() {
        let host = mod_api::testing::FakeHost::new();
        let rows = help_lines(|node| node == perm::CHATLOCK);
        let commands: Vec<_> = rows
            .iter()
            .skip(1)
            .map(|row| row.children[0].render(&host))
            .collect();
        assert_eq!(
            commands,
            [
                "/ignore [player]",
                "/unignore <player>",
                "/chatguard ignores",
                "/chatlock"
            ]
        );
    }

    #[test]
    fn ignores_alias_lists_only_the_callers_ignored_players() {
        let mut host = mod_api::testing::FakeHost::new();
        host.join(1, 100);
        let source = CommandSource::Player {
            player: (&host as &dyn ServerHost).player(1).unwrap(),
            permission: mod_api::PermissionLevel::from_level(0),
        };
        let mut ignores = Ignores::default();
        ignores.add(1, 2, "Bob");
        ignores.add(2, 3, "Eve");
        let guard = ChatGuard::default();
        *guard.lock() = Some(Guard::new(
            Settings::default(),
            Lists::new(false, &[]),
            Ok(ignores),
            PathBuf::new(),
        ));
        let command = mod_api::CommandInvocation::new(
            vec!["chatguard".into(), "ignores".into()],
            vec![],
            mod_api::DimensionKey::OVERWORLD,
            [0.0; 3],
        );
        let mut event = RunModCommandEvent {
            source: &source,
            command: &command,
            cancelled: false,
        };
        assert_eq!(guard.run_mod_command(&mut host, &mut event), Flow::Cancel);
        assert_eq!(
            host.commands.feedback[0].render(&host),
            "Ignored players: Bob"
        );
    }

    #[test]
    fn a_word_list_past_the_cap_is_refused_unread() {
        let dir = std::env::temp_dir().join(format!("chat-guard-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.txt");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(LIST_MAX + 1)
            .unwrap();
        assert!(read_list(&path).is_err());
        std::fs::write(&path, "word\n").unwrap();
        assert_eq!(read_list(&path).unwrap(), "word\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_ignore_change_is_staged_not_applied() {
        let live = Ignores::default();
        let bob = (2_u128, "Bob".to_owned());
        let (_, staged) = ignore_change(&live, 1, "ignore", None, Some(&bob));
        let staged = staged.expect("a change to save");
        assert!(staged.ignores(1, 2));
        assert!(!live.ignores(1, 2), "nothing applies before it is saved");
        let (_, undone) = ignore_change(&staged, 1, "unignore", Some("bob"), None);
        assert!(!undone.expect("a change to save").ignores(1, 2));
        assert!(staged.ignores(1, 2));
    }

    #[test]
    fn a_read_stops_past_the_limit_whatever_the_size_said() {
        use std::io::Read as _;
        // A file that grows after its size was checked reads like an endless one.
        let endless = std::io::repeat(b'a').take(LIST_MAX * 4);
        assert!(read_bounded(endless, LIST_MAX).is_err());
        assert_eq!(read_bounded(&b"word\n"[..], LIST_MAX).unwrap(), "word\n");
        let dir = std::env::temp_dir().join(format!("chat-guard-dir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_list(&dir).is_err(), "a folder is no list");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_lists_a_start_names_are_read_on_every_path() {
        let dir = std::env::temp_dir().join(format!("chat-guard-lists-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("old.txt"), "zorp\nblarg\n").unwrap();
        // What a carried `words_file` makes of the defaults on a refused config.
        let mut settings = Settings::default();
        settings.words.default_list = false;
        settings.words.lists.push(rules::settings::ExtraList {
            file: "old.txt".into(),
            action: Action::Block,
        });
        let (lists, warnings) = load_lists(&dir, &settings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            lists.words(),
            2,
            "the carried list, in place of the built-in one"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
