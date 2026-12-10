//! What the hooks do: turn the game's moments into records, and keep the state between them (the
//! inspectors, the open containers, the placements waiting to be confirmed). The state's lock is
//! never held across a host call that could run another hook.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mod_api::{BlockState, ConfigFileError, ConfigPath, PlayerRef, ServerHost};

use crate::config::{Config, Messages};
use crate::containers::{self, Contents};
use crate::record::{Action, Actor, Change, Line, Place, Record, TextKind, now};
use crate::store::Filter;
use crate::worker::{Asker, Tuning, Worker};

/// The menu `/co menu` opened for a player.
pub struct MenuView {
    pub window: i32,
    pub filter: Filter,
    pub page: u32,
}

/// A container a player has open, and what it held when they opened it.
struct Opened {
    dimension: String,
    pos: [i32; 3],
    before: Contents,
}

/// What a waiting change must find in the world at the tick's end to be logged.
enum Expect {
    /// This block is there (a placement held).
    Block(String),
    /// This block is gone (a bucket took it).
    Gone(String),
}

struct Pending {
    change: Change,
    expect: Expect,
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
    pending: VecDeque<Pending>,
    /// Deaths with a player's blow, until `living_death_post` says they happened.
    kills: HashMap<u32, Change>,
    /// Where each online player was last seen: a logout is told once the player has left the
    /// server's list, so its place comes from here.
    places: HashMap<u128, Place>,
    ticks: u64,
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
            pending: VecDeque::new(),
            kills: HashMap::new(),
            places: HashMap::new(),
            ticks: 0,
        });
    if let Some(worker) = old.and_then(|s| s.worker) {
        worker.stop();
    }
}

/// The world closed: write what is queued and stop.
pub fn stop(host: &dyn ServerHost) {
    // Placements still waiting for the tick's end are checked now, without the tick budget.
    confirm_within(host, Duration::MAX, true);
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

fn acting(host: &dyn ServerHost) -> Option<PlayerRef> {
    host.players().acting_player()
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

/// A player's break removed `state` at `pos` (and its block entity, saved for a rollback).
pub fn destroyed(
    host: &dyn ServerHost,
    pos: [i32; 3],
    state: BlockState,
    block_entity: Option<mod_api::Compound>,
) {
    let Some(player) = acting(host) else { return };
    let text = state_text(host, state);
    let data = block_entity.and_then(|c| mod_api::Tag::Compound(c).to_network_bytes().ok());
    let place = Place {
        world: host.dimension().to_owned(),
        pos,
    };
    let actor = player_actor(host, player);
    with(|s| {
        if !s.config.log_blocks {
            return;
        }
        let mut c = change(actor, place, Action::Break, block_id(&text));
        c.state = Some(text);
        c.data = data;
        s.log(Record::Change(c));
    });
}

/// A player is about to place `state` at `pos`: logged at the tick's end if it is still there.
pub fn placing(host: &dyn ServerHost, player: PlayerRef, pos: [i32; 3], state: BlockState) {
    let world = host.dimension().to_owned();
    let old = block_at(host, &world, pos);
    let text = state_text(host, state);
    let actor = player_actor(host, player);
    with(|s| {
        if !s.config.log_blocks {
            return;
        }
        let mut c = change(actor, Place { world, pos }, Action::Place, block_id(&text));
        c.old = old;
        let expect = Expect::Block(block_id(&text).to_owned());
        c.state = Some(text);
        s.pending.push_back(Pending { change: c, expect });
    });
}

/// The block a fluid places (`minecraft:water` for `minecraft:flowing_water`).
fn fluid_block(fluid: &str) -> String {
    let id = fluid.replace("flowing_", "");
    if id.contains(':') {
        id
    } else {
        format!("minecraft:{id}")
    }
}

/// A player empties a bucket of `fluid` at `pos`.
pub fn bucket_emptied(host: &dyn ServerHost, player: u128, name: &str, pos: [i32; 3], fluid: &str) {
    let world = host.dimension().to_owned();
    let old = block_at(host, &world, pos);
    let block = fluid_block(fluid);
    let actor = Actor::Player {
        uuid: player,
        name: name.to_owned(),
    };
    with(|s| {
        if !s.config.log_blocks {
            return;
        }
        let mut c = change(actor, Place { world, pos }, Action::Place, &block);
        c.old = old;
        s.pending.push_back(Pending {
            change: c,
            expect: Expect::Block(block),
        });
    });
}

/// A player fills a bucket from `pos`.
pub fn bucket_filled(host: &dyn ServerHost, pos: [i32; 3]) {
    let Some(player) = acting(host) else { return };
    let world = host.dimension().to_owned();
    let Some(old) = block_at(host, &world, pos) else {
        return;
    };
    let actor = player_actor(host, player);
    with(|s| {
        if !s.config.log_blocks {
            return;
        }
        let block = block_id(&old).to_owned();
        let mut c = change(actor, Place { world, pos }, Action::Break, &block);
        c.state = Some(old);
        s.pending.push_back(Pending {
            change: c,
            expect: Expect::Gone(block),
        });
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

/// A living entity is about to die from `causing`'s blow.
pub fn dying(host: &dyn ServerHost, entity: u32, kind: &str, causing: i32) {
    let Some(killer) = player_by_entity(host, causing) else {
        return;
    };
    let Some(world) = killer.dimension(host).map(|d| d.to_string()) else {
        return;
    };
    let Some(place) = entity_place(host, entity, &world) else {
        return;
    };
    let actor = player_actor(host, killer);
    with(|s| {
        if s.config.log_kills {
            s.kills
                .insert(entity, change(actor, place, Action::Kill, kind));
        }
    });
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

/// A player is about to swap an item with an armor stand's `slot`.
pub fn armor_stand(host: &dyn ServerHost, player: u128, name: &str, stand: i32, slot: &str) {
    let Ok(stand) = u32::try_from(stand) else {
        return;
    };
    let Some(slot) = equipment_slot(slot) else {
        return;
    };
    let Some(p) = host.player(player) else { return };
    let Some(world) = p.dimension(host).map(|d| d.to_string()) else {
        return;
    };
    let Some(place) = entity_place(host, stand, &world) else {
        return;
    };
    let id_of = |stack: Option<mod_api::ItemStack>| {
        stack
            .filter(|s| s.count() > 0)
            .map(|s| containers::kind_of(host, &s))
    };
    let on_stand = host
        .entity(stand)
        .and_then(|e| host.living(e))
        .and_then(|l| id_of(l.equipment(host, slot)));
    let living = host.living(p.entity());
    let held = living
        .and_then(|l| id_of(l.hand_item(host, mod_api::Hand::Main)))
        .or_else(|| living.and_then(|l| id_of(l.hand_item(host, mod_api::Hand::Off))));
    let actor = Actor::Player {
        uuid: player,
        name: name.to_owned(),
    };
    with(|s| {
        if !s.config.log_entities {
            return;
        }
        for (kind, action) in [
            (on_stand, Action::ContainerRemove),
            (held, Action::ContainerAdd),
        ] {
            if let Some((item, components)) = kind {
                let mut c = change(actor.clone(), place.clone(), action, &item);
                c.data = (!components.is_empty()).then_some(components);
                s.log(Record::Change(c));
            }
        }
    });
}

fn equipment_slot(slot: &str) -> Option<mod_api::EquipmentSlot> {
    use mod_api::EquipmentSlot as E;
    Some(match slot {
        "mainhand" => E::MainHand,
        "offhand" => E::OffHand,
        "feet" => E::Feet,
        "legs" => E::Legs,
        "chest" => E::Chest,
        "head" => E::Head,
        _ => return None,
    })
}

// ---- chat, commands, sessions ----

fn line(
    host: &dyn ServerHost,
    player: u128,
    name: &str,
    kind: TextKind,
    message: String,
) -> Option<Record> {
    let place = match host.player(player).and_then(|p| player_place(host, p)) {
        Some(place) => {
            with(|s| s.places.insert(player, place.clone()));
            place
        }
        None => with(|s| s.places.get(&player).cloned())
            .flatten()
            .unwrap_or(Place {
                world: "minecraft:overworld".into(),
                pos: [0; 3],
            }),
    };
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
        }
        s.config.log_sessions
    });
    if logged != Some(true) {
        return;
    }
    if let Some(record) = line(host, player, name, kind, String::new()) {
        with(|s| s.log(record));
    }
    if kind == TextKind::Logout {
        with(|s| s.places.remove(&player));
    }
}

// ---- the tick's end ----

/// Confirms the waiting placements and buckets, within the tick's budget.
/// Every five seconds: where the online players are, for their logouts.
const PLACES_EVERY: u64 = 100;

/// Notes where each online player is, every `PLACES_EVERY` ticks.
pub fn track_players(host: &dyn ServerHost) {
    let due = with(|s| {
        s.ticks += 1;
        s.ticks % PLACES_EVERY == 0
    });
    if due != Some(true) {
        return;
    }
    let seen: Vec<(u128, Place)> = host
        .players()
        .server_players()
        .into_iter()
        .filter_map(|p| Some((p.uuid(), player_place(host, p)?)))
        .collect();
    with(|s| s.places.extend(seen));
}

pub fn confirm(host: &dyn ServerHost) {
    let Some(budget) = with(|s| Duration::from_micros(s.config.tick_budget_us)) else {
        return;
    };
    confirm_within(host, budget, false);
}

/// Logs the waiting changes that held, for up to `budget`. `closing`: a block that can't be read
/// any more (the world is going away) counts as held.
fn confirm_within(host: &dyn ServerHost, budget: Duration, closing: bool) {
    let Some(mut work) = with(|s| std::mem::take(&mut s.pending)) else {
        return;
    };
    let started = Instant::now();
    let mut done = Vec::new();
    while let Some(mut pending) = work.pop_front() {
        let now_there = block_at(host, &pending.change.place.world, pending.change.place.pos);
        let id = now_there.as_deref().map(block_id);
        let holds = match &pending.expect {
            Expect::Block(_) if closing && id.is_none() => true,
            Expect::Block(block) => id == Some(block.as_str()),
            Expect::Gone(block) => id.is_some_and(|id| id != block),
        };
        if holds {
            if let (Expect::Block(_), Some(state)) = (&pending.expect, now_there) {
                // The state after the placement's own updates (stairs' shape, a fence's sides).
                pending.change.state = Some(state);
            }
            done.push(Record::Change(pending.change));
        }
        if started.elapsed() >= budget {
            break;
        }
    }
    with(|s| {
        for record in done {
            s.log(record);
        }
        // What the budget left waits, in order, ahead of what this tick added.
        while let Some(p) = work.pop_back() {
            s.pending.push_front(p);
        }
    });
}

/// Called by `lib.rs` when a player's own `BlockState` is placed: `entity_place`'s placer.
pub fn placer_player(
    host: &dyn ServerHost,
    placer: Option<mod_api::EntityRef>,
) -> Option<PlayerRef> {
    let placer = placer?;
    host.players()
        .server_players()
        .into_iter()
        .find(|p| p.entity() == placer)
}
