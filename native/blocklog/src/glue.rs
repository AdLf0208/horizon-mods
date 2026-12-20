//! What the hooks do: turn the game's moments into records, and keep the state between them (the
//! inspectors, the open containers, the players' names). The state's lock is never held across a
//! host call that could run another hook.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mod_api::{
    BlockChangeCause, BlockState, Compound, ConfigFileError, ConfigPath, ItemStack, LevelHost,
    PlayerRef, ServerHost, Tag,
};

use crate::causes::{self, Who};
use crate::config::{Config, Messages};
use crate::containers::{self, Contents};
use crate::record::{Action, Actor, Change, Line, Place, Record, TextKind, now};
use crate::store::Filter;
use crate::worker::{Asker, Tuning, Worker};

/// The menu `/co menu` opened for a player.
pub struct MenuView {
    pub window: i32,
    pub back: i32,
    pub filter: Filter,
    pub previous: Option<u32>,
    pub next: Option<u32>,
}

/// A container a player has open, and what it held when they opened it.
struct Opened {
    dimension: String,
    pos: [i32; 3],
    before: Contents,
}

pub struct State {
    worker: Option<Worker>,
    /// Why the log isn't running, when it isn't.
    pub error: Option<String>,
    pub config: Config,
    pub messages: Messages,
    pub inspecting: HashSet<u128>,
    /// The last lookup of each asker, for `/co lookup <page>` and `/co menu`.
    pub last: HashMap<Asker, Filter>,
    pub menus: HashMap<u128, MenuView>,
    /// Each player's open menus, oldest first: a menu replacing another opens before the other
    /// closes, so each close takes the oldest. None for a menu that isn't a block's container.
    open: HashMap<u128, VecDeque<Option<Opened>>>,
    /// Deaths with a player's blow, until `living_death_post` says they happened.
    kills: HashMap<u32, Change>,
    /// The online players' names: `block_changed_by` names a player by UUID only.
    names: HashMap<u128, String>,
    /// Block states as text, as the log writes them (shared: most changes are read and dropped).
    states: HashMap<BlockState, Arc<str>>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Runs `f` on the state, when the log was started (a dedicated server).
pub fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_mut().map(f)
}

impl State {
    pub fn worker(&self) -> Result<&Worker, String> {
        self.worker
            .as_ref()
            .ok_or_else(|| self.error.clone().unwrap_or_else(|| "stopped".into()))
    }

    fn log(&self, record: Record) {
        if let Some(worker) = &self.worker {
            worker.record(record);
        }
    }
}

fn read_file(host: &dyn ServerHost, name: &str) -> Result<Option<String>, String> {
    let path = ConfigPath::new(name).map_err(|e| e.to_string())?;
    match host.config_files().read(&path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|e| format!("{name}: {e}")),
        Err(ConfigFileError::NotFound) => Ok(None),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

/// The server started: read the config, open the database, start the threads.
pub fn start(host: &mut dyn ServerHost) {
    let mut error = None;
    let config = match read_file(host, "blocklog/config.toml")
        .and_then(|s| s.map_or_else(|| Ok(Config::default()), |s| Config::parse(&s)))
    {
        Ok(config) => config,
        Err(e) => {
            error = Some(format!("config/blocklog/config.toml: {e}"));
            Config::default()
        }
    };
    let messages = match read_file(host, "blocklog/messages.toml")
        .and_then(|s| s.map_or_else(|| Ok(Messages::default()), |s| Messages::parse(&s)))
    {
        Ok(messages) => messages,
        Err(e) => {
            eprintln!("[blocklog] config/blocklog/messages.toml: {e}; using the default lines");
            Messages::default()
        }
    };
    let db = host
        .instance_dir()
        .join("horizon-mod-data")
        .join("blocklog")
        .join("blocklog.db");
    let worker = if error.is_none() {
        let tuning = Tuning {
            batch_size: config.batch_size,
            flush: Duration::from_millis(config.flush_ms),
            retention_days: config.retention_days,
        };
        match Worker::start(&db, tuning) {
            Ok(worker) => Some(worker),
            Err(e) => {
                error = Some(format!("{}: {e}", db.display()));
                None
            }
        }
    } else {
        None
    };
    match &error {
        Some(e) => eprintln!("[blocklog] not logging: {e}"),
        None => eprintln!("[blocklog] logging to {}", db.display()),
    }
    let names = host
        .players()
        .server_players()
        .into_iter()
        .filter_map(|p| Some((p.uuid(), p.name(&*host)?)))
        .collect();
    let old = STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(State {
            worker,
            error,
            config,
            messages,
            inspecting: HashSet::new(),
            last: HashMap::new(),
            menus: HashMap::new(),
            open: HashMap::new(),
            kills: HashMap::new(),
            names,
            states: HashMap::new(),
        });
    if let Some(worker) = old.and_then(|s| s.worker) {
        worker.stop();
    }
}

/// The world closed: write what is queued and stop.
pub fn stop() {
    let state = STATE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(worker) = state.and_then(|s| s.worker) {
        worker.stop();
    }
}

// ---- reading the world ----

pub fn state_text(host: &dyn ServerHost, state: BlockState) -> String {
    host.block_state_string(state)
        .unwrap_or_else(|| "minecraft:air".into())
}

/// `minecraft:oak_stairs` for `minecraft:oak_stairs[facing=north]`.
pub fn block_id(state: &str) -> &str {
    state.split('[').next().unwrap_or(state)
}

fn block_at(host: &dyn ServerHost, dimension: &str, pos: [i32; 3]) -> Option<String> {
    let level = host.level(dimension)?;
    let state = level.block_state(host, pos)?;
    Some(state_text(host, state))
}

pub fn player_actor(host: &dyn ServerHost, player: PlayerRef) -> Actor {
    Actor::Player {
        uuid: player.uuid(),
        name: player
            .name(host)
            .unwrap_or_else(|| format!("{:032x}", player.uuid())),
    }
}

/// Where a player stands: their world and block.
pub fn player_place(host: &dyn ServerHost, player: PlayerRef) -> Option<Place> {
    let world = player.dimension(host)?.to_string();
    let p = player.entity().position(host)?;
    Some(Place {
        world,
        pos: [
            p[0].floor() as i32,
            p[1].floor() as i32,
            p[2].floor() as i32,
        ],
    })
}

fn change(actor: Actor, place: Place, action: Action, material: &str) -> Change {
    Change {
        time: now(),
        actor,
        place,
        action,
        material: material.to_owned(),
        amount: 1,
        state: None,
        old: None,
        data: None,
    }
}

// ---- blocks ----

/// A block changed: logged under its cause, as a break (to air) or a placement (of anything
/// else, with what it replaced). A change within one block (a door opening, a crop growing)
/// isn't a change of block.
pub fn block_changed(
    level: &dyn LevelHost,
    dimension: &str,
    pos: [i32; 3],
    old: BlockState,
    new: BlockState,
    cause: &BlockChangeCause,
    old_block_entity: Option<Compound>,
) {
    // This mod's own rollback writes: not changes to log.
    if matches!(cause, BlockChangeCause::Mod { id } if id == causes::OWN_ID) {
        return;
    }
    with(|s| {
        let mut text = |state: BlockState| -> Option<Arc<str>> {
            if let Some(known) = s.states.get(&state) {
                return Some(known.clone());
            }
            let text: Arc<str> = level.state_string(state)?.into();
            s.states.insert(state, text.clone());
            Some(text)
        };
        let (Some(old), Some(new)) = (text(old), text(new)) else {
            return;
        };
        let (old_id, new_id) = (block_id(&old), block_id(&new));
        if old_id == new_id {
            return;
        }
        let Some((kind, who)) = causes::describe(cause, old_id, new_id) else {
            return;
        };
        if !s.config.logs(kind) {
            return;
        }
        let actor = match who {
            Who::Player(uuid) => Actor::Player {
                uuid,
                name: s
                    .names
                    .get(&uuid)
                    .cloned()
                    .unwrap_or_else(|| format!("{uuid:032x}")),
            },
            Who::Other(name) => Actor::Other(name),
        };
        let place = Place {
            world: dimension.to_owned(),
            pos,
        };
        let data = old_block_entity.and_then(|c| Tag::Compound(c).to_network_bytes().ok());
        let mut c = if causes::is_air(new_id) {
            let mut c = change(actor, place, Action::Break, old_id);
            c.state = Some(old.to_string());
            c
        } else {
            let mut c = change(actor, place, Action::Place, new_id);
            c.state = Some(new.to_string());
            c.old = Some(old.to_string());
            c
        };
        c.data = data;
        s.log(Record::Change(c));
    });
}

/// A player wrote `lines` on a sign: one side's text, as the other mods left it.
pub fn sign(
    player: u128,
    name: &str,
    dimension: &str,
    pos: [i32; 3],
    front: bool,
    lines: &[String],
) {
    with(|s| {
        if !s.config.log_signs {
            return;
        }
        let side = if front { "" } else { "(back) " };
        let mut text: Vec<&str> = lines.iter().map(|l| l.trim()).collect();
        while text.last() == Some(&"") {
            text.pop();
        }
        s.log(Record::Line(Line {
            time: now(),
            actor: Actor::Player {
                uuid: player,
                name: name.to_owned(),
            },
            place: Place {
                world: dimension.to_owned(),
                pos,
            },
            kind: TextKind::Sign,
            message: format!("{side}{}", text.join(" | ")),
        }));
    });
}

/// The blocks a right click logs as a click: those whose use changes them or the world.
pub fn clickable(block: &str) -> bool {
    const ENDS: [&str; 7] = [
        "_door",
        "_trapdoor",
        "_fence_gate",
        "_button",
        "_candle_cake",
        "lever",
        "cake",
    ];
    const IDS: [&str; 7] = [
        "minecraft:repeater",
        "minecraft:comparator",
        "minecraft:note_block",
        "minecraft:daylight_detector",
        "minecraft:jukebox",
        "minecraft:bell",
        "minecraft:respawn_anchor",
    ];
    IDS.contains(&block) || ENDS.iter().any(|end| block.ends_with(end))
}

/// A player right clicked a block that isn't inspected.
pub fn clicked(host: &dyn ServerHost, player: u128, dimension: &str, pos: [i32; 3]) {
    let Some(state) = block_at(host, dimension, pos) else {
        return;
    };
    if !clickable(block_id(&state)) {
        return;
    }
    let Some(player) = host.player(player) else {
        return;
    };
    let actor = player_actor(host, player);
    let place = Place {
        world: dimension.to_owned(),
        pos,
    };
    with(|s| {
        if s.config.log_clicks {
            let mut c = change(actor, place, Action::Click, block_id(&state));
            c.state = Some(state);
            s.log(Record::Change(c));
        }
    });
}

// ---- containers ----

pub fn container_opened(
    host: &mut dyn ServerHost,
    player: u128,
    dimension: &str,
    pos: Option<[i32; 3]>,
) {
    if !with(|s| s.config.log_containers).unwrap_or(false) {
        return;
    }
    let opened = pos.and_then(|pos| {
        Some(Opened {
            dimension: dimension.to_owned(),
            pos,
            before: containers::read(host, dimension, pos)?,
        })
    });
    with(|s| s.open.entry(player).or_default().push_back(opened));
}

pub fn container_closed(host: &mut dyn ServerHost, player: u128, name: &str) {
    let Some(Some(opened)) = with(|s| {
        let menus = s.open.get_mut(&player)?;
        let oldest = menus.pop_front().flatten();
        if menus.is_empty() {
            s.open.remove(&player);
        }
        oldest
    }) else {
        return;
    };
    // A container broken while open is the break's to log, with its items.
    let Some(after) = containers::read(host, &opened.dimension, opened.pos) else {
        return;
    };
    let changes = containers::diff(&opened.before, &after);
    if changes.is_empty() {
        return;
    }
    let actor = Actor::Player {
        uuid: player,
        name: name.to_owned(),
    };
    let place = Place {
        world: opened.dimension,
        pos: opened.pos,
    };
    with(|s| {
        for ((item, components), delta) in changes {
            let action = if delta > 0 {
                Action::ContainerAdd
            } else {
                Action::ContainerRemove
            };
            let mut c = change(actor.clone(), place.clone(), action, &item);
            c.amount = delta.abs();
            c.data = (!components.is_empty()).then_some(components);
            s.log(Record::Change(c));
        }
    });
}

// ---- entities ----

/// An entity's world and block.
fn entity_place(host: &dyn ServerHost, id: u32, world: &str) -> Option<Place> {
    let p = host.entity(id)?.position(host)?;
    Some(Place {
        world: world.to_owned(),
        pos: [
            p[0].floor() as i32,
            p[1].floor() as i32,
            p[2].floor() as i32,
        ],
    })
}

/// The player whose entity id is `id`.
fn player_by_entity(host: &dyn ServerHost, id: i32) -> Option<PlayerRef> {
    if id <= 0 {
        return None;
    }
    host.players()
        .server_players()
        .into_iter()
        .find(|p| p.entity().id() as i32 == id)
}

/// A living entity is about to die from `causing`'s blow: logged with its data, so a rollback
/// can bring it back.
pub fn dying(host: &mut dyn ServerHost, entity: u32, kind: &str, causing: i32) {
    let Some(killer) = player_by_entity(&*host, causing) else {
        return;
    };
    if !with(|s| s.config.log_kills).unwrap_or(false) {
        return;
    }
    let host_ref = &*host;
    let Some(world) = killer.dimension(host_ref).map(|d| d.to_string()) else {
        return;
    };
    let Some(place) = entity_place(host_ref, entity, &world) else {
        return;
    };
    let actor = player_actor(host_ref, killer);
    // A player isn't brought back by a rollback: their data (inventory included) isn't kept.
    let data = (kind != "minecraft:player")
        .then(|| host.entity(entity))
        .flatten()
        .and_then(|e| e.nbt(host))
        .map(revivable)
        .and_then(|c| Tag::Compound(c).to_network_bytes().ok());
    let mut c = change(actor, place, Action::Kill, kind);
    c.data = data;
    with(|s| s.kills.insert(entity, c));
}

/// A dying entity's data as a living one: without the health, death and hurt timers and motion
/// it died with, so a summon brings it back whole.
fn revivable(mut nbt: Compound) -> Compound {
    for key in [
        "Health",
        "DeathTime",
        "HurtTime",
        "HurtByTimestamp",
        "Motion",
        "Fire",
        "FallDistance",
        "fall_distance",
    ] {
        nbt.remove(&key.into());
    }
    nbt
}

/// The tick ended: a death `living_death_post` didn't confirm in it (a totem, a mod that
/// cancelled it) didn't happen.
pub fn tick_ended() {
    with(|s| s.kills.clear());
}

/// The death went through.
pub fn died(entity: u32) {
    with(|s| {
        if let Some(c) = s.kills.remove(&entity) {
            s.log(Record::Change(c));
        }
    });
}

/// A player broke an item frame or a painting.
pub fn hanging_broken(
    host: &dyn ServerHost,
    player: u128,
    dimension: &str,
    kind: &str,
    pos: [i32; 3],
) {
    let Some(player) = host.player(player) else {
        return;
    };
    let actor = player_actor(host, player);
    with(|s| {
        if s.config.log_entities {
            let place = Place {
                world: dimension.to_owned(),
                pos,
            };
            s.log(Record::Change(change(actor, place, Action::Break, kind)));
        }
    });
}

/// A player put an item in a frame, took it out, or turned it.
pub fn frame_changed(
    host: &dyn ServerHost,
    player: u128,
    name: &str,
    frame: u32,
    action: &str,
    item: &str,
) {
    let (action, material) = match action {
        "put" if !item.is_empty() => (Action::ContainerAdd, item),
        "remove_item" if !item.is_empty() => (Action::ContainerRemove, item),
        "rotate" => (Action::Click, "minecraft:item_frame"),
        _ => return,
    };
    let Some(world) = host
        .player(player)
        .and_then(|p| p.dimension(host))
        .map(|d| d.to_string())
    else {
        return;
    };
    let Some(place) = entity_place(host, frame, &world) else {
        return;
    };
    let actor = Actor::Player {
        uuid: player,
        name: name.to_owned(),
    };
    with(|s| {
        if s.config.log_entities {
            s.log(Record::Change(change(actor, place, action, material)));
        }
    });
}

/// A player's click moved items between their hand and an armor stand: what went on is added
/// to the stand, what came off is taken from it.
pub fn armor_stand(
    host: &dyn ServerHost,
    player: u128,
    stand: i32,
    placed: Option<&mod_api::ItemStack>,
    taken: Option<&mod_api::ItemStack>,
) {
    let Ok(stand) = u32::try_from(stand) else {
        return;
    };
    let Some(p) = host.player(player) else { return };
    let Some(world) = p.dimension(host).map(|d| d.to_string()) else {
        return;
    };
    let Some(place) = entity_place(host, stand, &world) else {
        return;
    };
    let kind = |stack: Option<&mod_api::ItemStack>| {
        stack
            .filter(|s| s.count() > 0)
            .map(|s| (containers::kind_of(host, s), i64::from(s.count())))
    };
    let moved = [
        (kind(taken), Action::ContainerRemove),
        (kind(placed), Action::ContainerAdd),
    ];
    let actor = player_actor(host, p);
    with(|s| {
        if !s.config.log_entities {
            return;
        }
        for (kind, action) in moved {
            if let Some(((item, components), count)) = kind {
                let mut c = change(actor.clone(), place.clone(), action, &item);
                c.amount = count;
                c.data = (!components.is_empty()).then_some(components);
                s.log(Record::Change(c));
            }
        }
    });
}

// ---- chat, commands, sessions ----

fn line(
    host: &dyn ServerHost,
    player: u128,
    name: &str,
    kind: TextKind,
    message: String,
) -> Option<Record> {
    // Every line is told while the player is in the world (a logout by `player_leaving`).
    let place = host
        .player(player)
        .and_then(|p| player_place(host, p))
        .unwrap_or(Place {
            world: "minecraft:overworld".into(),
            pos: [0; 3],
        });
    Some(Record::Line(Line {
        time: now(),
        actor: Actor::Player {
            uuid: player,
            name: name.to_owned(),
        },
        place,
        kind,
        message,
    }))
}

pub fn chat(host: &dyn ServerHost, player: u128, name: &str, text: &str) {
    if !with(|s| s.config.log_chat).unwrap_or(false) {
        return;
    }
    if let Some(record) = line(host, player, name, TextKind::Chat, text.to_owned()) {
        with(|s| s.log(record));
    }
}

pub fn command(host: &dyn ServerHost, player: u128, name: &str, command: &str) {
    let Some(Some(text)) = with(|s| {
        s.config
            .log_commands
            .then(|| s.config.command_text(command).to_owned())
    }) else {
        return;
    };
    if let Some(record) = line(host, player, name, TextKind::Command, text) {
        with(|s| s.log(record));
    }
}

pub fn session(host: &dyn ServerHost, player: u128, name: &str, kind: TextKind) {
    let logged = with(|s| {
        if kind == TextKind::Logout {
            s.inspecting.remove(&player);
            s.menus.remove(&player);
            s.open.remove(&player);
            s.last.remove(&Asker::Player(player));
        } else {
            s.names.insert(player, name.to_owned());
        }
        s.config.log_sessions
    });
    if logged != Some(true) {
        return;
    }
    if let Some(record) = line(host, player, name, kind, String::new()) {
        with(|s| s.log(record));
    }
}

/// The player has left: their name isn't needed any more.
pub fn left(player: u128) {
    with(|s| s.names.remove(&player));
}

// ---- items ----

/// A player dropped `stack` (`Drop`) or picked up `count` of it (`Pickup`).
pub fn item_moved(
    host: &dyn ServerHost,
    player: u128,
    stack: &ItemStack,
    count: i64,
    action: Action,
) {
    if count <= 0 || !with(|s| s.config.log_items).unwrap_or(false) {
        return;
    }
    let Some(p) = host.player(player) else { return };
    let Some(place) = player_place(host, p) else {
        return;
    };
    let (item, components) = containers::kind_of(host, stack);
    let mut c = change(player_actor(host, p), place, action, &item);
    c.amount = count;
    c.data = (!components.is_empty()).then_some(components);
    with(|s| s.log(Record::Change(c)));
}

// ---- fire and TNT ----

/// A player lit `what` (`minecraft:fire`, `minecraft:tnt`) at `pos`.
pub fn ignited(player: u128, dimension: &str, pos: [i32; 3], what: &str) {
    with(|s| {
        if !s.config.log_ignitions {
            return;
        }
        let actor = Actor::Player {
            uuid: player,
            name: s
                .names
                .get(&player)
                .cloned()
                .unwrap_or_else(|| format!("{player:032x}")),
        };
        let place = Place {
            world: dimension.to_owned(),
            pos,
        };
        s.log(Record::Change(change(actor, place, Action::Ignite, what)));
    });
}

// ---- other storage ----

/// A player used a container that isn't read as one: an ender chest opened, a book put on a lectern
/// or taken off it, a plant put in a flower pot or taken out.
pub fn storage_used(
    host: &dyn ServerHost,
    player: u128,
    dimension: &str,
    pos: [i32; 3],
    action: Action,
    material: &str,
) {
    if !with(|s| s.config.log_containers).unwrap_or(false) {
        return;
    }
    let Some(p) = host.player(player) else { return };
    let place = Place {
        world: dimension.to_owned(),
        pos,
    };
    let c = change(player_actor(host, p), place, action, material);
    with(|s| s.log(Record::Change(c)));
}

/// A book on a lectern, put there or taken.
pub fn lectern(host: &dyn ServerHost, player: u128, pos: [i32; 3], book: &str, action: Action) {
    let Some(world) = host.player(player).and_then(|p| p.dimension(host)) else {
        return;
    };
    storage_used(host, player, &world.to_string(), pos, action, book);
}

// ---- deaths, movement, trades ----

/// A player died, with the key of the death message when the game knows it.
pub fn player_died(host: &dyn ServerHost, player: u128, cause: Option<&str>) {
    if !with(|s| s.config.log_deaths).unwrap_or(false) {
        return;
    }
    let cause = cause
        .map(|c| c.strip_prefix("death.attack.").unwrap_or(c))
        .filter(|c| !c.is_empty())
        .map(|c| format!("({})", c.replace('_', " ")))
        .unwrap_or_default();
    player_text(host, player, TextKind::Death, cause);
}

/// A player was teleported, by a command, a pearl, a portal...
pub fn teleported(host: &dyn ServerHost, player: u128, from: [f64; 3], to: [f64; 3], cause: &str) {
    if !with(|s| s.config.log_movement).unwrap_or(false) {
        return;
    }
    let at = |p: [f64; 3]| format!("{} {} {}", p[0].floor(), p[1].floor(), p[2].floor());
    let message = format!(
        "from {} to {} ({})",
        at(from),
        at(to),
        cause.replace('_', " ")
    );
    player_text(host, player, TextKind::Teleport, message);
}

/// A player came back after dying.
pub fn respawned(host: &dyn ServerHost, player: u128) {
    if !with(|s| s.config.log_movement).unwrap_or(false) {
        return;
    }
    player_text(host, player, TextKind::Respawn, String::new());
}

/// A line of `kind` for a player online, where they stand.
fn player_text(host: &dyn ServerHost, player: u128, kind: TextKind, message: String) {
    let Some(p) = host.player(player) else { return };
    let name = player_actor(host, p).name().to_owned();
    if let Some(record) = line(host, player, &name, kind, message) {
        with(|s| s.log(record));
    }
}

/// What `/trade` logged through `/co record trade`: `giver` handed `what` to `receiver`.
pub fn traded(host: &dyn ServerHost, giver: u128, name: &str, receiver: &str, what: &str) {
    if !with(|s| s.config.log_trades).unwrap_or(false) {
        return;
    }
    if let Some(record) = line(
        host,
        giver,
        name,
        TextKind::Trade,
        format!("{what} to {receiver}"),
    ) {
        with(|s| s.log(record));
    }
}
