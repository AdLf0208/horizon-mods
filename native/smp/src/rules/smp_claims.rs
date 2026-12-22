// Land claims: a player claims the chunk they stand in (`/claim`), all its
// height, and only they and the players they trust (`/trust`) break blocks
// or right click blocks there (doors, chests, levers, placing, buckets on a
// block), or hit its frames, armor stands and animals. Nothing flows, burns
// or is pushed into it from land of someone else, and explosions spare it.
// The chunks a player may hold grow with the time they played here. `/claim settings` lets an owner open
// parts of their land to visitors, or close what is open (smp_claim_settings.rs).
// Holders of `smp.claims.override` pass everywhere and may `/unclaim` any chunk. Kept in
// `claims.json`, written atomically. No game types. Added to the game as
// `game::smp_claims`; also a module of this crate, for its tests.

use super::smp_claim_settings::{Toggle, entity_toggle};
use super::smp_economy::{Out, Player};
use super::smp_perm::May;
use super::smp_places::Place;
use super::smp_store;
use super::smp_style;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `config.json`'s `claims` section.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// Chunks a player may claim, by hours played here: `[hours, chunks]`,
    /// the last line reached counts.
    pub chunks: Vec<[i64; 2]>,
    /// The entities only the owner and trusted players may hit in a claim.
    pub protected_entities: Vec<String>,
    /// Blocks around 0 0, in every dimension, where no one may claim (free
    /// for all); 0 for none. Claims already there are dropped at start.
    pub free_radius: i64,
    /// Blocks on each side of the x and z axes, in every dimension, where no
    /// one may claim (highways): a chunk touching |x| <= this or |z| <= this
    /// is free; 0 for none. Claims already there are dropped at start.
    pub free_axis_width: i64,
    /// Blocks around 0 0, in `no_new_claims_dimensions`, where no new claims
    /// may be made; 0 for none. Existing claims there stay until unclaimed.
    pub no_new_claims_radius: i64,
    /// Dimensions covered by `no_new_claims_radius`.
    pub no_new_claims_dimensions: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            // 10 chunks to start, one more each hour played, up to 200.
            chunks: (0..=190).map(|h| [h, 10 + h]).collect(),
            protected_entities: PROTECTED
                .iter()
                .map(|&e| format!("minecraft:{e}"))
                .collect(),
            free_radius: 0,
            free_axis_width: 0,
            no_new_claims_radius: 0,
            no_new_claims_dimensions: vec!["minecraft:overworld".into()],
        }
    }
}

/// Frames, stands, vehicles and the animals a player keeps: not monsters.
pub(super) const PROTECTED: &[&str] = &[
    "item_frame",
    "glow_item_frame",
    "armor_stand",
    "painting",
    "end_crystal",
    "leash_knot",
    "minecart",
    "chest_minecart",
    "furnace_minecart",
    "hopper_minecart",
    "tnt_minecart",
    "oak_boat",
    "spruce_boat",
    "birch_boat",
    "jungle_boat",
    "acacia_boat",
    "dark_oak_boat",
    "mangrove_boat",
    "cherry_boat",
    "pale_oak_boat",
    "bamboo_raft",
    "oak_chest_boat",
    "spruce_chest_boat",
    "birch_chest_boat",
    "jungle_chest_boat",
    "acacia_chest_boat",
    "dark_oak_chest_boat",
    "mangrove_chest_boat",
    "cherry_chest_boat",
    "pale_oak_chest_boat",
    "bamboo_chest_raft",
    "allay",
    "armadillo",
    "axolotl",
    "bee",
    "camel",
    "cat",
    "chicken",
    "cow",
    "donkey",
    "fox",
    "frog",
    "goat",
    "happy_ghast",
    "horse",
    "llama",
    "mooshroom",
    "mule",
    "ocelot",
    "panda",
    "parrot",
    "pig",
    "rabbit",
    "sheep",
    "sniffer",
    "snow_golem",
    "iron_golem",
    "copper_golem",
    "strider",
    "turtle",
    "villager",
    "wolf",
    "trader_llama",
    "wandering_trader",
];

/// `claims.json`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    /// Claimed chunks, `<dimension> <chunk x> <chunk z>`, to their owner's UUID.
    chunks: BTreeMap<String, String>,
    /// The players each owner trusts, by UUID.
    trust: BTreeMap<String, BTreeSet<String>>,
    /// Each owner's settings by owner UUID, then toggle key (`smp_claim_settings::Toggle::key`): only the values
    /// that differ from the toggle's default, so a file from before settings reads as no settings.
    settings: BTreeMap<String, BTreeMap<String, bool>>,
}

pub struct Claims {
    path: PathBuf,
    data: Data,
    changed: bool,
    homes_dirty: bool,
    /// Who owns what and who may do what there. Region threads read the same one without the SMP's lock
    /// (`smp_glue::with_claims`), so a change makes a new one (`Arc::make_mut`).
    land: Arc<Land>,
    /// When each player was last told a chunk isn't theirs.
    told: HashMap<u128, i64>,
    /// Pending `/unclaim` confirmation for a grandfathered chunk in the
    /// no-new-claims zone: player UUID -> ((dimension, cx, cz), timestamp ms).
    pending_unclaim: HashMap<u128, ((String, i32, i32), i64)>,
}

/// What the claims answer the world's hooks from.
#[derive(Clone)]
pub struct Land {
    pub config: Config,
    /// `Data::chunks` by dimension, then (chunk x, chunk z): asked on every
    /// fluid flow, so a lookup allocates nothing.
    owners: HashMap<String, HashMap<(i32, i32), u128>>,
    /// `Data::trust` as (owner, trusted) pairs: asked on every flow across a
    /// border between two claims, so a lookup allocates nothing.
    trusted: HashSet<(u128, u128)>,
    /// The (owner, trusted) pairs the teams add (`/claim trust-team`), set by `set_team_trust`: asked beside
    /// `trusted`, so a lookup still allocates nothing.
    team_trusted: HashSet<(u128, u128)>,
    /// `Data::settings` as, for each owner, the bits of the toggles that differ from their default: asked on
    /// every flow and spread, so a lookup allocates nothing.
    flipped: HashMap<u128, u32>,
}

impl std::ops::Deref for Claims {
    type Target = Land;
    fn deref(&self) -> &Land {
        &self.land
    }
}

/// What sent a projectile, for `Claims::impact_allowed`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    /// A player (UUID, whether they hold `smp.claims.override`).
    Player(u128, bool),
    /// A mob (a skeleton's arrow, a blaze's fireball).
    Mob,
    /// Nobody (a dispenser's arrow): the block it was launched from.
    Launched([i32; 3]),
    /// Nobody, launched from where isn't known.
    Unknown,
}

fn key(dimension: &str, cx: i32, cz: i32) -> String {
    format!("{dimension} {cx} {cz}")
}

fn chunk_of(at: &Place) -> (i32, i32) {
    ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4)
}

impl Claims {
    /// `claims.json` in `dir`; an error when it exists but can't be read
    /// (never replaced by an empty one).
    pub fn open(dir: &Path, config: Config) -> Result<Self, String> {
        let path = dir.join("claims.json");
        let data: Data = smp_store::read_json(&path)?;
        let mut owners: HashMap<String, HashMap<(i32, i32), u128>> = HashMap::new();
        for (k, owner) in &data.chunks {
            let mut w = k.split(' ');
            let (Some(d), Some(x), Some(z), Some(u)) = (
                w.next(),
                w.next().and_then(|x| x.parse().ok()),
                w.next().and_then(|z| z.parse().ok()),
                smp_store::parse_uuid(owner),
            ) else {
                return Err(format!("{}: a bad claim `{k}`", path.display()));
            };
            owners.entry(d.to_owned()).or_default().insert((x, z), u);
        }
        let trusted = data
            .trust
            .iter()
            .filter_map(|(o, set)| Some((smp_store::parse_uuid(o)?, set)))
            .flat_map(|(o, set)| {
                set.iter()
                    .filter_map(move |t| Some((o, smp_store::parse_uuid(t)?)))
            })
            .collect();
        let flipped = data
            .settings
            .iter()
            .filter_map(|(o, set)| Some((smp_store::parse_uuid(o)?, set)))
            .filter_map(|(o, set)| {
                let bits = set
                    .iter()
                    .filter_map(|(k, v)| Toggle::from_key(k).filter(|t| t.default_on() != *v))
                    .fold(0, |bits, t| bits | t.bit());
                (bits != 0).then_some((o, bits))
            })
            .collect();
        Ok(Self {
            path,
            data,
            changed: false,
            homes_dirty: true,
            land: Arc::new(Land {
                config,
                owners,
                trusted,
                flipped,
                team_trusted: HashSet::new(),
            }),
            told: HashMap::new(),
            pending_unclaim: HashMap::new(),
        })
    }

    /// Whether a chunk touches the free zone around 0 0 (any dimension).
    fn in_free_zone(&self, cx: i32, cz: i32) -> bool {
        let r = self.config.free_radius;
        let near = |c: i32| i64::from(c) * 16 <= r && i64::from(c) * 16 + 15 >= -r;
        r > 0 && near(cx) && near(cz)
    }

    /// Whether a chunk touches a free strip along the x or z axis (any
    /// dimension): its blocks, not its index, so chunk -1 (x -16 to -1)
    /// touches a strip of 1.
    fn on_free_axis(&self, cx: i32, cz: i32) -> bool {
        let w = self.config.free_axis_width;
        let near = |c: i32| i64::from(c) * 16 <= w && i64::from(c) * 16 + 15 >= -w;
        w > 0 && (near(cx) || near(cz))
    }

    /// Whether a chunk touches the no-new-claims zone around 0 0 in a covered
    /// dimension. Existing claims there stay until unclaimed.
    fn in_no_new_claims_zone(&self, dimension: &str, cx: i32, cz: i32) -> bool {
        let r = self.config.no_new_claims_radius;
        let near = |c: i32| i64::from(c) * 16 <= r && i64::from(c) * 16 + 15 >= -r;
        r > 0
            && self
                .config
                .no_new_claims_dimensions
                .iter()
                .any(|d| d == dimension)
            && near(cx)
            && near(cz)
    }

    /// Drops the claims inside the free zone (a radius set after they were
    /// made): one line each, for the log.
    pub fn clear_free_zone(&mut self) -> Vec<String> {
        let inside: Vec<(String, i32, i32, u128)> = self
            .owners
            .iter()
            .flat_map(|(d, c)| {
                c.iter()
                    .filter(|((x, z), _)| self.in_free_zone(*x, *z) || self.on_free_axis(*x, *z))
                    .map(|((x, z), u)| (d.clone(), *x, *z, *u))
            })
            .collect();
        let mut lines = Vec::new();
        for (dimension, cx, cz, owner) in inside {
            if let Some(c) = self.land_mut().owners.get_mut(&dimension) {
                c.remove(&(cx, cz));
            }
            self.data.chunks.remove(&key(&dimension, cx, cz));
            self.changed = true;
            lines.push(format!(
                "chunk {cx} {cz} (x {}, z {}) in {dimension} of {} is in the free zone: unclaimed",
                cx * 16,
                cz * 16,
                smp_store::uuid_string(owner)
            ));
        }
        lines.sort();
        lines
    }

    pub fn save(&mut self) -> Result<(), String> {
        if self.changed {
            smp_store::save_json(&self.path, &self.data)?;
            self.changed = false;
        }
        Ok(())
    }

    /// Persistent homes require actual trust, independent of temporary staff privileges.
    pub fn allows_home(&self, who: u128, at: &Place) -> bool {
        let (cx, cz) = chunk_of(&at.landing());
        !self.config.enabled
            || self.chunk_owner(&at.dimension, cx, cz).is_none_or(|owner| {
                owner == who || self.trusts(owner, who) || self.allows(owner, Toggle::Homes)
            })
    }

    /// [`Self::save`], on disk when it returns.
    pub fn save_now(&mut self) -> Result<(), String> {
        if self.changed {
            smp_store::write_json(&self.path, &self.data)?;
            self.changed = false;
        }
        Ok(())
    }

    pub fn mark_homes_dirty(&mut self) {
        self.homes_dirty = true;
    }

    pub fn take_homes_dirty(&mut self) -> bool {
        std::mem::take(&mut self.homes_dirty)
    }

    /// The land as it is now, to read without the SMP's lock.
    pub fn land(&self) -> &Arc<Land> {
        &self.land
    }

    fn land_mut(&mut self) -> &mut Land {
        Arc::make_mut(&mut self.land)
    }

    /// Flips `toggle` for `owner` and returns its new value. Only a value that differs from the default is
    /// kept in `claims.json`.
    pub fn flip(&mut self, owner: u128, toggle: Toggle) -> bool {
        let on = !self.allows(owner, toggle);
        self.homes_dirty |= toggle == Toggle::Homes && !on;
        let key = smp_store::uuid_string(owner);
        let flipped = &mut Arc::make_mut(&mut self.land).flipped;
        let bits = flipped.entry(owner).or_insert(0);
        let set = self.data.settings.entry(key.clone()).or_default();
        if on == toggle.default_on() {
            *bits &= !toggle.bit();
            set.remove(toggle.key());
        } else {
            *bits |= toggle.bit();
            set.insert(toggle.key().to_owned(), on);
        }
        if *bits == 0 {
            flipped.remove(&owner);
        }
        if set.is_empty() {
            self.data.settings.remove(&key);
        }
        self.changed = true;
        on
    }

    /// Replaces the pairs the teams trust (empty: none, as while teams are off).
    pub fn set_team_trust(&mut self, pairs: HashSet<(u128, u128)>) {
        self.homes_dirty |= !self.team_trusted.is_subset(&pairs);
        if self.team_trusted != pairs {
            self.land_mut().team_trusted = pairs;
        }
    }
}

impl Land {
    /// Who holds the chunk of this block, if anyone.
    pub fn owner(&self, dimension: &str, x: i32, z: i32) -> Option<u128> {
        self.chunk_owner(dimension, x >> 4, z >> 4)
    }

    fn chunk_owner(&self, dimension: &str, cx: i32, cz: i32) -> Option<u128> {
        self.owners.get(dimension)?.get(&(cx, cz)).copied()
    }

    /// Whether any dimension claims the chunk holding (`x`, `z`): for
    /// hooks that name no dimension (farmland trampling).
    pub fn claimed_anywhere(&self, x: i32, z: i32) -> bool {
        self.config.enabled
            && self
                .owners
                .values()
                .any(|c| c.contains_key(&(x >> 4, z >> 4)))
    }

    /// Whether something joining at (`x`, `z`) from one of `who` (a UUID
    /// and whether it holds `smp.claims.override`) is kept out: only when
    /// the chunk is someone's and none of `who` may build there, and the
    /// owner has none of the toggles `need` on for visitors. Nobody aiming
    /// it (a dispenser, a summon) is never kept out here.
    pub fn join_blocked(
        &self,
        dimension: &str,
        x: i32,
        z: i32,
        who: &[(u128, bool)],
        need: &[Toggle],
    ) -> bool {
        if !self.config.enabled || who.is_empty() {
            return false;
        }
        let Some(owner) = self.owner(dimension, x, z) else {
            return false;
        };
        !who.iter()
            .any(|&(u, overrides)| overrides || u == owner || self.trusts(owner, u))
            && !self.lets_visitors(owner, need)
    }

    /// Whether `owner` has `toggle` on: their setting, else the toggle's default.
    pub fn allows(&self, owner: u128, toggle: Toggle) -> bool {
        toggle.default_on()
            ^ self
                .flipped
                .get(&owner)
                .is_some_and(|b| b & toggle.bit() != 0)
    }

    /// Whether `owner` has any toggle of `need` on: what lets a visitor through.
    fn lets_visitors(&self, owner: u128, need: &[Toggle]) -> bool {
        need.iter().any(|&t| self.allows(owner, t))
    }

    /// Whether the players on the land at (`x`, `z`) are kept from hurting each other: it is claimed and its
    /// owner turned PvP off.
    pub fn pvp_off(&self, dimension: &str, x: i32, z: i32) -> bool {
        self.config.enabled
            && self
                .owner(dimension, x, z)
                .is_some_and(|o| !self.allows(o, Toggle::Pvp))
    }

    /// Whether mobs that grief may break, place or take the block at (`x`, `z`): free land, or land whose
    /// owner turned mob griefing on.
    pub fn mob_may_grief(&self, dimension: &str, x: i32, z: i32) -> bool {
        !self.config.enabled
            || self
                .owner(dimension, x, z)
                .is_none_or(|o| self.allows(o, Toggle::MobGriefing))
    }

    /// Whether the world may change the block at `to` from `from` (a fluid,
    /// fire, a piston): yes, unless `to` is claimed by someone other than
    /// `from`'s owner or a player they trust, and its owner doesn't have `via`
    /// (what changes it: `Fluids`, `Fire` or `Pistons`; None for anything
    /// else) on.
    pub fn spread_allowed(
        &self,
        dimension: &str,
        from: [i32; 3],
        to: [i32; 3],
        via: Option<Toggle>,
    ) -> bool {
        if !self.config.enabled {
            return true;
        }
        let Some(owner) = self.owner(dimension, to[0], to[2]) else {
            return true;
        };
        if via.is_some_and(|t| self.allows(owner, t)) {
            return true;
        }
        match self.owner(dimension, from[0], from[2]) {
            Some(source) => source == owner || self.trusts(owner, source),
            None => false,
        }
    }

    /// TNT attributed to a player may break that player's blocks. Trust does
    /// not grant demolition rights. Check each block even across a chunk edge.
    pub fn spare(&self, dimension: &str, tnt_owner: Option<u128>, blocks: &mut Vec<[i32; 3]>) {
        if self.config.enabled && self.owners.get(dimension).is_some_and(|c| !c.is_empty()) {
            blocks.retain(|b| {
                self.owner(dimension, b[0], b[2]).is_none_or(|owner| {
                    Some(owner) == tnt_owner || self.allows(owner, Toggle::Explosions)
                })
            });
        }
    }

    /// Whose land a block is to `who`: None when free, true when theirs or
    /// trusted to them, false when someone else's.
    pub fn relation(&self, dimension: &str, x: i32, z: i32, who: u128) -> Option<bool> {
        let owner = self.owner(dimension, x, z)?;
        Some(owner == who || self.trusts(owner, who))
    }

    /// Whether entities of type `kind` (`minecraft:cow`) are kept from
    /// players a claim's owner doesn't trust. End crystals always are, as
    /// worlds whose config.json predates them keep their own list: one hit
    /// sets a crystal off.
    pub fn protects(&self, kind: &str) -> bool {
        kind == "minecraft:end_crystal" || self.config.protected_entities.iter().any(|e| e == kind)
    }

    pub fn trusts(&self, owner: u128, who: u128) -> bool {
        self.trusted.contains(&(owner, who)) || self.team_trusted.contains(&(owner, who))
    }

    /// Whether any claim lies within `r` blocks (x and z) of `at`, not counting
    /// those whose owner has `ignoring` on: four chunk lookups for `r` < 16, so
    /// a blast far from every claim costs nothing more.
    pub fn near(&self, dimension: &str, at: [i32; 3], r: i32, ignoring: Option<Toggle>) -> bool {
        if !self.config.enabled {
            return false;
        }
        let Some(chunks) = self.owners.get(dimension).filter(|c| !c.is_empty()) else {
            return false;
        };
        let (x0, x1, z0, z1) = (
            (at[0] - r) >> 4,
            (at[0] + r) >> 4,
            (at[2] - r) >> 4,
            (at[2] + r) >> 4,
        );
        (x0..=x1).any(|cx| {
            (z0..=z1).any(|cz| {
                chunks
                    .get(&(cx, cz))
                    .is_some_and(|&o| !ignoring.is_some_and(|t| self.allows(o, t)))
            })
        })
    }

    /// Whether lava may set fire at `pos`: lava lights blocks up to 3 blocks
    /// away (x and z; `LavaFluid.randomTick`) and the hook doesn't say from
    /// where, so a claimed block within 3 blocks of land of another owner is
    /// kept, and lava deeper inside a claim still lights its owner's blocks.
    pub fn lava_may_ignite(&self, dimension: &str, pos: [i32; 3]) -> bool {
        [[-3, -3], [-3, 3], [3, -3], [3, 3]].iter().all(|[dx, dz]| {
            self.spread_allowed(
                dimension,
                [pos[0] + dx, pos[1], pos[2] + dz],
                pos,
                Some(Toggle::Fire),
            )
        })
    }

    /// Whether a projectile from `source` may hit what is at `at`: a block
    /// (`entity` None) or an entity of type `entity` (`minecraft:cow`).
    /// Free land, entities claims don't protect (monsters, players), a
    /// member's (or an operator's) shot and a mob's hit on an entity are
    /// allowed; a shot from nobody counts as from the land it was launched
    /// from (a dispenser inside the claim is its owner's).
    pub fn impact_allowed(
        &self,
        dimension: &str,
        at: [i32; 3],
        entity: Option<&str>,
        source: Source,
    ) -> bool {
        if !self.config.enabled {
            return true;
        }
        let Some(owner) = self.owner(dimension, at[0], at[2]) else {
            return true;
        };
        // An entity Horizon doesn't name (a painting, a frame) counts as kept.
        if entity.is_some_and(|k| !k.is_empty() && !self.protects(k)) {
            return true;
        }
        if let Source::Player(u, overrides) = source
            && (overrides || u == owner || self.trusts(owner, u))
        {
            return true;
        }
        // A shot from outside lands on a block when the owner lets projectiles in, and on an entity as a hand
        // would hit it (the animals, frames or vehicles toggle).
        let let_in = match entity {
            None => self.allows(owner, Toggle::Projectiles),
            Some(k) => entity_toggle(k).is_some_and(|t| self.allows(owner, t)),
        };
        let_in
            || match source {
                Source::Player(..) | Source::Unknown => false,
                Source::Mob => entity.is_some(),
                Source::Launched(from) => self.spread_allowed(dimension, from, at, None),
            }
    }

    /// Whether the block at `pos` is another's land `uuid` isn't trusted
    /// on and whose owner has none of the toggles `need` on for visitors:
    /// only then does `smp.claims.override` matter.
    pub fn foreign(&self, uuid: u128, dimension: &str, pos: [i32; 3], need: &[Toggle]) -> bool {
        self.config.enabled
            && self.owner(dimension, pos[0], pos[2]).is_some_and(|owner| {
                owner != uuid && !self.trusts(owner, uuid) && !self.lets_visitors(owner, need)
            })
    }
}

impl Claims {
    /// Whether `who` may do what `need` names at `pos`: the owner, those they trust and holders of the override
    /// always may, a visitor when the owner has any toggle of `need` on (none: never). When not, the line to
    /// tell them: at most one each 2 s, so holding a click doesn't flood their chat.
    pub fn check(
        &mut self,
        who: &Player,
        dimension: &str,
        pos: [i32; 3],
        need: &[Toggle],
        name_of: &dyn Fn(u128) -> String,
        now: i64,
    ) -> Result<(), Option<String>> {
        if !self.config.enabled || who.may.has(May::ClaimsOverride) {
            return Ok(());
        }
        let Some(owner) = self.owner(dimension, pos[0], pos[2]) else {
            return Ok(());
        };
        if owner == who.uuid || self.trusts(owner, who.uuid) || self.lets_visitors(owner, need) {
            return Ok(());
        }
        let last = self.told.insert(who.uuid, now);
        if last.is_some_and(|t| now - t < 2_000) {
            return Err(None);
        }
        Err(Some(format!("This land is claimed by {}.", name_of(owner))))
    }

    /// How many chunks `uuid` holds.
    pub fn held(&self, uuid: u128) -> usize {
        self.owners
            .values()
            .flat_map(|c| c.values())
            .filter(|&&u| u == uuid)
            .count()
    }

    /// The chunks `owner` holds: (dimension, chunk x, chunk z), sorted.
    pub fn chunks_of(&self, owner: u128) -> Vec<(String, i32, i32)> {
        let mut chunks: Vec<(String, i32, i32)> = self
            .owners
            .iter()
            .flat_map(|(d, c)| {
                c.iter()
                    .filter(|(_, u)| **u == owner)
                    .map(|((x, z), _)| (d.clone(), *x, *z))
            })
            .collect();
        chunks.sort();
        chunks
    }

    /// The players `owner` trusts.
    pub fn trusted_by(&self, owner: u128) -> Vec<u128> {
        self.data
            .trust
            .get(&smp_store::uuid_string(owner))
            .into_iter()
            .flatten()
            .filter_map(|u| smp_store::parse_uuid(u))
            .collect()
    }

    /// The chunks within `MAP_RADIUS` of chunk (`cx`, `cz`) as text, north
    /// (lower z) at the top and east (higher x) on the right, one character
    /// per chunk, all of one width in the game's font: `O` the chunk `who`
    /// stands in, `#` theirs, `+` an owner's who trusts them, `X` someone
    /// else's, `-` free.
    pub fn map(&self, dimension: &str, cx: i32, cz: i32, who: u128) -> Vec<String> {
        (cz - MAP_RADIUS..=cz + MAP_RADIUS)
            .map(|z| {
                (cx - MAP_RADIUS..=cx + MAP_RADIUS)
                    .map(|x| match self.chunk_owner(dimension, x, z) {
                        _ if (x, z) == (cx, cz) => 'O',
                        None => '-',
                        Some(u) if u == who => '#',
                        Some(u) if self.trusts(u, who) => '+',
                        Some(_) => 'X',
                    })
                    .collect()
            })
            .collect()
    }

    /// How many chunks a player may hold after `played` seconds here.
    pub fn limit(&self, played: i64) -> usize {
        self.config
            .chunks
            .iter()
            .filter(|[h, _]| played / 3600 >= *h)
            .map(|[_, n]| (*n).max(0) as usize)
            .next_back()
            .unwrap_or(0)
    }

    /// The claims' commands; None for another command. `at` is where the
    /// player stands; `find` a player's UUID and name from a name (on or
    /// known); `name_of` a name from a UUID; `now` is milliseconds since epoch.
    #[allow(clippy::too_many_arguments)]
    pub fn command(
        &mut self,
        me: &Player,
        at: &Place,
        played: i64,
        find: &dyn Fn(&str) -> Option<(u128, String)>,
        name_of: &dyn Fn(u128) -> String,
        now: i64,
        line: &str,
    ) -> Option<Vec<Out>> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let command = *words.first()?;
        if !COMMANDS.contains(&command) {
            return None;
        }
        if !self.config.enabled {
            return Some(vec![Out::Error("Claims are off on this server.".into())]);
        }
        let (cx, cz) = chunk_of(at);
        let here = at.dimension.as_str();
        let blocks = format!(
            "x {} to {}, z {} to {}",
            cx * 16,
            cx * 16 + 15,
            cz * 16,
            cz * 16 + 15
        );
        let me_key = smp_store::uuid_string(me.uuid);
        let claims_help = || {
            use smp_style::HelpRow;
            smp_style::help_rows(
                "Land Claims",
                &[
                    HelpRow::suggest("/claim", "/claim", "Claim the chunk you stand in."),
                    HelpRow::run("/claim info", "Check who owns this chunk."),
                    HelpRow::run("/claim show", "Outline nearby claims."),
                    HelpRow::run("/claim settings", "Change access to your claims."),
                    HelpRow::suggest("/unclaim", "/unclaim", "Release your claim on this chunk."),
                    HelpRow::run("/claims", "List your claimed chunks and trusted players."),
                    HelpRow::run("/claims map", "Show a chunk map around you."),
                    HelpRow::suggest(
                        "/trust <player>",
                        "/trust ",
                        "Allow a friend to build on your claims.",
                    ),
                    HelpRow::suggest(
                        "/untrust <player>",
                        "/untrust ",
                        "Remove a player's build access.",
                    ),
                ],
                None,
            )
        };
        Some(match (command, &words[1..]) {
            ("claim" | "claims" | "unclaim", ["help"]) => claims_help(),
            ("trust", [] | ["help"]) => smp_style::help(
                "Trust a player",
                &[(
                    "/trust <player>",
                    "Allow a friend to build and open containers on your claims.",
                )],
                None,
            ),
            ("untrust", [] | ["help"]) => smp_style::help(
                "Untrust a player",
                &[(
                    "/untrust <player>",
                    "Remove a player's access to your claims.",
                )],
                None,
            ),
            ("claim", []) => match self.chunk_owner(here, cx, cz) {
                Some(u) if u == me.uuid => vec![Out::Error("This chunk is already yours.".into())],
                Some(u) => vec![Out::Error(format!("This chunk is {}'s.", name_of(u)))],
                None if self.in_free_zone(cx, cz) => vec![Out::Error(format!(
                    "No claims within {} blocks of 0 0: that land is free for all.",
                    self.config.free_radius
                ))],
                None if self.on_free_axis(cx, cz) => vec![Out::Error(format!(
                    "No claims within {} blocks of the x and z axes: the highways are free for all.",
                    self.config.free_axis_width
                ))],
                None if self.in_no_new_claims_zone(here, cx, cz) => vec![Out::Error(format!(
                    "No new claims within {} blocks of 0 0.",
                    self.config.no_new_claims_radius
                ))],
                None => {
                    let (held, limit) = (self.held(me.uuid), self.limit(played));
                    if held >= limit {
                        let next =
                            self.config.chunks.iter().find(|&&[hours, slots]| {
                                hours > played / 3600 && slots > held as i64
                            });
                        let hint = match next {
                            Some(&[hours, _]) => format!(
                                "{} more non-AFK playtime to claim another chunk.",
                                smp_style::time_left((hours.saturating_mul(3600) - played) as u64)
                            ),
                            None => "Unclaim land to make room.".into(),
                        };
                        let status = if held > limit {
                            format!("Your {held} chunks are protected.")
                        } else {
                            format!("You hold {held} of {limit} chunks.")
                        };
                        vec![Out::Error(format!("{status} {hint}"))]
                    } else {
                        self.data.chunks.insert(key(here, cx, cz), me_key);
                        let chunks = self.land_mut().owners.entry(here.to_owned()).or_default();
                        chunks.insert((cx, cz), me.uuid);
                        self.homes_dirty |= !self.allows(me.uuid, Toggle::Homes);
                        self.changed = true;
                        vec![smp_style::ok(format!(
                            "Claimed this chunk ({blocks}), {} of {limit}. /trust <player> lets a friend build.",
                            held + 1
                        ))]
                    }
                }
            },
            ("claim" | "claims", ["info"]) => vec![match self.chunk_owner(here, cx, cz) {
                Some(u) => smp_style::header(format!("This chunk ({blocks}) is {}'s.", name_of(u))),
                None => smp_style::ok(format!("This chunk ({blocks}) is free: /claim it.")),
            }],
            ("unclaim", []) => match self.chunk_owner(here, cx, cz) {
                Some(u) if u == me.uuid || me.may.has(May::ClaimsOverride) => {
                    let needs_confirm = u == me.uuid
                        && self.in_no_new_claims_zone(here, cx, cz)
                        && !self.in_free_zone(cx, cz)
                        && !self.on_free_axis(cx, cz);
                    let confirmed = !needs_confirm
                        || self.pending_unclaim.get(&me.uuid).is_some_and(
                            |((d, pcx, pcz), at_ms)| {
                                d == here
                                    && (*pcx, *pcz) == (cx, cz)
                                    && now >= *at_ms
                                    && now - *at_ms <= UNCLAIM_CONFIRM_MS
                            },
                        );
                    if !confirmed {
                        self.pending_unclaim
                            .insert(me.uuid, ((here.to_owned(), cx, cz), now));
                        vec![smp_style::warn(format!(
                            "This chunk is inside the no-new-claims zone ({} blocks). If you unclaim it, nobody can claim it again. Run /unclaim again within 15s to confirm.",
                            self.config.no_new_claims_radius
                        ))]
                    } else {
                        self.pending_unclaim.remove(&me.uuid);
                        if let Some(chunks) = self.land_mut().owners.get_mut(here) {
                            chunks.remove(&(cx, cz));
                        }
                        self.data.chunks.remove(&key(here, cx, cz));
                        self.changed = true;
                        vec![smp_style::ok(format!("Unclaimed this chunk ({blocks})."))]
                    }
                }
                Some(u) => vec![Out::Error(format!("This chunk is {}'s.", name_of(u)))],
                None => vec![Out::Error("This chunk isn't claimed.".into())],
            },
            ("claim" | "claims", ["map"]) => {
                let mut out = vec![smp_style::header(format!(
                    "Claims around chunk {cx} {cz}, north up (O you, # yours, + trusts you, X someone else's, - free):"
                ))];
                out.extend(
                    self.map(here, cx, cz, me.uuid)
                        .into_iter()
                        .map(smp_style::info),
                );
                out
            }
            ("claims", []) => {
                let chunks = self.chunks_of(me.uuid);
                let all = areas_of(&chunks);
                let mut out = vec![Out::Reply(format!(
                    "Your claims: {} in {} (may hold {}){}",
                    count(chunks.len(), "chunk"),
                    count(all.len(), "area"),
                    self.limit(played),
                    if chunks.is_empty() {
                        ": none, /claim where you stand."
                    } else {
                        "."
                    }
                ))];
                let mut last = None;
                for area in &all {
                    if last != Some(&area.dimension) {
                        out.push(Out::Reply(heading(&area.dimension)));
                        last = Some(&area.dimension);
                    }
                    out.push(Out::Reply(format!("  {}", area.text())));
                }
                let trusted: Vec<String> = self
                    .data
                    .trust
                    .get(&me_key)
                    .into_iter()
                    .flatten()
                    .filter_map(|u| smp_store::parse_uuid(u))
                    .map(name_of)
                    .collect();
                out.push(Out::Reply(format!(
                    "Trusted: {}",
                    if trusted.is_empty() {
                        "nobody".into()
                    } else {
                        trusted.join(", ")
                    }
                )));
                out
            }
            ("trust", [name]) | ("untrust", [name]) => match find(name) {
                None => vec![Out::Error(format!(
                    "No player named {name} has played here."
                ))],
                Some((u, _)) if u == me.uuid => vec![Out::Error("That's you.".into())],
                Some((u, name)) => {
                    let trusted = &mut Arc::make_mut(&mut self.land).trusted;
                    let set = self.data.trust.entry(me_key.clone()).or_default();
                    let changed = if command == "trust" {
                        trusted.insert((me.uuid, u));
                        set.insert(smp_store::uuid_string(u))
                    } else {
                        trusted.remove(&(me.uuid, u));
                        set.remove(&smp_store::uuid_string(u))
                    };
                    if set.is_empty() {
                        self.data.trust.remove(&me_key);
                    }
                    self.changed |= changed;
                    self.homes_dirty |= changed && command == "untrust";
                    vec![match (command, changed) {
                        ("trust", true) => smp_style::ok(format!(
                            "{name} may now build and open things on your land."
                        )),
                        ("trust", false) => smp_style::info(format!("You already trust {name}.")),
                        (_, true) => {
                            smp_style::ok(format!("{name} no longer may build on your land."))
                        }
                        _ => smp_style::info(format!("You didn't trust {name}.")),
                    }]
                }
            },
            _ => claims_help(),
        })
    }
}

/// `1 chunk`, `4 chunks`.
pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// `minecraft:the_nether` as a heading: `The Nether:`.
pub fn heading(dimension: &str) -> String {
    let words: Vec<String> = dimension
        .trim_start_matches("minecraft:")
        .split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        })
        .collect();
    format!("{}:", words.join(" "))
}

/// Claimed chunks touching side by side, as block bounds.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    pub dimension: String,
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
    pub chunks: usize,
}

impl Area {
    /// `x 0 to 31, z 0 to 15 (2 chunks)`.
    pub fn text(&self) -> String {
        format!(
            "x {} to {}, z {} to {} ({})",
            self.min_x,
            self.max_x,
            self.min_z,
            self.max_z,
            count(self.chunks, "chunk")
        )
    }

    /// The block in the middle.
    pub fn centre(&self) -> (i32, i32) {
        (
            (self.min_x + self.max_x + 1).div_euclid(2),
            (self.min_z + self.max_z + 1).div_euclid(2),
        )
    }
}

/// Joins `chunks_of`'s chunks (sorted by dimension) into areas, in order.
pub fn areas_of(chunks: &[(String, i32, i32)]) -> Vec<Area> {
    let mut left: BTreeSet<(&str, i32, i32)> = chunks
        .iter()
        .map(|(d, x, z)| (d.as_str(), *x, *z))
        .collect();
    let mut out = Vec::new();
    while let Some(&start) = left.iter().next() {
        left.remove(&start);
        let (dimension, x0, z0) = start;
        let mut todo = vec![(x0, z0)];
        let mut area = Area {
            dimension: dimension.to_owned(),
            min_x: x0 * 16,
            max_x: x0 * 16 + 15,
            min_z: z0 * 16,
            max_z: z0 * 16 + 15,
            chunks: 1,
        };
        while let Some((x, z)) = todo.pop() {
            for (nx, nz) in [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)] {
                if left.remove(&(dimension, nx, nz)) {
                    area.min_x = area.min_x.min(nx * 16);
                    area.max_x = area.max_x.max(nx * 16 + 15);
                    area.min_z = area.min_z.min(nz * 16);
                    area.max_z = area.max_z.max(nz * 16 + 15);
                    area.chunks += 1;
                    todo.push((nx, nz));
                }
            }
        }
        out.push(area);
    }
    out
}

/// How many chunks `/claims map` shows on each side of the player's.
const MAP_RADIUS: i32 = 5;

/// How long (ms) a `/unclaim` confirmation inside `no_new_claims_radius` lasts.
const UNCLAIM_CONFIRM_MS: i64 = 15_000;

/// The claims' commands.
pub const COMMANDS: [&str; 5] = ["claim", "unclaim", "claims", "trust", "untrust"];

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
        std::env::temp_dir().join(format!("smp-claims-{}-{n}", std::process::id()))
    }
    fn at(x: f64, z: f64) -> Place {
        Place {
            dimension: "minecraft:overworld".into(),
            x,
            y: 64.0,
            z,
        }
    }
    fn player(uuid: u128, level: u8) -> Player {
        Player {
            uuid,
            name: if uuid == A { "Alex" } else { "Steve" }.into(),
            may: Grants::at_level(level),
        }
    }
    fn find(n: &str) -> Option<(u128, String)> {
        match n.to_ascii_lowercase().as_str() {
            "alex" => Some((A, "Alex".into())),
            "steve" => Some((B, "Steve".into())),
            _ => None,
        }
    }
    fn name_of(u: u128) -> String {
        if u == A { "Alex" } else { "Steve" }.into()
    }

    #[test]
    fn a_chunk_is_yours_someone_elses_or_free() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        c.command(&player(A, 0), &at(8.0, 8.0), 0, &find, &name_of, 0, "claim")
            .unwrap();
        let ow = "minecraft:overworld";
        assert_eq!(c.relation(ow, 3, 3, A), Some(true));
        assert_eq!(c.relation(ow, 3, 3, B), Some(false));
        assert_eq!(c.relation(ow, 20, 3, B), None);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn what_the_teams_trust_opens_the_land_beside_trust_and_is_taken_back() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        c.command(&player(A, 0), &at(8.0, 8.0), 0, &find, &name_of, 0, "claim")
            .unwrap();
        let ow = "minecraft:overworld";
        assert_eq!(c.relation(ow, 3, 3, B), Some(false));
        c.set_team_trust(HashSet::from([(A, B)]));
        assert_eq!(c.relation(ow, 3, 3, B), Some(true));
        assert!(!c.foreign(B, ow, [3, 64, 3], &[]));
        // One way: Steve's land would not open to Alex.
        assert!(!c.foreign(A, ow, [3, 64, 3], &[]));
        c.set_team_trust(HashSet::new());
        assert_eq!(c.relation(ow, 3, 3, B), Some(false));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn no_claims_in_the_free_zone_and_old_ones_are_dropped() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        let alex = player(A, 0);
        for (x, z) in [(8.0, 8.0), (-520.0, 8.0), (600.0, 600.0)] {
            c.command(&alex, &at(x, z), 1_000_000, &find, &name_of, 0, "claim")
                .unwrap();
        }
        c.save().unwrap();
        let config = Config {
            free_radius: 500,
            ..Config::default()
        };
        let mut c = Claims::open(&d, config).unwrap();
        // Chunk 0 0 and chunk -33 0 (x -528 to -513: outside 500) stay apart.
        assert_eq!(c.clear_free_zone().len(), 1);
        let ow = "minecraft:overworld";
        assert_eq!(c.owner(ow, 8, 8), None);
        assert_eq!(c.owner(ow, -520, 8), Some(A));
        assert_eq!(c.owner(ow, 600, 600), Some(A));
        let out = c
            .command(
                &alex,
                &at(490.0, -490.0),
                1_000_000,
                &find,
                &name_of,
                0,
                "claim",
            )
            .unwrap();
        assert!(matches!(&out[0], Out::Error(e) if e.contains("free for all")));
        // The zone is the same in every dimension.
        let nether = Place {
            dimension: "minecraft:the_nether".into(),
            ..at(8.0, 8.0)
        };
        let out = c
            .command(&alex, &nether, 1_000_000, &find, &name_of, 0, "claim")
            .unwrap();
        assert!(matches!(&out[0], Out::Error(e) if e.contains("free for all")));
        // Saved without them.
        c.save().unwrap();
        let again = Claims::open(&d, Config::default()).unwrap();
        assert_eq!(again.owner(ow, 8, 8), None);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn no_claims_on_the_axis_strips_and_old_ones_are_dropped() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        let alex = player(A, 0);
        let claim = |c: &mut Claims, x: f64, z: f64| {
            c.command(&alex, &at(x, z), 1_000_000, &find, &name_of, 0, "claim")
                .unwrap()
        };
        // Made before the strips: chunk 2 300 (x 32 to 47) and chunk 300 -4 (z -64 to -49).
        claim(&mut c, 40.0, 4808.0);
        claim(&mut c, 4808.0, -56.0);
        c.save().unwrap();
        let config = Config {
            free_axis_width: 40,
            ..Config::default()
        };
        let mut c = Claims::open(&d, config).unwrap();
        assert_eq!(
            c.clear_free_zone().len(),
            1,
            "only the one touching x 32..47"
        );
        let ow = "minecraft:overworld";
        assert_eq!(c.owner(ow, 40, 4808), None);
        assert_eq!(c.owner(ow, 4808, -56), Some(A));
        let refused = |out: Vec<Out>| matches!(&out[0], Out::Error(e) if e.contains("highways"));
        // w = 40, not a multiple of 16: chunks 0..2 (x 0 to 47) and -3..-1 (x -48 to -1) touch it,
        // also by their edge row alone (chunk 2's x 40, chunk -3's x -40).
        for (x, z) in [
            (47.0, 5000.0),
            (-48.0, 5000.0),
            (5000.0, 40.0),
            (5000.0, -40.5),
            (-3000.0, -47.0),
        ] {
            assert!(refused(claim(&mut c, x, z)), "{x} {z}");
        }
        // Just outside on each side: chunk 3 (x 48 to 63) and chunk -4 (x -64 to -49).
        for (x, z) in [
            (48.0, 5000.0),
            (-49.0, 5000.0),
            (5000.0, 48.0),
            (5000.0, -49.0),
        ] {
            assert!(!refused(claim(&mut c, x, z)), "{x} {z}");
        }
        // Every dimension.
        let nether = Place {
            dimension: "minecraft:the_nether".into(),
            ..at(8.0, 900.0)
        };
        let out = c
            .command(&alex, &nether, 1_000_000, &find, &name_of, 0, "claim")
            .unwrap();
        assert!(refused(out));
        // 0 is off: the axis row itself may be claimed.
        let mut off = Claims::open(&dir(), Config::default()).unwrap();
        assert!(!refused(claim(&mut off, 0.0, 0.0)));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn shots_lava_and_blasts_from_outside_spare_a_claim() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        // Alex holds chunk 0 0 (x 0 to 15, z 0 to 15).
        c.command(&player(A, 0), &at(8.0, 8.0), 0, &find, &name_of, 0, "claim")
            .unwrap();
        let ow = "minecraft:overworld";
        let (cow, zombie) = (Some("minecraft:cow"), Some("minecraft:zombie"));
        // Steve's arrow: not on Alex's blocks or cows, yes on a zombie there
        // and on anything outside; Alex's own and an operator's pass.
        let steve = Source::Player(B, false);
        assert!(!c.impact_allowed(ow, [5, 64, 5], None, steve));
        assert!(!c.impact_allowed(ow, [5, 64, 5], cow, steve));
        assert!(!c.impact_allowed(ow, [5, 64, 5], Some(""), steve));
        assert!(c.impact_allowed(ow, [5, 64, 5], zombie, steve));
        assert!(c.impact_allowed(ow, [16, 64, 5], cow, steve));
        assert!(c.impact_allowed(ow, [5, 64, 5], cow, Source::Player(A, false)));
        assert!(c.impact_allowed(ow, [5, 64, 5], None, Source::Player(B, true)));
        // A skeleton's arrow hurts the cow but sticks in no block; a
        // dispenser shoots in from its own land only.
        assert!(c.impact_allowed(ow, [5, 64, 5], cow, Source::Mob));
        assert!(!c.impact_allowed(ow, [5, 64, 5], None, Source::Mob));
        assert!(c.impact_allowed(ow, [5, 64, 5], None, Source::Launched([2, 64, 2])));
        assert!(!c.impact_allowed(ow, [5, 64, 5], None, Source::Launched([20, 64, 2])));
        assert!(!c.impact_allowed(ow, [5, 64, 5], cow, Source::Unknown));
        // Trusted, Steve shoots in.
        c.command(
            &player(A, 0),
            &at(8.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "trust steve",
        )
        .unwrap();
        assert!(c.impact_allowed(ow, [5, 64, 5], None, steve));
        c.command(
            &player(A, 0),
            &at(8.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "untrust steve",
        )
        .unwrap();
        assert!(!c.impact_allowed(ow, [5, 64, 5], None, steve));
        // A snowball on a crystal in the claim sets it off for members only.
        let crystal = Some("minecraft:end_crystal");
        assert!(!c.impact_allowed(ow, [5, 64, 5], crystal, steve));
        assert!(c.impact_allowed(ow, [5, 64, 5], crystal, Source::Player(A, false)));
        // Lava lights claimed blocks only 4 or more blocks from the border.
        assert!(!c.lava_may_ignite(ow, [13, 64, 8]));
        assert!(!c.lava_may_ignite(ow, [8, 64, 2]));
        assert!(c.lava_may_ignite(ow, [8, 64, 8]));
        assert!(c.lava_may_ignite(ow, [30, 64, 8]));
        // A blast near the claim is told apart from one far away.
        assert!(c.near(ow, [20, 64, 8], 6, None));
        assert!(!c.near(ow, [40, 64, 8], 6, None));
        assert!(!c.near("minecraft:the_nether", [8, 64, 8], 6, None));
        // The trust index comes back with the file.
        c.command(
            &player(A, 0),
            &at(8.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "trust steve",
        )
        .unwrap();
        c.save().unwrap();
        let again = Claims::open(&d, Config::default()).unwrap();
        assert!(again.impact_allowed(ow, [5, 64, 5], None, steve));
        assert!(again.spread_allowed(ow, [5, 64, 5], [6, 64, 5], None));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_world_stays_out_of_a_claim() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        c.command(&player(A, 0), &at(8.0, 8.0), 0, &find, &name_of, 0, "claim")
            .unwrap();
        let ow = "minecraft:overworld";
        // Into Alex's chunk from outside: refused; inside it and out of it: allowed.
        assert!(!c.spread_allowed(ow, [16, 64, 8], [15, 64, 8], None));
        assert!(c.spread_allowed(ow, [14, 64, 8], [15, 64, 8], None));
        assert!(c.spread_allowed(ow, [15, 64, 8], [16, 64, 8], None));
        assert!(c.spread_allowed("minecraft:the_nether", [16, 64, 8], [15, 64, 8], None));
        // From Steve's chunk next door: allowed once Alex trusts Steve.
        c.command(
            &player(B, 0),
            &at(24.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "claim",
        )
        .unwrap();
        assert!(!c.spread_allowed(ow, [16, 64, 8], [15, 64, 8], None));
        c.command(
            &player(A, 0),
            &at(8.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "trust steve",
        )
        .unwrap();
        assert!(c.spread_allowed(ow, [16, 64, 8], [15, 64, 8], None));
        assert!(!c.spread_allowed(ow, [15, 64, 8], [16, 64, 8], None));
        let blast = [[15, 64, 0], [16, 64, 0], [40, 64, 0], [-1, 64, 0]];
        let damage = |dimension, player| {
            let mut blocks = blast.to_vec();
            c.spare(dimension, player, &mut blocks);
            blocks
        };
        assert_eq!(damage(ow, None), blast[2..]);
        assert_eq!(damage(ow, Some(A)), [blast[0], blast[2], blast[3]]);
        assert_eq!(damage(ow, Some(B)), blast[1..]);
        assert_eq!(damage("minecraft:the_nether", None), blast);
        assert!(c.protects("minecraft:item_frame") && c.protects("minecraft:cow"));
        c.land_mut().config.protected_entities = vec!["minecraft:cow".into()];
        assert!(
            c.protects("minecraft:end_crystal"),
            "a list from before crystals"
        );
        assert!(!c.protects("minecraft:zombie") && !c.protects("minecraft:player"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_claim_keeps_others_out_until_trusted() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        let out = c
            .command(
                &player(A, 0),
                &at(-3.5, 20.0),
                0,
                &find,
                &name_of,
                0,
                "claim",
            )
            .unwrap();
        assert!(
            (!matches!(&out[0], Out::Error(_))
                && out[0].plain().contains("x -16 to -1, z 16 to 31")),
            "{out:?}"
        );
        let ow = "minecraft:overworld";
        assert_eq!(
            c.check(&player(A, 0), ow, [-16, 0, 31], &[], &name_of, 0),
            Ok(())
        );
        assert_eq!(
            c.check(&player(B, 0), ow, [-1, 100, 16], &[], &name_of, 0),
            Err(Some("This land is claimed by Alex.".into()))
        );
        // Told once each 2 s; the next chunk and the Nether are free.
        assert_eq!(
            c.check(&player(B, 0), ow, [-1, 100, 16], &[], &name_of, 1_000),
            Err(None)
        );
        assert_eq!(
            c.check(&player(B, 0), ow, [0, 64, 16], &[], &name_of, 0),
            Ok(())
        );
        assert_eq!(
            c.check(
                &player(B, 0),
                "minecraft:the_nether",
                [-1, 64, 16],
                &[],
                &name_of,
                0
            ),
            Ok(())
        );
        // Operators pass.
        assert_eq!(
            c.check(&player(B, 3), ow, [-1, 64, 16], &[], &name_of, 0),
            Ok(())
        );
        c.command(
            &player(A, 0),
            &at(0.0, 0.0),
            0,
            &find,
            &name_of,
            0,
            "trust steve",
        )
        .unwrap();
        assert_eq!(
            c.check(&player(B, 0), ow, [-1, 64, 16], &[], &name_of, 9_000),
            Ok(())
        );
        let out = c
            .command(
                &player(B, 0),
                &at(-3.5, 20.0),
                0,
                &find,
                &name_of,
                0,
                "unclaim",
            )
            .unwrap();
        assert!(
            matches!(&out[0], Out::Error(s) if s.contains("Alex's")),
            "trust isn't ownership"
        );
        c.save().unwrap();
        let mut again = Claims::open(&d, Config::default()).unwrap();
        assert_eq!(again.owner(ow, -1, 16), Some(A));
        again
            .command(
                &player(A, 0),
                &at(0.0, 0.0),
                0,
                &find,
                &name_of,
                0,
                "untrust Steve",
            )
            .unwrap();
        assert!(
            again
                .check(&player(B, 0), ow, [-1, 64, 16], &[], &name_of, 20_000)
                .is_err()
        );
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_map_shows_who_holds_the_chunks_around_you() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        let (alex, steve) = (player(A, 0), player(B, 0));
        // Alex holds chunks 0 0 and 1 0; Steve holds chunk 0 -2.
        for (who, x, z) in [(&alex, 8.0, 8.0), (&alex, 24.0, 8.0), (&steve, 8.0, -24.0)] {
            c.command(who, &at(x, z), 0, &find, &name_of, 0, "claim")
                .unwrap();
        }
        let ask = |c: &mut Claims, who: &Player, x, z| {
            c.command(who, &at(x, z), 0, &find, &name_of, 0, "claims map")
                .unwrap()
        };
        // Standing in chunk 0 0: a header, then 11 rows of 11 chunks, north
        // (chunk z -5) first, west (chunk x -5) on the left.
        let out = ask(&mut c, &alex, 8.0, 8.0);
        let header = out[0].plain();
        if matches!(&out[0], Out::Error(_)) {
            panic!("{out:?}")
        };
        assert!(header.contains("chunk 0 0"), "{header}");
        let rows: Vec<&str> = out[1..]
            .iter()
            .map(|o| match o {
                Out::Styled(r, _) | Out::Reply(r) => r.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(rows.len(), 11);
        assert!(rows.iter().all(|r| r.len() == 11));
        assert_eq!(rows[5], "-----O#----", "{rows:?}");
        assert_eq!(rows[3], "-----X-----", "{rows:?}");
        assert_eq!(
            rows.iter()
                .flat_map(|r| r.chars())
                .filter(|&c| c != '-')
                .count(),
            3
        );
        // Steve trusting Alex turns his chunk into a `+` on Alex's map.
        c.command(&steve, &at(8.0, -24.0), 0, &find, &name_of, 0, "trust alex")
            .unwrap();
        let out = ask(&mut c, &alex, 8.0, 8.0);
        assert!(out[4].plain() == "-----+-----", "{out:?}");
        // From the chunk next door the same claims shift one column left, and
        // Steve sees Alex's chunks as someone else's.
        let out = ask(&mut c, &steve, 24.0, 8.0);
        assert!(out[6].plain() == "----XO-----", "{out:?}");
        assert!(out[4].plain() == "----#------", "{out:?}");
        // The Nether holds none of them; the map is all free but its center.
        let nether = Place {
            dimension: "minecraft:the_nether".into(),
            ..at(8.0, 8.0)
        };
        let out = c
            .command(&alex, &nether, 0, &find, &name_of, 0, "claims map")
            .unwrap();
        assert!(out[6].plain() == "-----O-----", "{out:?}");
        assert!(out[1].plain() == "-----------", "{out:?}");
        // Far from every claim the map is empty, and with claims off it says so.
        let out = ask(&mut c, &alex, 8000.0, 8000.0);
        assert!(
            out[1..]
                .iter()
                .all(|o| o.plain().chars().all(|ch| ch == '-' || ch == 'O'))
        );
        c.land_mut().config.enabled = false;
        let out = ask(&mut c, &alex, 8.0, 8.0);
        assert!(
            matches!(&out[0], Out::Error(e) if e.contains("off")),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_map_reaches_five_chunks_each_way_in_negative_coordinates_too() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        let (alex, steve) = (player(A, 0), player(B, 0));
        // The middle of chunk `n` is block `n * 16 + 8`. Alex holds chunk
        // -1 0 (x -16 to -1, west of the origin); Steve the corners 5 chunks
        // away (-5 -5 and 5 5) and a chunk 6 away on each side of 0 0.
        let played = 1_000_000;
        c.command(&alex, &at(-8.0, 8.0), played, &find, &name_of, 0, "claim")
            .unwrap();
        for (cx, cz) in [(-5, -5), (5, 5), (-6, 0), (6, 0), (0, -6), (0, 6)] {
            let place = at(f64::from(cx * 16 + 8), f64::from(cz * 16 + 8));
            let out = c
                .command(&steve, &place, played, &find, &name_of, 0, "claim")
                .unwrap();
            assert!(!matches!(&out[0], Out::Error(_)), "{out:?}");
        }
        let rows = |c: &mut Claims, x, z| -> Vec<String> {
            let out = c
                .command(&alex, &at(x, z), played, &find, &name_of, 0, "claims map")
                .unwrap();
            out[1..]
                .iter()
                .map(|o| match o {
                    o @ (Out::Styled(..) | Out::Reply(_) | Out::Rich(_)) => o.plain(),
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        // From chunk 0 0: the corners at 5 chunks are on the grid's edge, the
        // chunks 6 away are off it, and Alex's chunk at x -16 to -1 is left of
        // the middle.
        assert_eq!(
            rows(&mut c, 8.0, 8.0),
            [
                "X----------",
                "-----------",
                "-----------",
                "-----------",
                "-----------",
                "----#O-----",
                "-----------",
                "-----------",
                "-----------",
                "-----------",
                "----------X",
            ]
        );
        // From chunk -1 -1, with a negative x and z: Steve's -5 -5 is one
        // column in, his -6 0 on the left edge and his 0 -6 on the top row.
        assert_eq!(
            rows(&mut c, -8.0, -8.0),
            [
                "------X----",
                "-X---------",
                "-----------",
                "-----------",
                "-----------",
                "-----O-----",
                "X----#-----",
                "-----------",
                "-----------",
                "-----------",
                "-----------",
            ]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_claimed_chunk_keeps_its_farmland_in_any_dimension() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        // Alex holds chunk 0 0 in the Overworld and chunk 1 0 in the Nether.
        c.command(&player(A, 0), &at(8.0, 8.0), 0, &find, &name_of, 0, "claim")
            .unwrap();
        let nether = Place {
            dimension: "minecraft:the_nether".into(),
            ..at(24.0, 8.0)
        };
        c.command(&player(A, 0), &nether, 0, &find, &name_of, 0, "claim")
            .unwrap();
        // Trampling checks no dimension: both chunks count, free land and
        // the End (no claim at those coordinates) do not.
        assert!(c.claimed_anywhere(3, 3));
        assert!(c.claimed_anywhere(20, 3));
        assert!(!c.claimed_anywhere(40, 3));
        assert!(!c.claimed_anywhere(3, -20));
        // Negative coordinates name their own chunk.
        assert!(!c.claimed_anywhere(-1, 3));
        c.land_mut().config.enabled = false;
        assert!(!c.claimed_anywhere(3, 3));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn claims_lists_areas_one_line_each_under_a_dimension_heading() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        let me = player(A, 0);
        for (x, z) in [(5.0, 5.0), (20.0, 5.0), (100.0, -40.0)] {
            c.command(&me, &at(x, z), 0, &find, &name_of, 0, "claim")
                .unwrap();
        }
        let out = c
            .command(&me, &at(5.0, 5.0), 0, &find, &name_of, 0, "claims")
            .unwrap();
        let texts: Vec<&str> = out
            .iter()
            .map(|o| match o {
                Out::Reply(s) => s.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            texts,
            [
                "Your claims: 3 chunks in 2 areas (may hold 10).",
                "Overworld:",
                "  x 0 to 31, z 0 to 15 (2 chunks)",
                "  x 96 to 111, z -48 to -33 (1 chunk)",
                "Trusted: nobody",
            ]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_boat_aimed_into_a_claim_by_a_stranger_never_joins() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        // Alex holds chunk 0 0 (x 0 to 15, z 0 to 15).
        c.command(&player(A, 0), &at(8.0, 8.0), 0, &find, &name_of, 0, "claim")
            .unwrap();
        let ow = "minecraft:overworld";
        let steve = [(B, false)];
        let alex = [(A, false)];
        let mut operator = steve;
        operator[0].1 = true;
        // A boat aimed by Steve alone is kept out of Alex's chunk; his own
        // aim, an operator's and free land are let in, and so is a boat
        // nobody aimed.
        assert!(c.join_blocked(ow, 5, 5, &steve, &[]));
        assert!(!c.join_blocked(ow, 5, 5, &alex, &[]));
        assert!(!c.join_blocked(ow, 5, 5, &operator, &[]));
        assert!(!c.join_blocked(ow, 20, 5, &steve, &[]));
        assert!(!c.join_blocked(ow, 5, 5, &[], &[]));
        assert!(!c.join_blocked("minecraft:the_nether", 5, 5, &steve, &[]));
        // A second aimer who may build there lets it in.
        assert!(!c.join_blocked(ow, 5, 5, &[(B, false), (A, false)], &[]));
        // Trusted, Steve's boat joins; untrusted again, it does not.
        c.command(
            &player(A, 0),
            &at(8.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "trust steve",
        )
        .unwrap();
        assert!(!c.join_blocked(ow, 5, 5, &steve, &[]));
        c.command(
            &player(A, 0),
            &at(8.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "untrust steve",
        )
        .unwrap();
        assert!(c.join_blocked(ow, 5, 5, &steve, &[]));
        c.land_mut().config.enabled = false;
        assert!(!c.join_blocked(ow, 5, 5, &steve, &[]));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn chunks_grow_with_time_played() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        for x in 0..10 {
            let out = c
                .command(
                    &player(A, 0),
                    &at(x as f64 * 16.0, 0.0),
                    0,
                    &find,
                    &name_of,
                    0,
                    "claim",
                )
                .unwrap();
            assert!(!matches!(&out[0], Out::Error(_)), "{out:?}");
        }
        let out = c
            .command(
                &player(A, 0),
                &at(160.0, 0.0),
                0,
                &find,
                &name_of,
                0,
                "claim",
            )
            .unwrap();
        assert!(
            matches!(&out[0], Out::Error(s) if s.contains("10 of 10")),
            "{out:?}"
        );
        let out = c
            .command(
                &player(A, 0),
                &at(160.0, 0.0),
                3600,
                &find,
                &name_of,
                0,
                "claim",
            )
            .unwrap();
        assert!(
            (!matches!(&out[0], Out::Error(_)) && out[0].plain().contains("11 of 11")),
            "{out:?}"
        );
        let out = c
            .command(&player(B, 0), &at(0.0, 0.0), 0, &find, &name_of, 0, "claim")
            .unwrap();
        assert_eq!(out, vec![Out::Error("This chunk is Alex's.".into())]);
        // An operator may free any chunk.
        let out = c
            .command(
                &player(B, 3),
                &at(0.0, 0.0),
                0,
                &find,
                &name_of,
                0,
                "unclaim",
            )
            .unwrap();
        assert!(!matches!(&out[0], Out::Error(_)));
        let out = c
            .command(
                &player(A, 0),
                &at(0.0, 0.0),
                0,
                &find,
                &name_of,
                0,
                "claims",
            )
            .unwrap();
        assert!(
            matches!(&out[0], Out::Reply(s) if s.starts_with("Your claims: 10 chunks in ")),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_reduced_allowance_keeps_protection_until_another_chunk_is_earned() {
        let d = dir();
        let mut c = Claims::open(
            &d,
            Config {
                chunks: vec![[0, 0], [1, 1], [2, 2]],
                ..Default::default()
            },
        )
        .unwrap();
        let claim = |c: &mut Claims, x, seconds| {
            c.command(
                &player(A, 0),
                &at(x, 0.0),
                seconds,
                &find,
                &name_of,
                0,
                "claim",
            )
            .unwrap()
        };
        assert!(!matches!(claim(&mut c, 0.0, 3600)[0], Out::Error(_)));
        let out = claim(&mut c, 16.0, 1800);
        assert!(matches!(&out[0], Out::Error(s) if s.contains("1h 30m")));
        assert_eq!(c.held(A), 1);
        assert_eq!(c.relation("minecraft:overworld", 0, 0, B), Some(false));
        assert!(!matches!(claim(&mut c, 16.0, 7200)[0], Out::Error(_)));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn no_new_claims_zone_keeps_existing_claims_and_blocks_new_ones() {
        // Legacy configs without the new fields load with defaults.
        let legacy: Config = serde_json::from_str(r#"{"free_radius": 1000}"#).unwrap();
        assert_eq!(legacy.free_radius, 1000);
        assert_eq!(legacy.no_new_claims_radius, 0);
        assert_eq!(legacy.no_new_claims_dimensions, vec!["minecraft:overworld"]);

        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        let alex = player(A, 0);
        let op = player(B, 3);
        // Existing claims made before the zones: one in free_radius (500, 500),
        // one on free_axis_width (16, 1800), one grandfathered in
        // no_new_claims_radius (1500, 1500), and one outside (3000, 3000).
        for (x, z) in [
            (500.0, 500.0),
            (16.0, 1800.0),
            (1500.0, 1500.0),
            (3000.0, 3000.0),
        ] {
            let out = c
                .command(&alex, &at(x, z), 1_000_000, &find, &name_of, 0, "claim")
                .unwrap();
            assert!(!matches!(&out[0], Out::Error(_)), "{out:?}");
        }
        c.save().unwrap();

        let config = Config {
            free_radius: 1000,
            free_axis_width: 47,
            no_new_claims_radius: 2500,
            ..Config::default()
        };
        let mut c = Claims::open(&d, config).unwrap();
        // clear_free_zone drops only free_radius + free_axis_width, never no_new_claims_radius.
        assert_eq!(c.clear_free_zone().len(), 2);
        let ow = "minecraft:overworld";
        assert_eq!(c.owner(ow, 500, 500), None);
        assert_eq!(c.owner(ow, 16, 1800), None);
        assert_eq!(c.owner(ow, 1500, 1500), Some(A));
        assert_eq!(c.owner(ow, 3000, 3000), Some(A));

        // New Overworld claims touching |x| <= 2500 && |z| <= 2500 are refused
        // (including chunk 156 at x 2496..2511 and chunk -157 at x -2512..-2497),
        // even for smp.claims.override holders.
        for (who, x, z) in [
            (&alex, 1600.0, 1600.0),
            (&alex, 2510.0, 2510.0),
            (&alex, -2510.0, 1500.0),
            (&op, 1600.0, 1600.0),
        ] {
            let out = c
                .command(who, &at(x, z), 1_000_000, &find, &name_of, 0, "claim")
                .unwrap();
            assert!(
                matches!(&out[0], Out::Error(e) if e.contains("No new claims") && e.contains("2500")),
                "{x} {z}: {out:?}"
            );
        }
        // Just outside 2500 (chunk 157 at x 2512..2527, chunk -158 at x -2528..-2513): allowed.
        for (x, z) in [(2512.0, 1500.0), (-2520.0, 1500.0)] {
            let out = c
                .command(&alex, &at(x, z), 1_000_000, &find, &name_of, 0, "claim")
                .unwrap();
            assert!(!matches!(&out[0], Out::Error(_)), "{x} {z}: {out:?}");
        }
        // Default dimensions cover Overworld only: Nether past free_radius stays claimable.
        let nether = Place {
            dimension: "minecraft:the_nether".into(),
            ..at(1500.0, 1500.0)
        };
        let out = c
            .command(&alex, &nether, 1_000_000, &find, &name_of, 0, "claim")
            .unwrap();
        assert!(!matches!(&out[0], Out::Error(_)), "{out:?}");

        // Adding the Nether to no_new_claims_dimensions blocks new Nether claims in the ring.
        c.land_mut()
            .config
            .no_new_claims_dimensions
            .push("minecraft:the_nether".into());
        let nether2 = Place {
            dimension: "minecraft:the_nether".into(),
            ..at(1600.0, 1600.0)
        };
        let out = c
            .command(&alex, &nether2, 1_000_000, &find, &name_of, 0, "claim")
            .unwrap();
        assert!(
            matches!(&out[0], Out::Error(e) if e.contains("No new claims")),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn unclaim_in_no_new_claims_zone_requires_15s_confirmation() {
        let d = dir();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        let alex = player(A, 0);
        let staff = player(B, 3);
        let ow = "minecraft:overworld";
        let nether_dim = "minecraft:the_nether";
        let p1 = at(1500.0, 1500.0);
        let p2 = at(1600.0, 1600.0);
        let outside = at(3000.0, 3000.0);
        let nether = Place {
            dimension: nether_dim.into(),
            ..at(1500.0, 1500.0)
        };
        for place in [&p1, &p2, &outside, &nether] {
            let out = c
                .command(&alex, place, 1_000_000, &find, &name_of, 0, "claim")
                .unwrap();
            assert!(!matches!(&out[0], Out::Error(_)), "{out:?}");
        }
        c.save().unwrap();

        let config = Config {
            free_radius: 1000,
            no_new_claims_radius: 2500,
            ..Config::default()
        };
        let mut c = Claims::open(&d, config).unwrap();
        let expected_warn = "This chunk is inside the no-new-claims zone (2500 blocks). If you unclaim it, nobody can claim it again. Run /unclaim again within 15s to confirm.";

        // First /unclaim on own grandfathered chunk warns and does not unclaim.
        let out = c
            .command(&alex, &p1, 1_000_000, &find, &name_of, 10_000, "unclaim")
            .unwrap();
        assert_eq!(out, vec![Out::Styled(expected_warn.into(), "gold")]);
        assert_eq!(c.owner(ow, 1500, 1500), Some(A));

        // After >15s (15_001 ms), treats as a fresh warning and still does not unclaim.
        let out = c
            .command(&alex, &p1, 1_000_000, &find, &name_of, 25_001, "unclaim")
            .unwrap();
        assert_eq!(out, vec![Out::Styled(expected_warn.into(), "gold")]);
        assert_eq!(c.owner(ow, 1500, 1500), Some(A));

        // Moving to a different chunk in the zone gives a fresh warning and replaces p1.
        let out = c
            .command(&alex, &p2, 1_000_000, &find, &name_of, 26_000, "unclaim")
            .unwrap();
        assert_eq!(out, vec![Out::Styled(expected_warn.into(), "gold")]);
        assert_eq!(c.owner(ow, 1600, 1600), Some(A));

        // Returning to p1 now requires a fresh warning again.
        let out = c
            .command(&alex, &p1, 1_000_000, &find, &name_of, 27_000, "unclaim")
            .unwrap();
        assert_eq!(out, vec![Out::Styled(expected_warn.into(), "gold")]);
        assert_eq!(c.owner(ow, 1500, 1500), Some(A));

        // Second /unclaim on p1 within 15s (at 27_000 + 15_000 = 42_000) succeeds.
        let out = c
            .command(&alex, &p1, 1_000_000, &find, &name_of, 42_000, "unclaim")
            .unwrap();
        assert!(
            (!matches!(&out[0], Out::Error(_))
                && out[0].plain().starts_with("Unclaimed this chunk")),
            "{out:?}"
        );
        assert_eq!(c.owner(ow, 1500, 1500), None);
        // And it cannot be claimed again.
        let out = c
            .command(&alex, &p1, 1_000_000, &find, &name_of, 42_500, "claim")
            .unwrap();
        assert!(matches!(&out[0], Out::Error(e) if e.contains("No new claims")));

        // Outside no_new_claims_radius: unclaims immediately on first call.
        let out = c
            .command(
                &alex, &outside, 1_000_000, &find, &name_of, 50_000, "unclaim",
            )
            .unwrap();
        assert!(
            (!matches!(&out[0], Out::Error(_))
                && out[0].plain().starts_with("Unclaimed this chunk"))
        );
        assert_eq!(c.owner(ow, 3000, 3000), None);

        // Uncovered dimension (Nether): unclaims immediately on first call.
        let out = c
            .command(
                &alex, &nether, 1_000_000, &find, &name_of, 51_000, "unclaim",
            )
            .unwrap();
        assert!(
            (!matches!(&out[0], Out::Error(_))
                && out[0].plain().starts_with("Unclaimed this chunk"))
        );
        assert_eq!(c.owner(nether_dim, 1500, 1500), None);

        // Staff using smp.claims.override on someone else's grandfathered chunk unclaims immediately.
        let out = c
            .command(&staff, &p2, 1_000_000, &find, &name_of, 52_000, "unclaim")
            .unwrap();
        assert!(
            (!matches!(&out[0], Out::Error(_))
                && out[0].plain().starts_with("Unclaimed this chunk"))
        );
        assert_eq!(c.owner(ow, 1600, 1600), None);

        let _ = std::fs::remove_dir_all(d);
    }

    // Alex holds chunk 0 0 (x 0 to 15, z 0 to 15); Steve visits.
    const OW: &str = "minecraft:overworld";

    fn alex_land(d: &Path) -> Claims {
        let mut c = Claims::open(d, Config::default()).unwrap();
        c.command(&player(A, 0), &at(8.0, 8.0), 0, &find, &name_of, 0, "claim")
            .unwrap();
        c
    }

    fn steve_may(c: &mut Claims, need: &[Toggle]) -> bool {
        // Far apart in time, so the answer is never the throttled `Err(None)`.
        static NOW: AtomicU32 = AtomicU32::new(0);
        let now = i64::from(NOW.fetch_add(10, Ordering::Relaxed)) * 1_000;
        c.check(&player(B, 0), OW, [5, 64, 5], need, &name_of, now) == Ok(())
    }

    const VISITOR: [Toggle; 14] = [
        Toggle::BreakBlocks,
        Toggle::PlaceBlocks,
        Toggle::Doors,
        Toggle::Redstone,
        Toggle::Containers,
        Toggle::Stations,
        Toggle::Beds,
        Toggle::Farming,
        Toggle::Buckets,
        Toggle::Animals,
        Toggle::Frames,
        Toggle::Vehicles,
        Toggle::Trading,
        Toggle::Homes,
    ];

    #[test]
    fn each_visitor_toggle_opens_only_its_own_action() {
        let d = dir();
        let mut c = alex_land(&d);
        let open = |t| matches!(t, Toggle::Trading | Toggle::Homes);
        for t in VISITOR {
            assert_eq!(steve_may(&mut c, &[t]), open(t), "{t:?} default");
        }
        for on in VISITOR.into_iter().filter(|t| !open(*t)) {
            assert!(c.flip(A, on));
            for t in VISITOR {
                let want = t == on || open(t);
                assert_eq!(steve_may(&mut c, &[t]), want, "{on:?} on, asking {t:?}");
            }
            assert!(!c.flip(A, on));
        }
        assert!(!c.flip(A, Toggle::Trading));
        assert!(!steve_may(&mut c, &[Toggle::Trading]));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_visitor_needs_only_one_of_the_toggles_asked_and_never_none() {
        let d = dir();
        let mut c = alex_land(&d);
        let harvest = [Toggle::BreakBlocks, Toggle::Farming];
        assert!(!steve_may(&mut c, &harvest));
        c.flip(A, Toggle::Farming);
        assert!(steve_may(&mut c, &harvest));
        assert!(!steve_may(&mut c, &[Toggle::BreakBlocks]));
        // A block or item in no category asks for nothing a toggle gives.
        for t in Toggle::ALL {
            if !c.allows(A, t) {
                c.flip(A, t);
            }
        }
        assert!(!steve_may(&mut c, &[]));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn members_and_the_override_keep_full_access_whatever_the_settings() {
        let d = dir();
        let mut c = alex_land(&d);
        // The only settings are the ones that close things: trading off.
        c.flip(A, Toggle::Trading);
        let need = [Toggle::Trading];
        assert_eq!(
            c.check(&player(A, 0), OW, [5, 64, 5], &need, &name_of, 0),
            Ok(())
        );
        assert!(
            c.check(&player(B, 0), OW, [5, 64, 5], &need, &name_of, 0)
                .is_err()
        );
        c.command(
            &player(A, 0),
            &at(8.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "trust Steve",
        )
        .unwrap();
        for t in VISITOR {
            assert_eq!(
                c.check(&player(B, 0), OW, [5, 64, 5], &[t], &name_of, 0),
                Ok(()),
                "{t:?}"
            );
        }
        assert!(!c.foreign(B, OW, [5, 64, 5], &[]));
        // Team trust is a member too.
        c.command(
            &player(A, 0),
            &at(8.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "untrust Steve",
        )
        .unwrap();
        assert!(c.foreign(B, OW, [5, 64, 5], &[Toggle::Doors]));
        c.set_team_trust(HashSet::from([(A, B)]));
        assert!(!c.foreign(B, OW, [5, 64, 5], &[Toggle::Doors]));
        c.set_team_trust(HashSet::new());
        // An operator passes with everything off.
        assert_eq!(
            c.check(&player(B, 3), OW, [5, 64, 5], &[], &name_of, 0),
            Ok(())
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_setting_covers_all_of_the_owners_chunks_and_nobody_elses() {
        let d = dir();
        let mut c = alex_land(&d);
        c.command(
            &player(A, 0),
            &at(40.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "claim",
        )
        .unwrap();
        c.command(
            &player(B, 0),
            &at(-8.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "claim",
        )
        .unwrap();
        c.flip(A, Toggle::Doors);
        // Visitors: Steve on Alex's chunks, Alex on Steve's.
        let door = |c: &mut Claims, who: u128, x: i32| {
            c.check(
                &player(who, 0),
                OW,
                [x, 64, 5],
                &[Toggle::Doors],
                &name_of,
                0,
            )
            .is_ok()
        };
        assert!(door(&mut c, B, 5), "Alex's first chunk");
        assert!(door(&mut c, B, 40), "Alex's other chunk");
        assert!(!door(&mut c, A, -8), "Steve's land has Steve's settings");
        assert!(!c.allows(B, Toggle::Doors));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn fluids_fire_and_pistons_come_in_from_outside_only_when_their_toggle_is_on() {
        let d = dir();
        let mut c = alex_land(&d);
        let (out_of, into) = ([16, 64, 8], [15, 64, 8]);
        // Steve's chunk beside is free: land from nobody is kept out as before.
        for via in [
            Some(Toggle::Fluids),
            Some(Toggle::Fire),
            Some(Toggle::Pistons),
            None,
        ] {
            assert!(!c.spread_allowed(OW, out_of, into, via), "{via:?} default");
        }
        c.flip(A, Toggle::Fluids);
        assert!(c.spread_allowed(OW, out_of, into, Some(Toggle::Fluids)));
        // Another toggle's way in stays shut, and a way in no toggle names too.
        assert!(!c.spread_allowed(OW, out_of, into, Some(Toggle::Fire)));
        assert!(!c.spread_allowed(OW, out_of, into, Some(Toggle::Pistons)));
        assert!(!c.spread_allowed(OW, out_of, into, None));
        c.flip(A, Toggle::Pistons);
        assert!(c.spread_allowed(OW, out_of, into, Some(Toggle::Pistons)));
        // A neighbour's land counts as outside as well.
        c.command(
            &player(B, 0),
            &at(24.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "claim",
        )
        .unwrap();
        assert!(c.spread_allowed(OW, out_of, into, Some(Toggle::Fluids)));
        assert!(!c.spread_allowed(OW, out_of, into, Some(Toggle::Fire)));
        // Lava lights land beside another's only when fire is let in.
        assert!(!c.lava_may_ignite(OW, [13, 64, 8]));
        c.flip(A, Toggle::Fire);
        assert!(c.lava_may_ignite(OW, [13, 64, 8]));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn explosions_break_a_claims_blocks_only_when_its_owner_lets_them() {
        let d = dir();
        let mut c = alex_land(&d);
        let blocks = || vec![[2, 64, 2], [20, 64, 2]];
        let mut b = blocks();
        c.spare(OW, None, &mut b);
        assert_eq!(b, vec![[20, 64, 2]]);
        c.flip(A, Toggle::Explosions);
        let mut b = blocks();
        c.spare(OW, None, &mut b);
        assert_eq!(b, blocks());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn shots_from_outside_hit_blocks_when_projectiles_are_let_in_and_entities_by_their_toggle() {
        let d = dir();
        let mut c = alex_land(&d);
        let steve = Source::Player(B, false);
        let at_ = [5, 64, 5];
        let cow = Some("minecraft:cow");
        let frame = Some("minecraft:item_frame");
        c.flip(A, Toggle::Projectiles);
        assert!(c.impact_allowed(OW, at_, None, steve));
        assert!(c.impact_allowed(OW, at_, None, Source::Unknown));
        assert!(c.impact_allowed(OW, at_, None, Source::Launched([40, 64, 5])));
        // A shot at an animal or a frame is still a hit on it: the projectile toggle doesn't open them.
        assert!(!c.impact_allowed(OW, at_, cow, steve));
        assert!(!c.impact_allowed(OW, at_, frame, steve));
        c.flip(A, Toggle::Animals);
        assert!(c.impact_allowed(OW, at_, cow, steve));
        assert!(!c.impact_allowed(OW, at_, frame, steve));
        c.flip(A, Toggle::Projectiles);
        assert!(!c.impact_allowed(OW, at_, None, steve));
        // End crystals are in no toggle: kept even with everything on.
        for t in Toggle::ALL {
            if !c.allows(A, t) {
                c.flip(A, t);
            }
        }
        assert!(!c.impact_allowed(OW, at_, Some("minecraft:end_crystal"), steve));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn mobs_grief_a_claim_and_the_land_near_it_only_when_its_owner_lets_them() {
        let d = dir();
        let mut c = alex_land(&d);
        assert!(!c.mob_may_grief(OW, 5, 5));
        assert!(c.mob_may_grief(OW, 40, 5));
        assert!(c.near(OW, [20, 64, 5], 6, Some(Toggle::MobGriefing)));
        // A blast's range ignores nothing.
        assert!(c.near(OW, [20, 64, 5], 6, None));
        c.flip(A, Toggle::MobGriefing);
        assert!(c.mob_may_grief(OW, 5, 5));
        assert!(!c.near(OW, [20, 64, 5], 6, Some(Toggle::MobGriefing)));
        assert!(c.near(OW, [20, 64, 5], 6, None));
        // Another owner's claim in reach still counts.
        c.command(
            &player(B, 0),
            &at(24.0, 8.0),
            0,
            &find,
            &name_of,
            0,
            "claim",
        )
        .unwrap();
        assert!(c.near(OW, [20, 64, 5], 6, Some(Toggle::MobGriefing)));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn pvp_is_on_everywhere_until_an_owner_turns_it_off_on_their_land() {
        let d = dir();
        let mut c = alex_land(&d);
        assert!(!c.pvp_off(OW, 5, 5));
        assert!(!c.flip(A, Toggle::Pvp));
        assert!(c.pvp_off(OW, 5, 5));
        // Free land and the Nether are not the claim.
        assert!(!c.pvp_off(OW, 40, 5));
        assert!(!c.pvp_off("minecraft:the_nether", 5, 5));
        assert!(c.flip(A, Toggle::Pvp));
        assert!(!c.pvp_off(OW, 5, 5));
        // Claims off: nothing is kept.
        c.flip(A, Toggle::Pvp);
        c.land_mut().config.enabled = false;
        assert!(!c.pvp_off(OW, 5, 5));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_boat_may_join_a_claim_that_lets_vehicles_in_and_a_spawn_egg_never() {
        let d = dir();
        let mut c = alex_land(&d);
        let steve = [(B, false)];
        assert!(c.join_blocked(OW, 5, 5, &steve, &[Toggle::Vehicles]));
        c.flip(A, Toggle::Vehicles);
        assert!(!c.join_blocked(OW, 5, 5, &steve, &[Toggle::Vehicles]));
        assert!(c.join_blocked(OW, 5, 5, &steve, &[]));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn settings_are_saved_only_where_they_differ_and_survive_a_restart() {
        let d = dir();
        let mut c = alex_land(&d);
        c.flip(A, Toggle::Doors);
        c.flip(A, Toggle::Trading);
        c.flip(A, Toggle::Pvp);
        c.flip(A, Toggle::Pvp);
        c.save().unwrap();
        assert!(smp_store::flush_dir(&d).is_empty());
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(d.join("claims.json")).unwrap()).unwrap();
        let alex = smp_store::uuid_string(A);
        assert_eq!(
            saved["settings"],
            serde_json::json!({ alex.clone(): { "doors": true, "trading": false } })
        );
        let again = Claims::open(&d, Config::default()).unwrap();
        for t in Toggle::ALL {
            let want = match t {
                Toggle::Doors => true,
                Toggle::Trading => false,
                other => other.default_on(),
            };
            assert_eq!(again.allows(A, t), want, "{t:?}");
            assert_eq!(again.allows(B, t), t.default_on(), "{t:?} for someone else");
        }
        // Putting everything back as it was leaves no setting behind.
        let mut c = again;
        c.flip(A, Toggle::Doors);
        c.flip(A, Toggle::Trading);
        c.save().unwrap();
        assert!(smp_store::flush_dir(&d).is_empty());
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(d.join("claims.json")).unwrap()).unwrap();
        assert_eq!(saved["settings"], serde_json::json!({}));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_claims_file_from_before_settings_loads_with_everything_as_it_was() {
        let d = dir();
        std::fs::create_dir_all(&d).unwrap();
        let alex = smp_store::uuid_string(A);
        std::fs::write(
            d.join("claims.json"),
            format!(r#"{{"chunks":{{"minecraft:overworld 0 0":"{alex}"}},"trust":{{}}}}"#),
        )
        .unwrap();
        let mut c = Claims::open(&d, Config::default()).unwrap();
        assert_eq!(c.owner(OW, 5, 5), Some(A));
        for t in Toggle::ALL {
            assert_eq!(c.allows(A, t), t.default_on(), "{t:?}");
        }
        assert!(!steve_may(&mut c, &[Toggle::Doors]));
        assert!(steve_may(&mut c, &[Toggle::Trading]));
        assert!(!c.pvp_off(OW, 5, 5));
        // A key this version doesn't know is ignored, and a value equal to the default counts as none.
        std::fs::write(
            d.join("claims.json"),
            format!(
                r#"{{"chunks":{{"minecraft:overworld 0 0":"{alex}"}},"settings":{{"{alex}":{{"doors":false,"pvp":true,"mystery":true,"beds":true}}}}}}"#
            ),
        )
        .unwrap();
        let c = Claims::open(&d, Config::default()).unwrap();
        assert!(
            !c.allows(A, Toggle::Doors) && c.allows(A, Toggle::Pvp) && c.allows(A, Toggle::Beds)
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn claim_help_links_to_settings() {
        let d = dir();
        let mut c = alex_land(&d);
        let out = c
            .command(
                &player(A, 0),
                &at(8.0, 8.0),
                0,
                &find,
                &name_of,
                0,
                "claim bogus",
            )
            .unwrap();
        assert!(out.iter().any(|entry| matches!(entry, Out::Rich(spans) if spans.iter().any(|span|
            span.text == "/claim settings" && matches!(&span.click, Some((smp_style::SpanClick::Run(cmd), _)) if cmd == "/claim settings")
        ))));
        let _ = std::fs::remove_dir_all(d);
    }
}
