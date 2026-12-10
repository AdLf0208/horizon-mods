//! Alts, a native server mod: IP history and alt detection for dedicated servers. It records the
//! address each player logs in from, answers `/alts` and `/iphistory` (addresses only for holders
//! of `alts.ip`) and alerts staff when a player who shares an address with a banned account, or
//! has used a banned address, joins.
//!
//! `history.rs` holds the records and their files, `report.rs` the lines (pure), `command.rs` the
//! commands, `perm.rs` the nodes and `messages.rs` every line.

mod command;
mod history;
mod messages;
mod perm;
mod report;

use std::sync::Mutex;

use history::{History, now};
use messages::Messages;
use mod_api::{Flow, Hooks, ServerHost, ServerTickPhase};

#[derive(Default)]
struct Mod;

const CONFIG: &str = "alts/alts.toml";
const MESSAGES: &str = "alts/messages.toml";
const DEFAULT_CONFIG: &str = "# Days an address is kept after the player last used it. 0 keeps addresses for good.\n\
     retention-days = 90\n\
     # Accounts examined per player on a lookup or login, the most recently seen first. A shared address (a carrier or VPN) can have thousands. 0 examines all.\n\
     max-alts-per-address = 50\n\
     # Most player files kept. Past it the least recently seen are removed, with a log line. 0 keeps all.\n\
     max-accounts = 100000\n";
const DAY: i64 = 86_400_000;
/// How often addresses past their retention are removed while the server runs.
const PURGE_EVERY: i64 = 3_600_000;

#[derive(serde::Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct Config {
    #[serde(default = "default_retention")]
    retention_days: u32,
    #[serde(default = "default_max_alts")]
    max_alts_per_address: usize,
    #[serde(default = "default_max_accounts")]
    max_accounts: usize,
}

fn default_retention() -> u32 {
    90
}

fn default_max_alts() -> usize {
    50
}

fn default_max_accounts() -> usize {
    100_000
}

fn parse_config(source: &str) -> Result<Config, String> {
    toml::from_str::<Config>(source).map_err(|e| e.to_string())
}

struct State {
    history: History,
    messages: Messages,
    retention_days: u32,
    /// Accounts examined per lookup or login, 0 for all.
    max_alts: usize,
    next_purge: i64,
}

impl State {
    /// The oldest last use still kept.
    fn since(&self, now: i64) -> i64 {
        match self.retention_days {
            0 => i64::MIN,
            days => now.saturating_sub(i64::from(days) * DAY),
        }
    }

    /// Removes the addresses past their retention.
    fn expire(&mut self, now: i64) {
        self.next_purge = now + PURGE_EVERY;
        let since = self.since(now);
        match self.history.expire(since) {
            Ok(0) => {}
            Ok(count) => eprintln!("[alts] removed {count} address(es) past their retention"),
            Err(e) => eprintln!("[alts] couldn't remove old addresses: {e}"),
        }
    }
}

/// None until a dedicated server starts.
static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Runs `f` on the state. Never call the host inside: a host call may run another of this mod's
/// hooks, which takes the state too.
fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .map(f)
}

fn set(state: Option<State>) {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = state;
}

/// A config file's text, None when it isn't there.
fn read_file(host: &dyn ServerHost, name: &str) -> Option<Result<String, String>> {
    let path = mod_api::ConfigPath::new(name).ok()?;
    let bytes = host.config_files().read(&path).ok()?;
    Some(String::from_utf8(bytes).map_err(|e| e.to_string()))
}

/// The config, writing the default file at the first start. A file that doesn't read keeps
/// every address: a typo must not delete what a longer retention was meant to keep.
fn read_config(host: &dyn ServerHost) -> Config {
    let Some(text) = read_file(host, CONFIG) else {
        if let Ok(path) = mod_api::ConfigPath::new(CONFIG)
            && let Err(e) = host.config_files().write(&path, DEFAULT_CONFIG.as_bytes())
        {
            eprintln!("[alts] couldn't write config/{CONFIG}: {e:?}");
        }
        return parse_config("").expect("the defaults parse");
    };
    text.and_then(|t| parse_config(&t)).unwrap_or_else(|e| {
        eprintln!("[alts] config/{CONFIG}: {e}; no address is removed until it reads");
        Config {
            retention_days: 0,
            ..parse_config("").expect("the defaults parse")
        }
    })
}

fn read_messages(host: &dyn ServerHost) -> Messages {
    match read_file(host, MESSAGES).map(|t| t.and_then(|t| Messages::parse(&t))) {
        Some(Ok(messages)) => messages,
        Some(Err(e)) => {
            eprintln!("[alts] config/{MESSAGES}: {e}; using the default lines");
            Messages::default()
        }
        None => Messages::default(),
    }
}

/// Records the join, then alerts staff if the player is tied to a ban.
fn joined(host: &mut dyn ServerHost, uuid: u128, name: &str) {
    let Some(address) = host
        .player(uuid)
        .and_then(|p| p.address(host))
        .and_then(|a| history::normalize(&a))
    else {
        return;
    };
    let now = now();
    let Some((account, sharing, messages)) = with(|s| {
        if let Err(e) = s.history.record(uuid, name, &address, now) {
            eprintln!("[alts] couldn't save {name}'s address: {e}");
        }
        let since = s.since(now);
        (
            s.history.account(uuid, since),
            s.history.sharing(uuid, since, s.max_alts),
            s.messages.clone(),
        )
    }) else {
        return;
    };
    let banned: Vec<report::Alt> = report::alts(
        sharing,
        |other| host.ban_entry(other).is_some(),
        |address| host.ip_ban_entry(address).is_some(),
    )
    .into_iter()
    .filter(|alt| alt.banned)
    .collect();
    let banned_addresses: Vec<String> = account
        .iter()
        .flat_map(|a| &a.addresses)
        .filter(|a| host.ip_ban_entry(&a.address).is_some())
        .map(|a| a.address.clone())
        .collect();
    let hidden = report::alert(&messages, name, &banned, &banned_addresses, false);
    if hidden.is_empty() {
        return;
    }
    // The log line carries no address: the console reads them with /alts.
    for line in &hidden {
        eprintln!("{}", messages::plain(line));
    }
    let shown = report::alert(&messages, name, &banned, &banned_addresses, true);
    let staff: Vec<_> = host
        .players()
        .server_players()
        .into_iter()
        .filter(|p| p.uuid() != uuid)
        .collect();
    for player in staff {
        if !perm::has(host, player.uuid(), perm::NOTIFY) {
            continue;
        }
        let lines = if perm::has(host, player.uuid(), perm::IP) {
            &shown
        } else {
            &hidden
        };
        for line in lines {
            let _ = player.tell(host, messages::text(line));
        }
    }
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        perm::declare(event.nodes);
    }

    fn register_node_commands(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        command::usages(event.commands);
    }

    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> Flow {
        if command::run(host, event.source, event.command) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    /// Reads the files on a dedicated server; anywhere else the mod stays out of the way.
    fn server_started(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerStartedEvent) {
        if !event.dedicated {
            set(None);
            return;
        }
        let dir = host
            .instance_dir()
            .join("horizon-mod-data")
            .join("alts")
            .join("players");
        let config = read_config(host);
        let mut history = History::open(&dir);
        history.limit_accounts(config.max_accounts);
        let mut state = State {
            history,
            messages: read_messages(host),
            retention_days: config.retention_days,
            max_alts: config.max_alts_per_address,
            next_purge: 0,
        };
        state.expire(now());
        set(Some(state));
    }

    fn server_stopping(
        &self,
        _host: &mut dyn ServerHost,
        _event: &mut mod_api::ServerStoppingEvent,
    ) {
        set(None);
    }

    fn server_tick(&self, _host: &mut dyn ServerHost, event: &mut mod_api::ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        let now = now();
        with(|s| {
            if now >= s.next_purge {
                s.expire(now);
            }
        });
    }

    fn player_logged_in(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        joined(host, event.player, event.name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::testing::FakeHost;
    use mod_api::{
        CommandArgument, CommandArgumentValue, CommandInvocation, CommandSource, DimensionKey,
        PermissionLevel,
    };

    /// The tests that use the global state take turns.
    static TURN: Mutex<()> = Mutex::new(());

    #[test]
    fn the_consoles_purge_removes_a_players_history_from_disk() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let dir = history::scratch("purge");
        let mut history = History::open(&dir);
        history.record(7, "Steve", "203.0.113.9", now()).unwrap();
        history.record(8, "Alex", "203.0.113.9", now()).unwrap();
        set(Some(State {
            history,
            messages: Messages::default(),
            retention_days: 90,
            max_alts: 50,
            next_purge: i64::MAX,
        }));
        let mut host = FakeHost::new();
        // What staff-tools' `/staff purge` runs: `alts purge <name>` as the console.
        let purge = CommandInvocation::new(
            vec!["alts".into(), "purge".into()],
            vec![CommandArgument::new(
                "player".into(),
                CommandArgumentValue::String("steve".into()),
            )],
            DimensionKey::OVERWORLD,
            [0.0; 3],
        );
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        assert!(command::run(&mut host, &console, &purge));
        set(None);
        let after = History::open(&dir);
        assert_eq!(after.account(7, i64::MIN), None);
        assert_eq!(after.sharing(8, i64::MIN, 0), []);
        assert!(after.account(8, i64::MIN).is_some(), "only Steve's");
    }

    #[test]
    fn purge_by_a_shared_name_lists_the_players_and_removes_nobody() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let dir = history::scratch("purge-ambiguous");
        let mut history = History::open(&dir);
        history.record(7, "Steve", "203.0.113.9", now()).unwrap();
        history.record(8, "steve", "203.0.113.10", now()).unwrap();
        set(Some(State {
            history,
            messages: Messages::default(),
            retention_days: 90,
            max_alts: 50,
            next_purge: i64::MAX,
        }));
        let mut host = FakeHost::new();
        let purge = |who: &str| {
            CommandInvocation::new(
                vec!["alts".into(), "purge".into()],
                vec![CommandArgument::new(
                    "player".into(),
                    CommandArgumentValue::String(who.into()),
                )],
                DimensionKey::OVERWORLD,
                [0.0; 3],
            )
        };
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        assert!(command::run(&mut host, &console, &purge("steve")));
        assert_eq!(History::open(&dir).find_names("steve").len(), 2);
        let uuid = history::uuid_dashed(8);
        assert!(command::run(&mut host, &console, &purge(&uuid)));
        set(None);
        let after = History::open(&dir);
        assert_eq!(after.find_names("steve").len(), 1);
        assert!(after.account(7, i64::MIN).is_some());
    }

    #[test]
    fn rank_protection_needs_a_rank_strictly_above_the_targets() {
        // A roleless level-3 operator (30) on a plain player (0) and on a level-4 one (40).
        assert!(perm::outranks(30, 0));
        assert!(!perm::outranks(30, 40));
        // Equal ranks, two Owners with weight 100 included.
        assert!(!perm::outranks(100, 100));
    }

    #[test]
    fn retention_reads_from_the_config() {
        let default = parse_config(DEFAULT_CONFIG).unwrap();
        assert_eq!(default.retention_days, 90);
        assert_eq!(default.max_alts_per_address, 50);
        assert_eq!(default.max_accounts, 100_000);
        assert_eq!(
            parse_config("retention-days = 7").unwrap().retention_days,
            7
        );
        assert!(parse_config("retention-day = 7").is_err());
    }
}
