//! Only marked Chunk Loader items create a unit on placement. Prepaid
//! seconds and wallet balances share the same economy snapshot. Tickets are
//! transient, and only the global server tick may grant or release them.
use super::*;
use mod_api::{BlockPart, LevelSide, OnBlockStateChangeEvent};
use serde::{Deserialize, Serialize};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::sync::{LazyLock, OnceLock};

#[path = "loader_menu.rs"]
mod menu;
#[cfg(test)]
pub(super) use menu::panel;
pub(super) use menu::{catalog_icon, clicked, command, offer};
#[path = "loader_item.rs"]
mod item;
pub(super) use item::marked;
pub(crate) use item::{ITEM, drops, refuse_placement};
#[cfg(test)]
pub(super) use item::{register, returns_device};
pub(crate) static TICKETS: OnceLock<mod_api::TicketController> = OnceLock::new();
/// The controller of loaders set to their own chunk only.
pub(crate) static SMALL_TICKETS: OnceLock<mod_api::TicketController> = OnceLock::new();
const BLOCK: &str = "minecraft:lodestone";
const KEY: &str = "chunk_loaders";
pub(crate) const CONTROLLER: &str = "smp:loaders";
pub(crate) const SMALL_CONTROLLER: &str = "smp:loaders_small";
const TOP_UP: u64 = 2 * 3600;
const ORIGINAL_RATE: u32 = 1000;
const AREA_CHUNKS: u8 = 9;
/// The loader's own chunk in `Site::area`.
const CENTER: usize = 4;

fn is_zero(v: &u32) -> bool {
    *v == 0
}

// A replacement at the same position between two one-second samples must
// not inherit the deposit. Never take the SMP lock in a block write callback.
// Block-drop and piston hooks can run inside other host writes. Keep a
// separate index there, without reacquiring the world state mutex.
/// A test that reads `SITES` holds this, so another one opening loaders can't reset it.
#[cfg(test)]
pub(super) static SITE_RESETS: std::sync::Mutex<()> = std::sync::Mutex::new(());
static SITES: LazyLock<std::sync::Mutex<HashSet<Site>>> = LazyLock::new(Default::default);
static BROKEN: LazyLock<std::sync::Mutex<HashSet<Site>>> = LazyLock::new(Default::default);
pub(crate) struct Lodestone;

pub(crate) struct LoaderItem;
#[mod_api::horizon_part]
impl mod_api::ItemPart for LoaderItem {
    fn on_block_placed_by(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::OnBlockPlacedByEvent<'_>,
    ) {
        item::placed(&mut Game::new(host), event);
    }
}

#[mod_api::horizon_part]
impl BlockPart for Lodestone {
    fn on_block_state_change(&self, level: LevelSide, event: &mut OnBlockStateChangeEvent) {
        if matches!(level, LevelSide::Server(_))
            && event.state == event.old
            && event.new.block() != event.old.block()
        {
            BROKEN
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(Site {
                    dimension: event.dimension.key().id().to_owned(),
                    pos: [event.pos.x, event.pos.y, event.pos.z],
                });
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub purchase_price: u32,
    pub coins_per_hour: u32,
    /// The price while a loader is set to its own chunk only (1×1). Never
    /// more than `coins_per_hour`.
    pub coins_per_hour_single: u32,
    pub capacity_hours: u32,
    /// One personal funded slot per milestone, in non-AFK hours.
    pub slot_hours: Vec<u32>,
    pub label_range: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            purchase_price: 500,
            coins_per_hour: 250,
            coins_per_hour_single: 100,
            capacity_hours: 12,
            slot_hours: vec![10, 50, 150, 300],
            label_range: 16,
        }
    }
}

impl Config {
    pub(super) fn migrate_defaults(&mut self) -> bool {
        if self.purchase_price != 1000
            || self.coins_per_hour != ORIGINAL_RATE
            || self.slot_hours != [10, 20, 35, 55, 80, 110, 150, 195, 245, 300]
        {
            return false;
        }
        let defaults = Self::default();
        self.purchase_price = defaults.purchase_price;
        self.coins_per_hour = defaults.coins_per_hour;
        self.slot_hours = defaults.slot_hours;
        true
    }

    /// The parts of a paid second, so that both sizes charge whole parts.
    fn whole(&self) -> u32 {
        u32::from(AREA_CHUNKS) * self.coins_per_hour
    }

    fn slots(&self, active_seconds: i64) -> (usize, Option<u64>) {
        let played = active_seconds.max(0) as u64;
        let count = self
            .slot_hours
            .partition_point(|&h| u64::from(h) * 3600 <= played);
        let remaining = self
            .slot_hours
            .get(count)
            .map(|&h| u64::from(h) * 3600 - played);
        (count, remaining)
    }

    /// The most a loader holds, as every balance in seconds at the 3×3 price.
    fn capacity(&self) -> u64 {
        u64::from(self.capacity_hours) * 3600
    }

    /// The hours a full loader lasts at a size.
    fn full_hours(&self, single: bool) -> u64 {
        self.lasts(self.capacity(), single) / 3600
    }

    fn rate(&self, single: bool) -> u32 {
        if single {
            self.coins_per_hour_single
                .clamp(1, self.coins_per_hour.max(1))
        } else {
            self.coins_per_hour
        }
    }

    /// What a second costs for `uncovered` of a loader's chunks, in `1 / whole`
    /// of a paid second: a ninth of the 3×3 price each, or the whole 1×1 price.
    fn charge(&self, single: bool, uncovered: u8) -> u32 {
        if single {
            u32::from(uncovered.min(1)) * u32::from(AREA_CHUNKS) * self.rate(true)
        } else {
            u32::from(uncovered.min(AREA_CHUNKS)) * self.rate(false)
        }
    }

    // Balances are kept in seconds at the 3×3 price for both sizes. So
    // switching the size converts nothing, and can neither lose nor gain coins.
    fn paid(&self, seconds: u64, single: bool) -> u64 {
        seconds * u64::from(self.rate(single)) / u64::from(self.coins_per_hour)
    }

    /// How long a balance lasts at a size.
    fn lasts(&self, balance: u64, single: bool) -> u64 {
        balance * u64::from(self.coins_per_hour) / u64::from(self.rate(single))
    }

    /// The next deposit: two hours at this size, or what fits.
    fn quote(&self, stored: u64, single: bool) -> Option<Deposit> {
        let room = self.capacity().saturating_sub(stored);
        self.price(room.min(self.paid(TOP_UP, single)))
    }

    fn price(&self, seconds: u64) -> Option<Deposit> {
        let rate = u64::from(self.coins_per_hour);
        if !(1..=TOP_UP).contains(&seconds) || rate == 0 {
            return None;
        }
        let coins = seconds.checked_mul(rate)?.div_ceil(3600);
        Some(Deposit {
            seconds,
            coins: i64::try_from(coins).ok()?,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Hash, Eq, PartialEq)]
struct Site {
    dimension: String,
    pos: [i32; 3],
}

impl Site {
    fn broken(&self) -> bool {
        BROKEN
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(self)
    }

    fn chunk(&self) -> [i32; 2] {
        [self.pos[0] >> 4, self.pos[2] >> 4]
    }

    fn area(&self) -> [[i32; 2]; 9] {
        let [x, z] = self.chunk();
        std::array::from_fn(|i| [x + i as i32 % 3 - 1, z + i as i32 / 3 - 1])
    }

    fn footprint(&self, single: bool) -> impl Iterator<Item = (usize, [i32; 2])> + use<> {
        let area = self.area().into_iter().enumerate();
        area.filter(move |&(i, _)| !single || i == CENTER)
    }

    fn accessible(&self, claims: &Claims, who: u128, single: bool) -> bool {
        self.footprint(single)
            .map(|(_, chunk)| chunk)
            .all(|[x, z]| claims.relation(&self.dimension, x * 16, z * 16, who) != Some(false))
    }

    fn owner(&self, claims: &Claims, who: u128) -> Option<u128> {
        let [x, _, z] = self.pos;
        if claims.relation(&self.dimension, x, z, who) != Some(true) {
            return None;
        }
        claims.owner(&self.dimension, x, z)
    }

    fn near(&self, p: &NativeServerPlayer, distance: u32) -> bool {
        self.dimension == p.dimension
            && self
                .pos
                .iter()
                .zip(p.position)
                .map(|(&b, v)| (f64::from(b) + 0.5 - v).powi(2))
                .sum::<f64>()
                <= f64::from(distance).powi(2)
    }

    /// What names a held ticket. A change of size makes it another ticket,
    /// and the top bit says 1×1.
    fn ticket_operation(&self, id: u64, single: bool) -> u128 {
        u128::from(single) << 127 | u128::from(id)
    }

    fn ticket(&self, game: &mut Game<'_>, operation: u128, hold: bool) -> bool {
        let controller = if holds_single(operation) {
            SMALL_TICKETS.get()
        } else {
            TICKETS.get()
        };
        let Some(&controller) = controller else {
            return false;
        };
        let Some(world) = game.h.level(&self.dimension) else {
            return false;
        };
        // The controller's compact footprint spreads the centre chunk's ticket
        // over its area, with no block-ticking ring outside it.
        let Some(chunk) = world.chunk_ref(&*game.h, self.chunk()) else {
            return !hold;
        };
        let changed = chunk.set_transient_forced(game.h, controller, operation, hold, false);
        !hold || changed
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Deposit {
    seconds: u64,
    coins: i64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Unit {
    site: Site,
    payer: String,
    land: String,
    seconds: u64,
    /// What is left of the last debited whole second, in `1 / whole` of it (`Config::whole`).
    /// Charged up front when partially uncovered; never refunded on withdraw so refunds stay floored.
    #[serde(default, skip_serializing_if = "is_zero")]
    credit: u32,
    /// What players other than the payer paid in, as parts of `basis`. The rest is the payer's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    shares: BTreeMap<String, u64>,
    /// The balance after the last deposit. All shares are used up evenly.
    #[serde(default)]
    basis: u64,
    /// Only the loader's own chunk (1×1) instead of 3×3.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    single: bool,
    running: bool,
}

impl Unit {
    fn valid(&self, claims: &Claims) -> bool {
        smp_store::parse_uuid(&self.payer)
            .filter(|&u| self.site.accessible(claims, u, self.single))
            .and_then(|u| self.site.owner(claims, u))
            .is_some_and(|land| smp_store::uuid_string(land) == self.land)
    }

    /// Whether `who` may fuel and set the loader: its payer, or someone they
    /// trust (`/trust`, `/claim trust-team`).
    fn run_by(&self, claims: &Claims, who: u128) -> bool {
        smp_store::parse_uuid(&self.payer).is_some_and(|p| p == who || claims.trusts(p, who))
    }

    fn has_time(&self) -> bool {
        self.seconds > 0 || self.credit > 0
    }

    fn pay_in(&mut self, who: &str, seconds: u64) {
        for share in self.shares.values_mut() {
            *share = *share * self.seconds / self.basis.max(1);
        }
        self.shares.retain(|_, share| *share > 0);
        if who != self.payer {
            *self.shares.entry(who.to_owned()).or_default() += seconds;
        }
        self.seconds += seconds;
        self.basis = self.seconds;
    }

    /// Who gets what of a refund: each by what they paid in, the payer the rest.
    fn split(&self, gold: i64) -> Vec<(&str, i64)> {
        let mut rest = gold;
        let mut parts: Vec<_> = self
            .shares
            .iter()
            .map(|(who, &share)| {
                let part = (gold as u64 * share / self.basis.max(1)) as i64;
                rest -= part;
                (who.as_str(), part)
            })
            .collect();
        parts.insert(0, (&self.payer, rest));
        parts.retain(|&(_, part)| part > 0);
        parts
    }

    fn operation(&self, id: u64) -> u128 {
        self.site.ticket_operation(id, self.single)
    }

    /// Chunks the loader keeps running.
    fn chunks(&self) -> u8 {
        if self.single { 1 } else { AREA_CHUNKS }
    }

    /// Take a second's `Config::charge`. Debits a whole second up front whenever
    /// the partial credit is exhausted so withdrawals can never refund partially
    /// consumed time.
    fn bill(&mut self, charge: u32, cfg: &Config) -> bool {
        if charge == 0 {
            return false;
        }
        if self.credit >= charge {
            self.credit -= charge;
        } else if self.seconds > 0 {
            self.seconds -= 1;
            self.credit += cfg.whole() - charge;
        } else {
            self.credit = 0;
        }
        true
    }

    fn status(&self, ready: bool) -> &'static str {
        match (self.has_time(), self.running, ready) {
            (false, _, _) => "Empty",
            (true, false, _) => "Paused",
            (true, true, false) => "Starting",
            (true, true, true) => "In use",
        }
    }
}

fn refund(seconds: u64, rate: u64) -> i64 {
    (seconds * rate / 3600) as i64
}

#[derive(Default, Serialize, Deserialize)]
struct Data {
    last_id: u64,
    units: BTreeMap<u64, Unit>,
    // Paid seconds are valued at the saved rate, even after a config edit.
    #[serde(default)]
    rate: u32,
    #[serde(default)]
    refunds: BTreeMap<String, i64>,
    // The local prototype burned deposits and retained detached seconds.
    #[serde(default, skip_serializing)]
    reserve: Option<BTreeMap<String, u64>>,
    // Placed devices whose registration was refused. Mining one returns it.
    #[serde(default)]
    spare: HashSet<Site>,
}

impl Data {
    fn sites(&self) -> HashSet<Site> {
        let units = self.units.values().map(|u| &u.site);
        units.chain(&self.spare).cloned().collect()
    }

    /// Drops the refused devices whose block is gone, however it went, so an
    /// ordinary lodestone placed there later gives none.
    fn forget_broken(&mut self, broken: &HashSet<Site>) -> bool {
        let before = self.spare.len();
        self.spare.retain(|site| {
            let gone = broken.contains(site);
            if gone {
                SITES.lock().unwrap_or_else(|e| e.into_inner()).remove(site);
            }
            !gone
        });
        self.spare.len() != before
    }

    /// The slots `payer` uses: a paused loader keeps its time and takes none.
    fn started(&self, payer: &str) -> usize {
        self.units
            .values()
            .filter(|u| u.payer == payer && u.running && u.has_time())
            .count()
    }

    // Round purchases up and refunds down. Never round up the remaining
    // duration before converting it, even when the display rounds to minutes.
    fn refund(&self, seconds: u64) -> i64 {
        refund(seconds, self.rate.into())
    }

    fn detach(&mut self, id: u64) {
        self.withdraw(id);
        self.units.remove(&id);
    }

    fn withdraw(&mut self, id: u64) {
        let rate = u64::from(self.rate);
        if let Some(unit) = self.units.get_mut(&id) {
            unit.running = false;
            unit.credit = 0;
            for (who, gold) in unit.split(refund(unit.seconds, rate)) {
                *self.refunds.entry(who.to_owned()).or_default() += gold;
            }
            unit.seconds = 0;
            unit.shares.clear();
            unit.basis = 0;
        }
    }

    fn outstanding(&self) -> i64 {
        self.units
            .values()
            .map(|u| self.refund(u.seconds))
            .sum::<i64>()
            + self.refunds.values().sum::<i64>()
    }

    fn restore(&mut self, cfg: &Config, e: &mut Economy) -> Result<bool, String> {
        let legacy = self.reserve.take();
        if let Some(reserve) = &legacy {
            self.rate = ORIGINAL_RATE;
            for (payer, seconds) in reserve {
                let gold = self.refund(*seconds);
                if gold > 0 {
                    self.refunds.insert(payer.clone(), gold);
                }
            }
        }
        if !(1..=1_000_000).contains(&self.rate) {
            return Err("Invalid saved loader price".into());
        }
        let mut changed = legacy.is_some() || self.rate != cfg.coins_per_hour;
        let old_rate = u64::from(self.rate);
        let new_rate = u64::from(cfg.coins_per_hour);
        for unit in self.units.values_mut() {
            let value = unit
                .seconds
                .checked_mul(old_rate)
                .ok_or("Invalid loader balance")?;
            unit.seconds = (value / new_rate).min(cfg.capacity());
            // What the new price no longer covers goes back.
            let back = value / 3600 - unit.seconds * new_rate / 3600;
            for (who, gold) in unit.split(back as i64) {
                *self.refunds.entry(who.to_owned()).or_default() += gold;
                changed = true;
            }
            // Parts of a second belong to the price they were paid at.
            if unit.credit >= cfg.whole() || unit.credit > 0 && old_rate != new_rate {
                unit.credit = 0;
                changed = true;
            }
            if !unit.has_time() {
                unit.running = false;
            }
        }
        self.rate = cfg.coins_per_hour;
        let due = self.outstanding();
        if legacy.is_some() && due > 0 && e.pool(KEY) == 0 {
            e.now = crate::now_ms();
            e.mint_pool(
                "loader_migration",
                KEY,
                due,
                "Restore previously burned loader deposits",
            )?;
        }
        if e.pool(KEY) < due {
            return Err("Loader deposits exceed escrow".into());
        }
        Ok(changed)
    }

    fn id_at(&self, site: &Site) -> Option<u64> {
        self.units
            .iter()
            .find_map(|(&id, unit)| (unit.site == *site).then_some(id))
    }

    fn occupied(&self, site: &Site) -> bool {
        self.units
            .values()
            .any(|u| u.site.dimension == site.dimension && u.site.chunk() == site.chunk())
    }
}

// A region can verify only part of the footprint. Combine its samples
// with other regions before deciding whether this second was billable.
#[derive(Default)]
struct Observation {
    block_present: Option<bool>,
    independent: [Option<bool>; 9],
}

impl Observation {
    fn complete(&self, site: &Site, single: bool) -> bool {
        self.block_present == Some(true)
            && site
                .footprint(single)
                .all(|(i, _)| self.independent[i].is_some())
    }
}

// The host lists direct tickets. Player loading alone includes chunks that
// can be seen but do not simulate. Check simulation at the player's centre,
// where the scheduler publishes its actual radius, excluding view-only staff.
fn independently_ticking(
    game: &Game<'_>,
    world: mod_api::LevelRef,
    site: &Site,
    [x, z]: [i32; 2],
    direct: &[mod_api::ChunkTicket],
    players: &OnceCell<Vec<NativeServerPlayer>>,
) -> bool {
    const ENTITY: i32 = 31;
    if direct.iter().any(|t| {
        t.level <= ENTITY && ![CONTROLLER, SMALL_CONTROLLER, "player_loading"].contains(&&*t.kind)
    }) {
        return true;
    }
    let reaches = |pos: [i32; 2], kind: &str| {
        let distance = x.abs_diff(pos[0]).max(z.abs_diff(pos[1]));
        world
            .chunk_ref(&*game.h, pos)
            .and_then(|c| c.tickets(&*game.h))
            .is_some_and(|tickets| {
                tickets.iter().any(|t| {
                    t.kind == kind && i64::from(t.level) + i64::from(distance) <= i64::from(ENTITY)
                })
            })
    };
    if direct.iter().any(|t| t.kind == "player_loading")
        && players
            .get_or_init(|| game.native_server_players())
            .iter()
            .any(|player| {
                let [px, _, pz] = player.position;
                player.dimension == site.dimension
                    && reaches(
                        [px.floor() as i32 >> 4, pz.floor() as i32 >> 4],
                        "player_simulation",
                    )
            })
    {
        return true;
    }
    // Portal tickets propagate one chunk and the End fight covers its arena.
    if site.dimension == "minecraft:the_end" && reaches([0, 0], "dragon") {
        return true;
    }
    (-1..=1)
        .any(|dx| (-1..=1).any(|dz| (dx != 0 || dz != 0) && reaches([x + dx, z + dz], "portal")))
}

#[derive(Default)]
struct Lease {
    ready: bool,
    ever_ready: bool,
    standby: bool,
    uncovered: u8,
    missed: u8,
    /// Went from 1×1 to 3×3 and still loads the new chunks.
    growing: bool,
}

/// Whether a held ticket keeps only the loader's own chunk running.
fn holds_single(operation: u128) -> bool {
    operation >> 127 == 1
}

impl Lease {
    /// What the second since the last step costs. `single` is the size of the
    /// ticket held during it (None: none was), not the one chosen since, so no
    /// timing of clicks runs chunks for less or pays for one second twice.
    fn settle(
        &mut self,
        site: &Site,
        single: Option<bool>,
        observed: &Observation,
        covered: &mut HashSet<(String, [i32; 2])>,
        cfg: &Config,
    ) -> u32 {
        self.standby = false;
        self.uncovered = 0;
        self.ready = single.is_some_and(|single| observed.complete(site, single));
        let single = single == Some(true);
        if !self.ready {
            self.missed = self.missed.saturating_add(1);
            // No fuel is spent until the complete footprint is observed. Only a
            // growing loader goes on paying for what already runs.
            if !self.growing {
                return 0;
            }
        }
        let mut center = 0;
        for (i, pos) in site.footprint(single) {
            if observed.independent[i] == Some(false)
                && covered.insert((site.dimension.clone(), pos))
            {
                self.uncovered += 1;
                center += u8::from(i == CENTER);
            }
        }
        if !self.ready {
            let ring = cfg.charge(false, std::mem::take(&mut self.uncovered) - center);
            return (cfg.charge(true, center) + ring).min(cfg.whole());
        }
        self.growing = false;
        self.ever_ready = true;
        self.missed = 0;
        self.standby = self.uncovered == 0;
        cfg.charge(single, self.uncovered)
    }

    /// The ticket of size `held` was replaced by one of size `wanted`. Not called
    /// for a refused swap, whose missed seconds keep counting.
    fn resize(&mut self, held: bool, wanted: bool) {
        if held && !wanted {
            // New chunks get as long to load as a loader's first ones.
            self.growing = true;
            self.ever_ready = false;
            self.missed = 0;
        }
    }
}

#[derive(Default)]
pub(super) struct Loaders {
    pub(super) config: Config,
    data: Data,
    pub(super) menus: HashMap<u128, menu::View>,
    /// The site and the operation each running loader holds its ticket with.
    tickets: BTreeMap<u64, (Site, u128)>,
    leases: HashMap<u64, Lease>,
    observations: HashMap<u64, Observation>,
    viewers: HashSet<u128>,
    pending: HashMap<u128, Vec<([i32; 3], String)>>,
    dirty: bool,
    /// The saved data couldn't be read, so nothing may overwrite it.
    unreadable: bool,
}

impl Loaders {
    /// Whether the saved data gives the device back when this block is mined.
    #[cfg(test)]
    pub(super) fn remembers(&self, dimension: &str, pos: [i32; 3]) -> bool {
        self.data.sites().contains(&Site {
            dimension: dimension.into(),
            pos,
        })
    }

    pub(super) fn open(mut config: Config, economy: Option<&mut Economy>) -> Self {
        let mut data = Data {
            rate: config.coins_per_hour,
            ..Data::default()
        };
        let mut dirty = false;
        let mut unreadable = false;
        if !(1..=1_000_000).contains(&config.purchase_price)
            || !(1..=1_000_000).contains(&config.coins_per_hour)
            || !(1..=8760).contains(&config.capacity_hours)
            || !config.slot_hours.is_sorted()
            || config.slot_hours.is_empty()
            || config.slot_hours.len() > 27
        {
            log::error!("[smp] invalid loader price, capacity or slot schedule, loaders disabled");
            config.enabled = false;
            unreadable = true;
        } else if let Some(e) = economy
            && let Some(value) = e.ext(KEY)
        {
            let saved = serde_json::from_value::<Data>(value.clone());
            let restored = saved.map_err(|err| err.to_string()).and_then(|mut saved| {
                if saved.units.keys().any(|&id| id == 0 || id > saved.last_id) {
                    return Err("Invalid loader ID".into());
                }
                dirty = saved.restore(&config, e)?;
                data = saved;
                Ok(())
            });
            if let Err(err) = restored {
                log::error!("[smp] {err}, preserving data with loaders disabled");
                config.enabled = false;
                unreadable = true;
            }
        }
        #[cfg(test)]
        let _reset = SITE_RESETS.lock().unwrap_or_else(|e| e.into_inner());
        *SITES.lock().unwrap_or_else(|e| e.into_inner()) = data.sites();
        BROKEN.lock().unwrap_or_else(|e| e.into_inner()).clear();
        Self {
            config,
            data,
            dirty,
            unreadable,
            ..Self::default()
        }
    }

    // A reduced schedule keeps the oldest started loaders. Credit the
    // remainder through the same persistent refund path as withdrawal.
    pub(super) fn reconcile_slots(&mut self, active_seconds: impl Fn(u128) -> i64) {
        let mut remaining = HashMap::new();
        let mut excess = Vec::new();
        for (&id, unit) in &self.data.units {
            if !unit.running || !unit.has_time() {
                continue;
            }
            let Some(payer) = smp_store::parse_uuid(&unit.payer) else {
                continue;
            };
            let slots = remaining
                .entry(payer)
                .or_insert_with(|| self.config.slots(active_seconds(payer)).0);
            if *slots == 0 {
                excess.push(id);
            } else {
                *slots -= 1;
            }
        }
        for id in excess {
            self.data.withdraw(id);
            self.dirty = true;
        }
    }

    // Failed credits stay in the same economy snapshot as the pool and are
    // retried. Only the difference between escrow and all liabilities is spent.
    fn settle(&mut self, e: &mut Economy, out: &mut Vec<Out>) {
        e.now = crate::now_ms();
        let pending = self.data.refunds.len();
        self.data.refunds.retain(|payer, amount| {
            if *amount == 0 {
                return false;
            }
            let Some(uuid) = smp_store::parse_uuid(payer) else {
                return true;
            };
            if e.from_pool("loader_refund", KEY, uuid, *amount, "Unused loader deposit")
                .is_err()
            {
                return true;
            }
            out.push(Out::Tell(
                uuid,
                format!("Chunk Loader refunded {}.", e.money(*amount)),
            ));
            false
        });
        self.dirty |= self.data.refunds.len() != pending;
        let spent = e.pool(KEY) - self.data.outstanding();
        if spent > 0
            && let Err(err) = e.burn_pool("loader_usage", KEY, spent, "Chunk loader runtime")
        {
            log::warn!("[smp] loader usage settlement deferred: {err}");
        }
    }

    pub(super) fn save(&mut self, economy: &mut Economy) {
        if self.dirty {
            economy.set_ext(
                KEY,
                serde_json::to_value(&self.data).expect("plain loader data"),
            );
            self.dirty = false;
        }
    }

    pub(super) fn pending(&self) -> bool {
        !self.pending.is_empty()
    }

    fn status(&self, id: u64, unit: &Unit) -> &'static str {
        let lease = self.leases.get(&id);
        if unit.running && lease.is_some_and(|l| l.standby) {
            return "Ready";
        }
        unit.status(lease.is_some_and(|l| l.ready))
    }

    fn active_uncovered(&self, id: u64, unit: &Unit) -> Option<u8> {
        let lease = self.leases.get(&id)?;
        (unit.running && lease.ready && !lease.standby && lease.uncovered > 0)
            .then_some(lease.uncovered)
    }

    // The global host owns tickets, but only the owning region can prove the
    // block exists. Missing samples suspend billing, never imply destruction.
    fn inspect(&mut self, game: &Game<'_>, level: Option<mod_api::LevelRef>) {
        let players = OnceCell::new();
        for (&id, unit) in &self.data.units {
            let site = &unit.site;
            let Some(world) = game.h.level(&site.dimension) else {
                continue;
            };
            if level.is_some_and(|l| world != l) {
                continue;
            }
            let sample = self.observations.entry(id).or_default();
            if sample.block_present.is_none()
                && world
                    .chunk_ref(&*game.h, site.chunk())
                    .is_some_and(|c| c.loaded(&*game.h))
            {
                sample.block_present =
                    block_id(game, &site.dimension, site.pos).map(|b| b == BLOCK);
            }
            // The chunks to pay for are those of the ticket held, not of a size
            // chosen since. A loader paused this second still holds its ticket.
            let held = self.tickets.get(&id).map(|&(_, held)| holds_single(held));
            if !unit.running && held.is_none() || sample.block_present == Some(false) {
                continue;
            }
            for (i, pos) in site.footprint(held.unwrap_or(unit.single)) {
                let state = &mut sample.independent[i];
                if state.is_some() {
                    continue;
                }
                if let Some(chunk) = world.chunk_ref(&*game.h, pos)
                    && chunk.loaded(&*game.h)
                    && chunk.full_status(&*game.h) == Some(mod_api::FullChunkStatus::EntityTicking)
                    && let Some(tickets) = chunk.tickets(&*game.h)
                {
                    *state = Some(independently_ticking(
                        game, world, site, pos, &tickets, &players,
                    ));
                }
            }
        }
    }

    fn step(&mut self, game: &mut Game<'_>, claims: Option<&Claims>, out: &mut Vec<Out>) {
        let mut desired = BTreeMap::new();
        // Units are visited oldest first. Count a shared chunk only once,
        // without letting two overlapping loaders put each other on standby.
        let mut covered = HashSet::new();
        let data = &mut self.data;
        let mut removed = Vec::new();
        let mut revoked = Vec::new();
        let broken = std::mem::take(&mut *BROKEN.lock().unwrap_or_else(|e| e.into_inner()));
        self.dirty |= data.forget_broken(&broken);
        for (&id, unit) in &mut data.units {
            let observed = self.observations.remove(&id).unwrap_or_default();
            if broken.contains(&unit.site) || observed.block_present == Some(false) {
                removed.push(id);
                continue;
            }
            // The reusable block still exists after trust is revoked. Empty it
            // and stop its ticket, so mining it can still return the device.
            if unit.has_time() && claims.is_some_and(|c| !unit.valid(c)) {
                revoked.push(id);
                continue;
            }
            // A loader paused since the last step still pays for the second it ran.
            let held = self.tickets.get(&id).map(|&(_, held)| holds_single(held));
            if claims.is_none() || !unit.running && held.is_none() {
                continue;
            }
            let lease = self.leases.entry(id).or_default();
            let charge = lease.settle(&unit.site, held, &observed, &mut covered, &self.config);
            if unit.bill(charge, &self.config) {
                self.dirty = true;
            }
            if !unit.running {
                continue;
            }
            // After a restart a remote dimension may still be loading its first
            // chunks. Only wait longer for an accepted initial ticket.
            let timeout = if held.is_some() && !lease.ever_ready {
                120
            } else {
                30
            };
            if !unit.has_time() || lease.missed >= timeout {
                unit.running = false;
                self.dirty = true;
                if let Some(uuid) = smp_store::parse_uuid(&unit.payer) {
                    let why = if !unit.has_time() {
                        "out of time"
                    } else {
                        "paused"
                    };
                    out.push(Out::Tell(
                        uuid,
                        format!("Chunk loader {why}. Open /chunkloader to manage it."),
                    ));
                }
                continue;
            }
            desired.insert(id, (unit.site.clone(), unit.operation(id)));
        }
        for id in revoked {
            data.withdraw(id);
            self.dirty = true;
        }
        for id in removed {
            SITES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&data.units[&id].site);
            data.detach(id);
            self.dirty = true;
        }
        self.observations.clear();
        self.leases.retain(|id, _| desired.contains_key(id));
        self.tickets.retain(|id, (site, operation)| {
            if desired.contains_key(id) {
                return true;
            }
            // Closing a level also releases all its transient tickets.
            site.ticket(game, *operation, false);
            false
        });
        for (id, (site, operation)) in desired {
            let held = self.tickets.get(&id).map(|&(_, held)| held);
            if held == Some(operation) {
                continue;
            }
            // A changed loader takes its new ticket first, so that no chunk
            // it keeps is let go in between. The old one goes even if the new
            // one is refused: its area may no longer be the payer's to run.
            let taken = site.ticket(game, operation, true);
            if let Some(old) = held {
                site.ticket(game, old, false);
                self.tickets.remove(&id);
            }
            if !taken {
                continue;
            }
            if let (Some(old), Some(lease)) = (held, self.leases.get_mut(&id)) {
                lease.resize(holds_single(old), holds_single(operation));
            }
            self.tickets.insert(id, (site, operation));
        }
    }

    fn queue_labels(&mut self, players: &[NativeServerPlayer], enabled: bool) {
        self.pending.clear();
        let range = if enabled {
            self.config.label_range.min(32)
        } else {
            0
        };
        let mut viewers = HashSet::new();
        for p in players {
            let mut labels = Vec::new();
            for (&id, unit) in &self.data.units {
                if range > 0 && unit.site.near(p, range) {
                    let status = self.status(id, unit);
                    let time = smp_style::time_left(self.config.lasts(unit.seconds, unit.single));
                    let line = match status {
                        "Empty" => "Empty · Right-click".to_owned(),
                        "Ready" => format!("Ready · {time} prepaid"),
                        "In use" => match self.active_uncovered(id, unit) {
                            Some(n) if n < unit.chunks() => {
                                format!("In use ({n}/{AREA_CHUNKS}) · {time} left")
                            }
                            _ => format!("{status} · {time} left"),
                        },
                        _ => format!("{status} · {time} left"),
                    };
                    labels.push((unit.site.pos, line));
                }
            }
            if !labels.is_empty() {
                viewers.insert(p.uuid);
            }
            if !labels.is_empty() || self.viewers.contains(&p.uuid) {
                self.pending.insert(p.uuid, labels);
            }
        }
        self.viewers = viewers;
    }
}

pub(super) fn enabled(smp: &Smp) -> bool {
    smp.loaders.config.enabled
        && smp.switches.on(Part::Economy)
        && smp.switches.on(Part::Claims)
        && smp.economy.is_ok()
        && smp.claims.as_ref().is_ok_and(|c| c.config.enabled)
}

pub(super) fn tick(
    game: &mut Game<'_>,
    smp: &mut Smp,
    players: &[NativeServerPlayer],
    out: &mut Vec<Out>,
) {
    let on = enabled(smp);
    let loaders = &mut smp.loaders;
    let claims = smp.claims.as_ref().ok().filter(|_| on);
    if on {
        loaders.inspect(game, None);
    } else {
        loaders.observations.clear();
    }
    loaders.step(game, claims, out);
    if loaders.config.enabled
        && smp.switches.on(Part::Economy)
        && (!loaders.data.refunds.is_empty() || ticks() % 1200 == 1)
        && let Ok(e) = &mut smp.economy
    {
        loaders.settle(e, out);
    }
    loaders.queue_labels(players, on);
    ACTIVE.store(
        on && !loaders.data.units.is_empty(),
        std::sync::atomic::Ordering::Release,
    );
}

static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    static LAST_INSPECT_SECOND: std::cell::RefCell<Vec<(mod_api::LevelRef, u64)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn inspect_region(game: &Game<'_>, level: mod_api::LevelRef) {
    // Regions tick independently. Run at least once per second per region thread
    // and dimension (keyed on `(t - 1) / 20` so the window rolls over right after
    // `tick()` settles on multiples of 20), plus the final ticks of each second
    // so newly loaded chunks are observed before settlement even across lag spikes.
    if !ACTIVE.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let t = ticks();
    let sec = t.saturating_sub(1) / 20;
    let first_in_second = LAST_INSPECT_SECOND.with(|seen| {
        let mut seen = seen.borrow_mut();
        if let Some((_, last)) = seen.iter_mut().find(|(l, _)| *l == level) {
            if *last == sec {
                false
            } else {
                *last = sec;
                true
            }
        } else {
            seen.push((level, sec));
            true
        }
    });
    if first_in_second || matches!(t % 20, 18 | 19 | 0) {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(smp) = guard.as_mut() {
            smp.loaders.inspect(game, Some(level));
        }
    }
}

pub(super) fn labels(game: &mut Game<'_>, level: Option<mod_api::LevelRef>, now: i64) {
    let updates = {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(smp) = guard.as_mut() else { return };
        let mut updates = Vec::new();
        smp.loaders.pending.retain(|&uuid, labels| {
            if !game.is_local_in_level(uuid, level) {
                return true;
            }
            updates.push((uuid, std::mem::take(labels)));
            false
        });
        updates
    };
    for (uuid, labels) in updates {
        crate::loader_labels::update(game.h, uuid, &labels, now);
    }
}

pub(crate) fn blocks_piston(dimension: &str, positions: &[[i32; 3]]) -> bool {
    let sites = SITES.lock().unwrap_or_else(|e| e.into_inner());
    if sites.is_empty() {
        return false;
    }
    let mut site = Site {
        dimension: dimension.into(),
        pos: [0; 3],
    };
    positions.iter().any(|&pos| {
        site.pos = pos;
        sites.contains(&site)
    })
}

pub(crate) fn interact(game: &mut Game<'_>, who: u128, pos: [i32; 3]) -> bool {
    let Some(player) = game.player_info(who) else {
        return false;
    };
    if block_id(game, &player.dimension, pos).as_deref() != Some(BLOCK) {
        return false;
    }
    let Some(dir) = game.native_world_dir() else {
        return false;
    };
    let mut guard = state(dir.join(smp_store::DIR), &*game.h);
    let Some(smp) = guard.as_mut().filter(|s| enabled(s)) else {
        return false;
    };
    let site = Site {
        dimension: player.dimension,
        pos,
    };
    let Some(id) = smp.loaders.data.id_at(&site) else {
        return false;
    };
    if site.broken() {
        return false;
    }
    let result = menu::panel(game, smp, who, id);
    drop(guard);
    if let Err(message) = result {
        tell(game, who, vec![Out::Error(message)]);
    }
    true
}

#[cfg(test)]
impl Loaders {
    /// A running loader of `payer`'s, on their own land, with only a part of a
    /// prepaid second left.
    pub(super) fn add_last_partial_second(&mut self, payer: u128) {
        let owner = smp_store::uuid_string(payer);
        self.data.last_id += 1;
        self.data.units.insert(
            self.data.last_id,
            Unit {
                site: Site {
                    dimension: "minecraft:overworld".into(),
                    pos: [1, 70, 1],
                },
                payer: owner.clone(),
                land: owner,
                seconds: 0,
                shares: BTreeMap::new(),
                basis: 0,
                credit: 6 * 250,
                single: false,
                running: true,
            },
        );
    }

    pub(super) fn forget(&mut self, id: u64) {
        self.data.units.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::testing::FakeHost;

    fn fixture(name: &str) -> (Loaders, Claims, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "loader-{name}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let owner = smp_store::uuid_string(2);
        let payer = smp_store::uuid_string(u128::MAX);
        smp_store::write_json(
            &dir.join("claims.json"),
            &serde_json::json!({
                "chunks":{"minecraft:overworld -1 0":owner},
                "trust":{(owner.clone()):[payer.clone()]}
            }),
        )
        .unwrap();
        let claims = Claims::open(&dir, Default::default()).unwrap();
        let mut loaders = Loaders::open(Config::default(), None);
        let site = Site {
            dimension: "minecraft:overworld".into(),
            pos: [-1, 70, 0],
        };
        loaders.data.last_id = 1;
        loaders.data.units.insert(
            1,
            Unit {
                site: site.clone(),
                payer,
                land: owner,
                seconds: 2,
                credit: 0,
                shares: BTreeMap::new(),
                basis: 0,
                single: false,
                running: true,
            },
        );
        let operation = site.ticket_operation(1, false);
        loaders.tickets.insert(1, (site, operation));
        (loaders, claims, dir)
    }

    #[test]
    fn a_loader_on_its_last_partial_second_keeps_its_slot() {
        let (mut l, _, dir) = fixture("last-second");
        let unit = l.data.units.get_mut(&1).unwrap();
        (unit.seconds, unit.credit) = (0, 6 * 250);
        let payer = unit.payer.clone();
        assert_eq!(l.data.started(&payer), 1);
        // With no slot earned yet, shrinking the slots reaches it too.
        l.config.slot_hours = vec![10];
        l.reconcile_slots(|_| 0);
        assert!(!l.data.units[&1].has_time());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_defaults_reprice_once_and_excess_slots_refund() {
        let (mut l, _, dir) = fixture("schedule");
        let mut cfg = Config {
            purchase_price: 1000,
            coins_per_hour: 1000,
            slot_hours: vec![10, 20, 35, 55, 80, 110, 150, 195, 245, 300],
            ..Config::default()
        };
        let mut custom = cfg.clone();
        custom.purchase_price = 700;
        assert!(!custom.migrate_defaults());
        assert!(cfg.migrate_defaults());
        assert!(!cfg.migrate_defaults());
        assert_eq!((cfg.purchase_price, cfg.coins_per_hour), (500, 250));
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        e.mint_pool("test", KEY, 6000, "").unwrap();
        l.data.rate = 1000;
        l.data.units.get_mut(&1).unwrap().seconds = 4 * 3600;
        let mut other = l.data.units[&1].clone();
        other.seconds = 2 * 3600;
        other.site.pos[0] += 64;
        l.data.units.insert(2, other);
        l.data.last_id = 2;
        e.set_ext(KEY, serde_json::to_value(&l.data).unwrap());
        let mut restored = Loaders::open(cfg, Some(&mut e));
        restored.reconcile_slots(|_| 25 * 3600);
        restored.reconcile_slots(|_| 25 * 3600);
        assert_eq!(restored.data.units[&1].seconds, 12 * 3600);
        assert_eq!(restored.data.units[&2].seconds, 0);
        assert_eq!(
            restored.data.refunds[&smp_store::uuid_string(u128::MAX)],
            3000
        );
        assert_eq!(restored.data.outstanding(), 6000);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_foreign_corner_stops_the_whole_footprint() {
        let (mut l, claims, dir) = fixture("corner");
        let site = &l.data.units[&1].site;
        assert_eq!(
            site.area(),
            [
                [-2, -1],
                [-1, -1],
                [0, -1],
                [-2, 0],
                [-1, 0],
                [0, 0],
                [-2, 1],
                [-1, 1],
                [0, 1]
            ]
        );
        assert!(l.data.units[&1].valid(&claims));
        smp_store::write_json(
            &dir.join("claims.json"),
            &serde_json::json!({
                "chunks":{"minecraft:overworld -1 0":smp_store::uuid_string(2),
                          "minecraft:overworld 0 1":smp_store::uuid_string(3)},
                "trust":{(smp_store::uuid_string(2)):[smp_store::uuid_string(u128::MAX)]}
            }),
        )
        .unwrap();
        let revoked = Claims::open(&dir, Default::default()).unwrap();
        let mut host = FakeHost::new();
        l.step(&mut Game::new(&mut host), Some(&revoked), &mut Vec::new());
        assert_eq!(l.data.units[&1].seconds, 0);
        assert!(l.tickets.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_cold_loader_waits_for_its_region_without_spending_deposits() {
        let (mut l, claims, dir) = fixture("cold");
        let mut host = FakeHost::new();
        let mut game = Game::new(&mut host);
        let mut out = Vec::new();
        for _ in 0..60 {
            l.step(&mut game, Some(&claims), &mut out);
        }
        assert!(l.data.units[&1].running);
        assert_eq!(l.data.units[&1].seconds, 2);
        assert!(out.is_empty());
        l.observations.insert(
            1,
            Observation {
                block_present: Some(true),
                independent: [Some(false); 9],
            },
        );
        l.step(&mut game, Some(&claims), &mut out);
        assert_eq!(l.data.units[&1].seconds, 1);
        for _ in 0..30 {
            l.step(&mut game, Some(&claims), &mut out);
        }
        assert!(!l.data.units[&1].running);
        assert_eq!(l.data.units[&1].seconds, 1);
        assert!(l.tickets.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unavailable_cold_loader_still_releases_its_ticket() {
        let (mut l, claims, dir) = fixture("cold-expiry");
        let mut host = FakeHost::new();
        let mut game = Game::new(&mut host);
        let mut out = Vec::new();
        for _ in 0..120 {
            l.step(&mut game, Some(&claims), &mut out);
        }
        assert!(!l.data.units[&1].running);
        assert_eq!(l.data.units[&1].seconds, 2);
        assert!(l.tickets.is_empty());
        assert_eq!(out.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_loader_paused_within_a_second_still_pays_for_it() {
        let (mut l, claims, dir) = fixture("toggle");
        let mut host = FakeHost::new();
        let mut game = Game::new(&mut host);
        l.data.units.get_mut(&1).unwrap().running = false;
        l.observations.insert(
            1,
            Observation {
                block_present: Some(true),
                independent: [Some(false); 9],
            },
        );
        l.step(&mut game, Some(&claims), &mut Vec::new());
        assert_eq!(l.data.units[&1].seconds, 1);
        assert!(l.tickets.is_empty());
        l.step(&mut game, Some(&claims), &mut Vec::new());
        assert_eq!(l.data.units[&1].seconds, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_corner_suspends_billing_and_one_needed_corner_costs_one_second() {
        let (mut l, claims, dir) = fixture("partial");
        let mut host = FakeHost::new();
        let mut game = Game::new(&mut host);
        for (corner, remaining) in [(None, 2), (Some(true), 2), (Some(false), 1)] {
            let mut independent = [Some(true); 9];
            independent[8] = corner;
            l.observations.insert(
                1,
                Observation {
                    block_present: Some(true),
                    independent,
                },
            );
            l.step(&mut game, Some(&claims), &mut Vec::new());
            assert_eq!(l.data.units[&1].seconds, remaining);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn overlapping_loaders_charge_once_when_only_the_shared_strip_needs_a_ticket() {
        let (mut l, _, dir) = fixture("overlap");
        let mut other = l.data.units[&1].clone();
        other.site.pos[0] += 32;
        l.tickets
            .insert(2, (other.site.clone(), other.operation(2)));
        l.data.units.insert(2, other);
        let owner = smp_store::uuid_string(2);
        smp_store::write_json(
            &dir.join("claims.json"),
            &serde_json::json!({
                "chunks":{"minecraft:overworld -1 0":owner,"minecraft:overworld 1 0":owner},
                "trust":{(owner):[smp_store::uuid_string(u128::MAX)]}
            }),
        )
        .unwrap();
        let claims = Claims::open(&dir, Default::default()).unwrap();
        let mut host = FakeHost::new();
        let mut game = Game::new(&mut host);
        for (&id, unit) in &l.data.units {
            l.observations.insert(
                id,
                Observation {
                    block_present: Some(true),
                    independent: unit.site.area().map(|[x, _]| Some(x != 0)),
                },
            );
        }
        l.step(&mut game, Some(&claims), &mut Vec::new());
        assert_eq!(l.data.units[&1].seconds, 1);
        assert_eq!(l.data.units[&2].seconds, 2);
        l.data.withdraw(1);
        l.observations.insert(
            2,
            Observation {
                block_present: Some(true),
                independent: [Some(false); 9],
            },
        );
        l.step(&mut game, Some(&claims), &mut Vec::new());
        assert_eq!(l.data.units[&2].seconds, 1);
        assert_eq!(l.tickets.keys().copied().collect::<Vec<_>>(), [2]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_bill_a_verified_second_then_release_at_zero() {
        let (mut l, claims, dir) = fixture("time");
        let mut host = FakeHost::new();
        let mut game = Game::new(&mut host);
        let mut out = Vec::new();
        l.step(&mut game, Some(&claims), &mut out);
        assert_eq!(l.data.units[&1].seconds, 2);
        for _ in 0..40 {
            l.observations.insert(
                1,
                Observation {
                    block_present: Some(true),
                    independent: [Some(true); 9],
                },
            );
            l.step(&mut game, Some(&claims), &mut out);
        }
        assert_eq!(l.data.units[&1].seconds, 2);
        assert_eq!(l.status(1, &l.data.units[&1]), "Ready");
        for remaining in [1, 0] {
            l.observations.insert(
                1,
                Observation {
                    block_present: Some(true),
                    independent: [Some(false); 9],
                },
            );
            l.step(&mut game, Some(&claims), &mut out);
            assert_eq!(l.data.units[&1].seconds, remaining);
        }
        assert!(l.tickets.is_empty());
        assert!(!l.data.units[&1].running);
        assert_eq!(out.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn trust_revocation_refunds_only_the_payer_once_across_restart() {
        let (mut l, claims, dir) = fixture("trust");
        assert!(l.data.units[&1].valid(&claims));
        l.data.units.get_mut(&1).unwrap().seconds = 7199;
        smp_store::write_json(
            &dir.join("claims.json"),
            &serde_json::json!({
                "chunks":{"minecraft:overworld -1 0":smp_store::uuid_string(2)}
            }),
        )
        .unwrap();
        let revoked = Claims::open(&dir, Default::default()).unwrap();
        let mut host = FakeHost::new();
        let mut game = Game::new(&mut host);
        for _ in 0..2 {
            l.step(&mut game, Some(&revoked), &mut Vec::new());
        }
        assert!(l.tickets.is_empty());
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        let payer = u128::MAX;
        e.seen(payer, "Payer");
        e.adjust("test", payer, 500, "").unwrap();
        let initial = e.balance(payer);
        e.to_pool("loader_deposit", payer, KEY, 500, "").unwrap();
        l.settle(&mut e, &mut Vec::new());
        assert_eq!(e.balance(payer), initial - 1);
        assert_eq!(e.pool(KEY), 0);
        l.save(&mut e);
        e.save().unwrap();
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        let mut restored = Loaders::open(Config::default(), Some(&mut e));
        restored.settle(&mut e, &mut Vec::new());
        assert_eq!(restored.data.units[&1].seconds, 0);
        assert!(!restored.data.units[&1].running);
        assert!(restored.data.refunds.is_empty());
        assert_eq!(e.balance(payer), initial - 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refund_waits_for_wallet_space_and_survives_reload() {
        let (mut l, _, dir) = fixture("pending");
        let payer = u128::MAX;
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        e.seen(payer, "Payer");
        let max = smp_economy::MAX_AMOUNT * 1000;
        e.adjust("test", payer, max - e.balance(payer), "").unwrap();
        e.to_pool("loader_deposit", payer, KEY, 500, "").unwrap();
        e.adjust("test", payer, 500, "").unwrap();
        l.data.units.get_mut(&1).unwrap().seconds = 7200;
        l.data.detach(1);
        l.dirty = true;
        l.settle(&mut e, &mut Vec::new());
        assert_eq!(e.pool(KEY), 500);
        l.save(&mut e);
        e.save().unwrap();
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        let mut restored = Loaders::open(Config::default(), Some(&mut e));
        e.adjust("test", payer, -500, "").unwrap();
        restored.settle(&mut e, &mut Vec::new());
        restored.settle(&mut e, &mut Vec::new());
        assert_eq!(e.balance(payer), max);
        assert!(restored.data.refunds.is_empty());
        assert_eq!(e.pool(KEY), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_refund_goes_to_everyone_who_paid_by_what_is_left_of_it() {
        let (mut l, _, dir) = fixture("shares");
        let unit = l.data.units.get_mut(&1).unwrap();
        let (payer, ann, ben) = (
            unit.payer.clone(),
            smp_store::uuid_string(2),
            smp_store::uuid_string(3),
        );
        // 500 coins of the payer's and 500 of Ann's, half used up, then 500 of Ben's.
        unit.seconds = 0;
        unit.pay_in(&payer, 7200);
        unit.pay_in(&ann, 7200);
        assert_eq!(unit.split(1000), [(&*payer, 500), (&*ann, 500)]);
        unit.seconds = 7200;
        unit.pay_in(&ben, 7200);
        assert_eq!(
            unit.split(1000),
            [(&*payer, 250), (&*ann, 250), (&*ben, 500)]
        );
        // What doesn't divide goes to the payer, and nothing gets lost.
        assert_eq!(
            unit.split(1001),
            [(&*payer, 251), (&*ann, 250), (&*ben, 500)]
        );
        l.data.withdraw(1);
        assert_eq!(l.data.refunds.values().sum::<i64>(), 1000);
        assert_eq!(l.data.refunds[&ben], 500);
        // An emptied loader starts over.
        let unit = l.data.units.get_mut(&1).unwrap();
        unit.pay_in(&payer, 7200);
        assert_eq!(unit.split(500), [(&*payer, 500)]);
        unit.seconds = 0;
        unit.pay_in(&ann, 7200);
        assert_eq!(unit.split(500), [(&*ann, 500)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_started_loader_takes_its_payers_slot() {
        let (mut l, _, dir) = fixture("caps");
        let payer = smp_store::uuid_string(u128::MAX);
        let owner = smp_store::uuid_string(2);
        assert_eq!(l.data.started(&payer), 1);
        assert_eq!(l.data.started(&owner), 0);
        l.data.units.get_mut(&1).unwrap().running = false;
        assert_eq!(l.data.started(&payer), 0);
        // Fewer slots leave a paused loader its time.
        let seconds = l.data.units[&1].seconds;
        l.reconcile_slots(|_| 0);
        assert_eq!(l.data.units[&1].seconds, seconds);
        l.data.units.get_mut(&1).unwrap().running = true;
        l.data.withdraw(1);
        assert_eq!(l.data.started(&payer), 0);
        assert!(l.data.occupied(&Site {
            dimension: "minecraft:overworld".into(),
            pos: [-16, 300, 15]
        }));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn personal_slots_unlock_at_non_afk_milestones_and_stop_at_four() {
        let cfg = Config::default();
        assert_eq!(cfg.slots(35_999), (0, Some(1)));
        assert_eq!(cfg.slots(36_000), (1, Some(40 * 3600)));
        assert_eq!(cfg.slots(60 * 3600), (2, Some(90 * 3600)));
        assert_eq!(cfg.slots(300 * 3600 - 1), (3, Some(1)));
        assert_eq!(cfg.slots(300 * 3600), (4, None));
    }

    #[test]
    fn partial_top_up_only_quotes_the_remaining_capacity() {
        let c = Config::default();
        assert_eq!(
            c.quote(0, false),
            Some(Deposit {
                seconds: 7200,
                coins: 500
            })
        );
        assert_eq!(
            c.quote(11 * 3600, false),
            Some(Deposit {
                seconds: 3600,
                coins: 250
            })
        );
        assert_eq!(c.quote(12 * 3600, false), None);
        assert_eq!(
            c.quote(12 * 3600 - 1, false),
            Some(Deposit {
                seconds: 1,
                coins: 1
            })
        );
        for rate in [1, 250, 999, 1000, 1001, 1_000_000] {
            let config = Config {
                coins_per_hour: rate,
                ..Config::default()
            };
            let data = Data {
                rate,
                ..Data::default()
            };
            for stored in 0..43200 {
                let added = config.quote(stored, false).unwrap();
                assert!(data.refund(stored + added.seconds) <= data.refund(stored) + added.coins);
            }
        }
    }

    #[test]
    fn a_price_rise_pays_back_what_no_longer_buys_time() {
        let (mut l, _, dir) = fixture("reprice");
        let payer = u128::MAX;
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        e.seen(payer, "Payer");
        let initial = e.balance(payer);
        e.mint_pool("test", KEY, 500, "").unwrap();
        l.data.units.get_mut(&1).unwrap().seconds = 7200;
        e.set_ext(KEY, serde_json::to_value(&l.data).unwrap());
        let config = Config {
            coins_per_hour: 1_000_000,
            ..Config::default()
        };
        let mut l = Loaders::open(config, Some(&mut e));
        l.settle(&mut e, &mut Vec::new());
        // One second is left, worth 277 coins of the 500 paid.
        assert_eq!(l.data.units[&1].seconds, 1);
        assert_eq!(e.balance(payer), initial + 223);
        assert_eq!(e.pool(KEY), 277);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_refused_device_broken_without_a_drop_leaves_nothing_behind() {
        let (mut l, _, dir) = fixture("spare");
        let _sites = SITE_RESETS.lock().unwrap_or_else(|e| e.into_inner());
        let site = Site {
            dimension: "minecraft:overworld".into(),
            pos: [90_000, 70, 90_000],
        };
        l.data.spare.insert(site.clone());
        SITES.lock().unwrap().insert(site.clone());
        assert!(!l.data.forget_broken(&HashSet::new()));
        assert!(l.data.forget_broken(&HashSet::from([site.clone()])));
        assert!(!l.data.sites().contains(&site));
        assert!(!SITES.lock().unwrap().contains(&site));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_deposits_and_detached_seconds_cannot_gain_gold_after_repricing() {
        let (l, _, dir) = fixture("old");
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        let payer = u128::MAX;
        e.seen(payer, "Payer");
        let initial = e.balance(payer);
        let mut saved = serde_json::to_value(&l.data).unwrap();
        saved["units"]["1"]["seconds"] = 7200.into();
        saved["reserve"] = serde_json::json!({(smp_store::uuid_string(payer)):3600});
        saved.as_object_mut().unwrap().remove("rate");
        e.set_ext(KEY, saved);
        let config = Config {
            coins_per_hour: 2000,
            ..Config::default()
        };
        let mut migrated = Loaders::open(config.clone(), Some(&mut e));
        migrated.settle(&mut e, &mut Vec::new());
        assert_eq!(e.balance(payer), initial + 1000);
        assert_eq!(migrated.data.units[&1].seconds, 3600);
        migrated.save(&mut e);
        let mut again = Loaders::open(config, Some(&mut e));
        again.data.detach(1);
        again.settle(&mut e, &mut Vec::new());
        assert_eq!(e.balance(payer), initial + 3000);
        assert_eq!(e.pool(KEY), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn unit(seconds: u64) -> Unit {
        Unit {
            site: Site {
                dimension: "minecraft:overworld".into(),
                pos: [0, 70, 0],
            },
            payer: smp_store::uuid_string(1),
            land: smp_store::uuid_string(1),
            seconds,
            credit: 0,
            shares: BTreeMap::new(),
            basis: 0,
            single: false,
            running: true,
        }
    }

    #[test]
    fn proportional_billing_charges_ninths_and_never_refunds_partial_second() {
        let cfg = Config::default();
        let ninths = |u: &Unit| (u.seconds, u.credit / 250);
        let mut unit = unit(1);
        // 0/9 uncovered is free standby.
        assert!(!unit.bill(cfg.charge(false, 0), &cfg));
        assert_eq!(ninths(&unit), (1, 0));

        // 3/9 uncovered makes 1 paid second last 3 full ticks, debiting the whole second up front.
        assert!(unit.bill(cfg.charge(false, 3), &cfg));
        assert_eq!(ninths(&unit), (0, 6));
        assert!(unit.has_time());
        // A withdrawal after the first tick must refund 0 coins (strict floor on whole seconds).
        let mut data = Data {
            rate: 3600,
            ..Data::default()
        };
        data.units.insert(1, unit.clone());
        assert_eq!(data.refund(data.units[&1].seconds), 0);
        data.withdraw(1);
        assert!(data.refunds.is_empty());
        assert_eq!(data.units[&1].credit, 0);

        // Continuing to run exhausts the remaining 6/9 across 2 more ticks.
        assert!(unit.bill(cfg.charge(false, 3), &cfg));
        assert_eq!(ninths(&unit), (0, 3));
        assert!(unit.bill(cfg.charge(false, 3), &cfg));
        assert_eq!(ninths(&unit), (0, 0));
        assert!(!unit.has_time());

        // 6/9 uncovered makes 2 paid seconds last exactly 3 ticks (18 ninths / 6).
        unit.seconds = 2;
        for left in [(1, 3), (0, 6), (0, 0)] {
            assert!(unit.bill(cfg.charge(false, 6), &cfg));
            assert_eq!(ninths(&unit), left);
        }
        assert!(!unit.has_time());

        // 9/9 uncovered still consumes 1 full second per tick.
        unit.seconds = 2;
        assert!(unit.bill(cfg.charge(false, 9), &cfg));
        assert_eq!(ninths(&unit), (1, 0));
    }

    #[test]
    fn an_hour_costs_250_at_3x3_and_100_at_1x1_whatever_the_order() {
        let cfg = Config::default();
        let data = Data {
            rate: 250,
            ..Data::default()
        };
        let mut unit = unit(12 * 3600);
        let coins = |u: &Unit| data.refund(u.seconds);
        assert_eq!(coins(&unit), 3000);
        for (single, chunks, left) in [(false, 9, 2750), (true, 1, 2650), (false, 9, 2400)] {
            unit.single = single;
            for _ in 0..3600 {
                unit.bill(cfg.charge(single, chunks), &cfg);
            }
            assert_eq!(coins(&unit), left);
        }
    }

    #[test]
    fn a_second_costs_what_ran_in_it_whenever_the_size_is_switched() {
        let cfg = Config::default();
        let site = unit(1).site;
        // Which chunks an observation finds running for the loader alone.
        let seen = |running: &[usize]| Observation {
            block_present: Some(true),
            independent: std::array::from_fn(|i| running.contains(&i).then_some(false)),
        };
        let all: Vec<usize> = (0..9).collect();
        let mut lease = Lease::default();
        let mut second = |held, wanted: bool, running: &[usize]| {
            let mut covered = HashSet::new();
            let cost = lease.settle(&site, held, &seen(running), &mut covered, &cfg);
            if let Some(held) = held {
                lease.resize(held, wanted);
            }
            cost
        };
        // A paid second is 2250 parts, one at 1×1 costs 900 of them.
        // A new loader is free until its chunk runs.
        assert_eq!(second(None, true, &[]), 0);
        assert_eq!(second(Some(true), true, &[]), 0);
        assert_eq!(second(Some(true), true, &[CENTER]), 900);
        // It grows: the old size is charged, then what already runs, then all.
        assert_eq!(second(Some(true), false, &[CENTER]), 900);
        assert_eq!(second(Some(false), false, &[CENTER]), 900);
        assert_eq!(second(Some(false), false, &[CENTER, 0, 1]), 1400);
        assert_eq!(second(Some(false), false, &all), 2250);
        // Clicking there and back within a second changes nothing.
        assert_eq!(second(Some(false), false, &all), 2250);
        // A click each second: every second costs what its ticket kept running.
        for _ in 0..3 {
            assert_eq!(second(Some(false), true, &all), 2250);
            assert_eq!(second(Some(true), false, &all), 900);
        }
        // A loader that isn't growing pays nothing while a chunk is missing.
        assert_eq!(second(Some(false), false, &all), 2250);
        assert_eq!(second(Some(false), false, &all[..8]), 0);
    }

    #[test]
    fn a_1x1_deposit_buys_two_hours_for_200_and_keeps_the_12_hour_limit() {
        let cfg = Config::default();
        let two = cfg.quote(0, true).unwrap();
        assert_eq!((two.coins, cfg.lasts(two.seconds, true)), (200, 7200));
        let mut stored = 0;
        let mut coins = 0;
        while let Some(d) = cfg.quote(stored, true) {
            stored += d.seconds;
            coins += d.coins;
        }
        // Both sizes hold the same coins, so a full loader stays full.
        assert_eq!((coins, cfg.lasts(stored, true)), (3000, 30 * 3600));
        assert_eq!((stored, cfg.quote(stored, false)), (cfg.capacity(), None));
        assert_eq!((cfg.full_hours(true), cfg.full_hours(false)), (30, 12));
        assert_eq!(cfg.quote(cfg.capacity(), true), None);
        // A server that sells hours below the 1×1 price charges both the same.
        let cheap = Config {
            coins_per_hour: 50,
            ..Config::default()
        };
        assert_eq!(cheap.quote(0, true), cheap.quote(0, false));
    }

    #[test]
    fn a_1x1_loader_needs_and_bills_only_its_own_chunk() {
        let (mut l, _, dir) = fixture("single");
        smp_store::write_json(
            &dir.join("claims.json"),
            &serde_json::json!({
                "chunks":{"minecraft:overworld -1 0":smp_store::uuid_string(2),
                          "minecraft:overworld 0 1":smp_store::uuid_string(3)},
                "trust":{(smp_store::uuid_string(2)):[smp_store::uuid_string(u128::MAX)]}
            }),
        )
        .unwrap();
        let claims = Claims::open(&dir, Default::default()).unwrap();
        let unit = l.data.units.get_mut(&1).unwrap();
        assert!(!unit.valid(&claims));
        unit.single = true;
        assert!(unit.valid(&claims));
        let operation = unit.operation(1);
        l.tickets.get_mut(&1).unwrap().1 = operation;
        let mut host = FakeHost::new();
        let mut game = Game::new(&mut host);
        let mut independent = [None; 9];
        independent[CENTER] = Some(false);
        // 0.4 of a paid second each time: two paid seconds last five.
        for left in [1, 1, 0, 0, 0] {
            assert!(l.data.units[&1].running);
            l.observations.insert(
                1,
                Observation {
                    block_present: Some(true),
                    independent,
                },
            );
            l.step(&mut game, Some(&claims), &mut Vec::new());
            assert_eq!(l.data.units[&1].seconds, left);
        }
        assert!(!l.data.units[&1].running && l.tickets.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_size_and_part_of_a_second_survive_a_restart_and_old_saves_are_3x3() {
        let (mut l, _, dir) = fixture("size-reload");
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        let unit = l.data.units.get_mut(&1).unwrap();
        unit.seconds = 3600;
        unit.credit = 700;
        unit.single = true;
        l.dirty = true;
        e.mint_pool("seed", KEY, l.data.outstanding(), "seed")
            .unwrap();
        l.save(&mut e);
        let reloaded = Loaders::open(Config::default(), Some(&mut e));
        let unit = &reloaded.data.units[&1];
        assert_eq!((unit.seconds, unit.credit), (3600, 700));
        assert!(unit.single);

        // A save from before the sizes.
        let mut json = serde_json::to_value(&reloaded.data).unwrap();
        let old = json["units"]["1"].as_object_mut().unwrap();
        old.remove("single").unwrap();
        old.remove("basis");
        e.set_ext(KEY, json);
        let old = Loaders::open(Config::default(), Some(&mut e));
        assert!(!old.data.units[&1].single);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
