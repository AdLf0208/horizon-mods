// Places: the server's spawn (`/spawn`, `/setspawn`), each player's homes
// (`/home`, `/sethome`, `/delhome`, `/homes`), warps (`/warp`, `/warps`,
// `/setwarp`, `/delwarp`), teleport requests between players (`/tpa`,
// `/tpahere`, `/tpaccept`, `/tpdeny`), `/rtp` (`/wild`: a random safe spot far from the
// spawn), `/back` (where the player died, or was before their last
// teleport), `/playtime` and `/rules`. A teleport waits `warmup_seconds`,
// and a player who moves or is hurt meanwhile stays where they are; the glue
// moves them with a vanilla `tp` run as the server. The number of homes grows
// with the time a player has played here, counted by the mod. Everything is
// in `places.json`, written atomically. No game types. Added to the game as
// `game::smp_places`; also a module of this crate, for its tests.

use super::smp_economy::{Out, Player};
use super::smp_perm::May;
use super::smp_store;
use super::smp_style;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// `config.json`'s `places` section.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// How long a player stands still before a teleport (0: at once).
    pub warmup_seconds: i64,
    /// How long a `/tpa` or `/tpahere` request waits for its answer.
    pub request_seconds: i64,
    /// Between two teleports of one player.
    pub cooldown_seconds: i64,
    /// Homes a player may set, by hours played here: `[hours, homes]`, the
    /// last line reached counts.
    pub homes: Vec<[i64; 2]>,
    /// `/rules`, a line each.
    pub rules: Vec<String>,
    /// `/spawn` lands on a random safe column within this many blocks of the
    /// spawn point, like vanilla's `respawn_radius` for a first join or a
    /// respawn (0: exactly the spawn point).
    pub spawn_radius: i64,
    /// `/rtp` lands at least this many blocks from the spawn,
    pub rtp_min_distance: i64,
    /// and at most this many (uniform over the ring's area, inside the
    /// world border; the Overworld only).
    pub rtp_max_distance: i64,
    /// Between two `/rtp`s of one player, kept over a restart.
    pub rtp_cooldown_seconds: i64,
    /// Chunks tried, one after another, before `/rtp` gives up.
    pub rtp_attempts: i64,
    /// How long `/rtp` waits, after the warmup, for the land to load.
    pub rtp_search_seconds: i64,
    /// `/rtp near` lands within this many blocks of the spawn; 0 turns it off (`/rtp` then goes straight to
    /// spread out, with no menu).
    pub rtp_near_distance: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            warmup_seconds: 3,
            request_seconds: 60,
            cooldown_seconds: 10,
            // 2 homes to start, one more every 10 hours played, up to 7.
            homes: (0..=5).map(|i| [i * 10, 2 + i]).collect(),
            rules: vec![
                "Be respectful to everyone.".into(),
                "No griefing, no stealing, no cheats.".into(),
                "The currency is earned in game only: never bought or sold for real money.".into(),
            ],
            spawn_radius: 250,
            rtp_min_distance: 500,
            rtp_max_distance: 10_000,
            rtp_cooldown_seconds: 10,
            rtp_attempts: 6,
            rtp_search_seconds: 30,
            rtp_near_distance: 500,
        }
    }
}

/// A place in a level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    /// `minecraft:overworld`, `minecraft:the_nether`, `minecraft:the_end`.
    pub dimension: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// A player on the server, as the places see them.
#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    pub uuid: u128,
    pub name: String,
    pub at: Place,
    pub health: f32,
}

/// `places.json`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    spawn: Option<Place>,
    warps: BTreeMap<String, Place>,
    /// Homes by player UUID, then by name.
    homes: BTreeMap<String, BTreeMap<String, Place>>,
    /// Seconds played here, by player UUID.
    played: BTreeMap<String, i64>,
    /// Subset of played seconds spent marked AFK, saved alongside the total.
    afk_seconds: BTreeMap<String, i64>,
    /// The last `/rtp` (ms), by player UUID.
    rtp: BTreeMap<String, i64>,
    /// Players with a spawn point of their own (a bed, a respawn anchor or a
    /// command set it): they never start at a random spot.
    spawn_set: BTreeSet<String>,
    /// Players the SMP gave a random start at their first join (never started there twice).
    wild_start: BTreeSet<String>,
    /// The Overworld chunks an older SMP's `/rtp` held with `forceload add`
    /// and hadn't let go of when the server stopped: let go once at the next
    /// start. `/rtp` holds its chunks with tickets now, never saved.
    forced: BTreeSet<(i32, i32)>,
    /// Lines a player still has to be told, by player UUID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    notices: BTreeMap<String, Vec<String>>,
}

impl Place {
    /// Where a teleport here lands: `tp` is given three decimals.
    pub fn landing(&self) -> Place {
        let round = |v: f64| format!("{v:.3}").parse().unwrap_or(v);
        Place {
            dimension: self.dimension.clone(),
            x: round(self.x),
            y: round(self.y),
            z: round(self.z),
        }
    }
}

/// The world border, `[min_x, min_z, max_x, max_z]`.
pub type Bounds = [f64; 4];

/// The Overworld, the only level `/rtp` goes to.
pub const OVERWORLD: &str = "minecraft:overworld";

/// Where `/rtp` goes: the whole ring (`rtp_min_distance` to `rtp_max_distance`), or near the spawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtpArea {
    Spread,
    Near,
}

/// An `/rtp` looking for its spot.
#[derive(Clone, Debug, PartialEq)]
pub struct Rtp {
    /// Where the distances count from.
    centre: (f64, f64),
    /// How far from `centre` the spot may be (blocks).
    min: f64,
    max: f64,
    border: Option<Bounds>,
    /// Columns drawn on the ring, not asked about yet: `rtp_screen` turns the dry ones into `chunks`.
    candidates: Vec<(i32, i32)>,
    /// The chunks left to try, the one loading first.
    chunks: Vec<(i32, i32)>,
    /// The spot found, waiting for the warmup's end.
    spot: Option<Place>,
    /// "Looking for a safe spot" was said.
    told: bool,
}

/// A newcomer placed on terrain the generator promised before its chunk was loaded: the loaded chunk is checked
/// once, and a spot that trees, lava or cacti spoiled is replaced by a regular start.
#[derive(Clone, Debug, PartialEq)]
struct Settle {
    uuid: u128,
    spot: Place,
    /// When to give up waiting for the chunk (ms).
    until: i64,
}

/// A loaded chunk's columns, as the game read them: each column's `x`,
/// `z`, height (the first block above its ground) and its ground, feet and
/// head blocks, as indexes into `palette`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ground {
    pub palette: Vec<String>,
    pub columns: Vec<(i32, i32, i32, [u16; 3])>,
}

/// What the game's generator makes at a column before its features are placed (`native_terrain_surface`): the
/// top block, the water surface over it if any, and the biome.
#[derive(Clone, Debug, PartialEq)]
pub struct Terrain {
    /// One above the highest solid block (`native_terrain_surface`'s `height`).
    pub height: i32,
    pub block: String,
    pub water: Option<i32>,
    pub biome: String,
}

/// Whether a column of terrain can hold a spot: dry (no water over the ground), solid ground that is not a
/// hazard, and not an ocean or a river. Trees, lava and cacti are decorated later: the loaded chunk is checked too.
fn terrain_ok(t: &Terrain) -> bool {
    let biome = t.biome.strip_prefix("minecraft:").unwrap_or(&t.biome);
    t.water.is_none() && ground_ok(&t.block) && !biome.contains("ocean") && !biome.contains("river")
}

/// How many columns `/rtp` draws on the ring and asks the terrain about at once.
const RTP_CANDIDATES: usize = 96;

/// How many columns a join asks the terrain about, on the login path: a newcomer is placed from the first
/// frame, so the ask is capped (no dry one means the teleport after the join searches the whole ring).
const JOIN_CANDIDATES: usize = 24;

/// Where a teleport goes.
#[derive(Clone, Debug, PartialEq)]
enum To {
    /// A place, and what it is (`home "base"`).
    Place(Place, String),
    /// A named home and, for shared homes, its original team serial.
    Home(Place, String, Option<u64>),
    /// The spawn point: `/spawn` fuzzes it by `spawn_radius`.
    Spawn(Place),
    /// A player, wherever they are when the warmup ends.
    Player(u128, String),
    /// A `/tpahere` asker, where they were at the accept: called off if they die or change dimension
    /// meanwhile, so nobody is pulled into the lava or the void they jumped into.
    Asker(u128, String, Place),
    /// `/rtp`: a safe spot found in the chunks it loads.
    Random(Rtp),
}

/// A teleport waiting for its warmup.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub uuid: u128,
    to: To,
    from: Place,
    health: f32,
    due: i64,
    /// A random start (a newcomer's join, a respawn): no warmup, no moving or damage calls it off, and it leaves
    /// `/back` and the teleport cooldown as they were.
    welcome: bool,
    /// Whether landing starts the `/rtp` cooldown: a player's own `/rtp` and a respawn's random start do (so
    /// dying over and over is no free `/rtp`); a newcomer's first random start does not.
    rtp_cooldown: bool,
}

/// A `/tpa` request: `from` asks to go to `to`; a `/tpahere` one (`here`):
/// `from` asks `to` to come to them.
struct Request {
    from: u128,
    from_name: String,
    to: u128,
    at: i64,
    here: bool,
}

/// A teleport to make now: the player's name and where.
#[derive(Clone, Debug, PartialEq)]
pub struct Teleport {
    pub uuid: u128,
    pub name: String,
    pub to: Place,
    /// What the player is told once there.
    pub done: String,
    /// Where to, in words (`where you died`).
    pub what: String,
    /// Land on a safe column within this many blocks of `to` instead of on it
    /// (0: on it). Only `/spawn` sets it.
    pub spread: i64,
    /// What it changed: `call_off` puts it back.
    undo: Undo,
}

/// The cooldown and `/back` before a teleport, and the `/rtp` cooldown
/// when it is one. Each is None when the teleport left it alone (a random
/// start), Some of what it was before otherwise.
#[derive(Clone, Debug, PartialEq)]
struct Undo {
    last: Option<Option<i64>>,
    back: Option<Option<(Place, bool)>>,
    rtp: Option<Option<i64>>,
}

impl Teleport {
    /// The command that moves the player from the point `to` to a safe column
    /// within `spread` blocks of it: vanilla's `spreadplayers` (a column that
    /// is not fluid, fire or magma and has solid ground, found by retrying),
    /// the check behind `respawn_radius`. None when `spread` is 0.
    pub fn spread_line(&self) -> Option<String> {
        (self.spread >= 1).then(|| {
            format!(
                "execute in {} run spreadplayers {:.3} {:.3} 0 {} false {}",
                self.to.dimension, self.to.x, self.to.z, self.spread, self.name
            )
        })
    }
}

/// The places' commands.
pub const COMMANDS: [&str; 19] = [
    "spawn", "setspawn", "home", "sethome", "delhome", "homes", "warp", "warps", "setwarp",
    "delwarp", "tpa", "tpahere", "tpaccept", "tpdeny", "rules", "back", "playtime", "rtp", "wild",
];

/// How long (ms) the second `/spawn` that confirms the first stays valid.
const SPAWN_CONFIRM_MS: i64 = 15_000;

pub struct Places {
    pub config: Config,
    path: PathBuf,
    data: Data,
    /// Homes, warps or the spawn changed: written at the next save.
    changed: bool,
    /// Players placed at the world spawn who are to start at a random spot, once they are on: who, and whether
    /// landing as a respawn's start starts the `/rtp` cooldown (a newcomer's first start does not).
    welcome_queue: Vec<(u128, bool)>,
    /// Newcomers placed at their random start by the game's join hook, whose chunk is not checked yet.
    settling: Vec<Settle>,
    /// Newcomers the join hook placed whose join has not completed (`arrived`): not marked until it does.
    placed: HashSet<u128>,
    /// Time played changed: written once a minute.
    played_at: Option<i64>,
    pub pending: Vec<Pending>,
    requests: Vec<Request>,
    last: HashMap<u128, i64>,
    /// Where `/back` goes: the place and whether they died there. Not kept
    /// over a restart.
    back: HashMap<u128, (Place, bool)>,
    /// The players seen dead (health 0) and not respawned yet.
    dead: HashSet<u128>,
    /// Players who ran `/spawn` once and must run it again within `SPAWN_CONFIRM_MS`: when they asked (ms).
    spawn_asked: HashMap<u128, i64>,
    /// Chunks an `/rtp` landed in, held loaded until then (ms): the
    /// player's own view takes over.
    release: Vec<((i32, i32), i64)>,
    /// The chunks `/rtp` holds with its ticket (`smp:rtp`) now.
    held: BTreeSet<(i32, i32)>,
    /// `/rtp`'s random (never the world's).
    pub rng: u64,
    /// The world border, as the game last told (None: the default one).
    pub border: Option<Bounds>,
}

/// `2 h 05 min`, `12 min`, `40 s` for the time left on a cooldown.
fn wait_text(ms: i64) -> String {
    let s = (ms + 999) / 1000;
    if s < 60 {
        format!("{s} s")
    } else {
        duration(s + 59)
    }
}

/// SplitMix64: the next of `state`'s numbers.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A number in `0..1`.
fn unit(state: &mut u64) -> f64 {
    (next(state) >> 11) as f64 / (1u64 << 53) as f64
}

/// A point `min..=max` blocks from `centre`, uniform over the ring's area,
/// from two numbers in `0..1`.
pub fn ring_point(centre: (f64, f64), min: f64, max: f64, u: f64, v: f64) -> (f64, f64) {
    let r = (min * min + u * (max * max - min * min)).sqrt();
    let a = v * std::f64::consts::TAU;
    (centre.0 + r * a.cos(), centre.1 + r * a.sin())
}

/// Whether `(x, z)` is at least 16 blocks inside the border.
fn inside(border: Option<Bounds>, x: f64, z: f64) -> bool {
    border.is_none_or(|[x0, z0, x1, z1]| {
        x >= x0 + 16.0 && x <= x1 - 16.0 && z >= z0 + 16.0 && z <= z1 - 16.0
    })
}

/// A block a player may stand on: solid, no fluid, nothing that hurts.
fn ground_ok(name: &str) -> bool {
    let n = name.strip_prefix("minecraft:").unwrap_or(name);
    !(matches!(
        n,
        "air"
            | "cave_air"
            | "void_air"
            | "water"
            | "lava"
            | "fire"
            | "soul_fire"
            | "cactus"
            | "magma_block"
            | "powder_snow"
            | "campfire"
            | "soul_campfire"
            | "sweet_berry_bush"
            | "pointed_dripstone"
            | "wither_rose"
            | "bubble_column"
            | "kelp"
            | "kelp_plant"
            | "seagrass"
            | "tall_seagrass"
            | "bedrock"
    ) || n.ends_with("_leaves"))
}

/// A block a player's feet or head may be in: air, or a plant they walk through.
fn room_ok(name: &str) -> bool {
    let n = name.strip_prefix("minecraft:").unwrap_or(name);
    matches!(
        n,
        "air" | "cave_air" | "short_grass" | "tall_grass" | "fern" | "large_fern" | "snow"
    )
}

/// `2 h 05 min`, `12 min`.
fn duration(seconds: i64) -> String {
    let (h, m) = (seconds / 3600, seconds % 3600 / 60);
    if h > 0 {
        format!("{h} h {m:02} min")
    } else {
        format!("{m} min")
    }
}

/// A home's or a warp's name: 1 to 16 of `a-z 0-9 _ -`.
pub fn name_ok(name: &str) -> bool {
    (1..=16).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
}

fn moved(a: &Place, b: &Place) -> bool {
    let d = (a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2);
    a.dimension != b.dimension || d > 0.25
}

impl Places {
    /// `places.json` in `dir`; an error when it exists but can't be read
    /// (never replaced by an empty one).
    pub fn open(dir: &Path, config: Config) -> Result<Self, String> {
        let path = dir.join("places.json");
        let mut data: Data = smp_store::read_json(&path)?;
        // Import observed idle time only at the first upgrade. Read after the
        // old server's final save so live homes and playtime cannot be lost.
        let history = dir.join("historical-afk.json");
        let mut changed = false;
        if data.afk_seconds.is_empty() && smp_store::exists(&history) {
            #[derive(Default, Deserialize)]
            struct History {
                afk_seconds: BTreeMap<String, i64>,
            }
            match smp_store::read_json::<History>(&history) {
                Ok(mut previous) => {
                    previous.afk_seconds.retain(|key, seconds| {
                        *seconds > 0 && data.played.get(key).is_some_and(|total| *seconds <= *total)
                    });
                    data.afk_seconds = previous.afk_seconds;
                    changed = !data.afk_seconds.is_empty();
                }
                Err(error) => log::warn!("[smp] Skipping AFK history: {error}"),
            }
        }
        Ok(Self {
            config,
            path,
            data,
            changed,
            welcome_queue: Vec::new(),
            settling: Vec::new(),
            placed: HashSet::new(),
            played_at: None,
            pending: Vec::new(),
            requests: Vec::new(),
            last: HashMap::new(),
            back: HashMap::new(),
            dead: Default::default(),
            spawn_asked: HashMap::new(),
            release: Vec::new(),
            held: BTreeSet::new(),
            rng: {
                use std::hash::BuildHasher;
                std::collections::hash_map::RandomState::new()
                    .hash_one(std::time::SystemTime::now())
            },
            border: None,
        })
    }

    /// Writes `places.json` when homes, warps or the spawn changed, or once
    /// a minute when only the time played did.
    pub fn save(&mut self, now: i64) -> Result<(), String> {
        let played = self.played_at.is_some_and(|t| now - t >= 60_000);
        if !self.changed && !played {
            return Ok(());
        }
        smp_store::save_json(&self.path, &self.data)?;
        self.changed = false;
        self.played_at = None;
        Ok(())
    }

    /// Include the last partial minute in the normal world-close save.
    pub fn finish_session(&mut self) {
        self.changed |= self.played_at.is_some();
    }

    /// Count connected and AFK time from the same one-second sample.
    pub fn played(&mut self, uuid: u128, now: i64, afk: bool) {
        let key = smp_store::uuid_string(uuid);
        if afk {
            *self.data.afk_seconds.entry(key.clone()).or_default() += 1;
        }
        *self.data.played.entry(key).or_default() += 1;
        self.played_at.get_or_insert(now);
    }

    pub fn active_seconds(&self, uuid: u128) -> i64 {
        let key = smp_store::uuid_string(uuid);
        let total = self.data.played.get(&key).copied().unwrap_or_default();
        let idle = self.data.afk_seconds.get(&key).copied().unwrap_or_default();
        total.saturating_sub(idle.max(0)).max(0)
    }

    /// The seconds a player has played here.
    pub fn played_seconds(&self, uuid: u128) -> i64 {
        self.data
            .played
            .get(&smp_store::uuid_string(uuid))
            .copied()
            .unwrap_or(0)
    }

    /// A player's homes, by name.
    pub fn homes_of(&self, uuid: u128) -> Vec<(String, Place)> {
        self.data
            .homes
            .get(&smp_store::uuid_string(uuid))
            .into_iter()
            .flatten()
            .map(|(n, p)| (n.clone(), p.clone()))
            .collect()
    }

    /// How many homes a player may have now.
    pub fn home_limit(&self, uuid: u128) -> usize {
        let hours = self
            .data
            .played
            .get(&smp_store::uuid_string(uuid))
            .copied()
            .unwrap_or(0)
            / 3600;
        self.config
            .homes
            .iter()
            .filter(|[h, _]| hours >= *h)
            .map(|[_, n]| (*n).max(0) as usize)
            .next_back()
            .unwrap_or(0)
    }

    /// A teleport the game couldn't make: no
    /// cooldown, and `/back` goes where it went before.
    pub fn call_off(&mut self, t: &Teleport) {
        if let Some(rtp) = t.undo.rtp {
            let key = smp_store::uuid_string(t.uuid);
            match rtp {
                Some(at) => self.data.rtp.insert(key, at),
                None => self.data.rtp.remove(&key),
            };
            self.changed = true;
        }
        match t.undo.last {
            Some(Some(at)) => {
                self.last.insert(t.uuid, at);
            }
            Some(None) => {
                self.last.remove(&t.uuid);
            }
            None => {}
        }
        match &t.undo.back {
            Some(Some(b)) => {
                self.back.insert(t.uuid, b.clone());
            }
            Some(None) => {
                self.back.remove(&t.uuid);
            }
            None => {}
        }
    }

    /// Whole seconds left before the player's next teleport, if any.
    fn cooldown_left(&self, uuid: u128, now: i64) -> Option<i64> {
        let t = *self.last.get(&uuid)?;
        let wait = t + self.config.cooldown_seconds * 1000 - now;
        (wait > 0).then(|| (wait + 999) / 1000)
    }

    /// Drops the homes `allowed` refuses; returns each one's owner and name.
    pub fn retain_homes(&mut self, allowed: impl Fn(u128, &Place) -> bool) -> Vec<(u128, String)> {
        let mut removed = Vec::new();
        self.data.homes.retain(|key, homes| {
            let Some(who) = smp_store::parse_uuid(key) else {
                return true;
            };
            homes.retain(|name, at| {
                let keep = allowed(who, at);
                if !keep {
                    removed.push((who, name.clone()));
                }
                keep
            });
            !homes.is_empty()
        });
        self.changed |= !removed.is_empty();
        removed
    }

    /// Keeps `line` for `uuid` until they are on to read it.
    pub fn notify(&mut self, uuid: u128, line: String) {
        let key = smp_store::uuid_string(uuid);
        self.data.notices.entry(key).or_default().push(line);
        self.changed = true;
    }

    pub fn take_notices(&mut self, uuid: u128) -> Vec<String> {
        if self.data.notices.is_empty() {
            return Vec::new();
        }
        let lines = self.data.notices.remove(&smp_store::uuid_string(uuid));
        self.changed |= lines.is_some();
        lines.unwrap_or_default()
    }

    pub fn team_home(
        &mut self,
        me: &Body,
        place: Place,
        name: String,
        team: u64,
        now: i64,
    ) -> Vec<Out> {
        self.start(me, To::Home(place, name, Some(team)), now)
    }

    /// Recheck both the saved destination and the traveller during warmup.
    pub fn check_home_trips(
        &mut self,
        allowed: impl Fn(u128, &Place) -> bool,
        team_home: impl Fn(u128, u64, &str, &Place) -> bool,
        out: &mut Vec<Out>,
    ) {
        self.pending.retain(|p| {
            let To::Home(at, name, team) = &p.to else {
                return true;
            };
            let exists = match team {
                Some(serial) => team_home(p.uuid, *serial, name, at),
                None => {
                    self.data
                        .homes
                        .get(&smp_store::uuid_string(p.uuid))
                        .and_then(|homes| homes.get(name))
                        == Some(at)
                }
            };
            if exists && allowed(p.uuid, at) {
                return true;
            }
            out.push(Out::Tell(
                p.uuid,
                "Teleport cancelled. This home is no longer available.".into(),
            ));
            false
        });
    }

    /// Starts a teleport's warmup, or says why not.
    fn start(&mut self, me: &Body, to: To, now: i64) -> Vec<Out> {
        if let Some(wait) = self.cooldown_left(me.uuid, now) {
            return vec![Out::Error(format!(
                "Wait {wait} s before your next teleport."
            ))];
        }
        self.pending.retain(|p| p.uuid != me.uuid);
        self.pending.push(Pending {
            uuid: me.uuid,
            to,
            from: me.at.clone(),
            health: me.health,
            due: now + self.config.warmup_seconds.max(0) * 1000,
            welcome: false,
            rtp_cooldown: true,
        });
        if self.config.warmup_seconds > 0 {
            vec![smp_style::warn(format!(
                "Teleporting in {} s: don't move.",
                self.config.warmup_seconds
            ))]
        } else {
            Vec::new()
        }
    }

    /// `/rtp`: refused outside the Overworld and during its cooldown;
    /// otherwise the chunks to try are drawn and the warmup starts. The
    /// distances count from the spawn (`/setspawn`), 0 0 without one.
    fn rtp(&mut self, me: &Body, now: i64, area: RtpArea) -> Vec<Out> {
        if me.at.dimension != OVERWORLD {
            return vec![Out::Error("/rtp only works in the Overworld.".into())];
        }
        if area == RtpArea::Near && self.config.rtp_near_distance <= 0 {
            return vec![Out::Error(
                "/rtp near is off on this server: use /rtp spread.".into(),
            )];
        }
        let key = smp_store::uuid_string(me.uuid);
        if let Some(&t) = self.data.rtp.get(&key) {
            let wait = t + self.config.rtp_cooldown_seconds * 1000 - now;
            if wait > 0 {
                return vec![Out::Error(format!(
                    "Wait {} before your next /rtp.",
                    wait_text(wait)
                ))];
            }
        }
        self.rtp_start(me, now, false, true, area)
    }

    /// Draws the chunks to try and starts `/rtp`'s search; `welcome` makes it a random start (no warmup, nothing
    /// calls it off, and it leaves `/back` and the teleport cooldown alone). `rtp_cooldown` is a respawn
    /// start's: landing still starts the `/rtp` cooldown.
    fn rtp_start(
        &mut self,
        me: &Body,
        now: i64,
        welcome: bool,
        rtp_cooldown: bool,
        area: RtpArea,
    ) -> Vec<Out> {
        let centre = match &self.data.spawn {
            Some(s) if s.dimension == OVERWORLD => (s.x, s.z),
            _ => (0.0, 0.0),
        };
        let (min, max) = self.rtp_range(area);
        let candidates = self.rtp_columns(centre, self.border, min, max);
        if candidates.is_empty() {
            return vec![Out::Error(
                "No land for /rtp: the world border is too close to the spawn.".into(),
            )];
        }
        let border = self.border;
        let to = To::Random(Rtp {
            centre,
            min,
            max,
            border,
            candidates,
            chunks: Vec::new(),
            spot: None,
            told: false,
        });
        if !welcome {
            return self.start(me, to, now);
        }
        self.pending.retain(|p| p.uuid != me.uuid);
        self.pending.push(Pending {
            uuid: me.uuid,
            to,
            from: me.at.clone(),
            health: me.health,
            due: now,
            welcome: true,
            rtp_cooldown,
        });
        Vec::new()
    }

    /// Whether a joining player is a newcomer: never played here, no spawn point, not yet given a random start.
    fn is_newcomer(&self, uuid: u128) -> bool {
        let key = smp_store::uuid_string(uuid);
        !self.data.played.contains_key(&key)
            && !self.data.spawn_set.contains(&key)
            && !self.data.wild_start.contains(&key)
    }

    /// A newcomer who is given their random start now, said once: the player is marked, so the join's own news
    /// (`arrived`) does not start them a second time.
    fn newcomer(&mut self, uuid: u128) -> bool {
        if self.is_newcomer(uuid) {
            self.mark_started(uuid);
            return true;
        }
        false
    }

    fn mark_started(&mut self, uuid: u128) {
        if self.data.wild_start.insert(smp_store::uuid_string(uuid)) {
            self.changed = true;
        }
    }

    /// A player joined: a newcomer is to start at a random spot. One the join hook placed is only marked now,
    /// once the join has completed: a join that fails after the hook leaves them a newcomer.
    pub fn arrived(&mut self, uuid: u128) {
        if self.placed.remove(&uuid) {
            self.mark_started(uuid);
        } else if self.newcomer(uuid) {
            self.welcome_queue.push((uuid, false));
        }
    }

    /// A player is about to be placed at a join (the game's `player_spawn_location` hook): a newcomer gets a
    /// spot, so they never appear at the world spawn and no teleport follows. One is drawn on the ring, not in
    /// a chunk `claimed` by another player (as `/rtp` keeps off claimed land), and `terrain` is asked about at
    /// most `JOIN_CANDIDATES` of them; the first dry one is where they appear. None when they start where
    /// the game puts them. Terrain the generator cannot tell leaves the start to the teleport that follows the
    /// join. The chunk is checked once it is loaded (`settle_look`).
    pub fn join_spot<F>(
        &mut self,
        uuid: u128,
        now: i64,
        terrain: &mut F,
        claimed: &dyn Fn(i32, i32) -> bool,
    ) -> Option<Place>
    where
        F: FnMut(&[(i32, i32)]) -> Option<Vec<Option<Terrain>>>,
    {
        if !self.is_newcomer(uuid) {
            return None;
        }
        self.settling.retain(|s| s.uuid != uuid);
        self.placed.remove(&uuid);
        let centre = match &self.data.spawn {
            Some(s) if s.dimension == OVERWORLD => (s.x, s.z),
            _ => (0.0, 0.0),
        };
        let (min, max) = self.rtp_range(RtpArea::Spread);
        let mut columns = self.rtp_columns(centre, self.border, min, max);
        columns.retain(|&(x, z)| !claimed(x, z));
        columns.truncate(JOIN_CANDIDATES);
        let spot = terrain(&columns).and_then(|seen| {
            columns.iter().zip(seen).find_map(|(&(x, z), t)| {
                let t = t.filter(terrain_ok)?;
                Some(Place {
                    dimension: OVERWORLD.into(),
                    x: f64::from(x) + 0.5,
                    y: f64::from(t.height),
                    z: f64::from(z) + 0.5,
                })
            })
        });
        // No spot: the teleport after the join does it (`arrived` queues it).
        if let Some(s) = &spot {
            self.placed.insert(uuid);
            self.settling.push(Settle {
                uuid,
                spot: s.clone(),
                until: now + self.config.rtp_search_seconds.max(0) * 1000,
            });
        }
        spot
    }

    /// Checks settling players whose chunk is readable by `look` (does not expire unread chunks
    /// owned by another region; expiration runs once globally via [`Self::settle_expire`]).
    pub fn settle_look_loaded(&mut self, look: &mut dyn FnMut(u128, (i32, i32)) -> Option<Ground>) {
        for s in std::mem::take(&mut self.settling) {
            let (x, z) = (s.spot.x.floor() as i32, s.spot.z.floor() as i32);
            let Some(ground) = look(s.uuid, (x >> 4, z >> 4)) else {
                self.settling.push(s);
                continue;
            };
            let sound = ground.columns.iter().any(|&(cx, cz, y, [g, f, h])| {
                let ok = |i: u16, room: bool| {
                    ground
                        .palette
                        .get(usize::from(i))
                        .is_some_and(|n| if room { room_ok(n) } else { ground_ok(n) })
                };
                (cx, cz) == (x, z)
                    && (0.0..=1.0).contains(&(s.spot.y - f64::from(y)))
                    && ok(g, false)
                    && ok(f, true)
                    && ok(h, true)
            });
            if !sound {
                self.welcome_queue.push((s.uuid, false));
            }
        }
    }

    /// Expires settling newcomers whose chunk was not loaded by any region before `s.until`.
    pub fn settle_expire(&mut self, now: i64) {
        for s in std::mem::take(&mut self.settling) {
            if now > s.until {
                self.welcome_queue.push((s.uuid, false));
            } else {
                self.settling.push(s);
            }
        }
    }

    /// Current `(uuid, chunk)` pairs waiting for `/rtp` chunk inspection.
    pub fn rtp_needed_chunks(&self) -> Vec<(u128, (i32, i32))> {
        self.pending
            .iter()
            .filter_map(|p| {
                let To::Random(r) = &p.to else {
                    return None;
                };
                if r.spot.is_some() {
                    return None;
                }
                r.chunks.first().copied().map(|c| (p.uuid, c))
            })
            .collect()
    }

    /// Remaining candidate chunks queued for `uuid`'s active `/rtp` search.
    #[cfg(test)]
    pub fn rtp_candidate_chunks(&self, uuid: u128) -> Vec<(i32, i32)> {
        self.pending
            .iter()
            .find_map(|p| match &p.to {
                To::Random(r) if p.uuid == uuid => Some(r.chunks.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Current `(uuid, chunk)` pairs waiting for newcomer settle verification.
    pub fn settle_needed_chunks(&self) -> Vec<(u128, (i32, i32))> {
        self.settling
            .iter()
            .map(|s| {
                let (x, z) = (s.spot.x.floor() as i32, s.spot.z.floor() as i32);
                (s.uuid, (x >> 4, z >> 4))
            })
            .collect()
    }

    /// Reads the chunk of each newcomer the join hook placed: where trees, lava or a cactus spoiled the spot, a
    /// regular random start follows (a teleport that touches neither `/back` nor the cooldowns). A chunk that
    /// is not loaded is waited for, but not for ever. The ground is read from the heightmap (the first block
    /// above the highest that stops motion, as the generator's `height` is), and sound when the placed player
    /// stands on it or falls at most one block to it; a tree, a higher ground than promised, is not.
    pub fn settle_look(
        &mut self,
        now: i64,
        look: &mut dyn FnMut(u128, (i32, i32)) -> Option<Ground>,
    ) {
        for s in std::mem::take(&mut self.settling) {
            let (x, z) = (s.spot.x.floor() as i32, s.spot.z.floor() as i32);
            let Some(ground) = look(s.uuid, (x >> 4, z >> 4)) else {
                if now > s.until {
                    self.welcome_queue.push((s.uuid, false));
                } else {
                    self.settling.push(s);
                }
                continue;
            };
            let sound = ground.columns.iter().any(|&(cx, cz, y, [g, f, h])| {
                let ok = |i: u16, room: bool| {
                    ground
                        .palette
                        .get(usize::from(i))
                        .is_some_and(|n| if room { room_ok(n) } else { ground_ok(n) })
                };
                (cx, cz) == (x, z)
                    && (0.0..=1.0).contains(&(s.spot.y - f64::from(y)))
                    && ok(g, false)
                    && ok(f, true)
                    && ok(h, true)
            });
            if !sound {
                self.welcome_queue.push((s.uuid, false));
            }
        }
    }

    /// A player respawned: at a random spot unless they set a spawn point since the SMP began to watch for them (a
    /// bed set before that is not known, so it is overridden).
    pub fn respawned(&mut self, uuid: u128) {
        let key = smp_store::uuid_string(uuid);
        if !self.data.spawn_set.contains(&key) {
            // A respawn's random start starts the `/rtp` cooldown: dying over and over is no free `/rtp`.
            self.welcome_queue.push((uuid, true));
        }
    }

    /// A player died at `at` (the game's death hook): `/back` goes there. The once-a-second tick sees deaths
    /// too, but a respawn can come before it does, and the respawn's random start must not lose the spot.
    pub fn died(&mut self, uuid: u128, at: Place) {
        self.dead.insert(uuid);
        self.back.insert(uuid, (at, true));
    }

    /// A player's spawn point was set (a bed, an anchor, a command) or reset by a death (`cause`).
    pub fn spawn_point(&mut self, uuid: u128, cause: &str) {
        let key = smp_store::uuid_string(uuid);
        let changed = if cause == "death_reset" {
            self.data.spawn_set.remove(&key)
        } else {
            self.data.spawn_set.insert(key)
        };
        self.changed |= changed;
    }

    /// The distances an `/rtp` of this area keeps from the spawn.
    fn rtp_range(&self, area: RtpArea) -> (f64, f64) {
        match area {
            RtpArea::Spread => {
                let min = self.config.rtp_min_distance.max(0) as f64;
                (min, (self.config.rtp_max_distance as f64).max(min))
            }
            RtpArea::Near => (0.0, self.config.rtp_near_distance.max(0) as f64),
        }
    }

    /// Up to `RTP_CANDIDATES` distinct columns drawn on the ring, inside the border (none when the border leaves no
    /// room).
    fn rtp_columns(
        &mut self,
        centre: (f64, f64),
        border: Option<Bounds>,
        min: f64,
        max: f64,
    ) -> Vec<(i32, i32)> {
        let mut columns = Vec::new();
        // Drawn until enough fall inside the border: a border that cuts the
        // ring takes more draws (a few microseconds each).
        for _ in 0..20 * RTP_CANDIDATES {
            if columns.len() >= RTP_CANDIDATES {
                break;
            }
            let (u, v) = (unit(&mut self.rng), unit(&mut self.rng));
            let (x, z) = ring_point(centre, min, max, u, v);
            let c = (x.floor() as i32, z.floor() as i32);
            if inside(border, x, z) && !columns.contains(&c) {
                columns.push(c);
            }
        }
        columns
    }

    /// Each `/rtp` that has columns to screen asks `terrain` about them in one call (None when the game cannot
    /// say: then they all count) and keeps, in the order drawn, the chunks of up to `rtp_attempts` dry ones. Only
    /// those chunks are ever held and loaded.
    pub fn rtp_screen<F>(&mut self, terrain: &mut F)
    where
        F: FnMut(&[(i32, i32)]) -> Option<Vec<Option<Terrain>>>,
    {
        let attempts = self.config.rtp_attempts.max(1) as usize;
        for p in &mut self.pending {
            let To::Random(r) = &mut p.to else { continue };
            if r.candidates.is_empty() {
                continue;
            }
            let columns = std::mem::take(&mut r.candidates);
            let seen = terrain(&columns);
            for (i, &(x, z)) in columns.iter().enumerate() {
                if r.chunks.len() >= attempts {
                    break;
                }
                let ok = seen
                    .as_ref()
                    .is_none_or(|t| t.get(i).and_then(Option::as_ref).is_some_and(terrain_ok));
                let c = (x >> 4, z >> 4);
                if ok && !r.chunks.contains(&c) {
                    r.chunks.push(c);
                }
            }
        }
    }

    /// The safe columns of a loaded chunk that are within the ring and the
    /// border, and one of them at random.
    fn pick(&mut self, rtp: &Rtp, ground: &Ground) -> Option<Place> {
        let ok: Vec<bool> = ground.palette.iter().map(|n| ground_ok(n)).collect();
        let room: Vec<bool> = ground.palette.iter().map(|n| room_ok(n)).collect();
        let (min, max) = (rtp.min, rtp.max);
        let safe: Vec<&(i32, i32, i32, [u16; 3])> = ground
            .columns
            .iter()
            .filter(|(x, z, _, [g, f, h])| {
                let (px, pz) = (f64::from(*x) + 0.5, f64::from(*z) + 0.5);
                let d = (px - rtp.centre.0).hypot(pz - rtp.centre.1);
                let at = |i: &u16, v: &[bool]| v.get(usize::from(*i)).copied().unwrap_or(false);
                (min..=max).contains(&d)
                    && inside(rtp.border, px, pz)
                    && at(g, &ok)
                    && at(f, &room)
                    && at(h, &room)
            })
            .collect();
        if safe.is_empty() {
            return None;
        }
        let &(x, z, y, _) = safe[(next(&mut self.rng) % safe.len() as u64) as usize];
        Some(Place {
            dimension: OVERWORLD.into(),
            x: f64::from(x) + 0.5,
            y: f64::from(y),
            z: f64::from(z) + 0.5,
        })
    }

    /// Whether `uuid` still waits for their random start: placed by the join hook and not checked yet, sent
    /// after the join, or a random start on its way. The tree that spoiled a placed newcomer's spot must not
    /// suffocate them meanwhile (the game's damage check asks).
    pub fn waiting_start(&self, uuid: u128) -> bool {
        self.settling.iter().any(|s| s.uuid == uuid)
            || self.welcome_queue.iter().any(|&(u, _)| u == uuid)
            || self.pending.iter().any(|p| p.uuid == uuid && p.welcome)
    }

    /// Whether an `/rtp` waits for land: the game reads it then
    /// (`rtp_look`).
    pub fn rtp_searching(&self) -> bool {
        !self.settling.is_empty()
            || self.pending.iter().any(|p| {
                matches!(&p.to, To::Random(r) if r.spot.is_none() && (!r.chunks.is_empty() || !r.candidates.is_empty()))
            })
    }

    /// Each `/rtp` still looking reads the chunk it loads: None while it
    /// isn't loaded yet; with no safe column, the next chunk is tried.
    pub fn rtp_look(&mut self, look: &mut dyn FnMut(u128, (i32, i32)) -> Option<Ground>) {
        let mut pending = std::mem::take(&mut self.pending);
        for p in &mut pending {
            let To::Random(r) = &mut p.to else { continue };
            if r.spot.is_some() {
                continue;
            }
            let Some(&c) = r.chunks.first() else { continue };
            let Some(ground) = look(p.uuid, c) else {
                continue;
            };
            match self.pick(r, &ground) {
                Some(spot) => r.spot = Some(spot),
                None => {
                    r.chunks.remove(0);
                }
            }
        }
        self.pending = pending;
    }

    /// The chunks `/rtp` wants loaded now: each search's current one, and
    /// those just landed in.
    pub fn rtp_wanted(&mut self, now: i64) -> BTreeSet<(i32, i32)> {
        self.release.retain(|&(_, until)| until > now);
        let mut wanted: BTreeSet<(i32, i32)> = self.release.iter().map(|&(c, _)| c).collect();
        for s in &self.settling {
            wanted.insert((
                (s.spot.x.floor() as i32) >> 4,
                (s.spot.z.floor() as i32) >> 4,
            ));
        }
        for p in &self.pending {
            if let To::Random(r) = &p.to
                && let Some(&c) = r.chunks.first()
            {
                wanted.insert(c);
            }
        }
        wanted
    }

    /// Holds the chunks `/rtp` wants with a chunk ticket (`hold(chunk,
    /// true)`, true when the game took it) and lets go of the others it holds
    /// (`hold(chunk, false)`). A ticket never waits for its chunk: the search
    /// reads it once it is loaded (`rtp_look`). `/forceload add` did wait,
    /// on the server thread, until the chunk was generated (vanilla's
    /// `setChunkForced` loads it), and froze the server for every `/rtp`.
    /// Returns the commands that let go, once, of the chunks an older SMP
    /// forced and saved.
    pub fn force(
        &mut self,
        now: i64,
        hold: &mut dyn FnMut((i32, i32), bool) -> bool,
    ) -> Vec<String> {
        let mut run = Vec::new();
        if !self.data.forced.is_empty() {
            for (x, z) in std::mem::take(&mut self.data.forced) {
                run.push(format!(
                    "execute in {OVERWORLD} run forceload remove {} {}",
                    x * 16,
                    z * 16
                ));
            }
            self.changed = true;
        }
        let wanted = self.rtp_wanted(now);
        for &c in &wanted {
            if !self.held.contains(&c) && hold(c, true) {
                self.held.insert(c);
            }
        }
        let gone: Vec<(i32, i32)> = self.held.difference(&wanted).copied().collect();
        for c in gone {
            hold(c, false);
            self.held.remove(&c);
        }
        run
    }

    /// The places' commands; None for another command. `bodies` are the
    /// players on, `me` among them.
    pub fn command(
        &mut self,
        me: &Player,
        bodies: &[Body],
        now: i64,
        line: &str,
    ) -> Option<Vec<Out>> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let command = *words.first()?;
        if !COMMANDS.contains(&command) {
            return None;
        }
        let named = |n: &str| bodies.iter().find(|b| b.name.eq_ignore_ascii_case(n));
        let places_help = |cmd: &str| match cmd {
            "home" | "sethome" | "delhome" | "homes" => smp_style::help(
                "Homes",
                &[
                    ("/sethome [name]", "Save a home where you stand."),
                    ("/home [name]", "Teleport to a saved home."),
                    ("/homes", "Browse your homes."),
                    ("/homes search <name>", "Find a home."),
                    ("/delhome [name]", "Delete a saved home."),
                ],
                None,
            ),
            "warp" | "warps" | "setwarp" | "delwarp" => {
                let mut entries = vec![
                    ("/warps", "Browse server warps."),
                    ("/warps search <name>", "Find a warp."),
                    ("/warp <name>", "Teleport to a server warp."),
                ];
                if me.may.has(May::WarpManage) {
                    entries.push(("/setwarp <name>", "Create or move a warp here."));
                    entries.push(("/delwarp <name>", "Delete a warp."));
                }
                smp_style::help("Warps", &entries, None)
            }
            "tpa" | "tpahere" | "tpaccept" | "tpdeny" => smp_style::help(
                "Teleport Requests",
                &[
                    ("/tpa <player>", "Ask to teleport to a player."),
                    ("/tpahere <player>", "Ask a player to teleport to you."),
                    ("/tpaccept [player]", "Accept an incoming request."),
                    ("/tpdeny [player]", "Decline an incoming request."),
                ],
                None,
            ),
            "playtime" => smp_style::help(
                "Playtime",
                &[
                    ("/playtime", "Show your total playtime."),
                    ("/playtime <player>", "Show an online player's playtime."),
                ],
                None,
            ),
            "rtp" | "wild" => {
                use smp_style::HelpRow;
                let mut rows = vec![HelpRow::suggest(
                    "/rtp",
                    "/rtp",
                    "Find a random spot in the Overworld.",
                )];
                if self.config.rtp_near_distance > 0 {
                    rows.push(HelpRow::suggest(
                        "/rtp near",
                        "/rtp near",
                        "Stay close to spawn.",
                    ));
                }
                smp_style::help_rows("Random Teleport", &rows, Some("Also available as /wild"))
            }
            _ => vec![Out::Error("You may not use this command.".into())],
        };
        // Read-only and non-positional commands work without an in-world body (including console).
        match (command, &words[1..]) {
            (
                "home" | "sethome" | "delhome" | "homes" | "warp" | "warps" | "setwarp" | "delwarp"
                | "tpa" | "tpahere" | "tpaccept" | "tpdeny" | "playtime" | "rtp" | "wild",
                ["help"],
            ) => return Some(places_help(command)),
            ("warp" | "tpa" | "tpahere", []) => return Some(places_help(command)),
            ("setwarp" | "delwarp", []) if me.may.has(May::WarpManage) => {
                return Some(places_help(command));
            }
            ("playtime", [name]) => {
                return Some(match named(name) {
                    Some(b) => vec![smp_style::header(format!(
                        "{} has played here for {}.",
                        b.name,
                        duration(self.played_seconds(b.uuid))
                    ))],
                    None => vec![Out::Error(format!("{name} isn't on."))],
                });
            }
            ("rules", []) => {
                let mut out = vec![smp_style::header("Rules of this server:")];
                for (i, r) in self.config.rules.iter().enumerate() {
                    out.push(smp_style::info(format!("{}. {r}", i + 1)));
                }
                return Some(out);
            }
            ("warps", [] | [_] | ["search", _]) => {
                if self.data.warps.is_empty() {
                    return Some(vec![smp_style::info("No warps yet.")]);
                }
                let query = words[1..]
                    .last()
                    .copied()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let mut out = vec![smp_style::header("Warps")];
                for name in self.data.warps.keys().filter(|name| name.contains(&query)) {
                    out.push(Out::Click(format!(" - {name}"), format!("/warp {name}")));
                }
                if out.len() == 1 {
                    return Some(vec![Out::Click(
                        "No matching warps. Show all".into(),
                        "/warps".into(),
                    )]);
                }
                return Some(out);
            }
            ("delwarp", [name]) if me.may.has(May::WarpManage) => {
                return Some(
                    if self.data.warps.remove(&name.to_ascii_lowercase()).is_some() {
                        self.changed = true;
                        vec![smp_style::ok(format!("Warp \"{name}\" deleted."))]
                    } else {
                        vec![Out::Error(format!("No warp \"{name}\"."))]
                    },
                );
            }
            _ => {}
        }
        let Some(body) = bodies.iter().find(|b| b.uuid == me.uuid) else {
            return Some(vec![Out::Error("You are not in the world.".into())]);
        };
        let key = smp_store::uuid_string(me.uuid);
        Some(match (command, &words[1..]) {
            ("back", []) => match self.back.get(&me.uuid).cloned() {
                Some((p, died)) => {
                    let what = if died {
                        "where you died"
                    } else {
                        "where you were"
                    };
                    self.start(body, To::Place(p, what.into()), now)
                }
                None => vec![Out::Error(
                    "Nowhere to go back to yet: /back follows a death or a teleport.".into(),
                )],
            },
            ("playtime", []) => vec![smp_style::header(format!(
                "You have played here for {}.",
                duration(self.played_seconds(me.uuid))
            ))],
            ("rtp" | "wild", [] | ["spread"]) => self.rtp(body, now, RtpArea::Spread),
            ("rtp" | "wild", ["near"]) => self.rtp(body, now, RtpArea::Near),
            ("spawn", []) => match self.data.spawn.clone() {
                Some(p) => {
                    let confirmed = self
                        .spawn_asked
                        .remove(&me.uuid)
                        .is_some_and(|at| now - at < SPAWN_CONFIRM_MS);
                    if !confirmed {
                        self.spawn_asked.insert(me.uuid, now);
                        return Some(vec![
                            smp_style::warn(
                                "Spawn is a free for all zone, griefing rules do not apply in unclaimed land.",
                            ),
                            Out::Click(
                                "Click here, or run /spawn again within 15 seconds, to go.".into(),
                                "/spawn".into(),
                            ),
                        ]);
                    }
                    self.start(body, To::Spawn(p), now)
                }
                None => vec![Out::Error(
                    "No spawn yet: an operator sets it with /setspawn.".into(),
                )],
            },
            ("setspawn", []) if me.may.has(May::SetSpawn) => {
                self.data.spawn = Some(body.at.clone());
                self.changed = true;
                vec![smp_style::ok("The spawn is here now.")]
            }
            ("homes", [] | [_] | ["search", _]) => {
                let query = words[1..]
                    .last()
                    .copied()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let homes = self.data.homes.get(&key);
                let names: Vec<&str> = homes
                    .into_iter()
                    .flat_map(|h| h.keys())
                    .filter(|name| name.contains(&query))
                    .map(String::as_str)
                    .collect();
                let limit = self.home_limit(me.uuid);
                if names.is_empty() && homes.is_some_and(|h| !h.is_empty()) {
                    return Some(vec![Out::Click(
                        "No matching homes. Show all".into(),
                        "/homes".into(),
                    )]);
                }
                if names.is_empty() {
                    return Some(vec![smp_style::info(format!(
                        "Your homes (0 of {limit}): none yet, /sethome [name]"
                    ))]);
                }
                let mut out = vec![smp_style::header(if query.is_empty() {
                    format!(
                        "Your homes ({} of {limit}), click one to go there:",
                        names.len()
                    )
                } else {
                    format!("Matching homes ({})", names.len())
                })];
                out.extend(
                    names
                        .iter()
                        .map(|name| Out::Click(format!(" - {name}"), format!("/home {name}"))),
                );
                out
            }
            ("home", rest) | ("sethome", rest) | ("delhome", rest) if rest.len() <= 1 => {
                let name = rest
                    .first()
                    .map_or("home".to_owned(), |n| n.to_ascii_lowercase());
                if !name_ok(&name) {
                    return Some(vec![Out::Error(
                        "A home's name: up to 16 of a-z, 0-9, _ and -.".into(),
                    )]);
                }
                let homes = self.data.homes.get(&key);
                let has = homes.is_some_and(|h| h.contains_key(&name));
                match command {
                    "home" => match homes.and_then(|h| h.get(&name)).cloned() {
                        Some(p) => self.start(body, To::Home(p, name, None), now),
                        None => vec![Out::Error(format!(
                            "No home \"{name}\": /homes lists yours."
                        ))],
                    },
                    "sethome" => {
                        let count = homes.map_or(0, |h| h.len());
                        let limit = self.home_limit(me.uuid);
                        if !has && count >= limit {
                            vec![Out::Error(format!(
                                "You have {count} of {limit} homes: play longer for more, or move one (/sethome <name> over it)."
                            ))]
                        } else {
                            self.data
                                .homes
                                .entry(key)
                                .or_default()
                                .insert(name.clone(), body.at.clone());
                            self.changed = true;
                            vec![smp_style::ok(format!("Home \"{name}\" set here."))]
                        }
                    }
                    _ if has => {
                        if let Some(h) = self.data.homes.get_mut(&key) {
                            h.remove(&name);
                            if h.is_empty() {
                                self.data.homes.remove(&key);
                            }
                        }
                        self.changed = true;
                        vec![smp_style::ok(format!("Home \"{name}\" deleted."))]
                    }
                    _ => vec![Out::Error(format!("No home \"{name}\"."))],
                }
            }
            ("warp", [name]) => match self.data.warps.get(&name.to_ascii_lowercase()).cloned() {
                Some(p) => self.start(
                    body,
                    To::Place(p, format!("warp \"{}\"", name.to_ascii_lowercase())),
                    now,
                ),
                None => vec![Out::Error(format!(
                    "No warp \"{name}\": /warps lists them."
                ))],
            },
            ("setwarp", [name]) if me.may.has(May::WarpManage) => {
                let name = name.to_ascii_lowercase();
                if !name_ok(&name) {
                    return Some(vec![Out::Error(
                        "A warp's name: up to 16 of a-z, 0-9, _ and -.".into(),
                    )]);
                }
                self.data.warps.insert(name.clone(), body.at.clone());
                self.changed = true;
                vec![smp_style::ok(format!("Warp \"{name}\" set here."))]
            }
            ("tpa", [name]) | ("tpahere", [name]) => match named(name) {
                None => vec![Out::Error(format!("{name} is not on."))],
                Some(t) if t.uuid == me.uuid => vec![Out::Error("That's you.".into())],
                Some(t) => {
                    let here = command == "tpahere";
                    self.requests.retain(|r| r.from != me.uuid);
                    self.requests.push(Request {
                        from: me.uuid,
                        from_name: me.name.clone(),
                        to: t.uuid,
                        at: now,
                        here,
                    });
                    let (asked, asks) = if here {
                        ("to teleport to you", "asks you to teleport to them")
                    } else {
                        ("to teleport to them", "asks to teleport to you")
                    };
                    vec![
                        smp_style::ok(format!(
                            "Asked {} {asked} ({} s to answer).",
                            t.name, self.config.request_seconds
                        )),
                        Out::Tell(
                            t.uuid,
                            format!("{} {asks}: /tpaccept {0} or /tpdeny {0}.", me.name),
                        ),
                    ]
                }
            },
            ("tpaccept", rest) | ("tpdeny", rest) if rest.len() <= 1 => {
                let found = self.requests.iter().rposition(|r| {
                    r.to == me.uuid
                        && rest
                            .first()
                            .is_none_or(|n| r.from_name.eq_ignore_ascii_case(n))
                });
                let Some(i) = found else {
                    return Some(vec![Out::Error("No teleport request to answer.".into())]);
                };
                let r = self.requests.remove(i);
                if command == "tpdeny" {
                    return Some(vec![
                        smp_style::warn(format!("You turned down {}'s request.", r.from_name)),
                        Out::Tell(r.from, format!("{} turned down your request.", me.name)),
                    ]);
                }
                let Some(from) = bodies.iter().find(|b| b.uuid == r.from) else {
                    return Some(vec![Out::Error(format!("{} is gone.", r.from_name))]);
                };
                if r.here {
                    // The accepter moves: their own cooldown refusal answers them, and the request is
                    // spent like any other teleport they start.
                    let start = self.start(
                        body,
                        To::Asker(from.uuid, from.name.clone(), from.at.clone()),
                        now,
                    );
                    if matches!(start.first(), Some(Out::Error(_))) {
                        self.requests.insert(i, r);
                        return Some(start);
                    }
                    let mut out = vec![Out::Tell(r.from, format!("{} is on the way.", me.name))];
                    out.extend(start);
                    return Some(out);
                }
                // The request stays: the asker's cooldown is not the accepter's doing.
                if let Some(wait) = self.cooldown_left(from.uuid, now) {
                    let error = format!(
                        "{} can't teleport for {wait} s. Use /tpaccept again then.",
                        r.from_name
                    );
                    self.requests.insert(i, r);
                    return Some(vec![Out::Error(error)]);
                }
                let mut out = vec![smp_style::ok(format!("{} is on the way.", r.from_name))];
                let start = self.start(from, To::Player(me.uuid, me.name.clone()), now);
                // The warmup's lines are for the one who moves.
                out.extend(start.into_iter().map(|o| match o {
                    Out::Reply(s) | Out::Styled(s, _) | Out::Error(s) => Out::Tell(r.from, s),
                    o @ Out::Rich(_) => Out::Tell(r.from, o.plain()),
                    o => o,
                }));
                out
            }
            _ => places_help(command),
        })
    }

    /// Each tick: warmups that ended become teleports, those of players who
    /// moved, were hurt or left are called off; requests nobody answered
    /// expire.
    pub fn tick(&mut self, bodies: &[Body], now: i64) -> (Vec<Out>, Vec<Teleport>) {
        let mut out = Vec::new();
        let mut go = Vec::new();
        let wait = self.config.request_seconds * 1000;
        self.requests.retain(|r| {
            let keep = now - r.at < wait;
            if !keep {
                out.push(Out::Tell(r.from, "Your teleport request expired.".into()));
            }
            keep
        });
        // A death, seen once a second: /back goes there.
        for b in bodies {
            if b.health <= 0.0 {
                if self.dead.insert(b.uuid) {
                    self.back.insert(b.uuid, (b.at.clone(), true));
                }
            } else {
                self.dead.remove(&b.uuid);
            }
        }
        // Newcomers and respawned players on a random start: once they are on.
        let queued = std::mem::take(&mut self.welcome_queue);
        for (uuid, charge_rtp) in queued {
            match bodies.iter().find(|b| b.uuid == uuid) {
                Some(me) if me.at.dimension == OVERWORLD && me.health > 0.0 => {
                    self.rtp_start(me, now, true, charge_rtp, RtpArea::Spread);
                }
                Some(_) => {}
                None => self.welcome_queue.push((uuid, charge_rtp)),
            }
        }
        for p in std::mem::take(&mut self.pending) {
            let Some(me) = bodies.iter().find(|b| b.uuid == p.uuid) else {
                continue;
            };
            if p.welcome && me.health <= 0.0 {
                continue;
            }
            let asker = match &p.to {
                To::Asker(u, _, _) => Some(*u),
                _ => None,
            };
            if !p.welcome && moved(&p.from, &me.at) {
                out.push(Out::Tell(p.uuid, "Teleport called off: you moved.".into()));
                if let Some(u) = asker {
                    out.push(Out::Tell(
                        u,
                        format!("{} moved: they aren't coming.", me.name),
                    ));
                }
            } else if !p.welcome && (me.health < p.health || me.health <= 0.0) {
                out.push(Out::Tell(
                    p.uuid,
                    "Teleport called off: you were hurt.".into(),
                ));
                if let Some(u) = asker {
                    out.push(Out::Tell(
                        u,
                        format!("{} was hurt: they aren't coming.", me.name),
                    ));
                }
            } else if let To::Asker(u, name, at) = &p.to
                && now >= p.due
                && !bodies
                    .iter()
                    .any(|b| b.uuid == *u && b.health > 0.0 && b.at.dimension == at.dimension)
            {
                out.push(Out::Tell(
                    p.uuid,
                    format!("Teleport called off: {name} died or left the dimension."),
                ));
            } else if now < p.due {
                self.pending.push(p);
            } else if let To::Random(r) = &p.to
                && r.spot.is_none()
            {
                // `/rtp` after the warmup, its land not found yet.
                let search = self.config.rtp_search_seconds.max(0) * 1000;
                if r.chunks.is_empty() && r.candidates.is_empty() {
                    out.push(Out::Tell(
                        p.uuid,
                        "No safe spot found for /rtp: try again.".into(),
                    ));
                } else if now - p.due > search {
                    out.push(Out::Tell(
                        p.uuid,
                        "/rtp couldn't load the land in time: try again.".into(),
                    ));
                } else {
                    let mut p = p;
                    if let To::Random(r) = &mut p.to
                        && !r.told
                    {
                        r.told = true;
                        out.push(Out::Tell(
                            p.uuid,
                            "Looking for a safe spot: don't move.".into(),
                        ));
                    }
                    self.pending.push(p);
                }
            } else {
                let mut spread = 0;
                let mut rtp = None;
                let (to, what) = match &p.to {
                    To::Random(r) => {
                        let spot = r.spot.clone();
                        if let (Some(s), Some(&c)) = (&spot, r.chunks.first()) {
                            let d = (s.x - r.centre.0).hypot(s.z - r.centre.1).round();
                            rtp = Some((c, d as i64));
                        }
                        (spot, "a random spot".to_owned())
                    }
                    To::Home(place, name, team) => {
                        let prefix = if team.is_some() { "team " } else { "" };
                        (Some(place.clone()), format!("{prefix}home \"{name}\""))
                    }
                    To::Place(place, what) => (Some(place.clone()), what.clone()),
                    To::Spawn(place) => {
                        spread = self.config.spawn_radius.max(0);
                        (Some(place.clone()), "the spawn".to_owned())
                    }
                    To::Player(u, name) | To::Asker(u, name, _) => (
                        bodies.iter().find(|b| b.uuid == *u).map(|b| b.at.clone()),
                        name.clone(),
                    ),
                };
                match to {
                    Some(to) => {
                        let mut done = format!("Teleported to {what}.");
                        let mut undo_rtp = None;
                        if let Some((chunk, d)) = rtp {
                            // A respawn's random start costs the `/rtp` cooldown; a newcomer's first start
                            // does not.
                            if !p.welcome || p.rtp_cooldown {
                                undo_rtp =
                                    Some(self.data.rtp.insert(smp_store::uuid_string(p.uuid), now));
                                self.changed = true;
                            }
                            // Held a little longer: the player's own view takes it over.
                            self.release.push((chunk, now + 10_000));
                            done = format!(
                                "Teleported to a random spot {d} blocks from the spawn ({:.0} {:.0} {:.0}).",
                                to.x.floor(),
                                to.y,
                                to.z.floor()
                            );
                        }
                        // A random start is not the player's own teleport: `/back` stays where they
                        // died (or was), and no teleport cooldown starts. A respawn's start still records
                        // the `/rtp` cooldown above, so its undo can put that back.
                        let undo = if p.welcome {
                            Undo {
                                last: None,
                                back: None,
                                rtp: undo_rtp,
                            }
                        } else {
                            Undo {
                                last: Some(self.last.insert(p.uuid, now)),
                                back: Some(self.back.insert(p.uuid, (p.from.clone(), false))),
                                rtp: undo_rtp,
                            }
                        };
                        go.push(Teleport {
                            uuid: p.uuid,
                            name: me.name.clone(),
                            to,
                            done,
                            what,
                            spread,
                            undo,
                        });
                    }
                    None => out.push(Out::Tell(
                        p.uuid,
                        format!("Teleport called off: {what} is gone."),
                    )),
                }
            }
        }
        (out, go)
    }
}

#[cfg(test)]
mod tests {
    use super::super::smp_perm::Grants;
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const A: u128 = 1;
    const B: u128 = 2;

    fn dir() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("smp-places-{}-{n}", std::process::id()))
    }
    fn place(x: f64) -> Place {
        Place {
            dimension: "minecraft:overworld".into(),
            x,
            y: 64.0,
            z: 0.0,
        }
    }
    fn body(uuid: u128, x: f64) -> Body {
        Body {
            uuid,
            name: if uuid == A { "Alex" } else { "Steve" }.into(),
            at: place(x),
            health: 20.0,
        }
    }
    fn player(uuid: u128, level: u8) -> Player {
        Player {
            uuid,
            name: if uuid == A { "Alex" } else { "Steve" }.into(),
            may: Grants::at_level(level),
        }
    }

    #[test]
    fn a_home_is_reached_after_the_warmup_unless_the_player_moves() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let here = [body(A, 10.0)];
        let out = p.command(&player(A, 0), &here, 0, "sethome base").unwrap();
        assert_eq!(
            out,
            vec![Out::Styled("Home \"base\" set here.".into(), "green")]
        );
        let there = [body(A, 500.0)];
        p.command(&player(A, 0), &there, 0, "home base").unwrap();
        assert!(p.tick(&there, 2_999).1.is_empty(), "the warmup");
        let (_, go) = p.tick(&there, 3_000);
        assert_eq!(go[0].to, place(10.0));
        assert_eq!(go[0].name, "Alex");
        // The cooldown, then a move calls the next one off.
        let out = p
            .command(&player(A, 0), &there, 5_000, "home base")
            .unwrap();
        assert!(
            matches!(&out[0], Out::Error(s) if s.contains("Wait")),
            "{out:?}"
        );
        p.command(&player(A, 0), &there, 13_000, "home base")
            .unwrap();
        let (out, go) = p.tick(&[body(A, 501.0)], 14_000);
        assert!(go.is_empty());
        assert_eq!(
            out,
            vec![Out::Tell(A, "Teleport called off: you moved.".into())]
        );
        // Saved and read back.
        p.save(0).unwrap();
        let again = Places::open(&d, Config::default()).unwrap();
        assert_eq!(
            again.data.homes[&smp_store::uuid_string(A)]["base"],
            place(10.0)
        );
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn back_goes_where_the_player_died_or_was_before_a_teleport() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let out = p
            .command(&player(A, 0), &[body(A, 0.0)], 0, "back")
            .unwrap();
        assert!(matches!(&out[0], Out::Error(s) if s.contains("Nowhere")));
        // Dead at x 40: seen by the next tick, once.
        let mut dead = body(A, 40.0);
        dead.health = 0.0;
        p.tick(&[dead.clone()], 1_000);
        dead.at = place(41.0);
        p.tick(&[dead], 2_000);
        let alive = [body(A, 0.0)];
        p.tick(&alive, 3_000);
        p.command(&player(A, 0), &alive, 3_000, "back").unwrap();
        let (_, go) = p.tick(&alive, 6_000);
        assert_eq!(go[0].to, place(40.0));
        assert_eq!(go[0].done, "Teleported to where you died.");
        // Then /back goes to where that teleport started.
        let there = [body(A, 40.0)];
        p.command(&player(A, 0), &there, 20_000, "back").unwrap();
        let (_, go) = p.tick(&there, 23_000);
        assert_eq!(go[0].to, place(0.0));
        assert_eq!(go[0].done, "Teleported to where you were.");
        p.played(A, 0, false);
        let out = p.command(&player(A, 0), &there, 0, "playtime").unwrap();
        assert_eq!(
            out,
            vec![smp_style::header("You have played here for 0 min.")]
        );
        assert_eq!(duration(7_500), "2 h 05 min");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn home_search_only_links_the_senders_matching_destinations() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let here = [body(A, 7.0), body(B, 5.0)];
        for (u, line) in [
            (A, "sethome farm"),
            (A, "sethome base"),
            (B, "sethome farm2"),
        ] {
            p.command(&player(u, 0), &here, 0, line).unwrap();
        }
        let out = p
            .command(&player(A, 0), &here, 0, "homes search AR")
            .unwrap();
        assert_eq!(out.len(), 2);
        assert!(matches!(&out[1], Out::Click(_, cmd) if cmd == "/home farm"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn observed_idle_time_is_imported_once_without_replacing_live_playtime() {
        let d = dir();
        let key = smp_store::uuid_string(A);
        smp_store::write_json(
            &d.join("places.json"),
            &serde_json::json!({"played": {&key: 3600}}),
        )
        .unwrap();
        smp_store::write_json(
            &d.join("historical-afk.json"),
            &serde_json::json!({"afk_seconds": {&key: 600}}),
        )
        .unwrap();
        let mut p = Places::open(&d, Config::default()).unwrap();
        assert_eq!(p.active_seconds(A), 3000);
        p.played(A, 0, true);
        p.save(1000).unwrap();
        let restored = Places::open(&d, Config::default()).unwrap();
        assert_eq!(restored.played_seconds(A), 3601);
        assert_eq!(restored.active_seconds(A), 3000);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn existing_playtime_and_afk_seconds_survive_reload_together() {
        let d = dir();
        smp_store::write_json(
            &d.join("places.json"),
            &serde_json::json!({"played": {(smp_store::uuid_string(A)): 3600}}),
        )
        .unwrap();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.played(A, 0, true);
        p.played(A, 1_000, false);
        p.save(60_000).unwrap();
        let p = Places::open(&d, Config::default()).unwrap();
        assert_eq!(p.played_seconds(A), 3602);
        assert_eq!(p.active_seconds(A), 3601);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn homes_grow_with_time_played() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let here = [body(A, 0.0)];
        p.command(&player(A, 0), &here, 0, "sethome").unwrap();
        p.command(&player(A, 0), &here, 0, "sethome two").unwrap();
        let out = p.command(&player(A, 0), &here, 0, "sethome three").unwrap();
        assert!(
            matches!(&out[0], Out::Error(s) if s.contains("2 of 2")),
            "{out:?}"
        );
        // /homes: one clickable line a home.
        let out = p.command(&player(A, 0), &here, 0, "homes").unwrap();
        assert_eq!(
            out[1..],
            [
                Out::Click(" - home".into(), "/home home".into()),
                Out::Click(" - two".into(), "/home two".into()),
            ]
        );
        // Moving a home is always allowed.
        let out = p.command(&player(A, 0), &here, 0, "sethome home").unwrap();
        assert!(!matches!(&out[0], Out::Error(_)));
        p.save(0).unwrap();
        for _ in 0..10 * 3600 {
            p.played(A, 0, false);
        }
        assert_eq!(p.home_limit(A), 3);
        // Time played is written once a minute.
        p.save(59_999).unwrap();
        assert_eq!(
            Places::open(&d, Config::default()).unwrap().home_limit(A),
            2
        );
        p.save(60_000).unwrap();
        let out = p.command(&player(A, 0), &here, 0, "sethome three").unwrap();
        assert!(!matches!(&out[0], Out::Error(_)), "{out:?}");
        let again = Places::open(&d, Config::default()).unwrap();
        assert_eq!(again.home_limit(A), 3);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_request_moves_the_asker_to_the_one_who_accepts() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let both = [body(A, 0.0), body(B, 100.0)];
        let out = p.command(&player(A, 0), &both, 0, "tpa steve").unwrap();
        assert!(
            matches!(&out[1], Out::Tell(B, s) if s.contains("/tpaccept Alex")),
            "{out:?}"
        );
        let out = p.command(&player(B, 0), &both, 1_000, "tpaccept").unwrap();
        assert_eq!(
            out[1],
            Out::Tell(A, "Teleporting in 3 s: don't move.".into())
        );
        // Steve walked on meanwhile: Alex lands where Steve is then.
        let later = [body(A, 0.0), body(B, 120.0)];
        let (_, go) = p.tick(&later, 4_000);
        assert_eq!((go[0].uuid, go[0].to.x), (A, 120.0));
        // A hurt player stays; an unanswered request expires.
        p.command(&player(A, 0), &later, 20_000, "tpa steve")
            .unwrap();
        p.command(&player(B, 0), &later, 20_000, "tpaccept alex")
            .unwrap();
        let mut hurt = later.clone();
        hurt[0].health = 15.0;
        let (out, go) = p.tick(&hurt, 21_000);
        assert!(go.is_empty());
        assert_eq!(
            out,
            vec![Out::Tell(A, "Teleport called off: you were hurt.".into())]
        );
        p.command(&player(A, 0), &later, 30_000, "tpa steve")
            .unwrap();
        let (out, _) = p.tick(&later, 90_000);
        assert_eq!(
            out,
            vec![Out::Tell(A, "Your teleport request expired.".into())]
        );
        let out = p.command(&player(B, 0), &later, 90_000, "tpdeny").unwrap();
        assert!(matches!(&out[0], Out::Error(_)));
    }

    #[test]
    fn tpahere_moves_the_one_who_accepts_to_the_asker() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let both = [body(A, 0.0), body(B, 100.0)];
        let out = p.command(&player(A, 0), &both, 0, "tpahere steve").unwrap();
        assert_eq!(
            out[1],
            Out::Tell(
                B,
                "Alex asks you to teleport to them: /tpaccept Alex or /tpdeny Alex.".into()
            )
        );
        let out = p.command(&player(B, 0), &both, 1_000, "tpaccept").unwrap();
        assert_eq!(
            out,
            vec![
                Out::Tell(A, "Steve is on the way.".into()),
                Out::Styled("Teleporting in 3 s: don't move.".into(), "gold")
            ]
        );
        // Alex walked on meanwhile: Steve lands where Alex is then.
        let later = [body(A, 40.0), body(B, 100.0)];
        let (_, go) = p.tick(&later, 4_000);
        assert_eq!((go[0].uuid, go[0].to.x), (B, 40.0));
        // During Steve's own cooldown his accept is refused and the request stays.
        p.command(&player(A, 0), &later, 5_000, "tpahere steve")
            .unwrap();
        let out = p.command(&player(B, 0), &later, 6_000, "tpaccept").unwrap();
        assert_eq!(
            out,
            vec![Out::Error("Wait 8 s before your next teleport.".into())]
        );
        let out = p
            .command(&player(B, 0), &later, 14_000, "tpaccept")
            .unwrap();
        assert_eq!(out[0], Out::Tell(A, "Steve is on the way.".into()));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn tpahere_is_called_off_when_the_asker_dies_or_the_accepter_moves() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let both = [body(A, 0.0), body(B, 100.0)];
        p.command(&player(A, 0), &both, 0, "tpahere steve").unwrap();
        p.command(&player(B, 0), &both, 0, "tpaccept").unwrap();
        // Alex jumped into the lava during Steve's warmup: Steve stays put.
        let mut dead = body(A, 0.0);
        dead.health = 0.0;
        let (out, go) = p.tick(&[dead, body(B, 100.0)], 3_000);
        assert!(go.is_empty());
        assert_eq!(
            out,
            vec![Out::Tell(
                B,
                "Teleport called off: Alex died or left the dimension.".into()
            )]
        );
        // Steve walks off during the warmup: Alex hears he isn't coming.
        p.command(&player(A, 0), &both, 20_000, "tpahere steve")
            .unwrap();
        p.command(&player(B, 0), &both, 20_000, "tpaccept").unwrap();
        let (out, _) = p.tick(&[body(A, 0.0), body(B, 110.0)], 21_000);
        assert_eq!(
            out,
            vec![
                Out::Tell(B, "Teleport called off: you moved.".into()),
                Out::Tell(A, "Steve moved: they aren't coming.".into()),
            ]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn tpaccept_during_the_askers_cooldown_is_not_on_the_way() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let both = [body(A, 10.0), body(B, 100.0)];
        p.command(&player(A, 0), &both, 0, "sethome base").unwrap();
        p.command(&player(A, 0), &both, 0, "home base").unwrap();
        // Alex's teleport is made at 3 s: his cooldown (10 s) runs to 13 s.
        assert_eq!(p.tick(&both, 3_000).1.len(), 1);
        p.command(&player(A, 0), &both, 5_000, "tpa steve").unwrap();
        let out = p.command(&player(B, 0), &both, 6_000, "tpaccept").unwrap();
        assert_eq!(
            out,
            vec![Out::Error(
                "Alex can't teleport for 7 s. Use /tpaccept again then.".into()
            )]
        );
        // The request is still there: accepted once the cooldown is over.
        let out = p.command(&player(B, 0), &both, 13_000, "tpaccept").unwrap();
        assert_eq!(
            out,
            vec![
                Out::Styled("Alex is on the way.".into(), "green"),
                Out::Tell(A, "Teleporting in 3 s: don't move.".into())
            ]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_called_off_teleport_keeps_back_and_no_cooldown() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let mut dead = body(A, 40.0);
        dead.health = 0.0;
        p.tick(&[dead], 0);
        let alive = [body(A, 0.0)];
        let out = p.command(&player(A, 0), &alive, 1_000, "back").unwrap();
        assert_eq!(
            out,
            vec![Out::Styled(
                "Teleporting in 3 s: don't move.".into(),
                "gold"
            )]
        );
        let (_, go) = p.tick(&alive, 4_000);
        assert_eq!(go[0].what, "where you died");
        // The game couldn't make it: /back still goes where they died, at once.
        p.call_off(&go[0]);
        p.command(&player(A, 0), &alive, 4_000, "back").unwrap();
        let (_, go) = p.tick(&alive, 7_000);
        assert_eq!(go[0].to, place(40.0));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn spawn_and_warps_are_set_by_operators() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let here = [body(A, 7.0)];
        let out = p.command(&player(A, 0), &here, 0, "spawn").unwrap();
        assert!(matches!(&out[0], Out::Error(s) if s.contains("/setspawn")));
        let out = p.command(&player(A, 0), &here, 0, "setspawn").unwrap();
        assert!(matches!(&out[0], Out::Error(_)), "level 0");
        p.command(&player(A, 3), &here, 0, "setspawn").unwrap();
        p.command(&player(A, 3), &here, 0, "setwarp Shop").unwrap();
        let out = p.command(&player(A, 0), &here, 0, "warps").unwrap();
        assert_eq!(
            out,
            vec![
                smp_style::header("Warps"),
                Out::Click(" - shop".into(), "/warp shop".into())
            ]
        );
        assert_eq!(
            p.command(&player(A, 0), &here, 0, "warps search HOP")
                .unwrap(),
            out
        );
        p.command(&player(A, 0), &[body(A, 50.0)], 0, "spawn")
            .unwrap();
        p.command(&player(A, 0), &[body(A, 50.0)], 0, "spawn")
            .unwrap();
        let (_, go) = p.tick(&[body(A, 50.0)], 3_000);
        assert_eq!(
            (go[0].to.x, go[0].done.as_str()),
            (7.0, "Teleported to the spawn.")
        );
        assert_eq!(go[0].spread, 250, "the spawn is fuzzed by default");
        let out = p.command(&player(A, 0), &here, 0, "rules").unwrap();
        assert_eq!(out.len(), 4);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn spawn_warns_and_needs_a_second_command_within_the_window() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let far = [body(A, 50.0)];
        p.command(&player(A, 3), &[body(A, 7.0)], 0, "setspawn")
            .unwrap();
        let out = p.command(&player(A, 0), &far, 0, "spawn").unwrap();
        assert!(format!("{out:?}").contains("Spawn is a free for all zone"));
        assert!(
            p.tick(&far, 3_000).1.is_empty(),
            "the first /spawn goes nowhere"
        );
        // Too late: the confirmation lapsed, so this asks again.
        p.command(&player(A, 0), &far, 20_000, "spawn").unwrap();
        assert!(p.tick(&far, 23_000).1.is_empty());
        p.command(&player(A, 0), &far, 21_000, "spawn").unwrap();
        assert_eq!(p.tick(&far, 24_000).1.len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn only_the_spawn_is_spread_over_a_safe_spot() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        let here = [body(A, 7.0)];
        p.command(&player(A, 3), &here, 0, "setspawn").unwrap();
        p.command(&player(A, 3), &here, 0, "setwarp shop").unwrap();
        p.command(&player(A, 3), &here, 0, "sethome").unwrap();
        let far = [body(A, 50.0)];
        p.command(&player(A, 0), &far, 0, "spawn").unwrap();
        p.command(&player(A, 0), &far, 0, "spawn").unwrap();
        let (_, go) = p.tick(&far, 3_000);
        assert_eq!(go[0].to, place(7.0));
        assert_eq!(
            go[0].spread_line().as_deref(),
            Some("execute in minecraft:overworld run spreadplayers 7.000 0.000 0 250 false Alex")
        );
        for (i, line) in ["warp shop", "home"].into_iter().enumerate() {
            let t = 100_000 * (i as i64 + 1);
            p.command(&player(A, 0), &far, t, line).unwrap();
            let (_, go) = p.tick(&far, t + 3_000);
            assert_eq!(go.len(), 1, "{line}");
            assert_eq!(go[0].spread_line(), None, "{line} is exact");
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_zero_radius_sends_players_to_the_exact_spawn() {
        let d = dir();
        let config = Config {
            spawn_radius: 0,
            ..Config::default()
        };
        let mut p = Places::open(&d, config).unwrap();
        let here = [body(A, 7.0)];
        p.command(&player(A, 3), &here, 0, "setspawn").unwrap();
        p.command(&player(A, 0), &here, 0, "spawn").unwrap();
        p.command(&player(A, 0), &here, 0, "spawn").unwrap();
        let (_, go) = p.tick(&here, 3_000);
        assert_eq!(go[0].spread_line(), None);
        let _ = std::fs::remove_dir_all(d);
    }

    /// A chunk of the same column everywhere: `ground`, then `feet` and
    /// `head`, the ground's top at y 64.
    fn chunk(c: (i32, i32), ground: &str, feet: &str, head: &str) -> Ground {
        let palette = vec![ground.to_owned(), feet.to_owned(), head.to_owned()];
        let mut columns = Vec::new();
        for dx in 0..16 {
            for dz in 0..16 {
                columns.push((c.0 * 16 + dx, c.1 * 16 + dz, 65, [0, 1, 2]));
            }
        }
        Ground { palette, columns }
    }
    fn grass(c: (i32, i32)) -> Option<Ground> {
        Some(chunk(
            c,
            "minecraft:grass_block",
            "minecraft:air",
            "minecraft:short_grass",
        ))
    }
    fn distance(t: &Teleport) -> f64 {
        t.to.x.hypot(t.to.z)
    }
    /// An `/rtp` from `here` through its warmup to the teleport, every
    /// chunk read as `land`; the time it ended.
    fn rtp_to(
        p: &mut Places,
        here: &[Body],
        now: i64,
        land: &mut dyn FnMut(u128, (i32, i32)) -> Option<Ground>,
    ) -> (Vec<Out>, Vec<Teleport>) {
        rtp_line(p, here, now, "rtp", land)
    }
    /// `rtp_to` for another form of the command (`rtp near`).
    fn rtp_line(
        p: &mut Places,
        here: &[Body],
        now: i64,
        line: &str,
        land: &mut dyn FnMut(u128, (i32, i32)) -> Option<Ground>,
    ) -> (Vec<Out>, Vec<Teleport>) {
        let out = p.command(&player(A, 0), here, now, line).unwrap();
        assert_eq!(
            out,
            vec![Out::Styled(
                "Teleporting in 3 s: don't move.".into(),
                "gold"
            )]
        );
        // The game cannot say what the terrain is: every column counts.
        p.rtp_screen(&mut |_| None);
        for _ in 0..8 {
            p.rtp_look(land);
        }
        p.tick(here, now + 3_000)
    }

    #[test]
    fn rtp_points_cover_the_ring_evenly() {
        let mut rng = 7;
        let n = 20_000;
        let mut inner = 0;
        for _ in 0..n {
            let (x, z) = ring_point(
                (100.0, -50.0),
                500.0,
                5000.0,
                unit(&mut rng),
                unit(&mut rng),
            );
            let d = (x - 100.0).hypot(z + 50.0);
            assert!((500.0 - 1e-6..=5000.0 + 1e-6).contains(&d), "{d}");
            // Half the ring's area is within sqrt((500² + 5000²) / 2) blocks.
            inner += usize::from(d < ((500f64.powi(2) + 5000f64.powi(2)) / 2.0).sqrt());
        }
        let share = inner as f64 / n as f64;
        assert!(
            (0.48..0.52).contains(&share),
            "uniform over the area, not the radius: {share}"
        );
        // The ring's edges themselves.
        assert_eq!(
            ring_point((0.0, 0.0), 500.0, 5000.0, 0.0, 0.0),
            (500.0, 0.0)
        );
        assert_eq!(
            ring_point((0.0, 0.0), 500.0, 5000.0, 1.0, 0.0),
            (5000.0, 0.0)
        );
    }

    #[test]
    fn rtp_lands_in_the_ring_inside_the_border() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 42;
        p.rng = 1;
        // A border 2,000 blocks wide round the spawn: every chunk tried and
        // every spot is inside it, and 500 blocks out at least.
        p.border = Some([-1000.0, -1000.0, 1000.0, 1000.0]);
        for i in 0..50 {
            let now = i * 10_000_000;
            let here = [body(A, 0.0)];
            let mut asked = Vec::new();
            let (_, go) = rtp_to(&mut p, &here, now, &mut |_, c| {
                asked.push(c);
                grass(c)
            });
            assert_eq!(go.len(), 1);
            let t = &go[0];
            assert!((500.0..=10_000.0).contains(&distance(t)), "{:?}", t.to);
            assert!(t.to.x.abs() <= 984.0 && t.to.z.abs() <= 984.0, "{:?}", t.to);
            assert_eq!((t.to.dimension.as_str(), t.to.y), (OVERWORLD, 65.0));
            assert_eq!(t.spread_line(), None, "the spot is exact");
            assert!(
                t.done.starts_with("Teleported to a random spot "),
                "{}",
                t.done
            );
            for (x, z) in asked {
                assert!((x * 16).abs() <= 1000 && (z * 16).abs() <= 1000, "{x} {z}");
            }
        }
        // A border closer than the ring: nothing to try.
        p.border = Some([-400.0, -400.0, 400.0, 400.0]);
        let out = p
            .command(&player(A, 0), &[body(A, 0.0)], 1_000_000_000, "rtp")
            .unwrap();
        assert!(
            matches!(&out[0], Out::Error(s) if s.contains("world border")),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn rtp_near_stays_within_500_blocks_of_the_spawn_and_spread_does_not() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 5;
        for i in 0..40 {
            let here = [body(A, 0.0)];
            let (_, go) = rtp_line(&mut p, &here, i * 10_000_000, "rtp near", &mut |_, c| {
                grass(c)
            });
            assert_eq!(go.len(), 1);
            assert!(distance(&go[0]) <= 500.0, "{:?}", go[0].to);
            let (_, go) = rtp_line(
                &mut p,
                &here,
                i * 10_000_000 + 5_000_000,
                "rtp spread",
                &mut |_, c| grass(c),
            );
            assert!(
                (500.0..=10_000.0).contains(&distance(&go[0])),
                "{:?}",
                go[0].to
            );
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn rtp_near_is_refused_when_its_distance_is_zero() {
        let d = dir();
        let config = Config {
            rtp_near_distance: 0,
            ..Config::default()
        };
        let mut p = Places::open(&d, config).unwrap();
        let out = p
            .command(&player(A, 0), &[body(A, 0.0)], 0, "rtp near")
            .unwrap();
        assert_eq!(
            out,
            vec![Out::Error(
                "/rtp near is off on this server: use /rtp spread.".into()
            )]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn rtp_has_its_own_cooldown_kept_over_a_restart() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 42;
        let here = [body(A, 0.0)];
        let (_, go) = rtp_to(&mut p, &here, 0, &mut |_, c| grass(c));
        assert_eq!(go.len(), 1);
        // Other teleports wait only their own short cooldown.
        p.command(&player(A, 3), &here, 20_000, "sethome").unwrap();
        let out = p.command(&player(A, 0), &here, 20_000, "home").unwrap();
        assert!(
            matches!(&out[0], Out::Styled(s, _) if s.starts_with("Teleporting")),
            "{out:?}"
        );
        p.tick(&[body(A, 1.0)], 20_500);
        let out = p.command(&player(A, 0), &here, 4_000, "rtp").unwrap();
        assert_eq!(
            out,
            vec![Out::Error("Wait 9 s before your next /rtp.".into())]
        );
        let out = p.command(&player(A, 0), &here, 12_500, "wild").unwrap();
        assert_eq!(
            out,
            vec![Out::Error("Wait 1 s before your next /rtp.".into())]
        );
        // Written, and read back after a restart.
        p.save(0).unwrap();
        let mut again = Places::open(&d, Config::default()).unwrap();
        again.rng = 43;
        let out = again.command(&player(A, 0), &here, 5_000, "rtp").unwrap();
        assert_eq!(
            out,
            vec![Out::Error("Wait 8 s before your next /rtp.".into())]
        );
        let out = again.command(&player(A, 0), &here, 13_000, "rtp").unwrap();
        assert!(
            !matches!(&out[0], Out::Error(_)),
            "allowed after it: {out:?}"
        );
        // Someone else isn't held up by it.
        let out = again
            .command(&player(B, 0), &[body(B, 0.0)], 3_000, "rtp")
            .unwrap();
        assert!(!matches!(&out[0], Out::Error(_)), "{out:?}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_random_start_after_a_death_keeps_back_at_the_death_but_starts_the_rtp_cooldown() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 7;
        // A's death is seen by the tick; B's only by the death hook, as B respawns before the next tick.
        let a_dead = Body {
            health: 0.0,
            ..body(A, 100.0)
        };
        p.tick(&[a_dead, body(B, 0.0)], 0);
        p.died(B, place(200.0));
        p.respawned(A);
        p.respawned(B);
        // Both back at the world spawn, then sent to a random spot each.
        let spawn = [body(A, 0.0), body(B, 0.0)];
        p.tick(&spawn, 1_000);
        p.rtp_screen(&mut |_| None);
        for _ in 0..16 {
            p.rtp_look(&mut |_, c| grass(c));
        }
        let (_, go) = p.tick(&spawn, 1_050);
        assert_eq!(go.len(), 2, "both sent to a random spot: {go:?}");
        let there: Vec<Body> = go
            .iter()
            .map(|t| Body {
                at: t.to.clone(),
                ..body(t.uuid, 0.0)
            })
            .collect();
        for (who, died_at) in [(A, 100.0), (B, 200.0)] {
            // The respawn's start costs the /rtp cooldown (dying over and over is no free /rtp), but no
            // teleport cooldown: /back starts at once, and goes to the death.
            let out = p.command(&player(who, 0), &there, 1_100, "rtp").unwrap();
            assert_eq!(
                out,
                vec![Out::Error("Wait 10 s before your next /rtp.".into())],
                "/rtp: {out:?}"
            );
            let out = p.command(&player(who, 0), &there, 1_100, "back").unwrap();
            assert!(!matches!(&out[0], Out::Error(_)), "/back: {out:?}");
            let (_, back) = p.tick(&there, 4_100);
            assert_eq!(back.len(), 1);
            assert_eq!(back[0].to, place(died_at));
            assert_eq!(back[0].done, "Teleported to where you died.");
        }
        assert_eq!(
            p.data.rtp.len(),
            2,
            "both respawn starts charged: {:?}",
            p.data.rtp
        );
        // The game failing to make a respawn start puts the /rtp cooldown back.
        for t in &go {
            p.call_off(t);
        }
        assert!(
            p.data.rtp.is_empty(),
            "charged, then undone: {:?}",
            p.data.rtp
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_newcomer_is_placed_at_a_dry_spot_by_the_join_hook_and_is_sent_only_if_it_proves_spoiled() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 7;
        // The hook places A on the first dry column; the join's own news then starts nothing.
        let spot = p
            .join_spot(A, 0, &mut |c| terrain_by_chunk(c), &|_, _| false)
            .unwrap();
        assert_eq!(spot.dimension, OVERWORLD);
        assert_eq!(spot.y, 65.0);
        assert_eq!(((spot.x.floor() as i32) >> 4) % 2, 0, "on land: {spot:?}");
        assert!(p.waiting_start(A), "placed, chunk unchecked");
        p.arrived(A);
        // A second join (a veteran now) is left where the game puts them.
        assert_eq!(
            p.join_spot(A, 0, &mut |c| terrain_by_chunk(c), &|_, _| false),
            None
        );
        let here = [Body {
            at: spot.clone(),
            ..body(A, 0.0)
        }];
        assert!(p.rtp_searching(), "the spot's chunk is to be checked");
        assert!(
            p.rtp_wanted(0)
                .contains(&((spot.x.floor() as i32 >> 4), (spot.z.floor() as i32 >> 4)))
        );
        // Not loaded yet: nothing happens, and the player is not sent.
        p.settle_look(1_000, &mut |_, _| None);
        assert!(p.rtp_searching());
        // Loaded, and sound: they stay where they were placed.
        p.settle_look(2_000, &mut |_, c| grass(c));
        assert!(!p.rtp_searching());
        assert!(!p.waiting_start(A), "settled: {spot:?}");
        p.tick(&here, 3_000);
        p.rtp_screen(&mut |_| None);
        let (_, go) = p.tick(&here, 4_000);
        assert!(go.is_empty(), "no teleport: {go:?}");
        // B's spot proves to be lava once loaded: a regular random start follows, with no `/rtp` cooldown.
        let b = p
            .join_spot(B, 10_000, &mut |c| terrain_by_chunk(c), &|_, _| false)
            .unwrap();
        p.settle_look(11_000, &mut |_, c| {
            chunk(c, "minecraft:lava", "minecraft:air", "minecraft:air").into()
        });
        assert!(p.waiting_start(B), "spoiled spot being replaced");
        let there = [Body {
            at: b,
            ..body(B, 0.0)
        }];
        p.tick(&there, 12_000);
        p.rtp_screen(&mut |_| None);
        for _ in 0..16 {
            p.rtp_look(&mut |_, c| grass(c));
        }
        let (_, go) = p.tick(&there, 12_050);
        assert_eq!(go.len(), 1, "sent to a sound spot: {go:?}");
        assert!(!p.waiting_start(B), "landed");
        assert!(
            p.data.rtp.is_empty(),
            "a newcomer's start costs no /rtp cooldown"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_newcomer_whose_join_failed_is_placed_again_and_ground_a_block_lower_is_sound() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 7;
        // The join fails after the hook (no `arrived`): the player is still a newcomer and is placed again.
        let first = p
            .join_spot(A, 0, &mut |c| terrain_by_chunk(c), &|_, _| false)
            .unwrap();
        let again = p.join_spot(A, 1_000, &mut |c| terrain_by_chunk(c), &|_, _| false);
        assert!(again.is_some(), "still a newcomer");
        p.arrived(A);
        assert_eq!(
            p.join_spot(A, 2_000, &mut |c| terrain_by_chunk(c), &|_, _| false),
            None
        );
        assert!(
            !p.welcome_queue.contains(&(A, false)),
            "placed, so not sent: {first:?}"
        );
        // The loaded ground one block under the promised height is fine; one above it (a log) is not.
        let lower = |c| {
            let mut g = grass(c).unwrap();
            g.columns.iter_mut().for_each(|col| col.2 = 64);
            Some(g)
        };
        let higher = |c| {
            let mut g = grass(c).unwrap();
            g.columns.iter_mut().for_each(|col| col.2 = 66);
            Some(g)
        };
        p.join_spot(B, 3_000, &mut |c| terrain_by_chunk(c), &|_, _| false)
            .unwrap();
        p.settle_look(4_000, &mut |_, c| lower(c));
        assert!(!p.welcome_queue.contains(&(B, false)));
        assert!(!p.waiting_start(B), "ground a block lower is sound");
        p.join_spot(3, 5_000, &mut |c| terrain_by_chunk(c), &|_, _| false)
            .unwrap();
        p.settle_look(6_000, &mut |_, c| higher(c));
        assert!(p.welcome_queue.contains(&(3, false)));
        assert!(p.waiting_start(3), "higher ground spoils the spot");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_newcomer_whose_terrain_is_unknown_is_sent_after_the_join_as_before() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 7;
        assert_eq!(p.join_spot(A, 0, &mut |_| None, &|_, _| false), None);
        p.arrived(A);
        let here = [body(A, 0.0)];
        p.tick(&here, 1_000);
        p.rtp_screen(&mut |_| None);
        for _ in 0..8 {
            p.rtp_look(&mut |_, c| grass(c));
        }
        let (_, go) = p.tick(&here, 1_050);
        assert_eq!(go.len(), 1, "sent once: {go:?}");
        assert!(
            p.data.rtp.is_empty(),
            "a newcomer's start costs no /rtp cooldown"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_newcomer_is_not_placed_on_claimed_land_and_the_join_ask_is_capped() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 7;
        // Every dry (even) chunk claimed by another player: no spot, and the ask stayed within the cap.
        let mut asked = 0;
        let spot = p.join_spot(
            A,
            0,
            &mut |c| {
                asked = c.len();
                terrain_by_chunk(c)
            },
            &|x, _| (x >> 4) % 2 == 0,
        );
        assert_eq!(spot, None);
        assert_eq!(asked, JOIN_CANDIDATES);
        // Claiming only the wet chunks leaves the dry land: placed there.
        let spot = p
            .join_spot(B, 1_000, &mut |c| terrain_by_chunk(c), &|x, _| {
                (x >> 4) % 2 != 0
            })
            .unwrap();
        assert_eq!(
            ((spot.x.floor() as i32) >> 4) % 2,
            0,
            "on unclaimed land: {spot:?}"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_newcomer_starts_at_a_random_spot_once_a_player_with_a_spawn_point_never() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 7;
        let here = [body(A, 0.0), body(B, 0.0)];
        p.arrived(A);
        // B set a bed before: no random start, at the join or after a death.
        p.spawn_point(B, "bed");
        p.arrived(B);
        p.respawned(B);
        // Not on yet: A waits for their body.
        assert!(p.tick(&[], 0).1.is_empty());
        let (_, go) = p.tick(&here, 1_000);
        assert!(go.is_empty(), "the land is not read yet");
        p.rtp_screen(&mut |_| None);
        for _ in 0..8 {
            p.rtp_look(&mut |_, c| grass(c));
        }
        // A moves on meanwhile: a newcomer's start is not called off.
        let (_, go) = p.tick(&[body(A, 5.0), body(B, 0.0)], 1_050);
        assert_eq!(go.len(), 1);
        assert_eq!(go[0].uuid, A);
        // A has played: a second join does not draw another random start.
        p.played(A, 2_000, false);
        p.arrived(A);
        assert!(p.tick(&here, 5_000).1.is_empty());
        // After a death without a bed, A gets one again.
        p.respawned(A);
        p.tick(&here, 6_000);
        assert!(p.pending.iter().any(|x| x.uuid == A));
        // A bed set before the mod watched is not known: B (a veteran without a recorded one) is sent too,
        // and one whose bed was lost to a death as well.
        p.spawn_point(B, "death_reset");
        p.respawned(B);
        p.tick(&here, 7_000);
        assert!(p.pending.iter().any(|x| x.uuid == B));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn rtp_without_a_spot_or_called_off_costs_no_cooldown() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 42;
        let here = [body(A, 0.0)];
        // Ocean everywhere: every chunk tried, one after another, then it says so.
        let mut asked = Vec::new();
        let (out, go) = rtp_to(&mut p, &here, 0, &mut |_, c| {
            asked.push(c);
            Some(chunk(
                c,
                "minecraft:water",
                "minecraft:air",
                "minecraft:air",
            ))
        });
        assert!(go.is_empty());
        assert_eq!(
            out,
            vec![Out::Tell(
                A,
                "No safe spot found for /rtp: try again.".into()
            )]
        );
        assert_eq!(asked.len(), 6, "rtp_attempts chunks: {asked:?}");
        // Land that never loads: given up after rtp_search_seconds.
        let (out, go) = rtp_to(&mut p, &here, 10_000, &mut |_, _| None);
        assert!(go.is_empty());
        assert_eq!(
            out,
            vec![Out::Tell(A, "Looking for a safe spot: don't move.".into())]
        );
        let (out, _) = p.tick(&here, 10_000 + 3_000 + 30_000);
        assert!(out.is_empty(), "{out:?}");
        let (out, _) = p.tick(&here, 10_000 + 3_000 + 30_001);
        assert_eq!(
            out,
            vec![Out::Tell(
                A,
                "/rtp couldn't load the land in time: try again.".into()
            )]
        );
        // The game couldn't make the teleport: no cooldown either.
        let (_, go) = rtp_to(&mut p, &here, 50_000, &mut |_, c| grass(c));
        p.call_off(&go[0]);
        let (_, go) = rtp_to(&mut p, &here, 60_000, &mut |_, c| grass(c));
        assert_eq!(go.len(), 1, "allowed at once");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn rtp_works_only_in_the_overworld() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 42;
        for level in ["minecraft:the_nether", "minecraft:the_end"] {
            let mut b = body(A, 0.0);
            b.at.dimension = level.into();
            let out = p.command(&player(A, 0), &[b], 0, "rtp").unwrap();
            assert_eq!(
                out,
                vec![Out::Error("/rtp only works in the Overworld.".into())]
            );
        }
        assert!(p.pending.is_empty() && p.data.rtp.is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn rtp_lands_only_on_safe_ground() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 42;
        let here = [body(A, 0.0)];
        // Each chunk tried has one kind of ground, the last a safe one.
        let bad = [
            ("minecraft:lava", "minecraft:air", "minecraft:air"),
            ("minecraft:cactus", "minecraft:air", "minecraft:air"),
            ("minecraft:magma_block", "minecraft:air", "minecraft:air"),
            ("minecraft:powder_snow", "minecraft:air", "minecraft:air"),
            ("minecraft:stone", "minecraft:fire", "minecraft:air"),
            ("minecraft:stone", "minecraft:air", "minecraft:oak_log"),
        ];
        let mut n = 0;
        let (out, go) = rtp_to(&mut p, &here, 0, &mut |_, c| {
            n += 1;
            Some(match bad.get(n - 1) {
                Some((g, f, h)) => chunk(c, g, f, h),
                None => chunk(c, "minecraft:sand", "minecraft:air", "minecraft:air"),
            })
        });
        assert_eq!(n, 6);
        assert!(
            go.is_empty(),
            "the six chunks were all unsafe: {go:?} {out:?}"
        );
        // One safe column among lava: that one.
        let (_, go) = rtp_to(&mut p, &here, 100_000, &mut |_, c| {
            let mut g = chunk(c, "minecraft:lava", "minecraft:air", "minecraft:air");
            g.palette.push("minecraft:dirt".into());
            g.columns[37].3[0] = 3;
            Some(g)
        });
        let (x, z) = (go[0].to.x - 0.5, go[0].to.z - 0.5);
        assert_eq!(x.rem_euclid(16.0), 2.0);
        assert_eq!(z.rem_euclid(16.0), 5.0);
        let _ = std::fs::remove_dir_all(d);
    }

    /// Land in chunks of even `x`, ocean in the others, as the terrain query answers.
    fn terrain_by_chunk(columns: &[(i32, i32)]) -> Option<Vec<Option<Terrain>>> {
        Some(
            columns
                .iter()
                .map(|&(x, _)| {
                    let land = (x >> 4) % 2 == 0;
                    Some(Terrain {
                        height: 65,
                        block: if land {
                            "minecraft:grass_block"
                        } else {
                            "minecraft:sand"
                        }
                        .into(),
                        water: (!land).then_some(63),
                        biome: if land {
                            "minecraft:plains"
                        } else {
                            "minecraft:deep_ocean"
                        }
                        .into(),
                    })
                })
                .collect(),
        )
    }

    #[test]
    fn rtp_holds_only_chunks_the_terrain_says_are_dry_land() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 42;
        let here = [body(A, 0.0)];
        p.command(&player(A, 0), &here, 0, "rtp").unwrap();
        assert!(
            p.rtp_searching() && p.rtp_wanted(0).is_empty(),
            "searching, nothing held yet"
        );
        let mut asked = 0;
        p.rtp_screen(&mut |columns| {
            asked += 1;
            assert!(columns.len() > 90, "many candidates in one call");
            terrain_by_chunk(columns)
        });
        assert_eq!(asked, 1);
        // The first chunk it holds is land, and so is every one it would try after it.
        let wanted = p.rtp_wanted(0);
        assert_eq!(wanted.len(), 1);
        assert!(wanted.iter().all(|(cx, _)| cx % 2 == 0), "{wanted:?}");
        let mut tried = Vec::new();
        for _ in 0..6 {
            p.rtp_look(&mut |_, c| {
                tried.push(c);
                chunk(c, "minecraft:lava", "minecraft:air", "minecraft:air").into()
            });
        }
        assert!(
            !tried.is_empty() && tried.iter().all(|(cx, _)| cx % 2 == 0),
            "{tried:?}"
        );
        // Dry land in the first chunk: one read and the player lands there.
        let mut reads = 0;
        let mut q = Places::open(&d, Config::default()).unwrap();
        q.rng = 7;
        q.command(&player(A, 0), &here, 100_000_000, "rtp").unwrap();
        q.rtp_screen(&mut |c| terrain_by_chunk(c));
        q.rtp_look(&mut |_, c| {
            reads += 1;
            grass(c)
        });
        assert_eq!(reads, 1);
        let (_, go) = q.tick(&here, 100_003_000);
        assert_eq!(go.len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn rtp_draws_96_columns_and_tries_the_chunks_of_six_of_them() {
        // README: "draws 96 columns at random ... the chunks of up to `rtp_attempts` (6) of
        // those are the ones it tries".
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 42;
        let here = [body(A, 0.0)];
        p.command(&player(A, 0), &here, 0, "rtp").unwrap();
        let mut drawn = Vec::new();
        // The game cannot say what the terrain is: every column counts.
        p.rtp_screen(&mut |columns| {
            drawn = columns.to_vec();
            None
        });
        assert_eq!(drawn.len(), 96);
        assert_eq!(drawn.iter().collect::<BTreeSet<_>>().len(), 96, "distinct");
        // No chunk has a safe column: each is tried once, then the search gives up.
        let mut tried = Vec::new();
        for _ in 0..20 {
            p.rtp_look(&mut |_, c| {
                tried.push(c);
                chunk(c, "minecraft:lava", "minecraft:air", "minecraft:air").into()
            });
        }
        assert_eq!(tried.len(), 6, "{tried:?}");
        assert_eq!(tried.iter().collect::<BTreeSet<_>>().len(), 6, "each once");
        let (out, go) = p.tick(&here, 3_000);
        assert!(go.is_empty());
        assert!(matches!(&out[..], [Out::Tell(_, s)] if s.contains("No safe spot")));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn rtp_with_no_dry_land_among_the_candidates_says_so_at_once() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 3;
        let here = [body(A, 0.0)];
        p.command(&player(A, 0), &here, 0, "rtp").unwrap();
        p.rtp_screen(&mut |columns| {
            Some(
                columns
                    .iter()
                    .map(|_| {
                        Some(Terrain {
                            height: 63,
                            block: "minecraft:sand".into(),
                            water: Some(63),
                            biome: "minecraft:ocean".into(),
                        })
                    })
                    .collect(),
            )
        });
        assert!(p.rtp_wanted(0).is_empty(), "no chunk is held for an ocean");
        let (out, go) = p.tick(&here, 3_000);
        assert!(go.is_empty());
        assert_eq!(
            out,
            vec![Out::Tell(
                A,
                "No safe spot found for /rtp: try again.".into()
            )]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    /// `force` with a fake game: the tickets held, and the commands run.
    fn force_into(
        p: &mut Places,
        now: i64,
        held: &mut BTreeSet<(i32, i32)>,
        ran: &mut Vec<String>,
    ) {
        ran.extend(p.force(now, &mut |c, hold| {
            if hold {
                held.insert(c)
            } else {
                held.remove(&c)
            }
        }));
    }

    #[test]
    fn rtp_holds_its_chunks_with_a_ticket_and_lets_them_go() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 42;
        let here = [body(A, 0.0)];
        p.command(&player(A, 0), &here, 0, "rtp").unwrap();
        let (mut held, mut ran) = (BTreeSet::new(), Vec::new());
        // Nothing is held before the terrain is screened.
        force_into(&mut p, 0, &mut held, &mut ran);
        assert!(held.is_empty(), "{held:?}");
        p.rtp_screen(&mut |_| None);
        force_into(&mut p, 0, &mut held, &mut ran);
        // One chunk at a time, with a ticket: never `/forceload add`, which
        // waits on the server thread until the chunk is generated.
        assert_eq!(held.len(), 1, "{held:?}");
        assert!(ran.is_empty(), "no command: {ran:?}");
        let first = *held.first().unwrap();
        // The chunk isn't loaded yet: the same one stays held.
        p.rtp_look(&mut |_, _| None);
        force_into(&mut p, 100, &mut held, &mut ran);
        assert_eq!(held, BTreeSet::from([first]));
        // Ocean: the next one is held, the first let go.
        p.rtp_look(&mut |_, c| {
            Some(chunk(
                c,
                "minecraft:water",
                "minecraft:air",
                "minecraft:air",
            ))
        });
        force_into(&mut p, 200, &mut held, &mut ran);
        assert_eq!(held.len(), 1, "{held:?}");
        assert!(!held.contains(&first), "{held:?}");
        // Tickets aren't saved: after a restart nothing is held or let go.
        p.save(0).unwrap();
        let mut again = Places::open(&d, Config::default()).unwrap();
        let (mut held_again, mut ran_again) = (BTreeSet::new(), Vec::new());
        force_into(&mut again, 0, &mut held_again, &mut ran_again);
        assert!(held_again.is_empty() && ran_again.is_empty());
        // Landed: held 10 s more, then let go.
        p.rtp_look(&mut |_, c| grass(c));
        let (_, go) = p.tick(&here, 3_000);
        assert_eq!(go.len(), 1);
        force_into(&mut p, 12_000, &mut held, &mut ran);
        assert_eq!(held.len(), 1, "{held:?}");
        force_into(&mut p, 13_000, &mut held, &mut ran);
        assert!(held.is_empty(), "{held:?}");
        assert!(ran.is_empty(), "{ran:?}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn chunks_an_older_smp_forced_are_let_go_once() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.data.forced.insert((5, -7));
        p.changed = true;
        p.save(0).unwrap();
        let mut again = Places::open(&d, Config::default()).unwrap();
        let (mut held, mut ran) = (BTreeSet::new(), Vec::new());
        force_into(&mut again, 0, &mut held, &mut ran);
        assert_eq!(
            ran,
            vec!["execute in minecraft:overworld run forceload remove 80 -112".to_owned()]
        );
        assert!(held.is_empty());
        // Saved without them: the next start lets go of nothing.
        again.save(0).unwrap();
        let mut third = Places::open(&d, Config::default()).unwrap();
        ran.clear();
        force_into(&mut third, 0, &mut held, &mut ran);
        assert!(ran.is_empty(), "{ran:?}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_move_calls_an_rtp_off_while_it_looks() {
        let d = dir();
        let mut p = Places::open(&d, Config::default()).unwrap();
        p.rng = 42;
        let here = [body(A, 0.0)];
        p.command(&player(A, 0), &here, 0, "rtp").unwrap();
        let (out, _) = p.tick(&here, 3_000);
        assert_eq!(
            out,
            vec![Out::Tell(A, "Looking for a safe spot: don't move.".into())]
        );
        let (out, go) = p.tick(&[body(A, 2.0)], 4_000);
        assert!(go.is_empty());
        assert_eq!(
            out,
            vec![Out::Tell(A, "Teleport called off: you moved.".into())]
        );
        assert!(p.rtp_wanted(4_000).is_empty(), "its chunk is let go");
        let out = p.command(&player(A, 0), &here, 5_000, "rtp").unwrap();
        assert!(!matches!(&out[0], Out::Error(_)), "no cooldown: {out:?}");
        let _ = std::fs::remove_dir_all(d);
    }
}
