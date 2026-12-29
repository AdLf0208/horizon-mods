// The claims' hooks past breaking and clicking blocks (glue.rs `guard`):
// what is placed against a claim from outside, a claim's animals, frames and
// stands used by others, dispensers and lava outside it, projectiles, and
// the frames and animals a blast reaches in it. Rules in smp_claims.rs.
// Added to the game as `game::smp_claims_glue`.

use crate::{
    glue::{self as smp_glue, Need},
    host::Game,
    perm_glue,
    smp_claim_settings::{self, Toggle},
    smp_claims::Source,
    smp_perm::May,
};
use mod_api::{Compound, Dispensed, EntityRef, ItemStack, Tag};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;

fn block_of(p: [f64; 3]) -> [i32; 3] {
    p.map(|v| v.floor() as i32)
}

fn same_chunk(a: [i32; 3], b: [i32; 3]) -> bool {
    (a[0] >> 4, a[2] >> 4) == (b[0] >> 4, b[2] >> 4)
}

/// A player right clicks the block at `pos` holding `stack`: kept in a claim of someone who doesn't trust them
/// unless the owner lets visitors use that block, or what the item does (`native_right_click_block`).
pub(crate) fn right_click(
    game: &mut Game<'_>,
    stack: Option<&ItemStack>,
    pos: [i32; 3],
    canceled: &mut bool,
) {
    smp_glue::guard(game, pos, Need::Click(stack), canceled);
}

/// Whether using `stack` on a block puts something in the block beside it
/// (the face's side): a block, fire, a mob, an entity to place.
fn places_beside(game: &Game<'_>, stack: &ItemStack) -> bool {
    let id = game.item_id(stack);
    let id = id.as_str();
    game.h.item_block(stack.item()).is_some()
        || id.ends_with("_spawn_egg")
        || id.ends_with("_boat")
        || id.ends_with("_raft")
        || id.ends_with("minecart")
        || id.ends_with("_bucket")
        || matches!(
            id,
            "minecraft:flint_and_steel"
                | "minecraft:fire_charge"
                | "minecraft:armor_stand"
                | "minecraft:item_frame"
                | "minecraft:glow_item_frame"
                | "minecraft:painting"
                | "minecraft:end_crystal"
                | "minecraft:bone_meal"
        )
}

/// A player uses `stack` on the block at `pos`, on its side `face`: kept
/// when that puts something in another's claim from outside it (a block or
/// fire placed against the border; the block clicked itself is
/// `native_right_click_block`'s), unless the owner lets visitors do what
/// the item does (`native_use_item_on`).
pub(crate) fn use_item_on(
    game: &mut Game<'_>,
    stack: &ItemStack,
    pos: [i32; 3],
    face: [i32; 3],
    claimed: &mut bool,
) {
    let beside = [pos[0] + face[0], pos[1] + face[1], pos[2] + face[2]];
    if *claimed || same_chunk(pos, beside) || !places_beside(game, stack) {
        return;
    }
    let need: Vec<Toggle> = smp_glue::item_use(game, stack).into_iter().collect();
    smp_glue::guard(game, beside, Need::Toggles(&need), claimed);
}

/// Whether interacting with `kind` holding `item_id` is a trade (the Trading toggle's): trading with villagers
/// and wandering traders, while mutating or moving them (lead, name tag, shears, spawn eggs) is the animals'.
fn trader_exempt(kind: &str, item_id: Option<&str>) -> bool {
    matches!(kind, "minecraft:villager" | "minecraft:wandering_trader")
        && !item_id.is_some_and(|id| {
            matches!(
                id,
                "minecraft:lead" | "minecraft:name_tag" | "minecraft:shears"
            ) || id.ends_with("_spawn_egg")
        })
}

/// A player uses an entity: a claim's animals, frames, stands and vehicles
/// keep to its members (no lead, saddle, ride, shears, dye, bucket, item
/// taken or swapped). Traders still trade (`native_interact_entity`), but
/// leading, renaming, shearing or spawn-egging them stays guarded.
pub(crate) fn interact_entity(
    game: &mut Game<'_>,
    entity: i32,
    kind: &str,
    stack: Option<&ItemStack>,
    claimed: &mut bool,
) {
    if *claimed {
        return;
    }
    let held_id = stack.map(|s| game.item_id(s));
    if smp_glue::with_claims(|c| c.protects(kind)) != Some(true) {
        return;
    }
    // Trading is its own toggle; leading, naming and shearing a trader are the animals'.
    let need: Vec<Toggle> = if trader_exempt(kind, held_id.as_deref()) {
        vec![Toggle::Trading]
    } else {
        smp_claim_settings::entity_toggle(kind)
            .into_iter()
            .collect()
    };
    let at = u32::try_from(entity)
        .ok()
        .and_then(|id| game.h.entity(id))
        .and_then(|e| e.position(&*game.h));
    if let Some(at) = at {
        smp_glue::guard(game, block_of(at), Need::Toggles(&need), claimed);
    }
}

/// A dispenser at `pos` facing `front` is about to act on the block in
/// front: it fails (as an empty one clicks) when that block is in a claim
/// of someone other than the dispenser's land's owner: no water, lava,
/// fire, TNT or shulker box put in from outside, unless its owner lets fluids
/// or fire in (`native_dispense_item`).
pub(crate) fn dispense(
    game: &Game<'_>,
    dimension: &str,
    pos: [i32; 3],
    front: [i32; 3],
    stack: &ItemStack,
    answer: &mut Option<Dispensed>,
) {
    let to = [pos[0] + front[0], pos[1] + front[1], pos[2] + front[2]];
    if answer.is_some() || same_chunk(pos, to) {
        return;
    }
    // Water and lava go in when the owner lets fluids in, fire when it lets fire in; TNT and the rest stay out.
    let id = game.item_id(stack);
    let via = if matches!(
        id.as_str(),
        "minecraft:water_bucket" | "minecraft:lava_bucket"
    ) {
        Some(Toggle::Fluids)
    } else if matches!(
        id.as_str(),
        "minecraft:flint_and_steel" | "minecraft:fire_charge"
    ) {
        Some(Toggle::Fire)
    } else {
        None
    };
    if !smp_glue::world_allows(dimension, pos, &[to], via) {
        *answer = Some((Some(stack.clone()), 1001));
    }
}

/// Lava is about to set fire at `pos`: not in a claim near land of another
/// owner (`native_block_ignite`, cause `lava`; fire spreading is
/// `native_block_spread`).
pub(crate) fn ignite(dimension: &str, pos: [i32; 3], cause: &str, cancel: &mut bool) {
    if *cancel || cause != "lava" {
        return;
    }
    if smp_glue::with_claims(|c| !c.lava_may_ignite(dimension, pos)) == Some(true) {
        *cancel = true;
    }
}

/// Projectiles launched by nobody (dispensers): the block each left from and
/// the tick, for `impact`. Kept a minute.
type Launches = HashMap<u32, ([i32; 3], u64)>;
static LAUNCHED: Mutex<Option<Launches>> = Mutex::new(None);

fn projectile(kind: &str) -> bool {
    matches!(
        kind.trim_start_matches("minecraft:"),
        "arrow"
            | "spectral_arrow"
            | "trident"
            | "snowball"
            | "egg"
            | "ender_pearl"
            | "splash_potion"
            | "lingering_potion"
            | "potion"
            | "experience_bottle"
            | "small_fireball"
            | "fireball"
            | "dragon_fireball"
            | "wither_skull"
            | "wind_charge"
            | "breeze_wind_charge"
            | "llama_spit"
            | "shulker_bullet"
    )
}

/// An entity joins the level: where a projectile left from
/// (`native_entity_join_level`). A string match for any other entity.
pub(crate) fn joined(entity: u32, kind: &str, pos: [f64; 3], loaded: bool) {
    if loaded || !projectile(kind) {
        return;
    }
    let now = smp_glue::ticks();
    let mut map = LAUNCHED.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    if map.len() >= 1024 {
        map.retain(|_, (_, t)| now.saturating_sub(*t) < 1200);
    }
    map.insert(entity, (block_of(pos), now));
}

/// Classifies a non-zero projectile owner:
/// - Online player -> `Source::Player(uuid, overrides)`
/// - Live non-player entity -> `Source::Mob`
/// - Missing entity, unknown kind, or unresolved player entity -> `Source::Unknown` (fail closed)
fn classify_owner(
    entity_exists: bool,
    player: Option<(u128, bool)>,
    entity_kind: Option<&str>,
) -> Source {
    if !entity_exists {
        return Source::Unknown;
    }
    if let Some((uuid, overrides)) = player {
        return Source::Player(uuid, overrides);
    }
    match entity_kind {
        Some(kind) if !kind.is_empty() && kind != "minecraft:player" => Source::Mob,
        _ => Source::Unknown,
    }
}

/// The player an ender pearl's data names as its thrower (`Owner`), when it has no owner entity here: it came back
/// from a save before its thrower was in this region (a stasis chamber's pearl after they log back in), or its
/// thrower is in another. `Source::Unknown` when it names none, and for every other kind of projectile.
fn saved_thrower(kind: Option<&str>, data: Option<&Compound>) -> Source {
    if kind != Some("minecraft:ender_pearl") {
        return Source::Unknown;
    }
    match data.and_then(|c| c.get(&"Owner".into())) {
        Some(Tag::IntArray(ints)) if ints.len() == 4 => {
            let uuid = ints
                .iter()
                .fold(0, |acc, &i| acc << 32 | u128::from(i as u32));
            Source::Player(uuid, false)
        }
        _ => Source::Unknown,
    }
}

/// A projectile hits a block or an entity (`projectile_impact`): in
/// another's claim, only a member's shot does anything (a mob's hit on an
/// entity too, and nobody's from inside the claim): no button pressed,
/// target lit, chorus or pot broken, TNT lit, crystal set off, pearl landed,
/// potion burst, animal, frame or stand hit. A shot refused is spent: taken
/// out of the world, so it doesn't fly on through the claim.
#[allow(clippy::too_many_arguments)]
pub(crate) fn impact(
    game: &mut Game<'_>,
    dimension: &str,
    projectile: u32,
    owner: u32,
    entity: Option<u32>,
    entity_kind: &str,
    block: [i32; 3],
    at: [f64; 3],
    canceled: &mut bool,
) {
    if *canceled {
        return;
    }
    let target = if entity.is_some() {
        block_of(at)
    } else {
        block
    };
    if smp_glue::with_claims(|c| c.owner(dimension, target[0], target[2]).is_some()) != Some(true) {
        return;
    }
    let source = if owner == 0 {
        let launched = LAUNCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|m| m.get(&projectile).map(|(from, _)| *from));
        match launched {
            Some(from) => Source::Launched(from),
            None => {
                let e = game.h.entity(projectile);
                let kind = e
                    .and_then(|e| e.kind(&*game.h))
                    .map(|k| k.id(&*game.h).to_string());
                let data = e.and_then(|e| e.nbt(game.h));
                saved_thrower(kind.as_deref(), data.as_ref())
            }
        }
    } else {
        match game.h.entity(owner) {
            None => Source::Unknown,
            Some(e) => {
                let player = game
                    .h
                    .players()
                    .server_players()
                    .into_iter()
                    .find(|p| p.entity() == e)
                    .map(|p| {
                        let overrides = perm_glue::has(game.h, p.uuid(), May::ClaimsOverride);
                        (p.uuid(), overrides)
                    });
                let kind = e.kind(&*game.h).map(|k| k.id(&*game.h));
                classify_owner(true, player, kind.as_deref())
            }
        }
    };
    let hit = entity.map(|_| entity_kind);
    if smp_glue::with_claims(|c| c.impact_allowed(dimension, target, hit, source)) == Some(false) {
        *canceled = true;
        if let Some(e) = game.h.entity(projectile) {
            e.discard(game.h);
        }
    }
}

/// The last blasts near a claim (dimension, centre) and the tick they went off in.
struct Blasts {
    tick: u64,
    centres: Vec<(String, [f64; 3])>,
}
thread_local! {
    /// By thread: a blast breaks its frames on the thread it went off on, while other regions blast on theirs.
    static BLASTS: RefCell<Blasts> = const {
        RefCell::new(Blasts {
            tick: 0,
            centres: Vec::new(),
        })
    };
}
/// How many ticks a blast is remembered: the server's ticks go on while a region works through one.
const BLAST_TICKS: u64 = 20;
/// How far a blast reaches entities: twice the strongest vanilla power (a
/// charged creeper 6, a wither's spawn 7), plus its box.
const REACH: f64 = 16.0;

/// A blast at `center` is about to hit (`native_explosion_detonate`): when
/// it is near a claim, it is noted for `hanging_break`. Blocks are spared by
/// `smp_glue::explosion`, animals by `spare`. Nothing more for a blast far
/// from every claim.
pub(crate) fn blast(dimension: &str, center: [f64; 3]) {
    let c = block_of(center);
    if smp_glue::with_claims(|cl| cl.near(dimension, c, REACH as i32, None)) != Some(true) {
        return;
    }
    let now = smp_glue::ticks();
    BLASTS.with_borrow_mut(|b| {
        if b.tick != now {
            b.tick = now;
            b.centres.clear();
        }
        b.centres.push((dimension.to_owned(), center));
    });
}

/// A blast is about to hurt and push `entities` (`explosion_detonate`):
/// the protected mobs on claimed land are spared.
pub(crate) fn spare(game: &Game<'_>, dimension: &str, entities: &mut Vec<EntityRef>) {
    let h: &dyn mod_api::ServerHost = &*game.h;
    smp_glue::with_claims(|cl| {
        entities.retain(|e| {
            let (Some(at), Some(kind)) = (e.position(h), e.kind(h)) else {
                return true;
            };
            let p = block_of(at);
            !(cl.owner(dimension, p[0], p[2]).is_some() && cl.protects(&kind.id(h)))
        });
    });
}

/// A painting, frame or other hanging entity at `pos` is about to break
/// (`native_hanging_break`): a player's break is theirs to make only on
/// land they may build on; one by a blast just now near it spares claimed
/// land. A break because its wall went (none of these) goes on.
pub(crate) fn hanging_break(
    game: &mut Game<'_>,
    player: Option<u128>,
    pos: [i32; 3],
    cancel: &mut bool,
) {
    if *cancel {
        return;
    }
    if player.is_some() {
        smp_glue::guard(game, pos, Need::Toggles(&[Toggle::Frames]), cancel);
        return;
    }
    let mut dimension = String::new();
    let blasted = BLASTS.with_borrow(|b| {
        smp_glue::ticks().saturating_sub(b.tick) <= BLAST_TICKS
            && b.centres.iter().any(|(d, c)| {
                let q = [
                    f64::from(pos[0]) + 0.5 - c[0],
                    f64::from(pos[1]) + 0.5 - c[1],
                    f64::from(pos[2]) + 0.5 - c[2],
                ];
                let near = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] <= REACH * REACH;
                if near {
                    dimension = d.clone();
                }
                near
            })
    });
    if blasted
        && smp_glue::with_claims(|c| c.owner(&dimension, pos[0], pos[2]).is_some()) == Some(true)
    {
        *cancel = true;
    }
}

/// Farmland at `pos` is about to be trampled to dirt (`farmland_trample`):
/// kept in a claimed chunk, whoever falls on it. The hook carries no
/// dimension, so a claim on those coordinates in any dimension keeps it.
pub(crate) fn trample(pos: [i32; 3], cancel: &mut bool) {
    if *cancel {
        return;
    }
    if smp_glue::with_claims(|c| c.claimed_anywhere(pos[0], pos[2])) == Some(true) {
        *cancel = true;
    }
}

/// A mob is about to break or pick up a block (`living_destroy_block`):
/// withers breaking blocks around them, ender dragons breaking walls,
/// endermen taking blocks, ravagers breaking leaves, zombies breaking doors,
/// and silverfish waking infested blocks are all spared inside claimed land,
/// unless its owner lets mob griefing in.
pub(crate) fn living_destroy(dimension: &str, pos: [i32; 3], cancel: &mut bool) {
    if *cancel {
        return;
    }
    if smp_glue::with_claims(|c| !c.mob_may_grief(dimension, pos[0], pos[2])) == Some(true) {
        *cancel = true;
    }
}

/// Radius (in blocks) around a claim within which `kind` is denied
/// `entity_mob_griefing`. Only hostile/destructive griefers are listed so
/// benign farm and item-pickup mobs (villagers, allays, piglins, sheep,
/// snow golems, zombies/skeletons holding items) keep vanilla behavior.
fn mob_grief_radius(kind: &str) -> Option<i32> {
    match kind.trim_start_matches("minecraft:") {
        "ghast" | "blaze" | "fireball" | "small_fireball" => Some(64),
        "wither" | "wither_skull" | "ender_dragon" | "creeper" | "enderman" | "ravager"
        | "silverfish" | "breeze" | "breeze_wind_charge" => Some(16),
        _ => None,
    }
}

/// Hostile mobs whose block placements (`entity_place`) are refused inside
/// claimed land (endermen setting carried blocks, withers planting wither
/// roses, silverfish merging). Snow golems and dispensers stay allowed.
fn mob_place_blocked_kind(kind: &str) -> bool {
    matches!(
        kind.trim_start_matches("minecraft:"),
        "enderman" | "wither" | "silverfish"
    )
}

/// A mob asks whether it may grief the world (`entity_mob_griefing`):
/// destructive mobs (withers, ghasts, blazes, creepers, endermen, ravagers,
/// silverfish, breezes, ender dragons) are denied near claimed land in the
/// current dimension.
pub(crate) fn mob_griefing(host: &dyn mod_api::Host, entity: EntityRef, can_grief: &mut bool) {
    if !*can_grief {
        return;
    }
    let Some(kind) = entity.kind(host).map(|k| k.id(host)) else {
        return;
    };
    let Some(radius) = mob_grief_radius(&kind) else {
        return;
    };
    let Some(at) = entity.position(host) else {
        return;
    };
    let dimension = host.dimension();
    if smp_glue::with_claims(|c| c.near(dimension, block_of(at), radius, Some(Toggle::MobGriefing)))
        == Some(true)
    {
        *can_grief = false;
    }
}

/// A block is about to be placed at `positions` (`entity_place`): a
/// player's placement writes nothing in land that is not theirs (or
/// they are trusted on), and hostile griefing mobs (endermen, withers,
/// silverfish) place nothing in claimed land. A snow golem's trail and
/// dispensers (already refused across a border by `dispense`) keep
/// vanilla behavior. A visitor places where the owner lets visitors place
/// (or farm, for a crop `block`). The placer is the acting player of the action
/// placing it, else the placer entity matched among the online players;
/// their dimension is their record's.
pub(crate) fn entity_place(
    game: &mut Game<'_>,
    placer: Option<EntityRef>,
    positions: &[[i32; 3]],
    state: mod_api::BlockState,
    claimed: &mut bool,
) {
    if *claimed || positions.is_empty() {
        return;
    }
    let who = game
        .h
        .players()
        .acting_player()
        .filter(|p| Some(p.entity()) == placer)
        .map(|p| p.uuid())
        .or_else(|| {
            placer.and_then(|e| {
                game.h
                    .players()
                    .server_players()
                    .into_iter()
                    .find(|p| p.entity() == e)
                    .map(|p| p.uuid())
            })
        });
    let Some(uuid) = who else {
        if let Some(e) = placer
            && e.kind(&*game.h)
                .is_some_and(|k| mob_place_blocked_kind(&k.id(&*game.h)))
        {
            let dimension = game.h.dimension();
            if smp_glue::with_claims(|c| {
                positions
                    .iter()
                    .any(|&p| !c.mob_may_grief(dimension, p[0], p[2]))
            }) == Some(true)
            {
                *claimed = true;
            }
        }
        return;
    };
    if perm_glue::has(game.h, uuid, May::ClaimsOverride) {
        return;
    }
    let Some(info) = game.player_info(uuid) else {
        return;
    };
    let block = state.block().id(&*game.h);
    let need = smp_claim_settings::place_need(Some(&block));
    let blocked = smp_glue::with_claims(|c| {
        positions
            .iter()
            .any(|&p| c.foreign(uuid, &info.dimension, p, &need))
    }) == Some(true);
    if blocked {
        *claimed = true;
        // Tell them whose land, as the click guards do: the acting
        // player's guard refuses the first position and names the owner.
        let mut again = false;
        smp_glue::guard(game, positions[0], Need::Toggles(&need), &mut again);
    }
}

/// Boat items and boat kinds (`*_boat`, `*_raft`): placed by their own
/// aim in `Item.use`, never through a block placement.
fn boat_kind(id: &str) -> bool {
    id.ends_with("_boat") || id.ends_with("_raft")
}

/// Players who aimed a boat or threw a spawn egg this tick or the last
/// (a frozen tick still tells the join a tick late), by dimension and
/// feet position, for `boat_join` and `egg_join`: (player, feet block);
/// an egg also names the mob it brings (`minecraft:zombie`).
type Aimers = HashMap<String, Vec<(u128, [i32; 3])>>;
type EggAimers = HashMap<String, Vec<(u128, [i32; 3], String)>>;
struct AimClicks {
    tick: u64,
    boats: Aimers,
    eggs: EggAimers,
}
static AIMED: Mutex<Option<AimClicks>> = Mutex::new(None);

/// A player used a boat or a spawn egg aiming at no block
/// (`right_click_item`): remembered with where they stand, for what
/// follows in the same or the next tick.
pub(crate) fn aim_clicked(dimension: &str, player: u128, feet: [i32; 3], item: &str) {
    let boats = boat_kind(item);
    let egg_kind = item
        .strip_suffix("_spawn_egg")
        .filter(|_| !boats)
        .map(str::to_owned);
    if !boats && egg_kind.is_none() {
        return;
    }
    let now = smp_glue::ticks();
    let mut map = AIMED.lock().unwrap_or_else(|e| e.into_inner());
    let clicks = map.get_or_insert_with(|| AimClicks {
        tick: now,
        boats: HashMap::new(),
        eggs: HashMap::new(),
    });
    if clicks.tick != now {
        clicks.tick = now;
        clicks.boats.clear();
        clicks.eggs.clear();
    }
    if boats {
        let v = clicks.boats.entry(dimension.to_owned()).or_default();
        if !v.iter().any(|&(u, _)| u == player) {
            v.push((player, feet));
        }
    } else if let Some(kind) = egg_kind {
        let v = clicks.eggs.entry(dimension.to_owned()).or_default();
        let seen = (player, feet, kind.clone());
        if !v.contains(&seen) {
            v.push(seen);
        }
    }
}

/// The boat aimers recorded for `dimension`, aimed within six blocks
/// (x and z, the reach of a click) of `at`.
fn near_boats(which: &AimClicks, dimension: &str, at: [i32; 3]) -> Vec<u128> {
    which
        .boats
        .get(dimension)
        .into_iter()
        .flatten()
        .filter(|&&(_, feet)| (feet[0] - at[0]).abs() <= 6 && (feet[2] - at[2]).abs() <= 6)
        .map(|&(u, _)| u)
        .collect()
}

/// The spawn-egg aimers recorded for `dimension` whose egg brings a
/// `kind`, aimed within six blocks of `at`. Only that mob's own join is
/// ever refused for them: nobody else's drops, orbs or shots.
fn near_eggs(which: &AimClicks, dimension: &str, at: [i32; 3], kind: &str) -> Vec<u128> {
    which
        .eggs
        .get(dimension)
        .into_iter()
        .flatten()
        .filter(|&(_, feet, k)| {
            k == kind && (feet[0] - at[0]).abs() <= 6 && (feet[2] - at[2]).abs() <= 6
        })
        .map(|&(u, _, _)| u)
        .collect()
}

/// Whether a fresh join at `pos` in `dimension` is one of `aimers`'
/// refuses: somebody nearby aimed this tick or the last, and none of
/// them may build on that land. `egg_kind` is the mob an egg brings;
/// None is a boat.
fn join_refused(
    host: &mut dyn mod_api::ServerHost,
    dimension: &str,
    pos: [f64; 3],
    loaded: bool,
    egg_kind: Option<&str>,
) -> bool {
    if loaded {
        return false;
    }
    let now = smp_glue::ticks();
    let at = block_of(pos);
    let clickers: Vec<u128> = {
        let map = AIMED.lock().unwrap_or_else(|e| e.into_inner());
        match map.as_ref() {
            Some(c) if now.saturating_sub(c.tick) <= 1 => match egg_kind {
                Some(kind) => near_eggs(c, dimension, at, kind),
                None => near_boats(c, dimension, at),
            },
            _ => Vec::new(),
        }
    };
    if clickers.is_empty() {
        return false;
    }
    let who: Vec<(u128, bool)> = clickers
        .iter()
        .map(|&u| (u, perm_glue::has(host, u, May::ClaimsOverride)))
        .collect();
    // A boat is the vehicles' toggle; the mob an egg brings is never let in.
    let need: &[Toggle] = if egg_kind.is_none() {
        &[Toggle::Vehicles]
    } else {
        &[]
    };
    smp_glue::with_claims(|c| c.join_blocked(dimension, at[0], at[2], &who, need)) == Some(true)
}

/// A boat of `kind` is joining at `pos` (`entity_join_level`): refused
/// when a player nearby aimed a boat this tick (or the last) and none
/// of them may build on that land. A boat nobody here aimed (loaded
/// from disk, a dispenser's in the claim its owner built) joins.
pub(crate) fn boat_join(
    host: &mut dyn mod_api::ServerHost,
    dimension: &str,
    kind: &str,
    pos: [f64; 3],
    loaded: bool,
) -> bool {
    boat_kind(kind) && join_refused(host, dimension, pos, loaded, None)
}

/// The mob a spawn egg aimed at no block imported is joining at `pos`:
/// refused the same way as a boat, and only that mob — every other
/// fresh join (drops, orbs, shots) goes through. (An egg aimed at a
/// block is already stopped beside the claim.)
pub(crate) fn egg_join(
    host: &mut dyn mod_api::ServerHost,
    dimension: &str,
    kind: &str,
    pos: [f64; 3],
    loaded: bool,
) -> bool {
    join_refused(host, dimension, pos, loaded, Some(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trader_interact_exemption_blocks_lead_name_tag_shears_and_spawn_eggs() {
        for trader in ["minecraft:villager", "minecraft:wandering_trader"] {
            assert!(trader_exempt(trader, None));
            assert!(trader_exempt(trader, Some("minecraft:emerald")));
            assert!(!trader_exempt(trader, Some("minecraft:lead")));
            assert!(!trader_exempt(trader, Some("minecraft:name_tag")));
            assert!(!trader_exempt(trader, Some("minecraft:shears")));
            assert!(!trader_exempt(trader, Some("minecraft:villager_spawn_egg")));
        }
        assert!(!trader_exempt("minecraft:cow", None));
        assert!(!trader_exempt("minecraft:cow", Some("minecraft:emerald")));
    }

    #[test]
    fn unresolved_projectile_owner_fails_closed_as_unknown() {
        assert_eq!(classify_owner(false, None, None), Source::Unknown);
        assert_eq!(
            classify_owner(true, None, Some("minecraft:player")),
            Source::Unknown
        );
        assert_eq!(classify_owner(true, None, None), Source::Unknown);
        assert_eq!(classify_owner(true, None, Some("")), Source::Unknown);
        assert_eq!(
            classify_owner(true, Some((42, false)), Some("minecraft:player")),
            Source::Player(42, false)
        );
        assert_eq!(
            classify_owner(true, None, Some("minecraft:skeleton")),
            Source::Mob
        );
    }

    #[test]
    fn mob_grief_policy_blocks_hostile_griefers_and_preserves_farm_mobs() {
        for ranged in [
            "minecraft:ghast",
            "minecraft:blaze",
            "minecraft:fireball",
            "minecraft:small_fireball",
        ] {
            assert_eq!(mob_grief_radius(ranged), Some(64), "{ranged}");
        }
        for close in [
            "minecraft:wither",
            "minecraft:wither_skull",
            "minecraft:ender_dragon",
            "minecraft:creeper",
            "minecraft:enderman",
            "minecraft:ravager",
            "minecraft:silverfish",
            "minecraft:breeze",
            "minecraft:breeze_wind_charge",
        ] {
            assert_eq!(mob_grief_radius(close), Some(16), "{close}");
        }
        for farm_or_passive in [
            "minecraft:villager",
            "minecraft:allay",
            "minecraft:piglin",
            "minecraft:sheep",
            "minecraft:snow_golem",
            "minecraft:zombie",
            "minecraft:skeleton",
            "minecraft:fox",
            "minecraft:bee",
        ] {
            assert_eq!(mob_grief_radius(farm_or_passive), None, "{farm_or_passive}");
        }
        assert!(mob_place_blocked_kind("minecraft:enderman"));
        assert!(mob_place_blocked_kind("minecraft:wither"));
        assert!(mob_place_blocked_kind("minecraft:silverfish"));
        assert!(!mob_place_blocked_kind("minecraft:snow_golem"));
        assert!(!mob_place_blocked_kind("minecraft:villager"));
    }

    /// A stasis pearl back from a save has no owner entity and no launch noted: only the UUID in its data says
    /// whose it is, and that lets it land where its thrower may build, nowhere else.
    #[test]
    fn a_restored_pearl_lands_for_the_thrower_its_data_names() {
        use crate::smp_claims::{Claims, Config};
        let (holder, member) = (0x11u128 << 96 | 7, 0x8000_0001u128 << 64 | 0xffff_fffe);
        let dir = std::env::temp_dir().join(format!("smp-restored-pearl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("claims.json"),
            format!(
                r#"{{"chunks":{{"minecraft:overworld 300 300":"{holder:032x}"}},"trust":{{"{holder:032x}":["{member:032x}"]}}}}"#
            ),
        )
        .unwrap();
        let claims = Claims::open(&dir, Config::default()).unwrap();
        let lands_as = |kind: &str, data: Option<&Compound>| {
            let (at, source) = ([4808, 99, 4808], saved_thrower(Some(kind), data));
            claims.impact_allowed("minecraft:overworld", at, None, source)
        };
        let lands = |data: Option<&Compound>| lands_as("minecraft:ender_pearl", data);
        let thrown_by = |ints: Vec<i32>| {
            let mut data = Compound::default();
            data.insert("Owner".into(), Tag::IntArray(ints));
            data
        };
        assert!(
            lands(Some(&thrown_by(vec![0x11, 0, 0, 7]))),
            "the claim's owner"
        );
        assert!(
            lands(Some(&thrown_by(vec![0, i32::MIN + 1, 0, -2]))),
            "a trusted player"
        );
        assert!(!lands(Some(&thrown_by(vec![0, 0, 0, 9]))), "a stranger");
        assert!(!lands(Some(&thrown_by(vec![7]))), "no UUID");
        assert!(!lands(Some(&Compound::default())), "no thrower named");
        assert!(!lands(None), "no data");
        let owners = thrown_by(vec![0x11, 0, 0, 7]);
        for kind in ["firework_rocket", "wind_charge", "arrow"] {
            assert!(
                !lands_as(&format!("minecraft:{kind}"), Some(&owners)),
                "{kind}"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
