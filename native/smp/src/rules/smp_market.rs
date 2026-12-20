// The server market: the server buys and sells vanilla items at the prices
// of `config.json`'s `market`, the economy's way to earn without changing
// survival. `/worth`, `/buy <item> [count]`, the `/sell` menu (items put in
// it are sold when it closes; the glue keeps them: `Counts`), and the `/shop`
// menu (smp_shop) on the same prices. Only plain items (no
// damage, no name or enchantment) are traded, and only by players in survival
// or adventure mode. Items move first, then money, both logged; a sale the
// log refuses gives the items back. Nobody gets rich from it: buying always
// costs more than selling (an item priced otherwise isn't bought), no chain
// of recipes turns bought items into dearer ones (smp_recipes; such an item
// isn't bought either). No daily sale caps. No game types: the glue
// lends the player's items as a `Bag`. Added to the game as
// `game::smp_market`; also a module of this crate, for its tests.

use super::smp_economy::{Economy, MAX_AMOUNT, Out, Player, parse_amount};
use super::smp_market_prices::{
    Book, Dynamic, MIN_FACTOR, MINUTE_MS, OLD_MIN_FACTOR, Point, Quote, Span, arrow, base_mid,
    one_price, to_get, to_pay,
};
use super::smp_store::read_json;
use super::smp_style;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

/// A UTC day, in milliseconds.
const DAY_MS: i64 = 86_400_000;

/// A UTC hour, in milliseconds.
const HOUR_MS: i64 = 3_600_000;

/// Optional anti-abuse market sale limits and spike warnings (`config.json`'s `market.guard`).
/// Leaves legacy `daily_sell_coins` / `daily_sell_items` ignored for backward compatibility.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Guard {
    /// Max plain items a player may sell per UTC day, keyed by full item id (`minecraft:diamond`).
    pub daily_items: BTreeMap<String, u32>,
    /// Minimum played hours required before selling an item listed in `daily_items`.
    pub new_player_hours: u64,
    /// Log a warning and `market_spike` audit entry when a player's hourly market sale earnings
    /// exceed this many coins (0 disables).
    pub warn_coins_per_hour: i64,
}

/// What the server pays for one item (`sell`) and asks for one (`buy`); 0
/// closes that side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Price {
    pub buy: i64,
    pub sell: i64,
}

/// `config.json`'s `market`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// By item id, `minecraft:diamond`. Items that stack to 64.
    pub items: BTreeMap<String, Price>,
    /// Prices that move with supply and demand (smp_market_prices); the
    /// item prices above are then the base ones.
    pub dynamic: Dynamic,
    /// Per-item daily caps, new-player cooldown, and hourly sell-spike alerts.
    pub guard: Guard,
    #[serde(default)]
    pub orders: super::smp_orderbook::Config,
}

/// The default prices: (item, buy, sell). Farm, mine and mob produce the
/// market buys cheaply; blocks, food and tools it only sells.
pub const PRICES: &[(&str, i64, i64)] = &[
    // Farming.
    ("wheat", 3, 1),
    ("wheat_seeds", 2, 0),
    ("carrot", 3, 1),
    ("potato", 3, 1),
    ("beetroot", 3, 1),
    ("sugar_cane", 3, 1),
    ("pumpkin", 8, 3),
    ("melon_slice", 2, 1),
    ("cactus", 3, 1),
    ("bone_meal", 3, 0),
    // Mining.
    ("coal", 8, 2),
    ("copper_ingot", 6, 2),
    ("iron_ingot", 30, 8),
    ("gold_ingot", 40, 10),
    ("redstone", 4, 1),
    ("lapis_lazuli", 8, 2),
    ("quartz", 8, 2),
    ("emerald", 80, 20),
    ("diamond", 400, 100),
    // Wood.
    ("oak_log", 4, 1),
    ("spruce_log", 4, 1),
    ("birch_log", 4, 1),
    ("jungle_log", 4, 1),
    ("acacia_log", 4, 1),
    ("dark_oak_log", 4, 1),
    ("mangrove_log", 4, 1),
    ("cherry_log", 4, 1),
    // Mob drops.
    ("rotten_flesh", 0, 1),
    ("bone", 3, 1),
    ("string", 3, 1),
    ("gunpowder", 8, 2),
    ("spider_eye", 4, 1),
    ("slime_ball", 10, 2),
    ("blaze_rod", 30, 8),
    ("leather", 6, 2),
    ("feather", 2, 1),
    // Building.
    ("cobblestone", 1, 0),
    ("stone", 2, 0),
    ("dirt", 1, 0),
    ("sand", 2, 0),
    ("gravel", 2, 0),
    ("glass", 3, 0),
    ("bricks", 4, 0),
    ("stone_bricks", 3, 0),
    // Food.
    ("bread", 5, 0),
    ("cooked_beef", 6, 0),
    ("cooked_porkchop", 6, 0),
    ("cooked_chicken", 5, 0),
    ("baked_potato", 4, 0),
    ("apple", 4, 0),
    ("golden_carrot", 40, 0),
    // Tools.
    ("torch", 1, 0),
    ("ladder", 2, 0),
    ("crafting_table", 4, 0),
    ("chest", 6, 0),
    ("furnace", 6, 0),
];

impl Default for Config {
    /// `PRICES` (one price where the market trades both ways).
    fn default() -> Self {
        Self {
            enabled: true,
            items: PRICES
                .iter()
                .map(|(id, buy, sell)| {
                    let one = one_price(*buy, *sell);
                    (
                        format!("minecraft:{id}"),
                        Price {
                            buy: if *buy > 0 { one } else { 0 },
                            sell: if *sell > 0 { one } else { 0 },
                        },
                    )
                })
                .collect(),
            dynamic: Dynamic::default(),
            guard: Guard::default(),
            orders: Default::default(),
        }
    }
}

/// The default prices of SMP 0.1 to 0.11: a config that still holds
/// exactly these (never edited) gets today's defaults (`migrate`).
const OLD_PRICES: [(&str, i64, i64); 18] = [
    ("wheat", 0, 1),
    ("carrot", 0, 1),
    ("potato", 0, 1),
    ("sugar_cane", 0, 1),
    ("pumpkin", 0, 3),
    ("melon_slice", 0, 1),
    ("cactus", 0, 1),
    ("oak_log", 4, 1),
    ("coal", 8, 2),
    ("iron_ingot", 30, 8),
    ("gold_ingot", 40, 10),
    ("redstone", 4, 1),
    ("lapis_lazuli", 8, 2),
    ("emerald", 80, 20),
    ("diamond", 400, 100),
    ("bread", 5, 0),
    ("cooked_beef", 6, 0),
    ("torch", 1, 0),
];

/// A config whose prices, or price floor, are still the old defaults,
/// untouched: today's defaults instead. Whether it changed (the file is
/// written again).
pub fn migrate(config: &mut Config) -> bool {
    // 0.33 dropped the daily sale caps: the floor (60% of the base before)
    // goes down to 20%, so selling without end pays less and less.
    let floor = (config.dynamic.min_factor - OLD_MIN_FACTOR).abs() < 1e-9;
    if floor {
        config.dynamic.min_factor = MIN_FACTOR;
    }
    migrate_prices(config) || floor
}

fn migrate_prices(config: &mut Config) -> bool {
    let old: BTreeMap<String, Price> = OLD_PRICES
        .iter()
        .map(|(id, buy, sell)| {
            (
                format!("minecraft:{id}"),
                Price {
                    buy: *buy,
                    sell: *sell,
                },
            )
        })
        .collect();
    if config.items != old {
        return false;
    }
    config.items = Config::default().items;
    true
}

/// A config's prices made safe: an amount out of range closes that side; an
/// item traded both ways gets one price; an item a chain of recipes makes
/// for less than it sells for is no longer bought. What changed, to log.
pub fn validate(config: &mut Config, recipes: &[super::smp_recipes::Recipe]) -> Vec<String> {
    let mut closed = Vec::new();
    config.dynamic.validate();
    for (id, p) in config.items.iter_mut() {
        if !valid_id(id) {
            closed.push(format!("{id}: not an item id; left out"));
            *p = Price::default();
            continue;
        }
        p.buy = p.buy.clamp(0, MAX_AMOUNT);
        p.sell = p.sell.clamp(0, MAX_AMOUNT);
    }
    // One price an item: where both sides are open they are the same
    // (before 0.29 the market bought for less than it sold).
    for (id, p) in config.items.iter_mut() {
        if p.buy > 0 && p.sell > 0 && p.buy != p.sell {
            let one = one_price(p.buy, p.sell);
            closed.push(format!(
                "{id}: one price now, {one} (it bought for {} and sold for {})",
                p.sell, p.buy
            ));
            p.buy = one;
            p.sell = one;
        }
    }
    // Chains of recipes at the base prices. Items made of one another share
    // one factor (`families`), so their prices keep these ratios as they
    // move: no chain can open later.
    closed.extend(close_loops(&mut config.items, recipes));
    config.items.retain(|_, p| p.buy > 0 || p.sell > 0);
    closed
}

/// Closes the sell side of every item in `items` that `recipes` make for
/// less than its sell price. Returns one log line per closed item.
fn close_loops(
    items: &mut BTreeMap<String, Price>,
    recipes: &[super::smp_recipes::Recipe],
) -> Vec<String> {
    let mut closed = Vec::new();
    let loops = super::smp_recipes::loops(items, recipes);
    for l in loops {
        closed.push(format!(
            "{}: crafted from the market's items for {:.2}, sells for {}; the market won't buy it",
            l.item, l.cost, l.sell
        ));
        if let Some(p) = items.get_mut(&l.item) {
            p.sell = 0;
        }
    }
    closed
}

/// A price of one, for players: whole coins from 10 up, else to the
/// hundredth (`1.94 coins`).
pub fn each_money(economy: &Economy, each: f64) -> String {
    if each >= 10.0 || (each - each.round()).abs() < 0.005 {
        economy.money(each.round() as i64)
    } else {
        format!("{each:.2} {}", economy.config.currency)
    }
}

/// `minecraft:iron_ingot`: lowercase letters, digits, `_`, `.`, `-`, `/`
/// and one `:`, as a command line may carry it.
pub fn valid_id(id: &str) -> bool {
    let mut parts = id.split(':');
    let (Some(ns), Some(path), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let ok = |s: &str, extra: &str| {
        !s.is_empty()
            && s.chars().all(|c| {
                c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || "_.-".contains(c)
                    || extra.contains(c)
            })
    };
    ok(ns, "") && ok(path, "/")
}

/// One item's simulated sale inside a `/sell` box preview.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewLine {
    pub id: String,
    pub sold: u32,
    pub total: u32,
    pub pay: i64,
    /// True when the effective unit payout is below 25% of the item's base sell price.
    pub low_price: bool,
}

/// Read-only simulation of `Market::sell_box` for the `/sell` menu's live payout preview.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoxPreview {
    pub total: i64,
    pub lines: Vec<PreviewLine>,
}

/// The acting player's items, lent by the game for one command.
pub trait Bag {
    fn stackable(&self, _item: &str) -> bool {
        false
    }
    /// The main hand: item id, count, plain.
    fn held(&self) -> Option<(String, u32, bool)>;
    /// Every plain item carried, with how many.
    fn carried(&self) -> Vec<(String, u32)>;
    fn count(&mut self, item: &str) -> u32;
    /// Takes up to `count`; what it took.
    fn take(&mut self, item: &str, count: u32) -> u32;
    /// How many more fit.
    fn room(&mut self, item: &str) -> u32;
    /// Gives up to `count` where they fit; what it gave.
    fn give(&mut self, item: &str, count: u32) -> u32;
}

/// The plain items put in the `/sell` menu, by id: a `Bag` with nothing in
/// hand and room for anything given back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counts(pub BTreeMap<String, u32>);

impl Bag for Counts {
    fn held(&self) -> Option<(String, u32, bool)> {
        None
    }
    fn carried(&self) -> Vec<(String, u32)> {
        self.0
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(id, n)| (id.clone(), *n))
            .collect()
    }
    fn count(&mut self, item: &str) -> u32 {
        self.0.get(item).copied().unwrap_or(0)
    }
    fn take(&mut self, item: &str, count: u32) -> u32 {
        let Some(have) = self.0.get_mut(item) else {
            return 0;
        };
        let n = (*have).min(count);
        *have -= n;
        n
    }
    fn room(&mut self, _item: &str) -> u32 {
        u32::MAX
    }
    fn give(&mut self, item: &str, count: u32) -> u32 {
        let have = self.0.entry(item.to_owned()).or_default();
        *have = have.saturating_add(count);
        count
    }
}

/// `diamond` or `minecraft:diamond` as `minecraft:diamond`.
pub fn item_id(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    if name.contains(':') {
        name
    } else {
        format!("minecraft:{name}")
    }
}

/// `minecraft:iron_ingot` as `iron ingot`.
pub fn item_name(id: &str) -> String {
    id.strip_prefix("minecraft:")
        .unwrap_or(id)
        .replace('_', " ")
}

pub struct Market {
    /// One short-lived, single-use order preview per connected player.
    pub(crate) pending_orders: BTreeMap<u128, super::smp_orderbook::Confirmation>,
    pub config: Config,
    /// The SMP data directory; None in tests that keep nothing.
    dir: Option<PathBuf>,
    /// The moving prices and their history (`market_prices.json`, written
    /// by the glue off the tick thread: `book_to_write`).
    pub book: Book,
    book_written: i64,
    book_dirty: bool,
    /// For the server log (the glue takes them).
    pub warnings: Vec<String>,
    /// Each item made of or into others: those others (`families`).
    pub(crate) family: BTreeMap<String, Vec<String>>,
}

/// The market's items made of one another, in groups of two or more: they
/// share one moving factor. Linked by every active conversion out of a
/// single kind of ingredient (`recipes`): compression pairs, smelting,
/// stonecutting and single-material crafts (a minecart out of iron ingots,
/// a copper door out of copper). Connectivity is built over the full
/// single-input recipe graph first so two priced items connected only via an
/// unpriced intermediate (e.g. brick -> bricks -> brick_slab) still link,
/// then each connected component is filtered down to priced items. Recipes
/// out of several kinds (a diamond pickaxe) do not link: the market's own
/// `validate` still closes any sell side they would make profitable at base
/// prices, and linking through them would merge most of the price list into
/// one factor through sticks and planks.
pub fn families(
    items: &BTreeMap<String, Price>,
    recipes: &[super::smp_recipes::Recipe],
) -> Vec<Vec<String>> {
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    fn intern<'a>(
        id: &'a str,
        ids: &mut BTreeMap<&'a str, usize>,
        parent: &mut Vec<usize>,
    ) -> usize {
        if let Some(&idx) = ids.get(id) {
            idx
        } else {
            let idx = parent.len();
            ids.insert(id, idx);
            parent.push(idx);
            idx
        }
    }
    let mut ids: BTreeMap<&str, usize> = BTreeMap::new();
    let mut parent: Vec<usize> = Vec::new();
    for id in items.keys() {
        intern(id.as_str(), &mut ids, &mut parent);
    }
    for r in recipes {
        if r.count == 0 || r.inputs.len() != 1 {
            continue;
        }
        let a = intern(r.result.as_str(), &mut ids, &mut parent);
        for c in &r.inputs[0].0 {
            let b = intern(c.as_str(), &mut ids, &mut parent);
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            if ra != rb {
                parent[ra.max(rb)] = ra.min(rb);
            }
        }
    }
    let mut out: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for id in items.keys() {
        let root = find(&mut parent, ids[id.as_str()]);
        out.entry(root).or_default().push(id.clone());
    }
    out.into_values().filter(|f| f.len() > 1).collect()
}

/// How often the prices' file is written.
const BOOK_EVERY_MS: i64 = 5 * MINUTE_MS;

impl Market {
    /// The market of `dir` (`world/horizon-smp/`), its config made safe
    /// (`validate`), with what to log.
    pub fn open(
        dir: &std::path::Path,
        mut config: Config,
        recipes: &[super::smp_recipes::Recipe],
    ) -> (Self, Vec<String>) {
        let mids = |c: &Config| -> BTreeMap<String, f64> {
            c.items
                .iter()
                .map(|(id, p)| (id.clone(), base_mid(p.buy, p.sell)))
                .collect()
        };
        let before = mids(&config);
        let mut problems: Vec<String> = validate(&mut config, recipes)
            .into_iter()
            .map(|l| format!("market: {l}"))
            .collect();
        let mut book: Book = read_json(&dir.join("market_prices.json")).unwrap_or_else(|e| {
            problems.push(format!("{e}: prices start again from their base"));
            Book::default()
        });
        let rebased = book.settle(&before, &mids(&config));
        if !rebased.is_empty() {
            problems.push(format!(
                "market: the price history of {} items scaled to their one price",
                rebased.len()
            ));
        }
        let mut market = Self {
            config,
            dir: Some(dir.to_owned()),
            book,
            book_written: 0,
            book_dirty: !rebased.is_empty(),
            warnings: Vec::new(),
            family: BTreeMap::new(),
            pending_orders: BTreeMap::new(),
        };
        market.link(recipes);
        (market, problems)
    }

    /// Re-runs the recipe-graph guards against a newly loaded recipe set
    /// (for example after `/reload`): closes any sell side that a new or
    /// changed recipe makes profitable, and re-links conversion families on
    /// their lowest factor (never raising a price).
    pub fn apply_recipes(&mut self, recipes: &[super::smp_recipes::Recipe]) -> Vec<String> {
        let problems: Vec<String> = close_loops(&mut self.config.items, recipes)
            .into_iter()
            .map(|l| format!("market: {l}"))
            .collect();
        self.config.items.retain(|_, p| p.buy > 0 || p.sell > 0);
        self.link(recipes);
        if !problems.is_empty() || !self.family.is_empty() {
            self.book_dirty = true;
        }
        problems
    }

    /// A market that keeps nothing on disk, its config as given (tests).
    #[cfg(test)]
    pub fn new(config: Config, recipes: &[super::smp_recipes::Recipe]) -> Self {
        let mut m = Self {
            config,
            dir: None,
            book: Book::default(),
            book_written: 0,
            book_dirty: false,
            warnings: Vec::new(),
            family: BTreeMap::new(),
            pending_orders: BTreeMap::new(),
        };
        m.link(recipes);
        m
    }

    /// The families of the config's items, their factors made one.
    fn link(&mut self, recipes: &[super::smp_recipes::Recipe]) {
        let groups = families(&self.config.items, recipes);
        self.book.link(&groups);
        self.family = groups
            .iter()
            .flat_map(|f| {
                f.iter()
                    .map(move |id| (id.clone(), f.iter().filter(|o| *o != id).cloned().collect()))
            })
            .collect();
    }

    /// How far one `id` moves the log of its factor: in a family, by value
    /// (a block of 9 moves it as 9 ingots do), so crafting can't beat it,
    /// from its cheapest member's depth (so that every member, not only
    /// the cheapest, reaches the floor within `MAX_DEPTH` items a 1%).
    pub(crate) fn unit_move(&self, id: &str) -> f64 {
        let d = &self.config.dynamic;
        let mid = |id: &str| {
            let b = self.base(id);
            base_mid(b.buy, b.sell)
        };
        match self.family.get(id).and_then(|f| {
            f.iter()
                .chain([&id.to_owned()])
                .min_by(|a, b| mid(a).total_cmp(&mid(b)).then_with(|| a.cmp(b)))
                .cloned()
        }) {
            Some(first) if mid(&first) > 0.0 => {
                Book::unit_move(d, &first, mid(&first)) / mid(&first) * mid(id)
            }
            _ => Book::unit_move(d, id, mid(id)),
        }
    }

    /// What `n` of `id` are worth now, bought (`buy`) or sold, in whole
    /// coins: along the price as the trade moves it (fixed prices: n times
    /// the price); and how many of them go — all of a buy, and of a sell
    /// only the fewest paying the whole batch's payout (the rest stay
    /// with the seller, see `Book::fill`).
    pub fn value(&self, id: &str, n: u32, buy: bool) -> (i64, u32) {
        self.value_on(&self.book, id, n, buy)
    }

    pub(crate) fn value_on(&self, book: &Book, id: &str, n: u32, buy: bool) -> (i64, u32) {
        let b = self.base(id);
        let mid = base_mid(b.buy, b.sell);
        if !self.config.dynamic.enabled {
            return ((mid as i64).saturating_mul(i64::from(n)), n);
        }
        let (v, _, done) = book.fill(&self.config.dynamic, id, mid, self.unit_move(id), n, buy);
        (if buy { to_pay(v) } else { to_get(v) }, done)
    }

    /// The price of one `id` now (its mid), for display.
    pub fn each(&self, id: &str) -> f64 {
        self.spot(id).map_or(0.0, |q| q.mid)
    }

    /// The price of `id` now (nothing on either side when it isn't
    /// traded): the base one moved by supply and demand.
    pub fn price(&self, id: &str) -> Price {
        let base = self.base(id);
        if !self.config.dynamic.enabled {
            return base;
        }
        let q = self.book.quote(
            &self.config.dynamic,
            id,
            base_mid(base.buy, base.sell),
            self.unit_move(id),
        );
        Price {
            buy: if base.buy > 0 { q.buy } else { 0 },
            sell: if base.sell > 0 { q.sell } else { 0 },
        }
    }

    /// The config's price of `id`, before supply and demand.
    pub fn base(&self, id: &str) -> Price {
        self.config.items.get(id).copied().unwrap_or_default()
    }

    /// What the market asks and pays for one `id` now, and the mid; None
    /// when it isn't traded. For the charts.
    pub fn spot(&self, id: &str) -> Option<Quote> {
        let b = self.config.items.get(id)?;
        Some(if self.config.dynamic.enabled {
            self.book.quote(
                &self.config.dynamic,
                id,
                base_mid(b.buy, b.sell),
                self.unit_move(id),
            )
        } else {
            Quote {
                mid: base_mid(b.buy, b.sell),
                buy: b.buy,
                sell: b.sell,
            }
        })
    }

    /// Items of `id` traded (both sides) in the last `hours`.
    pub fn volume(&self, id: &str, now: i64, hours: u32) -> u64 {
        self.book.volume(id, now, hours)
    }

    pub fn history(&self, id: &str, span: Span) -> &[Point] {
        self.book.history(id, span)
    }

    /// The change of `id`'s mid over the last `minutes`, in percent.
    pub fn change(&self, id: &str, now: i64, minutes: u32) -> Option<f64> {
        let mid = self.spot(id)?.mid;
        self.book.change(id, now, minutes, mid)
    }

    /// The minute timer, called once a second: whether prices moved.
    pub fn tick(&mut self, now: i64) -> bool {
        if !self.config.enabled || !self.config.dynamic.enabled {
            return false;
        }
        let mids: BTreeMap<String, f64> = self
            .config
            .items
            .iter()
            .map(|(id, p)| (id.clone(), base_mid(p.buy, p.sell)))
            .collect();
        let moved = self.book.tick(&self.config.dynamic, &mids, now);
        self.book_dirty |= moved;
        moved
    }

    /// The prices' history to write, every 5 minutes when it changed (and
    /// always with `force`): its path and a copy, for a thread to write.
    pub fn book_to_write(&mut self, now: i64, force: bool) -> Option<(PathBuf, Book)> {
        if !self.book_dirty || (!force && now - self.book_written < BOOK_EVERY_MS) {
            return None;
        }
        let path = self.dir.as_ref()?.join("market_prices.json");
        self.book_dirty = false;
        self.book_written = now;
        Some((path, self.book.clone()))
    }

    /// The day's movers and news, once per UTC day (at its first minute):
    /// None until then.
    pub fn summary_due(&mut self, now: i64) -> Option<Vec<String>> {
        let day = now.div_euclid(DAY_MS);
        if !self.config.dynamic.enabled || self.book.summary_day == day {
            return None;
        }
        let first = self.book.summary_day == 0;
        self.book.summary_day = day;
        self.book_dirty = true;
        if first {
            return None;
        }
        let items: Vec<(String, String, f64)> = self
            .config
            .items
            .keys()
            .filter_map(|id| Some((id.clone(), title_name(id), self.spot(id)?.mid)))
            .collect();
        let lines = self.book.summary(&self.config.dynamic, &items, now);
        self.book.last_summary.clone_from(&lines);
        Some(lines)
    }

    /// One line on an item's move: `▲ 2.4% 1h, ▼ 0.3% 24h`.
    pub fn changes_line(&self, id: &str, now: i64) -> String {
        let c = |m| {
            self.change(id, now, m)
                .map_or_else(|| "–".to_owned(), arrow)
        };
        format!("{} 1h, {} 24h", c(60), c(24 * 60))
    }

    /// A copy of what `web/market.json` is made of, for a thread to build
    /// and write it (the tick only copies).
    pub fn web_view(&self) -> WebView {
        WebView {
            config: self.config.clone(),
            book: self.book.clone(),
            deltas: self
                .config
                .items
                .keys()
                .map(|id| (id.clone(), self.unit_move(id)))
                .collect(),
        }
    }

    /// Runs `/worth` or `/buy`; None for another command (`/sell` is a menu,
    /// the glue's). `trades` is false for a player in creative or spectator
    /// mode.
    pub fn command(
        &mut self,
        economy: &mut Economy,
        me: &Player,
        trades: bool,
        bag: &mut dyn Bag,
        line: &str,
    ) -> Option<Vec<Out>> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let (&name, args) = words.split_first()?;
        if !matches!(name, "worth" | "buy") {
            return None;
        }
        if !self.config.enabled {
            return Some(vec![Out::Error("The market is closed.".into())]);
        }
        if name == "worth" {
            return Some(self.worth(economy, me, bag, args));
        }
        if matches!(args, [] | ["help"]) {
            return Some(smp_style::help(
                "Buy from Market",
                &[("/buy <item> [count]", "Buy plain items from the market.")],
                Some("Example: /buy diamond 16"),
            ));
        }
        if !trades {
            return Some(vec![Out::Error(
                "The market trades only with players in survival or adventure mode.".into(),
            )]);
        }
        Some(self.buy(economy, me, bag, args))
    }

    fn worth(&self, economy: &Economy, me: &Player, bag: &mut dyn Bag, args: &[&str]) -> Vec<Out> {
        if matches!(args, ["help"]) {
            return smp_style::help(
                "Worth",
                &[
                    ("/worth", "Check the price of the item in your hand."),
                    ("/worth <item>", "Check an item's buy and sell price."),
                ],
                None,
            );
        }
        let id = match args {
            [] => match bag.held() {
                Some((id, ..)) => id,
                None => {
                    return vec![Out::Error(
                        "Hold an item, or name one: /worth <item>".into(),
                    )];
                }
            },
            [item] => item_id(item),
            _ => {
                return smp_style::help(
                    "Worth",
                    &[
                        ("/worth", "Check the price of the item in your hand."),
                        ("/worth <item>", "Check an item's buy and sell price."),
                    ],
                    None,
                );
            }
        };
        let base = self.base(&id);
        let name = item_name(&id);
        if base.buy <= 0 && base.sell <= 0 {
            return vec![smp_style::info(format!("The market doesn't trade {name}."))];
        }
        let mut out = vec![smp_style::subject(title_name(&id))];
        for (line, color) in self.price_lines(Some(economy), &id, me.uuid, economy.now) {
            if let Some((label, rest)) = line.split_once(": ") {
                let (val, detail) = match rest.find(" (") {
                    Some(idx) => (&rest[..idx], Some(rest[idx..].to_owned())),
                    None => (rest, None),
                };
                out.push(smp_style::kv(label, val, color, detail));
            } else {
                out.push(Out::Styled(line, color));
            }
        }
        if self.config.dynamic.enabled {
            out.push(smp_style::kv(
                "Trend",
                self.changes_line(&id, economy.now),
                smp_style::GRAY,
                Some(format!(" · {} traded", self.volume(&id, economy.now, 24))),
            ));
        }
        out
    }

    /// Read-only simulation of `sell_box` without playtime or daily-limit guards: computes the exact
    /// curve-integrated payout across a multi-item / shared-family batch without mutating market prices.
    pub fn preview_box(&self, items: &Counts) -> BoxPreview {
        self.preview_box_guarded(items, None, 0, i64::MAX)
    }

    /// Read-only simulation of `sell_box` for `uuid` at `now` (ms) with `played` seconds, matching
    /// `sell_box`'s exact curve-integrated payout and guard limits without mutating market prices.
    pub fn preview_box_for(&self, items: &Counts, uuid: u128, now: i64, played: i64) -> BoxPreview {
        self.preview_box_guarded(items, Some(uuid), now, played)
    }

    fn preview_box_guarded(
        &self,
        items: &Counts,
        who: Option<u128>,
        now: i64,
        played: i64,
    ) -> BoxPreview {
        let wanted: Vec<(String, u32)> = items
            .carried()
            .into_iter()
            .filter(|(id, _)| self.base(id).sell > 0)
            .collect();
        if wanted.is_empty() {
            return BoxPreview::default();
        }
        // Lightweight scratch book holding only the current factors of the involved items and their families.
        let mut scratch = Book::default();
        if self.config.dynamic.enabled {
            for (id, _) in &wanted {
                if let Some(t) = self.book.items.get(id) {
                    scratch.items.entry(id.clone()).or_default().factor = t.factor;
                }
                if let Some(fam) = self.family.get(id) {
                    for other in fam {
                        if let Some(t) = self.book.items.get(other) {
                            scratch.items.entry(other.clone()).or_default().factor = t.factor;
                        }
                    }
                }
            }
        }
        let who_str = who.map(super::smp_store::uuid_string);
        let day = now.div_euclid(DAY_MS);
        let mut total = 0i64;
        let mut lines = Vec::new();
        for (id, carried) in wanted {
            let base = self.base(&id);
            let mid = base_mid(base.buy, base.sell);
            let delta = self.unit_move(&id);
            let each = if self.config.dynamic.enabled {
                scratch.quote(&self.config.dynamic, &id, mid, delta).mid
            } else {
                mid
            }
            .max(0.01);
            let cap = (MAX_AMOUNT as f64 / each).min(f64::from(u32::MAX)) as u32;
            let mut limited = carried.min(cap);
            if let (Some(who_s), Some(&daily_cap)) =
                (&who_str, self.config.guard.daily_items.get(&id))
            {
                let min_secs = i64::try_from(self.config.guard.new_player_hours)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(3600);
                if min_secs > 0 && played < min_secs {
                    continue;
                }
                let sold_today = self
                    .book
                    .guard_daily
                    .get(who_s)
                    .filter(|(d, _)| *d == day)
                    .and_then(|(_, items)| items.get(&id).copied())
                    .unwrap_or(0);
                let left_today = daily_cap.saturating_sub(sold_today);
                if left_today == 0 {
                    continue;
                }
                limited = limited.min(left_today);
            }
            if limited == 0 {
                continue;
            }
            let (pay, done) = if !self.config.dynamic.enabled {
                ((mid as i64).saturating_mul(i64::from(limited)), limited)
            } else {
                let (v, _, done) =
                    scratch.fill(&self.config.dynamic, &id, mid, delta, limited, false);
                (to_get(v), done)
            };
            if done == 0 || pay <= 0 {
                continue;
            }
            if self.config.dynamic.enabled {
                let family = self.family.get(&id).cloned().unwrap_or_default();
                scratch.trade(&self.config.dynamic, &id, &family, mid, delta, done, false);
            }
            total = total.saturating_add(pay);
            let eff_each = pay as f64 / f64::from(done);
            let low_price = base.sell > 0 && eff_each < (base.sell as f64) * 0.25;
            lines.push(PreviewLine {
                id,
                sold: done,
                total: carried,
                pay,
                low_price,
            });
        }
        BoxPreview { total, lines }
    }

    /// Sells the plain items put in the `/sell` menu, all the market buys of
    /// them: what it doesn't buy or keeps back stays in `items`, for the
    /// glue to give back. Nothing at all for an empty menu.
    pub fn sell_box(
        &mut self,
        economy: &mut Economy,
        me: &Player,
        items: &mut Counts,
        now: i64,
        played: i64,
    ) -> Vec<Out> {
        let left = items.carried();
        if left.is_empty() {
            return Vec::new();
        }
        if !self.config.orders.enabled && left.iter().all(|(id, _)| self.base(id).sell <= 0) {
            return vec![Out::Error("The market buys none of these.".into())];
        }
        self.sell_guarded(economy, me, items, &["all"], now, played)
    }

    /// Sells what `args` names (`all`, `<item> [n]`), for the menus, without
    /// playtime limits.
    pub fn sell(
        &mut self,
        economy: &mut Economy,
        me: &Player,
        bag: &mut dyn Bag,
        args: &[&str],
    ) -> Vec<Out> {
        let now = economy.now;
        self.sell_guarded(economy, me, bag, args, now, i64::MAX)
    }

    /// Sells what `args` names, enforcing `config.guard` using UTC timestamp `now` (ms)
    /// and the player's total `played` time in seconds.
    pub fn sell_guarded(
        &mut self,
        economy: &mut Economy,
        me: &Player,
        bag: &mut dyn Bag,
        args: &[&str],
        now: i64,
        played: i64,
    ) -> Vec<Out> {
        let usage = || vec![Out::Error("Nothing to sell.".into())];
        // What to sell: (item, at most how many).
        let wanted: Vec<(String, u32)> = match args {
            ["all"] => bag
                .carried()
                .into_iter()
                .filter(|(id, _)| self.base(id).sell > 0 || self.config.orders.enabled)
                .collect(),
            [item] => vec![(item_id(item), u32::MAX)],
            [item, n] => match parse_count(n) {
                Some(n) => vec![(item_id(item), n)],
                None => return usage(),
            },
            _ => return usage(),
        };
        if self.config.orders.enabled {
            let mut items = Counts::default();
            for (id, limit) in wanted {
                let qty = bag.count(&id).min(limit);
                items.0.insert(id, qty);
            }
            let sale = self.sale_quote(economy, me.uuid, &items, played, None);
            return self.exchange_sell(economy, me, bag, sale, None);
        }
        if wanted.is_empty() {
            return vec![Out::Error("You carry nothing the market buys.".into())];
        }
        let mut out = Vec::new();
        let mut total = 0i64;
        for (id, at_most) in wanted {
            let name = item_name(&id);
            if self.base(&id).sell <= 0 {
                out.push(Out::Error(format!("The market doesn't buy {name}.")));
                continue;
            }
            let price = self.each(&id).max(0.01);
            // Never more than the account can be paid for at once.
            let cap = (MAX_AMOUNT as f64 / price).min(f64::from(u32::MAX)) as u32;
            let carried = bag.count(&id).min(at_most);
            if carried == 0 {
                out.push(Out::Error(format!("You have no plain {name}.")));
                continue;
            }
            let who = super::smp_store::uuid_string(me.uuid);
            let day = now.div_euclid(DAY_MS);
            let mut limited = carried.min(cap);
            if let Some(&daily_cap) = self.config.guard.daily_items.get(&id) {
                let min_secs = i64::try_from(self.config.guard.new_player_hours)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(3600);
                if min_secs > 0 && played < min_secs {
                    let left_h = ((min_secs - played) + 3599) / 3600;
                    out.push(Out::Error(format!(
                        "Play {left_h} more hour(s) before selling {name} to the market."
                    )));
                    continue;
                }
                let sold_today = self
                    .book
                    .guard_daily
                    .get(&who)
                    .filter(|(d, _)| *d == day)
                    .and_then(|(_, items)| items.get(&id).copied())
                    .unwrap_or(0);
                let left_today = daily_cap.saturating_sub(sold_today);
                if left_today == 0 {
                    out.push(Out::Error(format!(
                        "Daily market limit reached for {name} ({daily_cap}/day)."
                    )));
                    continue;
                }
                limited = limited.min(left_today);
            }
            let taken = bag.take(&id, limited);
            if taken == 0 {
                continue;
            }
            let (pay, done) = self.value(&id, taken, false);
            if done < taken {
                bag.give(&id, taken - done);
                let msg = if done == 0 {
                    format!(
                        "{diff} {name} kept: under a coin in all at this price, so none sell; sell more at once, or when the price recovers.",
                        diff = taken - done
                    )
                } else {
                    format!(
                        "{diff} {name} kept: the market is saturated — they add no whole coin to the payout at this price; sell them when the price recovers.",
                        diff = taken - done
                    )
                };
                out.push(smp_style::warn(msg));
            }
            let taken = done;
            if taken == 0 {
                continue;
            }
            if pay <= 0 {
                bag.give(&id, taken);
                out.push(Out::Error(format!(
                    "{taken} {name} are worth less than a coin now; kept."
                )));
                continue;
            }
            let kind = format!("sell {taken} {id}");
            match economy.adjust(&kind, me.uuid, pay, "") {
                Ok(_) => {
                    self.record_sale(economy, me, &id, taken, pay, now);
                    total = total.saturating_add(pay);
                    let each = each_money(economy, pay as f64 / f64::from(taken));
                    out.push(smp_style::ok(format!(
                        "Sold {taken} {name} at {each} each: {}.",
                        economy.money(pay)
                    )));
                }
                Err(e) => {
                    let back = bag.give(&id, taken);
                    out.push(Out::Error(format!(
                        "The sale failed ({e}); {back} {name} given back."
                    )));
                }
            }
        }
        if total > 0 {
            out.push(smp_style::info(format!(
                "Balance: {}",
                economy.money(economy.balance(me.uuid))
            )));
        }
        out
    }

    pub(crate) fn record_sale(
        &mut self,
        economy: &mut Economy,
        me: &Player,
        id: &str,
        taken: u32,
        pay: i64,
        now: i64,
    ) {
        let who = super::smp_store::uuid_string(me.uuid);
        let day = now.div_euclid(DAY_MS);
        self.moved(id, taken, false);
        if self.config.guard.daily_items.contains_key(id) {
            self.book.guard_daily.retain(|_, (d, _)| *d == day);
            let entry = self
                .book
                .guard_daily
                .entry(who.clone())
                .or_insert_with(|| (day, BTreeMap::new()));
            if entry.0 != day {
                entry.0 = day;
                entry.1.clear();
            }
            *entry.1.entry(id.to_owned()).or_insert(0) += taken;
            self.book_dirty = true;
        }
        let warn_hr = self.config.guard.warn_coins_per_hour;
        if warn_hr > 0 {
            let hour = now.div_euclid(HOUR_MS);
            self.book.guard_hourly.retain(|_, (h, _)| *h == hour);
            let entry = self
                .book
                .guard_hourly
                .entry(who.clone())
                .or_insert((hour, 0));
            let prev = if entry.0 == hour {
                entry.1
            } else {
                entry.0 = hour;
                entry.1 = 0;
                0
            };
            entry.1 = prev.saturating_add(pay);
            self.book_dirty = true;
            if entry.1 > warn_hr && prev <= warn_hr {
                self.warnings.push(format!(
                    "market_spike: {} ({who}) earned {} in the current UTC hour (threshold {})",
                    me.name,
                    economy.money(entry.1),
                    economy.money(warn_hr),
                ));
                let _ = economy.record(serde_json::json!({
                    "kind": "market_spike",
                    "player": &who,
                    "name": &me.name,
                    "hour": hour,
                    "coins": entry.1,
                    "threshold": warn_hr,
                }));
            }
        }
    }

    /// Buys `args` (`<item> [count]`).
    pub fn buy(
        &mut self,
        economy: &mut Economy,
        me: &Player,
        bag: &mut dyn Bag,
        args: &[&str],
    ) -> Vec<Out> {
        let (item, count) = match args {
            [item] => (*item, 1),
            [item, n] => match parse_count(n) {
                Some(n) => (*item, n),
                None => return vec![Out::Error("Usage: /buy <item> [count]".into())],
            },
            _ => return vec![Out::Error("Usage: /buy <item> [count]".into())],
        };
        let id = item_id(item);
        let name = item_name(&id);
        if self.base(&id).buy <= 0 && !self.config.orders.enabled {
            return vec![Out::Error(format!("The market doesn't sell {name}."))];
        }
        if count > 64 * 36 {
            return vec![Out::Error("At most a full inventory at once.".into())];
        }
        if count == 0 {
            return vec![Out::Error("Usage: /buy <item> [count]".into())];
        }
        if self.config.orders.enabled {
            return self.exchange_buy(economy, me, bag, &id, count, None);
        }
        let (cost, done) = self.value(&id, count, true);
        if done == 0 {
            return vec![Out::Error(format!(
                "The price of {name} moved {}% this minute, as far as it may: buy again in a minute.",
                self.config.dynamic.max_minute_move_percent
            ))];
        }
        let wanted = count;
        let count = done;
        if cost > MAX_AMOUNT {
            return vec![Out::Error("That costs too much at once.".into())];
        }
        if economy.balance(me.uuid) < cost {
            return vec![Out::Error(format!(
                "{count} {name} cost {}; you have {}.",
                economy.money(cost),
                economy.money(economy.balance(me.uuid))
            ))];
        }
        let room = bag.room(&id);
        if room < count {
            return vec![Out::Error(format!(
                "Only {room} {name} fit in your inventory."
            ))];
        }
        if let Err(e) = economy.adjust(&format!("buy {count} {id}"), me.uuid, -cost, "") {
            return vec![Out::Error(e)];
        }
        let given = bag.give(&id, count);
        // What was given, valued before the price moves.
        let paid = if given == count {
            cost
        } else {
            self.value(&id, given, true).0
        };
        if given > 0 {
            self.moved(&id, given, true);
        }
        let each = each_money(economy, paid as f64 / f64::from(given.max(1)));
        let mut out = vec![smp_style::ok(format!(
            "Bought {given} {name} at {each} each: {}.",
            economy.money(paid)
        ))];
        if count < wanted {
            out.push(smp_style::warn(format!(
                "Only {count} of {wanted}: the price moved {}% this minute, as far as it may.",
                self.config.dynamic.max_minute_move_percent
            )));
        }
        if given < count {
            // Checked above; kept so money never goes for nothing.
            let refund = cost - paid;
            if economy
                .adjust(
                    &format!("refund {} {id}", count - given),
                    me.uuid,
                    refund,
                    "",
                )
                .is_ok()
            {
                out.push(smp_style::warn(format!(
                    "{} refunded for what didn't fit.",
                    economy.money(refund)
                )));
            }
        }
        out.push(smp_style::info(format!(
            "Balance: {}",
            economy.money(economy.balance(me.uuid))
        )));
        out
    }
}

impl Market {
    /// A trade's move of the price (at once, with its family's).
    pub(crate) fn moved(&mut self, id: &str, n: u32, buy: bool) {
        if !self.config.dynamic.enabled {
            return;
        }
        let b = self.base(id);
        let delta = self.unit_move(id);
        let family = self.family.get(id).cloned().unwrap_or_default();
        self.book.trade(
            &self.config.dynamic,
            id,
            &family,
            base_mid(b.buy, b.sell),
            delta,
            n,
            buy,
        );
        self.book_dirty = true;
    }
}

/// `minecraft:iron_ingot` as `Iron Ingot`.
pub fn title_name(id: &str) -> String {
    item_name(id)
        .split(' ')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        })
        .collect::<Vec<String>>()
        .join(" ")
}

fn parse_count(s: &str) -> Option<u32> {
    parse_amount(s).and_then(|n| u32::try_from(n).ok())
}

/// The market as `web/market.json` shows it (built off the tick thread).
pub struct WebView {
    config: Config,
    book: Book,
    /// Each item's move a unit (families by value).
    deltas: BTreeMap<String, f64>,
}

/// A price rounded to the cent, for the web.
fn cents(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Points grouped by `step` (ms): each group's first time, last price and
/// summed volume.
fn series(points: &[Point], step: i64) -> serde_json::Value {
    let mut out: Vec<(i64, f64, u64)> = Vec::new();
    for p in points {
        let t = p.t.div_euclid(step) * step;
        match out.last_mut() {
            Some(last) if last.0 == t => {
                last.1 = p.price;
                last.2 += u64::from(p.volume);
            }
            _ => out.push((t, p.price, u64::from(p.volume))),
        }
    }
    serde_json::json!({
        "step": step,
        "t": out.iter().map(|p| p.0).collect::<Vec<_>>(),
        "price": out.iter().map(|p| cents(p.1)).collect::<Vec<_>>(),
        "volume": out.iter().map(|p| p.2).collect::<Vec<_>>(),
    })
}

impl WebView {
    /// `{"schema":1,"generated",...}`: each item's prices now, its moves,
    /// its 24 h volume, its last day in 5-minute points and its last 30
    /// days in hours. `categories`: (name, items) in menu order.
    pub fn doc(
        &self,
        categories: &[(String, Vec<String>)],
        currency: &str,
        now: i64,
    ) -> serde_json::Value {
        let d = &self.config.dynamic;
        let items: Vec<serde_json::Value> = self
            .config
            .items
            .iter()
            .map(|(id, base)| {
                let q = if d.enabled {
                    let mid = base_mid(base.buy, base.sell);
                    let delta = self
                        .deltas
                        .get(id)
                        .copied()
                        .unwrap_or_else(|| Book::unit_move(d, id, mid));
                    self.book.quote(d, id, mid, delta)
                } else {
                    Quote {
                        mid: base_mid(base.buy, base.sell),
                        buy: base.buy,
                        sell: base.sell,
                    }
                };
                let change = |m| self.book.change(id, now, m, q.mid).map(cents);
                let category = categories
                    .iter()
                    .find(|c| c.1.contains(id))
                    .map(|c| c.0.as_str());
                serde_json::json!({
                    "id": id,
                    "name": title_name(id),
                    "category": category,
                    "price": cents(q.mid),
                    // What one costs to buy and brings to sell now (the
                    // floored ask and the plain bid), on the sides the
                    // market trades.
                    "buy": (base.buy > 0).then_some(cents(q.buy as f64)),
                    "sell": (base.sell > 0).then_some(cents(q.sell as f64)),
                    "mid": cents(q.mid),
                    "base": cents(base_mid(base.buy, base.sell)),
                    "change_1h": change(60),
                    "change_24h": change(24 * 60),
                    "volume_24h": self.book.volume(id, now, 24),
                    "day": series(self.book.history(id, Span::Minute), 5 * MINUTE_MS),
                    "month": series(self.book.history(id, Span::Hour), 60 * MINUTE_MS),
                })
            })
            .collect();
        serde_json::json!({
            "schema": 1,
            "generated": now,
            "currency": currency,
            "moving": self.config.enabled && d.enabled,
            // No tax since 0.30: kept at 0 for older readers.
            "tax_percent": 0,
            "daily_summary": {
                "day": self.book.summary_day * DAY_MS,
                "lines": self.book.last_summary,
            },
            "items": items,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::smp_economy::Config as EconomyConfig;
    use super::super::smp_perm::Grants;
    use super::super::smp_store::{uuid_string, write_json};
    use super::*;
    use std::fs;

    /// A pretend inventory: plain stacks by item, one held item, a room cap.
    struct TestBag {
        items: BTreeMap<String, u32>,
        held: Option<(String, u32, bool)>,
        room: u32,
    }

    impl Bag for TestBag {
        fn held(&self) -> Option<(String, u32, bool)> {
            self.held.clone()
        }
        fn carried(&self) -> Vec<(String, u32)> {
            self.items.iter().map(|(k, v)| (k.clone(), *v)).collect()
        }
        fn count(&mut self, item: &str) -> u32 {
            self.items.get(item).copied().unwrap_or(0)
        }
        fn take(&mut self, item: &str, count: u32) -> u32 {
            let have = self.items.entry(item.into()).or_default();
            let n = (*have).min(count);
            *have -= n;
            n
        }
        fn room(&mut self, _item: &str) -> u32 {
            self.room
        }
        fn give(&mut self, item: &str, count: u32) -> u32 {
            let n = count.min(self.room);
            self.room -= n;
            *self.items.entry(item.into()).or_default() += n;
            n
        }
    }

    const ALEX: u128 = 1;

    /// The fixed prices of SMP 0.15 (no supply and demand, no tax).
    fn fixed() -> Config {
        let mut c = Config::default();
        c.dynamic.enabled = false;
        c
    }

    fn setup(name: &str) -> (Economy, Market, Player, std::path::PathBuf) {
        setup_with(name, fixed())
    }

    /// Purely synthetic compression/decompression recipes for market tests.
    fn test_recipes() -> Vec<super::super::smp_recipes::Recipe> {
        use super::super::smp_recipes::Recipe;
        vec![
            Recipe {
                result: "test:crate_a".into(),
                count: 1,
                inputs: vec![(vec!["test:ingot_a".into()], 7)],
            },
            Recipe {
                result: "test:ingot_a".into(),
                count: 7,
                inputs: vec![(vec!["test:crate_a".into()], 1)],
            },
            Recipe {
                result: "test:crate_b".into(),
                count: 1,
                inputs: vec![(vec!["test:ingot_b".into()], 7)],
            },
            Recipe {
                result: "test:ingot_b".into(),
                count: 7,
                inputs: vec![(vec!["test:crate_b".into()], 1)],
            },
        ]
    }

    fn setup_with(name: &str, config: Config) -> (Economy, Market, Player, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("smp-market-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut e = Economy::open(&dir, EconomyConfig::default()).unwrap();
        e.seen(ALEX, "Alex");
        let me = Player {
            uuid: ALEX,
            name: "Alex".into(),
            may: Grants::NONE,
        };
        (e, Market::new(config, &test_recipes()), me, dir)
    }

    fn bag(items: &[(&str, u32)], room: u32) -> TestBag {
        TestBag {
            items: items.iter().map(|(k, v)| ((*k).into(), *v)).collect(),
            held: None,
            room,
        }
    }

    #[test]
    fn legacy_daily_caps_do_not_limit_sales_or_payments() {
        // Existing configs and today's saved ledger may still contain the
        // removed daily caps and receipts from before the upgrade.
        let config: Config = serde_json::from_value(serde_json::json!({
            "daily_sell_coins": 2000,
            "daily_sell_items": 640,
            "dynamic": {"enabled": false}
        }))
        .unwrap();
        let (mut e, mut m, me, dir) = setup_with("no-coin-cap", config);
        e.now = 5 * 86_400_000;
        fs::write(
            dir.join("market.json"),
            serde_json::json!({
                "sold": { uuid_string(ALEX): {
                    "day": 5, "coins": 2000, "items": {"minecraft:diamond": 640}
                }}
            })
            .to_string(),
        )
        .unwrap();
        let (loaded, problems) = Market::open(&dir, m.config.clone(), &test_recipes());
        assert!(problems.is_empty(), "{problems:?}");
        m = loaded;
        let mut b = bag(&[("minecraft:diamond", 700)], 0);
        m.sell(&mut e, &me, &mut b, &["diamond"]);
        assert_eq!(b.count("minecraft:diamond"), 0);
        assert_eq!(e.balance(ALEX), 140_000);
        let earned = e.balance(ALEX);
        e.seen(2, "Steve");
        e.adjust("test", 2, 10_000, "").unwrap();
        let sender = Player {
            uuid: 2,
            name: "Steve".into(),
            may: Grants::NONE,
        };
        // Repeated receipts over the former cap, on the same day as sales.
        for _ in 0..2 {
            let out = e.command(&sender, &[], "pay Alex 3000").unwrap();
            assert!(!matches!(&out[0], Out::Error(_)), "{out:?}");
        }
        assert_eq!(e.balance(ALEX), earned + 6000);
        assert_eq!(e.balance(2), 4000);
        // Reopening on the same day ignores the old full daily ledger too.
        let (mut m, problems) = Market::open(&dir, m.config.clone(), &test_recipes());
        assert!(problems.is_empty(), "{problems:?}");
        b.items.insert("minecraft:diamond".into(), 700);
        m.sell(&mut e, &me, &mut b, &["all"]);
        assert_eq!(b.count("minecraft:diamond"), 0);
        assert_eq!(e.balance(ALEX), 286_000);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn selling_takes_the_items_then_pays_and_logs_both() {
        let (mut e, mut m, me, dir) = setup("sell");
        let mut b = bag(
            &[
                ("minecraft:diamond", 3),
                ("minecraft:wheat", 20),
                ("minecraft:dirt", 64),
            ],
            0,
        );
        let out = m.sell(&mut e, &me, &mut b, &["diamond", "2"]);
        assert_eq!(
            out[0],
            Out::Styled(
                "Sold 2 diamond at 200 coins each: 400 coins.".into(),
                "green"
            )
        );
        assert_eq!(b.items["minecraft:diamond"], 1);
        let out = m.sell(&mut e, &me, &mut b, &["all"]);
        assert!(
            out.contains(&Out::Styled(
                "Sold 1 diamond at 200 coins each: 200 coins.".into(),
                "green"
            )),
            "{out:?}"
        );
        assert!(
            out.contains(&Out::Styled(
                "Sold 20 wheat at 2 coins each: 40 coins.".into(),
                "green"
            )),
            "{out:?}"
        );
        assert_eq!(b.items["minecraft:dirt"], 64, "dirt has no price");
        assert_eq!(e.balance(ALEX), 640);
        let log = fs::read_to_string(dir.join("audit.log")).unwrap();
        assert_eq!(log.matches("\"sell ").count(), 3, "{log}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_sell_menu_sells_what_the_market_buys_and_keeps_the_rest() {
        let (mut e, mut m, me, dir) = setup("box");
        let mut items = Counts(
            [
                ("minecraft:iron_ingot".to_owned(), 10),
                ("minecraft:dirt".to_owned(), 5),
            ]
            .into(),
        );
        let out = m.sell_box(&mut e, &me, &mut items, 0, i64::MAX);
        assert_eq!(
            out[0],
            Out::Styled(
                "Sold 10 iron ingot at 15 coins each: 150 coins.".into(),
                "green"
            )
        );
        assert_eq!(e.balance(ALEX), 150);
        assert_eq!(items.carried(), [("minecraft:dirt".to_owned(), 5)]);
        let out = m.sell_box(&mut e, &me, &mut items, 0, i64::MAX);
        assert_eq!(out, [Out::Error("The market buys none of these.".into())]);
        assert_eq!(items.carried(), [("minecraft:dirt".to_owned(), 5)]);
        assert!(
            m.sell_box(&mut e, &me, &mut Counts::default(), 0, i64::MAX)
                .is_empty()
        );
        // `/sell` is the menu: the command line sells nothing.
        assert!(
            m.command(&mut e, &me, true, &mut bag(&[], 0), "sell all")
                .is_none()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn buying_checks_money_and_room_before_anything_moves() {
        let (mut e, mut m, me, dir) = setup("buy");
        e.adjust("test", ALEX, 1000, "").unwrap();
        let mut b = bag(&[], 3);
        let out = m
            .command(&mut e, &me, true, &mut b, "buy diamond 6")
            .unwrap();
        assert_eq!(
            out,
            [Out::Error(
                "6 diamond cost 1,200 coins; you have 1,000 coins.".into()
            )]
        );
        let out = m.command(&mut e, &me, true, &mut b, "buy torch 4").unwrap();
        assert_eq!(
            out,
            [Out::Error("Only 3 torch fit in your inventory.".into())]
        );
        assert_eq!(e.balance(ALEX), 1000);
        let out = m
            .command(&mut e, &me, true, &mut b, "buy minecraft:diamond 2")
            .unwrap();
        assert_eq!(
            out[0],
            Out::Styled(
                "Bought 2 diamond at 200 coins each: 400 coins.".into(),
                "green"
            )
        );
        assert_eq!((e.balance(ALEX), b.items["minecraft:diamond"]), (600, 2));
        let out = m
            .command(&mut e, &me, true, &mut b, "buy rotten_flesh")
            .unwrap();
        assert_eq!(
            out,
            [Out::Error("The market doesn't sell rotten flesh.".into())]
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn creative_players_and_a_closed_market_trade_nothing() {
        let (mut e, mut m, me, dir) = setup("closed");
        let mut b = bag(&[("minecraft:diamond", 64)], 64);
        let out = m.command(&mut e, &me, false, &mut b, "buy dirt").unwrap();
        assert_eq!(
            out,
            [Out::Error(
                "The market trades only with players in survival or adventure mode.".into()
            )]
        );
        let worth = m
            .command(&mut e, &me, false, &mut b, "worth diamond")
            .unwrap();
        assert_eq!(
            worth,
            [
                smp_style::subject("Diamond"),
                smp_style::kv("Buy", "200 coins each", "green", None),
                smp_style::kv("Sell", "200 coins each", "gold", None)
            ]
        );
        m.config.enabled = false;
        let out = m.command(&mut e, &me, true, &mut b, "buy dirt").unwrap();
        assert_eq!(out, [Out::Error("The market is closed.".into())]);
        assert_eq!((e.balance(ALEX), b.items["minecraft:diamond"]), (0, 64));
        assert!(m.command(&mut e, &me, true, &mut b, "balance").is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn prices_that_would_make_money_are_closed() {
        let mut config = fixed();
        let set = |c: &mut Config, id: &str, buy, sell| {
            c.items.insert(id.to_owned(), Price { buy, sell });
        };
        set(&mut config, "minecraft:emerald", 20, 20);
        set(&mut config, "test:ingot_a", 15, 15);
        set(&mut config, "test:crate_a", 0, 200);
        set(&mut config, "test:ingot_b", 20, 20);
        set(&mut config, "test:crate_b", 0, 140);
        set(&mut config, "minecraft:rotten_flesh", -5, i64::MAX);
        config.items.insert(
            "minecraft:diamond 1\nop me".into(),
            Price { buy: 1, sell: 0 },
        );
        let closed = validate(&mut config, &test_recipes());
        assert_eq!(closed.len(), 2, "{closed:?}");
        assert_eq!(
            config.items["minecraft:emerald"],
            Price { buy: 20, sell: 20 }
        );
        // 7 ingot_a at 15 make a crate_a: sold for 200, a loop; 7 ingot_b at 20
        // are 140, sold for 140: no gain.
        assert!(!config.items.contains_key("test:crate_a"));
        assert_eq!(config.items["test:crate_b"].sell, 140);
        assert_eq!(
            config.items["minecraft:rotten_flesh"],
            Price {
                buy: 0,
                sell: MAX_AMOUNT
            }
        );
        assert!(config.items.keys().all(|k| valid_id(k)));
        // At the largest price: one at a time, without overflow.
        let (mut e, mut m, me, dir) = setup_with("validate", Config { ..config });
        let mut b = bag(&[("minecraft:rotten_flesh", 64)], 0);
        let out = m.sell(&mut e, &me, &mut b, &["rotten_flesh"]);
        assert_eq!(
            out[0],
            Out::Styled(
                format!(
                    "Sold 1 rotten flesh at {} each: {}.",
                    e.money(MAX_AMOUNT),
                    e.money(MAX_AMOUNT)
                ),
                "green"
            ),
            "{out:?}"
        );
        assert_eq!(b.items["minecraft:rotten_flesh"], 63);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn open_survives_a_price_above_the_limit() {
        let dir = std::env::temp_dir().join(format!("smp-market-huge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut config = Config::default();
        config.items.insert(
            "minecraft:diamond".into(),
            Price {
                buy: i64::MAX,
                sell: 1,
            },
        );
        let (m, _) = Market::open(&dir, config, &test_recipes());
        // Both sides are cut to the limit, then to one price (their geometric
        // mean: sqrt(1,000,000,000,000 * 1)).
        assert_eq!(
            m.config.items["minecraft:diamond"],
            Price {
                buy: 1_000_000,
                sell: 1_000_000
            }
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_purchase_too_dear_to_count_is_refused() {
        let mut config = fixed();
        config.items.insert(
            "minecraft:diamond".into(),
            Price {
                buy: MAX_AMOUNT,
                sell: 0,
            },
        );
        let (mut e, mut m, me, dir) = setup_with("dear", config);
        let mut b = bag(&[], 64 * 36);
        let out = m
            .command(&mut e, &me, true, &mut b, "buy diamond 2")
            .unwrap();
        assert_eq!(out, [Out::Error("That costs too much at once.".into())]);
        let out = m
            .command(&mut e, &me, true, &mut b, "buy diamond 0")
            .unwrap();
        assert!(matches!(&out[0], Out::Error(_)), "{out:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_old_default_prices_become_the_new_ones_and_edited_ones_stay() {
        let mut config = Config {
            items: OLD_PRICES
                .iter()
                .map(|(id, buy, sell)| {
                    (
                        format!("minecraft:{id}"),
                        Price {
                            buy: *buy,
                            sell: *sell,
                        },
                    )
                })
                .collect(),
            ..fixed()
        };
        let mut edited = config.clone();
        assert!(migrate(&mut config));
        assert_eq!(config.items, Config::default().items);
        assert!(!migrate(&mut config), "once");
        edited.items.get_mut("minecraft:diamond").unwrap().sell = 90;
        let before = edited.clone();
        assert!(!migrate(&mut edited));
        assert_eq!(edited, before);
    }

    /// Moving prices, validated: only the prices stand between a trader and money.
    fn moving() -> Config {
        let mut c = Config::default();
        let _ = validate(&mut c, &test_recipes());
        c
    }

    #[test]
    fn no_trades_on_moving_prices_ever_earn_once_the_items_are_back() {
        // Five players pump and dump every item for 2,000 minutes, with the
        // drift between; then every position is closed. On every item the
        // market ends up with the money.
        let c = moving();
        let mut m = Market::new(c.clone(), &test_recipes());
        let t0 = 1_800_000_000_000i64;
        let mut seed = 12345u64;
        let mut rand = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let ids: Vec<String> = c.items.keys().cloned().collect();
        // Per item: coins the players got (negative: paid), items they hold.
        let mut book: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        m.tick(t0);
        for minute in 1..2000i64 {
            let pump = (minute / 200) % 2 == 0;
            for _ in 0..5 {
                let id = &ids[rand(ids.len() as u64) as usize];
                let p = m.base(id);
                let n = 1 + rand(640) as u32;
                let e = book.entry(id.clone()).or_default();
                let buy = p.buy > 0 && (p.sell == 0 || pump || rand(4) == 0 || e.1 < i64::from(n));
                if !buy && (p.sell == 0 || e.1 < i64::from(n)) {
                    continue;
                }
                let (v, n) = m.value(id, n, buy);
                e.0 += if buy { -v } else { v };
                e.1 += if buy { i64::from(n) } else { -i64::from(n) };
                m.moved(id, n, buy);
            }
            m.tick(t0 + minute * MINUTE_MS);
        }
        for (id, (mut coins, held)) in book {
            let f = m.book.factor(&id);
            assert!(
                f >= c.dynamic.min_factor - 1e-9 && f <= c.dynamic.max_factor + 1e-9,
                "{id} {f}"
            );
            // Sold back a minute at a time, as the band allows.
            let (mut held, mut now) = (held, t0 + 2000 * MINUTE_MS);
            let mid = base_mid(m.base(&id).buy, m.base(&id).sell);
            let mut steps = 0;
            while held > 0 && m.base(&id).sell > 0 && steps < 100_000 {
                steps += 1;
                let (v, n) = m.value(&id, held as u32, false);
                coins += v;
                held -= i64::from(n);
                m.moved(&id, n, false);
                now += MINUTE_MS;
                m.tick(now);
                if n == 0
                    && m.book.factor(&id) <= 1.0
                    && mid * (1.0 - c.dynamic.spread_percent / 100.0) < 1.0
                {
                    // The held remainder pays 0 coins in all at this
                    // price, and drift toward 1 cannot lift a single
                    // base-1 item to a coin: leave it held (the coins
                    // invariant below is what is checked).
                    break;
                }
            }
            assert!(coins <= 0, "{id}: the players made {coins}");
        }
    }

    #[test]
    fn a_compressed_crate_matches_its_ingots_on_the_curve_and_crafting_never_pays() {
        // An op adds a compressed crate at seven ingots' price: one family. (No spread: it would
        // widen the gap between the two ways round, which is checked on the curve.)
        let mut c = moving();
        c.dynamic.spread_percent = 0.0;
        c.items
            .insert("test:ingot_a".into(), Price { buy: 15, sell: 15 });
        c.items.insert(
            "test:crate_a".into(),
            Price {
                buy: 105,
                sell: 105,
            },
        );
        let recipes = test_recipes();
        assert!(validate(&mut c, &recipes).is_empty() || c.items.contains_key("test:crate_a"));
        let mut m = Market::new(c, &recipes);
        assert!(m.family["test:ingot_a"].contains(&"test:crate_a".to_string()));
        m.tick(1_800_000_000_000);
        for n in [1u32, 7, 14] {
            // Buy 7n ingots, craft n crates, sell them; and the other way.
            let (paid, done) = m.value("test:ingot_a", 7 * n, true);
            assert_eq!(done, 7 * n);
            m.moved("test:ingot_a", 7 * n, true);
            let (got, _) = m.value("test:crate_a", n, false);
            m.moved("test:crate_a", n, false);
            assert!(got <= paid && paid - got <= 2, "{n}: {paid} {got}");
            let (paid, _) = m.value("test:crate_a", n, true);
            m.moved("test:crate_a", n, true);
            let (got, _) = m.value("test:ingot_a", 7 * n, false);
            m.moved("test:ingot_a", 7 * n, false);
            assert!(got <= paid && paid - got <= 2, "{n}: {paid} {got}");
            assert_eq!(m.book.factor("test:crate_a"), m.book.factor("test:ingot_a"));
        }
        // A crate priced above seven ingots is a loop: no longer bought.
        let mut c = moving();
        c.items
            .insert("test:ingot_a".into(), Price { buy: 15, sell: 15 });
        c.items
            .insert("test:crate_a".into(), Price { buy: 0, sell: 200 });
        let log = validate(&mut c, &recipes);
        assert!(
            log.iter().any(|l| l.starts_with("test:crate_a: crafted")),
            "{log:?}"
        );
        assert!(!c.items.contains_key("test:crate_a"));
    }

    #[test]
    fn a_whale_who_pumps_a_price_and_sells_into_it_loses_money() {
        let c = moving();
        let (mut e, _, me, dir) = setup("whale");
        let mut m = Market::new(c, &test_recipes());
        let t0 = 1_800_000_000_000i64;
        e.now = t0;
        e.adjust("test_funds", me.uuid, 50_000_000, "").unwrap();
        let start = e.balance(me.uuid);
        let mut b = bag(&[], 64 * 36);
        m.tick(t0);
        // Two hours of buying diamonds every minute: the price climbs (5%
        // a minute at most: the rest of the 64 waits).
        for minute in 1..=120 {
            let out = m.buy(&mut e, &me, &mut b, &["diamond", "64"]);
            assert!(
                matches!(&out[0], Out::Styled(r, _) if r.starts_with("Bought "))
                    || matches!(&out[0], Out::Error(r) if r.contains("as far as it may")),
                "{out:?}"
            );
            let now = t0 + minute * MINUTE_MS;
            e.now = now;
            m.tick(now);
            b.room = 64 * 36;
        }
        assert!(
            m.book.factor("minecraft:diamond") > 1.5,
            "the price was pushed up"
        );
        // Then sell it all into the price they pushed, a minute at a time.
        let mut now = t0 + 121 * MINUTE_MS;
        while b.items["minecraft:diamond"] > 0 {
            let out = m.sell(&mut e, &me, &mut b, &["diamond"]);
            assert!(
                out.iter()
                    .any(|o| matches!(o, Out::Styled(r, _) if r.starts_with("Sold "))),
                "{out:?}"
            );
            now += MINUTE_MS;
            e.now = now;
            m.tick(now);
        }
        assert!(
            e.balance(me.uuid) < start,
            "{} >= {start}",
            e.balance(me.uuid)
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn the_old_price_floor_becomes_the_new_one_and_an_edited_one_stays() {
        let mut c = Config::default();
        c.dynamic.min_factor = 0.6;
        assert!(migrate(&mut c));
        assert_eq!(c.dynamic.min_factor, 0.2);
        assert!(!migrate(&mut c), "once");
        c.dynamic.min_factor = 0.5;
        assert!(!migrate(&mut c));
        assert_eq!(c.dynamic.min_factor, 0.5);
    }

    #[test]
    fn selling_ten_thousand_of_any_item_drives_its_price_to_the_floor() {
        // No daily cap: an AFK farm sells 10,000 of one item, a minute at a
        // time as the band allows. The price falls to a fifth of its base
        // and the farm gets far less than 10,000 at the base price; a
        // trailing handful adding no whole coin is handed back each
        // minute and sells as the price drifts back.
        let c = moving();
        let ids: Vec<String> = c
            .items
            .iter()
            .filter(|(_, p)| p.sell > 0)
            .map(|(id, _)| id.clone())
            .collect();
        assert!(ids.len() > 30, "{ids:?}");
        let t0 = 1_800_000_000_000i64;
        for id in ids {
            let (mut e, _, me, dir) = setup(&format!("farm-{id}"));
            let mut m = Market::new(c.clone(), &test_recipes());
            let base = m.base(&id).sell;
            // Room for what a minute's band keeps.
            let mut b = bag(&[(id.as_str(), 10_000)], u32::MAX);
            let mut now = t0;
            e.now = now;
            m.tick(now);
            let mut minutes = 0;
            // The cap is long: the dump itself reaches the floor, but a
            // trailing handful may pay 0 coins in all there and only sell
            // minutes later once drift lifts its payout to a coin, by
            // when the factor has drifted back up some (hence `lowest`).
            let mut lowest = f64::MAX;
            while b.count(&id) > 0 && minutes < 6_000 {
                m.sell(&mut e, &me, &mut b, &[&id]);
                minutes += 1;
                now += MINUTE_MS;
                e.now = now;
                m.tick(now);
                lowest = lowest.min(m.book.factor(&id));
            }
            // All but a trailing handful (handed back while they add no
            // whole coin) sell, down at the floor.
            assert!(b.count(&id) < 5, "{id}: {} unsold", b.count(&id));
            let got = e.balance(ALEX);
            let at_base = 10_000 * base;
            assert!(
                got * 2 < at_base,
                "{id}: 10,000 sold for {got}, {at_base} at the base price"
            );
            assert!(
                lowest < c.dynamic.min_factor * 1.01,
                "{id}: factor {lowest}"
            );
            if std::env::var_os("SMP_MARKET_REPORT").is_some() {
                eprintln!("{id}: 10,000 sold for {got} ({at_base} at the base) in {minutes} min");
            }
            // The price comes back once the selling stops: in a day, to
            // within 10% of the base.
            m.tick(now + 24 * 60 * MINUTE_MS);
            assert!(m.book.factor(&id) > 0.9, "{id}: {}", m.book.factor(&id));
            fs::remove_dir_all(dir).ok();
        }
    }

    #[test]
    fn buying_and_selling_straight_back_never_earns_without_a_resale_delay() {
        // Every item the market trades both ways, bought and sold back the
        // same moment, from a fresh price, from the floor (after another
        // player's dump) and from the top (after another's pumping): the
        // trader never ends with more coins than they started with.
        let c = moving();
        let ids: Vec<String> = c
            .items
            .iter()
            .filter(|(_, p)| p.buy > 0 && p.sell > 0)
            .map(|(id, _)| id.clone())
            .collect();
        assert!(ids.len() > 10, "{ids:?}");
        let t0 = 1_800_000_000_000i64;
        let mut cases = 0;
        let mut worst = (0i64, String::new());
        for id in &ids {
            for start in ["fresh", "floor", "top"] {
                for n in [1u32, 7, 64, 640, 64 * 36] {
                    let (mut e, _, me, dir) = setup("loop");
                    let mut m = Market::new(c.clone(), &test_recipes());
                    let mut now = t0;
                    m.tick(now);
                    // Others push the price to a bound, a minute at a time.
                    let to_bound = |m: &mut Market, now: &mut i64, buy: bool| {
                        for _ in 0..200 {
                            m.moved(id, 100_000, buy);
                            *now += MINUTE_MS;
                            m.tick(*now);
                        }
                    };
                    match start {
                        "floor" => to_bound(&mut m, &mut now, false),
                        "top" => to_bound(&mut m, &mut now, true),
                        _ => {}
                    }
                    match start {
                        "floor" => assert!(m.book.factor(id) < c.dynamic.min_factor * 1.01),
                        "top" => assert!(m.book.factor(id) > c.dynamic.max_factor * 0.99),
                        _ => {}
                    }
                    e.now = now;
                    e.adjust("test_funds", me.uuid, 100_000_000, "").unwrap();
                    let start_coins = e.balance(me.uuid);
                    let mut b = bag(&[], u32::MAX);
                    m.buy(&mut e, &me, &mut b, &[id, &n.to_string()]);
                    let bought = b.count(id);
                    assert!(bought > 0, "{id} {start} {n}: nothing bought");
                    // At once; what the minute's band keeps, in the next
                    // minutes (the price only drifts back down meanwhile).
                    m.sell(&mut e, &me, &mut b, &[id]);
                    let mut minutes = 0;
                    while b.count(id) >= 5 && minutes < 2_000 {
                        now += MINUTE_MS;
                        e.now = now;
                        m.tick(now);
                        m.sell(&mut e, &me, &mut b, &[id]);
                        minutes += 1;
                    }
                    assert!(b.count(id) < 5, "{id} {start} {n}: {} kept", b.count(id));
                    let end = e.balance(me.uuid);
                    assert!(
                        end <= start_coins,
                        "{id} from {start}: bought {bought} and sold back, {} coins earned",
                        end - start_coins
                    );
                    worst = worst.max((end - start_coins, format!("{id} {start} {n}")));
                    cases += 1;
                    fs::remove_dir_all(dir).ok();
                }
            }
        }
        assert_eq!(cases, ids.len() * 15);
        if std::env::var_os("SMP_MARKET_REPORT").is_some() {
            eprintln!("round trips: {cases}, best for the trader {worst:?}");
        }
    }

    #[test]
    fn moving_prices_allow_immediate_resale_with_legacy_purchase_history() {
        let c: Config = serde_json::from_value(serde_json::json!({
            "dynamic": {"round_trip_hours": 24}
        }))
        .unwrap();
        let (mut e, _, me, dir) = setup("dyn");
        let (mut m, problems) = Market::open(&dir, c, &test_recipes());
        assert!(problems.is_empty(), "{problems:?}");
        let t0 = 1_800_000_000_000i64;
        e.now = t0;
        e.adjust("test_funds", me.uuid, 10_000, "").unwrap();
        let mut b = bag(&[("minecraft:diamond", 3)], 64 * 36);
        // One price, 200, paid at 20% under it; three diamonds move it 1.5% as they go.
        let out = m.sell(&mut e, &me, &mut b, &["diamond"]);
        assert_eq!(
            out[0],
            Out::Styled(
                "Sold 3 diamond at 159 coins each: 476 coins.".into(),
                "green"
            )
        );
        assert_eq!(e.balance(me.uuid), 10_000 + 476, "no tax taken");
        let out = m.buy(&mut e, &me, &mut b, &["iron_ingot", "10"]);
        assert_eq!(
            out[0],
            Out::Styled(
                "Bought 10 iron ingot at 18 coins each: 181 coins.".into(),
                "green"
            )
        );
        assert_eq!(e.balance(me.uuid), 10_000 + 476 - 181);
        // Old files can still contain a purchase within the former 24 h
        // window. Preserve the moving price history and ignore that receipt.
        let mut old_book = serde_json::to_value(&m.book).unwrap();
        old_book["bought"] = serde_json::json!({
            uuid_string(me.uuid): [["minecraft:iron_ingot", t0, 10]]
        });
        write_json(&dir.join("market_prices.json"), &old_book).unwrap();
        let (mut m, problems) = Market::open(&dir, m.config.clone(), &test_recipes());
        assert!(problems.is_empty(), "{problems:?}");
        let out = m.sell(&mut e, &me, &mut b, &["iron_ingot"]);
        assert_eq!(
            out[0],
            Out::Styled(
                "Sold 10 iron ingot at 12 coins each: 120 coins.".into(),
                "green"
            )
        );
        assert_eq!(b.count("minecraft:iron_ingot"), 0);
        assert_eq!(e.balance(me.uuid), 10_000 + 476 - 181 + 120);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_history_from_before_one_price_is_scaled_to_it_once() {
        // 0.27's book: diamond at 1.1 times its old mid of 250 (buy 400,
        // sell 100), the minute band never set.
        let dir = std::env::temp_dir().join(format!("smp-one-price-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = r#"{"items":{"minecraft:diamond":{"factor":1.1,"minutes":[[0,275.0,3,1]],"hours":[[0,250.0,9,4]]}}}"#;
        std::fs::write(dir.join("market_prices.json"), old).unwrap();
        let mut c = Config::default();
        c.items.insert(
            "minecraft:diamond".into(),
            Price {
                buy: 400,
                sell: 100,
            },
        );
        let (m, log) = Market::open(&dir, c.clone(), &test_recipes());
        let t = &m.book.items["minecraft:diamond"];
        // Now quoted in the one price, 200: 1.1 times it, no cliff.
        assert!((t.minutes[0].price - 220.0).abs() < 1e-9, "{:?}", t.minutes);
        assert!((t.hours[0].price - 200.0).abs() < 1e-9, "{:?}", t.hours);
        assert!((t.open - 1.1f64.ln()).abs() < 1e-12);
        assert!(
            log.iter().any(|l| l.contains("history of 1 items")),
            "{log:?}"
        );
        // Written and opened again (the config still says 400/100): once.
        std::fs::write(
            dir.join("market_prices.json"),
            serde_json::to_string(&m.book).unwrap(),
        )
        .unwrap();
        let (m, log) = Market::open(&dir, c, &test_recipes());
        assert!((m.book.items["minecraft:diamond"].minutes[0].price - 220.0).abs() < 1e-9);
        assert!(!log.iter().any(|l| l.contains("history")), "{log:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn items_traded_both_ways_get_one_price_at_load() {
        // A config from before 0.29: buy 400, sell 100.
        let mut c = Config::default();
        c.items.insert(
            "minecraft:diamond".into(),
            Price {
                buy: 400,
                sell: 100,
            },
        );
        c.items
            .insert("minecraft:melon_slice".into(), Price { buy: 2, sell: 1 });
        let log = validate(&mut c, &test_recipes());
        assert_eq!(
            c.items["minecraft:diamond"],
            Price {
                buy: 200,
                sell: 200
            }
        );
        assert_eq!(c.items["minecraft:melon_slice"], Price { buy: 1, sell: 1 });
        assert!(
            log.iter().any(|l| l
                == "minecraft:diamond: one price now, 200 (it bought for 100 and sold for 400)"),
            "{log:?}"
        );
        // Every item: one price, or one side closed.
        for (id, p) in &c.items {
            assert!(p.buy == p.sell || p.buy == 0 || p.sell == 0, "{id}");
        }
        assert!(validate(&mut c, &test_recipes()).is_empty(), "once");
    }

    #[test]
    fn the_web_page_gets_prices_moves_and_five_minute_points() {
        let (mut e, _, me, dir) = setup("web");
        let mut m = Market::new(moving(), &test_recipes());
        let t0 = 1_800_000_000_000i64;
        e.now = t0;
        e.adjust("test_funds", me.uuid, 10_000_000, "").unwrap();
        let mut b = bag(&[], 64 * 36);
        m.tick(t0);
        // An hour of buying a diamond each minute.
        for minute in 1..=60 {
            m.buy(&mut e, &me, &mut b, &["diamond", "1"]);
            let now = t0 + minute * MINUTE_MS;
            e.now = now;
            m.tick(now);
        }
        let now = t0 + 60 * MINUTE_MS;
        let cats = vec![("Mining".to_owned(), vec!["minecraft:diamond".to_owned()])];
        let doc = m.web_view().doc(&cats, "coins", now);
        assert_eq!(doc["schema"], 1);
        let items = doc["items"].as_array().unwrap();
        assert_eq!(items.len(), m.config.items.len());
        let d = items
            .iter()
            .find(|i| i["id"] == "minecraft:diamond")
            .unwrap();
        assert_eq!(d["category"], "Mining");
        assert_eq!(d["volume_24h"], 60);
        assert!(d["change_1h"].as_f64().unwrap() > 0.0, "{d}");
        // The ask and bid around the mid price, spread included.
        assert!(
            d["buy"].as_f64().unwrap() > d["price"].as_f64().unwrap() * 1.15,
            "{d}"
        );
        assert!(
            d["sell"].as_f64().unwrap() < d["price"].as_f64().unwrap() * 0.85,
            "{d}"
        );
        assert!(d["price"].as_f64().unwrap() > 200.0, "{d}");
        // 60 minute points in 12 five-minute ones (13 when the first hour
        // doesn't start on a 5-minute mark), volumes kept.
        let day = d["day"]["t"].as_array().unwrap();
        assert!((12..=13).contains(&day.len()), "{}", day.len());
        let volume: u64 = d["day"]["volume"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .sum();
        assert_eq!(volume, 60);
        assert!(day.windows(2).all(|w| w[1].as_i64() > w[0].as_i64()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn guard_enforces_daily_cap_new_player_hours_and_hourly_spike_warning() {
        let mut config = Config::default();
        config.dynamic.enabled = false;
        config
            .guard
            .daily_items
            .insert("minecraft:diamond".into(), 128);
        config.guard.new_player_hours = 6;
        config.guard.warn_coins_per_hour = 20_000;
        let (mut e, mut m, me, _dir) = setup_with("guard", config);
        let now = 10 * DAY_MS + 1000;
        e.now = now;

        // New player (< 6h played) cannot sell capped diamonds.
        let mut b = bag(&[("minecraft:diamond", 200)], 0);
        let out = m.sell_guarded(&mut e, &me, &mut b, &["diamond"], now, 2 * 3600);
        assert_eq!(b.count("minecraft:diamond"), 200);
        assert!(
            out.iter()
                .any(|o| matches!(o, Out::Error(s) if s.contains("more hour")))
        );

        // Veteran (>= 6h played) can sell up to 128/day, leaving 72 in bag, and triggers spike warn (> 20k coins).
        let _out = m.sell_guarded(&mut e, &me, &mut b, &["diamond"], now, 6 * 3600);
        assert_eq!(b.count("minecraft:diamond"), 72);
        assert_eq!(e.balance(ALEX), 25_600);
        assert!(m.warnings.iter().any(|w| w.contains("market_spike")));

        // Second attempt same day is blocked.
        let out2 = m.sell_guarded(&mut e, &me, &mut b, &["diamond"], now + 1000, 6 * 3600);
        assert_eq!(b.count("minecraft:diamond"), 72);
        assert!(
            out2.iter()
                .any(|o| matches!(o, Out::Error(s) if s.contains("Daily market limit")))
        );

        // Next UTC day resets the cap.
        let _out3 = m.sell_guarded(&mut e, &me, &mut b, &["diamond"], now + DAY_MS, 6 * 3600);
        assert_eq!(b.count("minecraft:diamond"), 0);
    }

    #[test]
    fn selling_a_large_stack_keeps_only_the_items_adding_nothing() {
        // With the sell floor at 1%, a deep iron stack (base 15) has a
        // trailing tail adding no whole coin: exactly those stay put, and
        // the payout is the whole stack's.
        let mut c = moving();
        c.dynamic.min_factor = 0.01;
        let (mut e, mut m, me, dir) = setup_with("marginal", c);
        let id = "minecraft:iron_ingot";
        // A stack size with a trailing tail (quote only, nothing moves).
        let (count, pay, k) = (8_000..=20_000u32)
            .step_by(37)
            .find_map(|n| {
                let (pay, k) = m.value(id, n, false);
                (pay > 0 && k < n).then_some((n, pay, k))
            })
            .expect("a stack with trailing items");
        let mut b = bag(&[(id, count)], u32::MAX);
        let out = m.sell(&mut e, &me, &mut b, &[id]);
        assert_eq!(e.balance(ALEX), pay);
        assert_eq!(b.count(id), count - k, "{out:?}");
        assert!(
            out.iter().any(
                |o| matches!(o, Out::Styled(r, _) if r.starts_with(&format!("Sold {k} iron ingot")))
            ),
            "{out:?}"
        );
        assert!(
            out.iter().any(
                |o| matches!(o, Out::Styled(r, _) if r.contains("kept") && r.contains("saturated"))
            ),
            "{out:?}"
        );
        // Deeply saturated: melon slice flooded to the 1% floor pays
        // 0 coins for a whole stack of 64, so all of it is refused.
        m.moved("minecraft:melon_slice", 100_000, false);
        assert!((m.book.factor("minecraft:melon_slice") - 0.01).abs() < 1e-9);
        let before = e.balance(ALEX);
        let mut b = bag(&[("minecraft:melon_slice", 64)], u32::MAX);
        let out = m.sell(&mut e, &me, &mut b, &["melon_slice"]);
        assert_eq!(e.balance(ALEX), before);
        assert_eq!(b.count("minecraft:melon_slice"), 64);
        assert!(
            out.iter()
                .any(|o| matches!(o, Out::Styled(r, _) if r.starts_with("64 melon slice kept"))),
            "{out:?}"
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn pooling_fractions_still_sells_a_stack_but_never_a_losing_item() {
        // Melon slice: base 1, so one brings 0.8 coins — alone it pays
        // 0 coins and is returned; in a stack the fractions pool to the
        // stack's full payout, and only the fewest items reaching it go.
        let (mut e, mut m, me, dir) = setup_with("cheap", moving());
        let mut b = bag(&[("minecraft:melon_slice", 1)], u32::MAX);
        let out = m.sell(&mut e, &me, &mut b, &["melon_slice"]);
        assert_eq!(e.balance(ALEX), 0);
        assert_eq!(b.count("minecraft:melon_slice"), 1);
        assert!(
            out.iter().any(
                |o| matches!(o, Out::Styled(r, _) if r.contains("kept") && r.contains("under a coin in all"))
            ),
            "{out:?}"
        );
        let (pay, k) = m.value("minecraft:melon_slice", 10, false);
        assert!(pay > 0 && (1..=10).contains(&k), "{pay} {k}");
        let mut b = bag(&[("minecraft:melon_slice", 10)], u32::MAX);
        m.sell(&mut e, &me, &mut b, &["melon_slice"]);
        assert_eq!(e.balance(ALEX), pay);
        assert_eq!(b.count("minecraft:melon_slice"), 10 - k);
        // Sell-only rotten flesh (also base 1) sells the same way in a
        // stack of 64, for the stack's full payout.
        let (pay, k) = m.value("minecraft:rotten_flesh", 64, false);
        assert!(pay > 0 && (1..=64).contains(&k), "{pay} {k}");
        let before = e.balance(ALEX);
        let mut b = bag(&[("minecraft:rotten_flesh", 64)], u32::MAX);
        m.sell(&mut e, &me, &mut b, &["rotten_flesh"]);
        assert_eq!(e.balance(ALEX), before + pay);
        assert_eq!(b.count("minecraft:rotten_flesh"), 64 - k);
        // Sell-all includes them (their one-item quote rounds to 0, but
        // the stack pools): the same payout as selling them by name.
        let (pay, k) = m.value("minecraft:melon_slice", 10, false);
        let before = e.balance(ALEX);
        let mut b = bag(&[("minecraft:melon_slice", 10)], u32::MAX);
        m.sell(&mut e, &me, &mut b, &["all"]);
        assert_eq!(e.balance(ALEX), before + pay);
        assert_eq!(b.count("minecraft:melon_slice"), 10 - k);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_dumped_price_is_still_dear_to_buy() {
        let mut c = moving();
        c.dynamic.min_factor = 0.05;
        let (mut e, mut m, me, dir) = setup_with("dumped", c);
        let t0 = 1_800_000_000_000i64;
        e.now = t0;
        m.tick(t0);
        // Another player floods diamond to the 5% sell floor.
        m.moved("minecraft:diamond", 100_000, false);
        assert!((m.book.factor("minecraft:diamond") - 0.05).abs() < 1e-9);
        let p = m.price("minecraft:diamond");
        // Sold for a twentieth of base (under the spread), but bought at
        // the buy floor: the base price plus the spread, 240.
        assert!(p.sell <= 10, "{p:?}");
        assert!(p.buy >= 240, "{p:?}");
        // `/worth` shows the floored ask and the plain bid, not the mid.
        let worth = m
            .command(&mut e, &me, false, &mut bag(&[], 0), "worth diamond")
            .unwrap();
        assert_eq!(
            worth[1],
            smp_style::kv("Buy", "240 coins each", "green", None)
        );
        assert_eq!(
            worth[2],
            smp_style::kv("Sell", "8 coins each", "gold", None)
        );
        e.adjust("test_funds", me.uuid, 1_000_000, "").unwrap();
        let mut b = bag(&[], 64 * 36);
        let out = m.buy(&mut e, &me, &mut b, &["diamond", "10"]);
        assert_eq!(
            out[0],
            Out::Styled(
                "Bought 10 diamond at 240 coins each: 2,400 coins.".into(),
                "green"
            ),
            "{out:?}"
        );
        assert_eq!(e.balance(ALEX), 1_000_000 - 2_400);
        // The purchase still pushes the factor up its curve from the floor.
        let want = 0.05 * (10.0 * 0.005f64).exp();
        assert!((m.book.factor("minecraft:diamond") - want).abs() < 1e-6);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn preview_box_matches_sell_box_across_multi_item_and_shared_family_without_mutating() {
        use super::super::smp_recipes::Recipe;
        let mut c = moving();
        c.items.insert(
            "minecraft:diamond_block".into(),
            Price {
                buy: 1800,
                sell: 1800,
            },
        );
        let recipes = vec![
            Recipe {
                result: "minecraft:diamond_block".into(),
                count: 1,
                inputs: vec![(vec!["minecraft:diamond".into()], 9)],
            },
            Recipe {
                result: "minecraft:diamond".into(),
                count: 9,
                inputs: vec![(vec!["minecraft:diamond_block".into()], 1)],
            },
        ];
        let dir =
            std::env::temp_dir().join(format!("smp-market-preview-box-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        e.seen(ALEX, "Alex");
        let mut m = Market::new(c, &recipes);
        let me = Player {
            uuid: ALEX,
            name: "Alex".into(),
            may: super::super::smp_perm::Grants::NONE,
        };

        let mut counts = Counts::default();
        counts.0.insert("minecraft:diamond".into(), 64);
        counts.0.insert("minecraft:diamond_block".into(), 8);
        counts.0.insert("minecraft:iron_ingot".into(), 128);
        counts.0.insert("minecraft:bread".into(), 32); // buy-only, not bought

        let book_before = m.book.clone();
        let preview = m.preview_box(&counts);
        assert_eq!(
            m.book, book_before,
            "preview_box must not mutate market prices or state"
        );
        assert_eq!(preview.lines.len(), 3, "bread is buy-only and excluded");
        assert!(preview.total > 0);
        // Shared-family check: previewing diamond + diamond_block together must pay strictly less
        // than summing independent value() calls, because selling diamond moves the family factor.
        let indep = m.value("minecraft:diamond", 64, false).0
            + m.value("minecraft:diamond_block", 8, false).0
            + m.value("minecraft:iron_ingot", 128, false).0;
        assert!(
            preview.total < indep,
            "shared family must depress subsequent family member payout: {} vs {}",
            preview.total,
            indep
        );

        let bal_before = e.balance(ALEX);
        m.sell_box(&mut e, &me, &mut counts, 0, i64::MAX);
        assert_eq!(
            e.balance(ALEX) - bal_before,
            preview.total,
            "preview_box total must match sell_box exact coin payout"
        );
        assert_eq!(
            counts.count("minecraft:bread"),
            32,
            "unsellable items stay in counts"
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn preview_box_flags_low_market_price_below_25_percent_of_base() {
        let mut c = moving();
        c.dynamic.min_factor = 0.05;
        let (_e, mut m, _me, dir) = setup_with("preview-low", c);
        // Crash diamond to the 5% floor (effective sell ~4% of base < 25%).
        m.moved("minecraft:diamond", 100_000, false);
        let mut counts = Counts::default();
        counts.0.insert("minecraft:diamond".into(), 16);
        counts.0.insert("minecraft:iron_ingot".into(), 16);
        let preview = m.preview_box(&counts);
        let diamond = preview
            .lines
            .iter()
            .find(|l| l.id == "minecraft:diamond")
            .expect("diamond line");
        let iron = preview
            .lines
            .iter()
            .find(|l| l.id == "minecraft:iron_ingot")
            .expect("iron line");
        assert!(
            diamond.low_price,
            "crashed diamond must be flagged low_price"
        );
        assert!(!iron.low_price, "normal iron must not be flagged low_price");
        fs::remove_dir_all(dir).ok();
    }
}
