//! The mod's state, and the helpers the features share.
//!
//! [`with`] lends the state to a closure that never calls the host: a host call can run one of
//! the mod's own hooks (a closed menu, a tossed item), which takes the state again.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mod_api::{CommandSource, ServerHost, Text};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::deaths::Deaths;
use crate::freeze::Freeze;
use crate::invrestore::PendingRestore;
use crate::invsee::{Invsee, Kind};
use crate::invsee_glue::Held;
use crate::lag::LagState;
use crate::lastpos::LastPositions;
use crate::log::{Entry, StaffLog};
use crate::messages::Messages;
use crate::reports::Reports;
use crate::staffmode::Modes;
use crate::vanish::Vanish;
use crate::whispers::WhisperLog;
use crate::xray::XrayState;
use crate::{migrate, perm, store};

/// The toggles that outlast a restart, in `toggles.json`, by UUID.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Toggles {
    pub socialspy: BTreeSet<String>,
    pub staffchat: BTreeSet<String>,
}

/// A line queued for a staff member, sent if they still hold `node`.
pub struct Queued {
    pub to: u128,
    /// The node they must still hold; none for a line anyone gets.
    pub node: Option<&'static str>,
    /// A private message's recipient, who needn't be told what they were sent.
    pub skip: Option<String>,
    pub line: Text,
}

pub struct State {
    pub dir: PathBuf,
    pub config: Config,
    pub messages: Messages,
    /// Each an error when its file can't be read: the feature is off and the file left alone.
    pub vanish: Result<Vanish, String>,
    pub last: Result<LastPositions, String>,
    pub freeze: Result<Freeze, String>,
    pub reports: Reports,
    pub modes: Modes,
    pub deaths: Deaths,
    pub log: StaffLog,
    pub whispers: WhisperLog,
    pub toggles: Toggles,
    /// The online players by entity id.
    pub entities: HashMap<i32, u128>,
    /// The online players in staff mode.
    pub in_mode: BTreeSet<u128>,
    /// Joined players whose saved inventory hasn't been looked at yet (they were dead).
    pub restores: BTreeSet<u128>,
    /// Staff in staff mode who tossed a kit item: the kit is filled up at the tick's end.
    pub restock_due: BTreeSet<u128>,
    /// The tick of each player's last kit use: one click can arrive as two packets.
    pub kit_used: HashMap<u128, u64>,
    /// Staff UUID → online target UUID → order of the last successful random teleport.
    pub teleport_visits: HashMap<u128, HashMap<u128, u64>>,
    /// Staff chat and social spy lines for the tick's end: a hook can't always reach players.
    pub outbox: Vec<Queued>,
    pub invsee: Invsee<Held>,
    /// Asked in a command, opened in the target/viewer region(s): (viewer, target, name, which).
    pub invsee_pending: Vec<(u128, u128, String, Kind)>,
    /// Cross-region `/invrestore` requests waiting for the target's owning region tick.
    pub invrestore_pending: Vec<PendingRestore>,
    /// Pre-read snapshots from the target's region waiting for the viewer's region to open the menu.
    pub invsee_ready_open: Vec<crate::invsee_glue::ReadyOpen>,
    /// Open invsee viewers whose target inventory needs a refresh read in the target's region.
    pub invsee_refresh_due: BTreeSet<u128>,
    /// Open invsee viewers whose menu items need redrawing in the viewer's region.
    pub invsee_redraw_due: BTreeSet<u128>,
    /// Open invsee viewers whose menu must be closed in the viewer's region.
    pub invsee_close_due: BTreeSet<u128>,
    /// In-flight two-phase cross-region invsee stack moves.
    pub invsee_moves: Vec<crate::invsee_glue::CrossMove>,
    /// The report menus open: viewer → (window, page).
    pub report_menus: HashMap<u128, (i32, usize)>,
    pub report_menus_pending: Vec<(u128, usize)>,
    /// Where each frozen player online is held: (dimension, feet). A teleport that isn't a staff
    /// command (an ender pearl thrown before the freeze, a portal they stood in) is undone.
    pub anchors: HashMap<u128, (String, [f64; 3])>,
    /// Frozen players to put back at their anchor at the tick's end.
    pub pull_back: Vec<u128>,
    pub lag: LagState,
    pub xray: XrayState,
    pub xray_dirty: bool,
    pub xray_alerts: Vec<crate::xray::Alert>,
    pub online_names: HashMap<u128, String>,
    pub block_states: HashMap<mod_api::BlockState, std::sync::Arc<str>>,
    pub ticks: u64,
    /// Incremented once a second on the global tick; each player's region runs its per-second
    /// housekeeping (lost powers, staff-mode restore retry, vanish fire/air) once per epoch.
    pub second_epoch: u64,
    pub second_seeded: bool,
    pub second_pending: BTreeSet<u128>,
    pub player_second: HashMap<u128, u64>,
}

impl State {
    /// The state over the mod's folder, importing the SMP's files at the first start.
    pub fn open(dir: &Path, world: Option<&Path>, config: Config, messages: Messages) -> Self {
        if let Some(world) = world {
            match migrate::from_smp(&world.join(migrate::SMP_DIR), dir) {
                Ok(copied) if !copied.is_empty() => {
                    println!("[staff-tools] copied from the SMP: {}", copied.join(", "));
                }
                Ok(_) => {}
                Err(e) => eprintln!("[staff-tools] the SMP's files weren't imported: {e}"),
            }
        }
        fn off<T>(what: &str, opened: Result<T, String>) -> Result<T, String> {
            if let Err(e) = &opened {
                eprintln!("[staff-tools] {what} is off: {e}");
            }
            opened
        }
        let toggles = store::read_json(&dir.join("toggles.json")).unwrap_or_else(|e| {
            eprintln!("[staff-tools] {e}");
            Toggles::default()
        });
        Self {
            dir: dir.to_owned(),
            config,
            messages,
            vanish: off("/vanish", Vanish::open(dir)),
            last: off("/staff lastpos", LastPositions::open(dir)),
            freeze: off("/freeze", Freeze::open(dir)),
            reports: Reports::open(dir),
            modes: Modes::new(dir),
            deaths: Deaths::new(dir),
            log: StaffLog::new(dir),
            whispers: WhisperLog::new(dir),
            toggles,
            entities: HashMap::new(),
            in_mode: BTreeSet::new(),
            restores: BTreeSet::new(),
            restock_due: BTreeSet::new(),
            kit_used: HashMap::new(),
            teleport_visits: HashMap::new(),
            outbox: Vec::new(),
            invsee: Invsee::default(),
            invsee_pending: Vec::new(),
            invrestore_pending: Vec::new(),
            invsee_ready_open: Vec::new(),
            invsee_refresh_due: BTreeSet::new(),
            invsee_redraw_due: BTreeSet::new(),
            invsee_close_due: BTreeSet::new(),
            invsee_moves: Vec::new(),
            report_menus: HashMap::new(),
            report_menus_pending: Vec::new(),
            anchors: HashMap::new(),
            pull_back: Vec::new(),
            lag: LagState::default(),
            xray: store::read_json(&dir.join("xray.json")).unwrap_or_else(|e| {
                eprintln!("[staff-tools] {e}");
                XrayState::default()
            }),
            xray_dirty: false,
            xray_alerts: Vec::new(),
            online_names: HashMap::new(),
            block_states: HashMap::new(),
            ticks: 0,
            second_epoch: 0,
            second_seeded: false,
            second_pending: BTreeSet::new(),
            player_second: HashMap::new(),
        }
    }

    pub fn frozen(&self, uuid: u128) -> bool {
        self.freeze.as_ref().is_ok_and(|f| f.is(uuid))
    }

    pub fn vanished(&self, uuid: u128) -> bool {
        self.vanish.as_ref().is_ok_and(|v| v.is(uuid))
    }

    pub fn save_xray(&mut self) {
        self.xray_dirty = false;
        if let Err(e) = store::write_json(&self.dir.join("xray.json"), &self.xray) {
            eprintln!("[staff-tools] xray.json: {e}");
        }
    }

    pub fn save_toggles(&self) {
        if let Err(e) = store::write_json(&self.dir.join("toggles.json"), &self.toggles) {
            eprintln!("[staff-tools] {e}");
        }
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

thread_local! {
    static HELD: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` on the state: None before the server started (or on a server that isn't dedicated).
/// A second use inside `f` is refused rather than hanging the tick.
pub fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    if HELD.get() {
        eprintln!("[staff-tools] the state was asked for while held; ignored");
        return None;
    }
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    struct Release;
    impl Drop for Release {
        fn drop(&mut self) {
            HELD.set(false);
        }
    }
    HELD.set(true);
    let _release = Release;
    guard.as_mut().map(f)
}

pub fn set(state: Option<State>) {
    if state.is_none() {
        crate::lag::reset_atomics();
    }
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = state;
}

/// The mod's state is one global: tests that set it run one at a time across every module.
#[cfg(test)]
pub fn test_serial() -> std::sync::MutexGuard<'static, ()> {
    static TEST_SERIAL: Mutex<()> = Mutex::new(());
    TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn message(key: &str, args: &[(&str, &str)]) -> Text {
    with(|s| s.messages.text(key, args)).unwrap_or_else(|| Text::literal(key))
}

pub fn plain(key: &str, args: &[(&str, &str)]) -> String {
    with(|s| s.messages.plain(key, args)).unwrap_or_else(|| key.to_owned())
}

/// Who runs a command or uses a kit item.
#[derive(Clone, Debug)]
pub struct Actor {
    /// None for the console, command blocks and functions.
    pub uuid: Option<u128>,
    pub name: String,
    /// Passes rank protection.
    pub bypass: bool,
}

impl Actor {
    pub fn player(host: &dyn ServerHost, uuid: u128) -> Self {
        Self {
            uuid: Some(uuid),
            name: name_of(host, uuid),
            bypass: host.operator_level(uuid).unwrap_or(0) >= 4,
        }
    }

    pub fn of(host: &dyn ServerHost, source: &CommandSource) -> Self {
        let bypass =
            matches!(source, CommandSource::Console { .. }) || source.permission().level() >= 3;
        let other = |name: &str| Self {
            uuid: None,
            name: name.to_owned(),
            bypass,
        };
        match source {
            CommandSource::Player { player, permission } => {
                let mut actor = Self::player(host, player.uuid());
                actor.bypass |= permission.level() >= 4;
                actor
            }
            CommandSource::Console { .. } => other("console"),
            CommandSource::CommandBlock { .. } => other("command block"),
            CommandSource::CommandBlockMinecart { .. } => other("command block minecart"),
            CommandSource::Function { .. } => other("function"),
            _ => other("server"),
        }
    }

    /// Rank protection: whether they may act on the player `target`.
    pub fn may_act_on(&self, host: &mut dyn ServerHost, target: u128) -> bool {
        if self.bypass {
            return true;
        }
        match self.uuid {
            Some(uuid) => perm::outranks(host, uuid, target),
            None => false,
        }
    }

    /// Answers them: a player in chat, anything else as the command's feedback.
    pub fn say(&self, host: &mut dyn ServerHost, line: Text) {
        match self.uuid.and_then(|u| host.player(u)) {
            Some(player) => {
                let _ = player.tell(host, line);
            }
            None => {
                let _ = host.commands().feedback(line);
            }
        }
    }

    pub fn answer(&self, host: &mut dyn ServerHost, key: &str, args: &[(&str, &str)]) {
        self.say(host, message(key, args));
    }
}

pub fn tell(host: &mut dyn ServerHost, uuid: u128, line: Text) {
    if let Some(player) = host.player(uuid) {
        let _ = player.tell(host, line);
    }
}

/// Tells every online holder of `node` but `except`, and the server log.
pub fn notify(
    host: &mut dyn ServerHost,
    node: &str,
    except: Option<u128>,
    key: &str,
    args: &[(&str, &str)],
) {
    println!("[staff-tools] {}", plain(key, args));
    let line = message(key, args);
    for uuid in perm::holders(host, node) {
        if Some(uuid) != except {
            tell(host, uuid, line.clone());
        }
    }
}

/// Writes a staff action to `staff.log`.
pub fn record(
    actor: &Actor,
    action: &str,
    target: Option<(u128, &str)>,
    detail: &str,
) -> Result<(), String> {
    let entry = Entry {
        time: store::now_ms(),
        by: actor.uuid.map(store::uuid_string).unwrap_or_default(),
        by_name: actor.name.clone(),
        action: action.to_owned(),
        target: target.map(|t| store::uuid_string(t.0)).unwrap_or_default(),
        target_name: target.map(|t| t.1.to_owned()).unwrap_or_default(),
        detail: detail.to_owned(),
    };
    let result = with(|s| s.log.append(&entry)).unwrap_or(Ok(()));
    if let Err(e) = &result {
        eprintln!("[staff-tools] staff.log: {e}");
    }
    result
}

pub fn name_of(host: &dyn ServerHost, uuid: u128) -> String {
    host.player(uuid)
        .and_then(|p| p.name(host))
        .or_else(|| host.profile_by_uuid(uuid).map(|p| p.name))
        .unwrap_or_else(|| store::uuid_string(uuid))
}

/// Whether `player` is held locally by this game (false for far players in another region).
pub fn is_local_player(host: &dyn ServerHost, player: mod_api::PlayerRef) -> bool {
    player.inventory_slots(host).is_some() || player.abilities(host).is_some()
}

/// A player who has played here, by name: online, else the server's user cache, else where this
/// mod saw them leave.
pub fn find_player(host: &dyn ServerHost, name: &str) -> Option<(u128, String)> {
    if let Some(p) = host.players().player_by_name(name) {
        let shown = p.name(host).unwrap_or_else(|| name.to_owned());
        return Some((p.uuid(), shown));
    }
    if let Some(profile) = host.profile_by_name(name) {
        return Some((profile.uuid, profile.name));
    }
    with(|s| s.last.as_ref().ok().and_then(|l| l.find(name))).flatten()
}
