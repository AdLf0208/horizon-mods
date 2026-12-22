//! The server half of proximity voice chat on a Horizon dedicated server. The relay (`relay/`, plain
//! Rust with its tests over real UDP sockets) opens its UDP port when the first voice chat client asks
//! for a secret, hears the clients' `voicechat:` plugin channels, and tracks visible voice participants
//! each tick. A player without a voice chat client is never sent anything.
mod config;
pub mod relay;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mod_api::{
    ConsoleLevel, Flow, Hooks, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError,
    PayloadId, PlayerLoggedOutEvent, Registrar, RegistrationContext, ServerHost,
    ServerStartedEvent, ServerStoppingEvent, ServerTickEvent, ServerTickPhase, Text,
};

use config::load;
use relay::{Config, Player, Server, proto};

const ID: &str = "voicechat_server";
/// Messages to one player a tick at most, so a burst doesn't fill the connection.
const PER_TICK: usize = 24;
/// After the port failed to open, wait this long before trying again.
const RETRY: Duration = Duration::from_secs(60);

/// What a client sends the server, each with its handler.
const FROM_CLIENT: [&str; 5] = [
    proto::REQUEST_SECRET,
    proto::UPDATE_STATE,
    proto::CREATE_GROUP,
    proto::SET_GROUP,
    proto::LEAVE_GROUP,
];
/// What the server sends a client: declared so that `send_payload` takes them.
const TO_CLIENT: [&str; 7] = [
    proto::SECRET,
    proto::STATE,
    proto::STATES,
    proto::REMOVE_STATE,
    proto::JOINED_GROUP,
    proto::ADD_GROUP,
    proto::REMOVE_GROUP,
];

enum Relay {
    Off,
    Running(Arc<Server>),
    Failed(Instant),
}

struct State {
    /// None until a dedicated server started, or when its config does not read: the mod does nothing.
    config: Option<Config>,
    relay: Relay,
    requests: BTreeSet<u128>,
}

static STATE: Mutex<State> = Mutex::new(State {
    config: None,
    relay: Relay::Off,
    requests: BTreeSet::new(),
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn log(host: &mut dyn ServerHost, level: ConsoleLevel, line: &str) {
    let _ = host.messages().console_log(ID, level, line);
}

/// The global tick sees local and remote players through the shared regional roster.
/// Only a confirmed visible player with a known position can participate.
fn visible_player(host: &dyn ServerHost, uuid: u128) -> Option<Player> {
    let player = host.player(uuid)?;
    if player.hidden(host) != Some(None) {
        return None;
    }
    Some(Player {
        uuid,
        name: player.name(host)?,
        dimension: player.dimension(host)?.to_string(),
        position: player.entity().position(host)?,
    })
}

/// The running relay, if any. Never held while calling the host.
fn running() -> Option<Arc<Server>> {
    match &state().relay {
        Relay::Running(server) => Some(server.clone()),
        _ => None,
    }
}

/// Only the global tick starts the relay, so simultaneous requests on two regions
/// cannot race to bind the socket and overwrite a successful start with a failure.
fn relay_for_tick(host: &mut dyn ServerHost, requested: bool) -> Option<Arc<Server>> {
    let config = {
        let state = state();
        if let Relay::Running(server) = &state.relay {
            return Some(server.clone());
        }
        if !requested {
            return None;
        }
        if let Relay::Failed(at) = state.relay
            && at.elapsed() < RETRY
        {
            return None;
        }
        state.config.clone().filter(|c| c.enabled)?
    };
    match Server::start(config.clone()) {
        Ok(server) => {
            let at = server
                .local_addr()
                .map(|a| a.to_string())
                .unwrap_or_default();
            log(
                host,
                ConsoleLevel::Info,
                &format!("relaying voices on UDP {at}"),
            );
            let server = Arc::new(server);
            state().relay = Relay::Running(server.clone());
            Some(server)
        }
        Err(e) => {
            log(
                host,
                ConsoleLevel::Warn,
                &format!("not started on UDP {}:{}: {e}", config.bind, config.port),
            );
            state().relay = Relay::Failed(Instant::now());
            None
        }
    }
}

/// A message from a player's client on one of the `voicechat:` channels.
struct FromPlayer(&'static str);

impl IPayloadHandler for FromPlayer {
    fn handle(
        &self,
        payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let failed = |e| PayloadHandleError::Failed(format!("{e:?}"));
        let player = context.player().map_err(failed)?;
        let host = context.server_host().map_err(failed)?;
        let uuid = player.uuid();
        if player.hidden(host) != Some(None) {
            if let Some(server) = running() {
                server.left(uuid);
            }
            return Ok(());
        }
        if self.0 == proto::REQUEST_SECRET {
            if payload.0 == proto::COMPATIBILITY_VERSION.to_be_bytes() {
                state().requests.insert(uuid);
            }
        } else if let Some(server) = running() {
            server.message(uuid, self.0, &payload.0);
        }
        Ok(())
    }
}

/// Refresh only voice participants, including new requests. Removing a hidden player
/// revokes their UDP key and group membership before the next roster is sent.
fn tick(host: &mut dyn ServerHost) {
    let requests = std::mem::take(&mut state().requests);
    let Some(server) = relay_for_tick(host, !requests.is_empty()) else {
        // Clients ask once: keep their requests for when the port opens.
        state().requests.extend(requests);
        return;
    };
    let mut participants = server.participants();
    participants.extend(&requests);
    if participants.is_empty() {
        return;
    }
    let players = participants
        .into_iter()
        .filter_map(|uuid| visible_player(host, uuid))
        .collect();
    server.tick(players);
    for uuid in requests {
        server.message(
            uuid,
            proto::REQUEST_SECRET,
            &proto::COMPATIBILITY_VERSION.to_be_bytes(),
        );
    }
    for (player, channel, data) in server.outgoing(PER_TICK) {
        let Some(player) = host.player(player) else {
            continue;
        };
        // Best effort, as a voice message is: a player who just left, or a full queue, drops it.
        let _ = player.send_payload(host, &PayloadId(channel), PayloadBytes(data));
    }
}

/// Reads the config. A file that does not read leaves the mod off at the start and the previous
/// settings running on a reload.
fn configure(host: &mut dyn ServerHost, reload: bool) -> Result<Config, String> {
    match load(host) {
        Ok(config) => {
            state().config = Some(config.clone());
            Ok(config)
        }
        Err(e) => {
            if !reload {
                state().config = None;
            }
            Err(e)
        }
    }
}

fn status() -> Vec<Text> {
    let state = state();
    let (colour, label) = match (&state.config, &state.relay) {
        (None, _) => ("red", "off (config does not read)"),
        (_, Relay::Running(_)) => ("green", "running"),
        (Some(c), _) if !c.enabled => ("yellow", "off (enabled = false)"),
        (_, Relay::Failed(_)) => ("red", "port not open"),
        (_, Relay::Off) => ("green", "waiting for the first client"),
    };
    let mut lines = vec![
        bold_gold("Voice chat"),
        parts(&[("gray", "  Relay: "), (colour, label)]),
    ];
    if let Relay::Running(server) = &state.relay {
        let stats = server.stats();
        let at = server
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_default();
        lines.push(parts(&[
            ("gray", "  UDP "),
            ("white", &at),
            ("dark_gray", " · "),
            ("white", &format!("{} clients", stats.clients)),
            ("dark_gray", " · "),
            ("white", &format!("{} connected", stats.connected)),
            ("dark_gray", " · "),
            ("white", &format!("{} groups", stats.groups)),
        ]));
        if state.config.as_ref().is_some_and(|c| !c.enabled) {
            lines.push(parts(&[(
                "yellow",
                "  enabled = false is set: the relay stops at the next restart",
            )]));
        }
    }
    lines
}

fn command(host: &mut dyn ServerHost, words: &[String]) -> Vec<Text> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["voicechat"] | ["voicechat", "help"] => vec![
            bold_gold("Voice chat"),
            help_row(
                "/voicechat status",
                "/voicechat status",
                true,
                "show the relay and its clients",
            ),
            help_row(
                "/voicechat reload",
                "/voicechat reload",
                false,
                "reload config/voicechat_server.toml",
            ),
        ],
        ["voicechat", "status"] => status(),
        ["voicechat", "reload"] => match configure(host, true) {
            Err(e) => vec![coloured(
                format!("Voice chat kept the previous configuration: {e}"),
                "red",
            )],
            Ok(_) if running().is_some() => vec![parts(&[
                ("gray", "Voice chat reloaded: "),
                (
                    "yellow",
                    "the open port keeps its settings until the server restarts",
                ),
            ])],
            Ok(_) => vec![coloured("Voice chat reloaded", "gray")],
        },
        _ => Vec::new(),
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

#[derive(Default)]
struct VoiceChat;

#[mod_api::horizon_mod]
impl Hooks for VoiceChat {
    /// The `voicechat:` channels: plain plugin channels, which a client with a voice chat mod uses
    /// and a vanilla client never does.
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let mut payloads = r.payload_handlers();
        let mut view = payloads.registrar("1");
        for channel in FROM_CLIENT {
            view.play_raw(
                PayloadId(channel.into()),
                Some(Arc::new(FromPlayer(channel))),
            );
        }
        for channel in TO_CLIENT {
            view.play_raw(PayloadId(channel.into()), None);
        }
    }

    fn server_started(&self, host: &mut dyn ServerHost, event: &mut ServerStartedEvent) {
        if !event.dedicated {
            return;
        }
        match configure(host, false) {
            Ok(config) if config.enabled => log(
                host,
                ConsoleLevel::Info,
                &format!(
                    "on: opens UDP {}:{} when the first voice chat client asks",
                    config.bind, config.port
                ),
            ),
            Ok(_) => log(host, ConsoleLevel::Info, "off (enabled = false)"),
            Err(e) => log(host, ConsoleLevel::Error, &format!("off, {e}")),
        }
    }

    /// The world closing: the port closes too.
    fn server_stopping(&self, _: &mut dyn ServerHost, _: &mut ServerStoppingEvent) {
        let relay = {
            let mut state = state();
            state.requests.clear();
            state.config = None;
            std::mem::replace(&mut state.relay, Relay::Off)
        };
        drop(relay);
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            tick(host);
        }
    }

    /// A player left: the relay forgets them and tells the others.
    fn player_logged_out(&self, _: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        state().requests.remove(&event.player);
        if let Some(server) = running() {
            server.left(event.player);
        }
    }

    fn register_commands(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        for usage in [
            "voicechat",
            "voicechat help",
            "voicechat status",
            "voicechat reload",
        ] {
            event.commands.push(mod_api::Command::op(usage, 3));
        }
    }

    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> Flow {
        let lines = command(host, &event.command.literals);
        if lines.is_empty() {
            return Flow::Continue;
        }
        for line in lines {
            let _ = host.commands().feedback(line);
        }
        Flow::Cancel
    }
}
