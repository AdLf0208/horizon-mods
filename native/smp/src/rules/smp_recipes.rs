// Whether the market's prices let anyone get rich by crafting: buying items,
// crafting or smelting them into others, and selling those for more than
// they cost. The cheapest way to get each item from the market is found over
// the recipes (Bellman-Ford: a recipe lowers its result's cost to what its
// inputs cost, until nothing changes); an item the market buys for more than
// that cost is a loop. Fuel is left out, so a loop is found even where the
// fuel would eat the profit. At runtime the server loads every active recipe
// (vanilla, content mods and data packs) from the Horizon mod host via
// `recipes_glue::load` and appends the container-emptying mechanics below.
// No game types. Added to the game as `game::smp_recipes`; also a module of
// this crate, for its tests.

use super::smp_market::Price;
use std::collections::BTreeMap;

/// A recipe: `count` of `result` from the ingredients, each a choice of
/// items (any one of them) and how many of it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Recipe {
    pub result: String,
    pub count: u32,
    pub inputs: Vec<(Vec<String>, u32)>,
}

/// An item the market buys for more than it costs to make from what the
/// market sells.
#[derive(Clone, Debug, PartialEq)]
pub struct Loop {
    pub item: String,
    /// What the market pays for one.
    pub sell: f64,
    /// The least one costs, bought or crafted.
    pub cost: f64,
}

/// Items used up in crafting that leave another item behind (their
/// `craft_remainder`): a cake eats three milk buckets and hands back three
/// empty buckets. Costing such an ingredient at its full price would miss
/// that the leftovers are themselves sellable.
const REMAINDERS: &[(&str, &str)] = &[
    ("minecraft:milk_bucket", "minecraft:bucket"),
    ("minecraft:water_bucket", "minecraft:bucket"),
    ("minecraft:lava_bucket", "minecraft:bucket"),
    ("minecraft:honey_bottle", "minecraft:glass_bottle"),
    ("minecraft:dragon_breath", "minecraft:glass_bottle"),
];

/// Conversions no crafting recipe describes: using an item empties it
/// (a milk bucket drinks to an empty bucket, a stew eats to a bowl).
/// The market's guards must see these or the empties are free money
/// whenever the filled form is priced under the empty one.
const EMPTYING: &[(&str, &str)] = &[
    ("minecraft:milk_bucket", "minecraft:bucket"),
    ("minecraft:water_bucket", "minecraft:bucket"),
    ("minecraft:lava_bucket", "minecraft:bucket"),
    ("minecraft:powder_snow_bucket", "minecraft:bucket"),
    ("minecraft:cod_bucket", "minecraft:bucket"),
    ("minecraft:salmon_bucket", "minecraft:bucket"),
    ("minecraft:tropical_fish_bucket", "minecraft:bucket"),
    ("minecraft:pufferfish_bucket", "minecraft:bucket"),
    ("minecraft:tadpole_bucket", "minecraft:bucket"),
    ("minecraft:axolotl_bucket", "minecraft:bucket"),
    ("minecraft:sulfur_cube_bucket", "minecraft:bucket"),
    ("minecraft:honey_bottle", "minecraft:glass_bottle"),
    ("minecraft:dragon_breath", "minecraft:glass_bottle"),
    ("minecraft:potion", "minecraft:glass_bottle"),
    ("minecraft:mushroom_stew", "minecraft:bowl"),
    ("minecraft:rabbit_stew", "minecraft:bowl"),
    ("minecraft:beetroot_soup", "minecraft:bowl"),
    ("minecraft:suspicious_stew", "minecraft:bowl"),
];

/// Container-emptying conversions no crafting grid describes (filled buckets
/// to empty buckets, bottles to glass bottles, stews to bowls).
pub fn emptying() -> Vec<Recipe> {
    EMPTYING
        .iter()
        .map(|(from, to)| Recipe {
            result: (*to).to_owned(),
            count: 1,
            inputs: vec![(vec![(*from).to_owned()], 1)],
        })
        .collect()
}

/// Normalizes a recipe's ingredient list: sorts and deduplicates each slot's
/// candidate items, merges identical candidate sets (summing their counts so
/// a 3x3 single-material craft collapses to one input group), and rejects
/// recipes with any empty choice set.
pub fn normalize_inputs(raw: Vec<(Vec<String>, u32)>) -> Option<Vec<(Vec<String>, u32)>> {
    let mut merged: BTreeMap<Vec<String>, u32> = BTreeMap::new();
    for (mut choices, n) in raw {
        if n == 0 {
            continue;
        }
        choices.retain(|c| !c.is_empty() && c != "minecraft:air");
        choices.sort();
        choices.dedup();
        if choices.is_empty() {
            return None;
        }
        let total = merged.entry(choices).or_default();
        *total = total.saturating_add(n);
    }
    (!merged.is_empty()).then(|| merged.into_iter().collect())
}

/// Appends [`emptying`] conversions to runtime recipes and deduplicates
/// identical rows (such as smelting/blasting/smoking/campfire copies of the
/// same conversion) in a deterministic order.
pub fn finalize(mut recipes: Vec<Recipe>) -> Vec<Recipe> {
    recipes.extend(emptying());
    recipes.sort();
    recipes.dedup();
    recipes
}

/// What using `item` in a recipe leaves behind, if anything.
pub(super) fn remainder_of(item: &str) -> Option<&'static str> {
    REMAINDERS
        .iter()
        .find(|(from, _)| *from == item)
        .map(|(_, to)| *to)
}

/// The least each item costs from the market: bought, or crafted from what
/// the market sells (absent: no way at all).
pub fn costs(prices: &BTreeMap<String, Price>, recipes: &[Recipe]) -> BTreeMap<String, f64> {
    let mut cost: BTreeMap<String, f64> = prices
        .iter()
        .filter(|(_, p)| p.buy > 0)
        .map(|(id, p)| (id.clone(), p.buy as f64))
        .collect();
    // Each round can only lower a cost; as many rounds as recipes is
    // Bellman-Ford's bound, and the loop stops as soon as nothing changes.
    for _ in 0..=recipes.len() {
        let mut changed = false;
        for r in recipes {
            if r.count == 0 {
                continue;
            }
            let mut total = 0.0;
            let mut makeable = true;
            for (choices, n) in &r.inputs {
                // An ingredient that leaves something behind (a milk
                // bucket returns its empty bucket) costs only what it
                // costs minus what the leftover sells for: a cake made
                // of three 11-coin milk buckets whose buckets resell for
                // 27 each is not a 42-coin cake. The emptying rows
                // themselves are excepted: there the leftover is the
                // result, and netting it would charge it twice.
                let best = choices
                    .iter()
                    .filter_map(|c| {
                        let have = cost.get(c)?;
                        let back = remainder_of(c)
                            .filter(|left| *left != r.result)
                            .and_then(|left| prices.get(left))
                            .filter(|p| p.sell > 0)
                            .map_or(0.0, |p| p.sell as f64);
                        Some(have - back)
                    })
                    .fold(f64::INFINITY, f64::min);
                if !best.is_finite() {
                    makeable = false;
                    break;
                }
                total += best * f64::from(*n);
            }
            if !makeable {
                continue;
            }
            let each = total / f64::from(r.count);
            let old = cost.get(&r.result).copied().unwrap_or(f64::INFINITY);
            if each < old - 1e-9 {
                cost.insert(r.result.clone(), each);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    cost
}

/// The items the market buys for more than they cost to get from it.
pub fn loops(prices: &BTreeMap<String, Price>, recipes: &[Recipe]) -> Vec<Loop> {
    let sells = prices
        .iter()
        .map(|(id, p)| (id.clone(), p.sell as f64))
        .collect();
    loops_at(prices, &sells, recipes)
}

/// [`loops`] with what a batch brings per item, unrounded: a recipe-linked
/// item pays a batch at once, so flooring one unit would hide a loop.
pub fn loops_at(
    prices: &BTreeMap<String, Price>,
    sells: &BTreeMap<String, f64>,
    recipes: &[Recipe],
) -> Vec<Loop> {
    let cost = costs(prices, recipes);
    sells
        .iter()
        .filter(|(_, sell)| **sell > 0.0)
        .filter_map(|(id, &sell)| {
            let c = *cost.get(id)?;
            (sell > c + 1e-9).then(|| Loop {
                item: id.clone(),
                sell,
                cost: c,
            })
        })
        .collect()
}

/// One ingredient slot in a recipe-linked decomposition: `num / den` units of
/// whichever candidate base item in `choices` currently has the lowest live
/// NPC sell price (usually a single item, e.g. `["minecraft:diamond"]`;
/// multiple items for tag-based slots like `#logs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IngredientSlot {
    pub choices: Vec<String>,
    pub num: u64,
    pub den: u64,
}

/// Cycle-proof recipe-linked NPC sell decomposition for a derived item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeLink {
    /// True for exact bidirectional storage conversions (`N× A ↔ 1× B`,
    /// including 3-tier `nugget ↔ ingot ↔ block` chains): pays 100%.
    /// False for one-way crafted/smelted/stonecut items: pays `recipe_salvage_percent`%.
    pub reversible: bool,
    /// Flattened base-item slots per 1 unit of the derived item.
    /// Every item in `choices` is a base item with `base.sell > 0` (never
    /// another derived item, so cycles are impossible). Empty when all
    /// cheapest ingredients have `base.sell == 0` (NPC sell = 0).
    pub slots: Vec<IngredientSlot>,
    /// Primary direct source for concise `/worth` display on reversible links
    /// (e.g. `("minecraft:diamond", 9, 1)` for `diamond_block`).
    pub display_source: Option<(String, u64, u64)>,
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rat(u64, u64);

impl Rat {
    fn new(num: u128, den: u128) -> Self {
        if num == 0 || den == 0 {
            return Self(0, 1);
        }
        let g = gcd_u128(num, den);
        let n = (num / g).min(u128::from(u64::MAX)) as u64;
        let d = (den / g).clamp(1, u128::from(u64::MAX)) as u64;
        Self(n, d)
    }

    fn mul(self, other: Self) -> Self {
        Self::new(
            u128::from(self.0).saturating_mul(u128::from(other.0)),
            u128::from(self.1).saturating_mul(u128::from(other.1)),
        )
    }

    fn add(self, other: Self) -> Self {
        if self.0 == 0 {
            return other;
        }
        if other.0 == 0 {
            return self;
        }
        let g = gcd_u128(u128::from(self.1), u128::from(other.1));
        let d1 = u128::from(self.1) / g;
        let d2 = u128::from(other.1) / g;
        let num = u128::from(self.0)
            .saturating_mul(d2)
            .saturating_add(u128::from(other.0).saturating_mul(d1));
        let den = u128::from(self.1).saturating_mul(d2);
        Self::new(num, den)
    }

    fn to_f64(self) -> f64 {
        self.0 as f64 / self.1.max(1) as f64
    }
}

#[derive(Clone, Debug)]
struct Decomp {
    raw_val: f64,
    derived: bool,
    slots: Vec<IngredientSlot>,
}

fn merge_slots(raw: Vec<IngredientSlot>) -> Vec<IngredientSlot> {
    let mut map: BTreeMap<Vec<String>, Rat> = BTreeMap::new();
    for mut slot in raw {
        if slot.num == 0 || slot.den == 0 || slot.choices.is_empty() {
            continue;
        }
        slot.choices.sort();
        slot.choices.dedup();
        let add = Rat::new(u128::from(slot.num), u128::from(slot.den));
        map.entry(slot.choices)
            .and_modify(|r| *r = r.add(add))
            .or_insert(add);
    }
    map.into_iter()
        .filter(|(_, r)| r.0 > 0)
        .map(|(choices, r)| IngredientSlot {
            choices,
            num: r.0,
            den: r.1,
        })
        .collect()
}

fn depends_on(decomp: &Decomp, target: &str) -> bool {
    decomp
        .slots
        .iter()
        .any(|s| s.choices.iter().any(|c| c == target))
}

fn has_derived_ref(slots: &[IngredientSlot], best: &BTreeMap<String, Decomp>) -> bool {
    slots.iter().any(|s| {
        s.choices
            .iter()
            .any(|c| best.get(c).is_some_and(|d| d.derived))
    })
}

/// Computes the cycle-proof recipe-linked NPC sell decomposition graph for
/// Option B (`market.recipe_sell == true`).
///
/// - Exact bidirectional `N:1` storage conversions (`N× A ↔ 1× B`, `N > 1`,
///   including 3-tier `nugget ↔ ingot ↔ block` chains) pin the unit/middle
///   canonical item as a base curve and decompose the compressed block (and
///   nugget) to it at `100%` (`reversible = true`).
/// - Exact `1:1` bidirectional cycles (e.g. `cobblestone ↔ stone`) pin both
///   items as base curves.
/// - One-way crafted/smelted/stonecut items pick their cheapest ingredient
///   decomposition (anti-stonecutter / anti-substitute exploit) and flatten
///   transitively to base items (`reversible = false`, paid at `salvage_percent`%).
pub fn decompose(
    items: &BTreeMap<String, Price>,
    recipes: &[Recipe],
    salvage_percent: u32,
) -> BTreeMap<String, RecipeLink> {
    use std::collections::{BTreeSet, VecDeque};

    // 1. Collect single-input, single-choice conversions for reversible & 1:1 detection.
    let mut single_in: BTreeMap<(&str, &str), Vec<(u32, u32)>> = BTreeMap::new();
    for r in recipes {
        if r.count == 0 || r.inputs.len() != 1 || r.inputs[0].0.len() != 1 {
            continue;
        }
        let src = r.inputs[0].0[0].as_str();
        let dst = r.result.as_str();
        if src != dst && r.inputs[0].1 > 0 {
            single_in
                .entry((src, dst))
                .or_default()
                .push((r.inputs[0].1, r.count));
        }
    }

    // Detect exact bidirectional N:1 pairs (N > 1): N× A -> 1× B and 1× B -> N× A.
    let mut rev_adj: BTreeMap<String, Vec<(String, Rat)>> = BTreeMap::new();
    let mut in_deg: BTreeMap<String, usize> = BTreeMap::new();
    let mut out_deg: BTreeMap<String, usize> = BTreeMap::new();
    for (&(a, b), pairs) in &single_in {
        for &(in_c, out_c) in pairs {
            if out_c == 1
                && in_c > 1
                && single_in
                    .get(&(b, a))
                    .is_some_and(|rev| rev.iter().any(|&(in2, out2)| in2 == 1 && out2 == in_c))
            {
                rev_adj
                    .entry(a.to_owned())
                    .or_default()
                    .push((b.to_owned(), Rat(u64::from(in_c), 1)));
                rev_adj
                    .entry(b.to_owned())
                    .or_default()
                    .push((a.to_owned(), Rat(1, u64::from(in_c))));
                *out_deg.entry(a.to_owned()).or_default() += 1;
                *in_deg.entry(b.to_owned()).or_default() += 1;
            }
        }
    }
    for edges in rev_adj.values_mut() {
        edges.sort_by(|a, b| a.0.cmp(&b.0));
        edges.dedup_by(|a, b| a.0 == b.0);
    }

    let mut pinned_base: BTreeSet<String> = BTreeSet::new();
    let mut rev_links: BTreeMap<String, (String, Rat)> = BTreeMap::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let rev_nodes: Vec<String> = rev_adj.keys().cloned().collect();
    for start in rev_nodes {
        if !visited.insert(start.clone()) {
            continue;
        }
        let mut comp = Vec::new();
        let mut q = VecDeque::new();
        q.push_back(start);
        while let Some(u) = q.pop_front() {
            comp.push(u.clone());
            if let Some(neighbors) = rev_adj.get(&u) {
                for (v, _) in neighbors {
                    if visited.insert(v.clone()) {
                        q.push_back(v.clone());
                    }
                }
            }
        }
        comp.sort();
        // Canonical root: middle tier in a 3-tier chain (nugget <-> ingot <-> block),
        // else unit tier (in-degree 0, e.g. diamond in diamond <-> diamond_block).
        let is_sellable = |id: &String| items.get(id).is_some_and(|p| p.sell > 0);
        let root = comp
            .iter()
            .find(|u| {
                in_deg.get(*u).copied().unwrap_or(0) > 0
                    && out_deg.get(*u).copied().unwrap_or(0) > 0
                    && is_sellable(u)
            })
            .or_else(|| {
                comp.iter().find(|u| {
                    in_deg.get(*u).copied().unwrap_or(0) > 0
                        && out_deg.get(*u).copied().unwrap_or(0) > 0
                        && items.contains_key(*u)
                })
            })
            .or_else(|| {
                comp.iter()
                    .find(|u| in_deg.get(*u).copied().unwrap_or(0) == 0 && is_sellable(u))
            })
            .or_else(|| {
                comp.iter()
                    .find(|u| in_deg.get(*u).copied().unwrap_or(0) == 0 && items.contains_key(*u))
            })
            .cloned();
        let Some(root) = root else {
            continue;
        };
        pinned_base.insert(root.clone());
        let mut ratios: BTreeMap<String, Rat> = BTreeMap::new();
        ratios.insert(root.clone(), Rat(1, 1));
        let mut bfs = VecDeque::new();
        bfs.push_back(root.clone());
        while let Some(u) = bfs.pop_front() {
            let cur = ratios[&u];
            if let Some(neighbors) = rev_adj.get(&u) {
                for (v, mult) in neighbors {
                    if !ratios.contains_key(v) {
                        ratios.insert(v.clone(), cur.mul(*mult));
                        bfs.push_back(v.clone());
                    }
                }
            }
        }
        for (u, ratio) in ratios {
            if u != root {
                rev_links.insert(u, (root.clone(), ratio));
            }
        }
    }

    // 2. Pin 1:1 bidirectional cycles (e.g. cobblestone <-> stone) as base items.
    for (&(a, b), pairs) in &single_in {
        if pairs.iter().any(|&(in_c, out_c)| in_c == 1 && out_c == 1)
            && single_in
                .get(&(b, a))
                .is_some_and(|rev| rev.iter().any(|&(in2, out2)| in2 == 1 && out2 == 1))
        {
            pinned_base.insert(a.to_owned());
            pinned_base.insert(b.to_owned());
        }
    }

    // 3. Seed base items and reversible links.
    let mut best: BTreeMap<String, Decomp> = BTreeMap::new();
    for (u, p) in items {
        if let Some((root, ratio)) = rev_links.get(u) {
            let root_sell = items.get(root).map_or(0, |rp| rp.sell);
            let slots = if root_sell > 0 {
                vec![IngredientSlot {
                    choices: vec![root.clone()],
                    num: ratio.0,
                    den: ratio.1,
                }]
            } else {
                Vec::new()
            };
            best.insert(
                u.clone(),
                Decomp {
                    raw_val: ratio.to_f64() * root_sell as f64,
                    derived: true,
                    slots,
                },
            );
        } else if p.sell > 0 {
            best.insert(
                u.clone(),
                Decomp {
                    raw_val: p.sell as f64,
                    derived: false,
                    slots: vec![IngredientSlot {
                        choices: vec![u.clone()],
                        num: 1,
                        den: 1,
                    }],
                },
            );
        } else {
            best.insert(
                u.clone(),
                Decomp {
                    raw_val: 0.0,
                    derived: false,
                    slots: Vec::new(),
                },
            );
        }
    }

    // 4. Bellman-Ford minimum-cost decomposition for one-way recipes.
    let haircut = f64::from(salvage_percent.clamp(1, 100)) / 100.0;
    let max_rounds = recipes.len().clamp(1, 32);
    for _ in 0..max_rounds {
        let mut changed = false;
        for r in recipes {
            if r.count == 0 || pinned_base.contains(&r.result) || rev_links.contains_key(&r.result)
            {
                continue;
            }
            // Items whose sell side is closed in config stay non-sellable base 0.
            if items.get(&r.result).is_some_and(|p| p.sell <= 0) {
                continue;
            }
            let mut tot_val = 0.0;
            let mut raw_slots: Vec<IngredientSlot> = Vec::new();
            let mut makeable = true;
            for (choices, n) in &r.inputs {
                let mut cands: Vec<(f64, &String)> = Vec::new();
                for c in choices {
                    if c == &r.result {
                        continue;
                    }
                    let Some(d) = best.get(c) else {
                        continue;
                    };
                    if depends_on(d, &r.result) {
                        continue;
                    }
                    let rem = remainder_of(c)
                        .filter(|left| *left != r.result)
                        .and_then(|left| best.get(left))
                        .map_or(0.0, |ld| ld.raw_val);
                    let eff = (d.raw_val - rem).max(0.0);
                    cands.push((eff, c));
                }
                if cands.is_empty() {
                    makeable = false;
                    break;
                }
                cands.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(b.1)));
                let min_c = cands[0].0;
                tot_val += min_c * f64::from(*n);
                if min_c <= 1e-9 {
                    // Cheapest choice has 0 sell value (e.g. cobblestone/furnace).
                    continue;
                }
                let tied: Vec<&String> = cands
                    .iter()
                    .take_while(|(v, _)| (*v - min_c).abs() <= 1e-9)
                    .map(|(_, c)| *c)
                    .collect();
                let scale = Rat::new(u128::from(*n), u128::from(r.count));
                // If all tied-cheapest choices decompose to a single slot with the
                // same rational ratio (e.g. all 8 wood logs at 1/1, or all 8 wood
                // planks at 1/4), pool their base choices into one slot so live
                // quoting always picks the cheapest drifted curve!
                let first_slots = &best[tied[0]].slots;
                if first_slots.len() == 1
                    && tied.iter().all(|c| {
                        let s = &best[*c].slots;
                        s.len() == 1
                            && s[0].num == first_slots[0].num
                            && s[0].den == first_slots[0].den
                    })
                {
                    let mut pooled = Vec::new();
                    for c in &tied {
                        pooled.extend(best[*c].slots[0].choices.iter().cloned());
                    }
                    let ratio = Rat(first_slots[0].num, first_slots[0].den).mul(scale);
                    raw_slots.push(IngredientSlot {
                        choices: pooled,
                        num: ratio.0,
                        den: ratio.1,
                    });
                } else {
                    for s in first_slots {
                        let ratio = Rat(s.num, s.den).mul(scale);
                        raw_slots.push(IngredientSlot {
                            choices: s.choices.clone(),
                            num: ratio.0,
                            den: ratio.1,
                        });
                    }
                }
            }
            if !makeable {
                continue;
            }
            let raw_val = tot_val / f64::from(r.count);
            let slots = merge_slots(raw_slots);
            let adopt = match best.get(&r.result) {
                None => true,
                Some(cur) if !cur.derived => raw_val * haircut <= cur.raw_val + 1e-9,
                Some(cur) => {
                    raw_val < cur.raw_val - 1e-9
                        || ((raw_val - cur.raw_val).abs() <= 1e-9
                            && slots != cur.slots
                            && has_derived_ref(&cur.slots, &best))
                }
            };
            if adopt {
                best.insert(
                    r.result.clone(),
                    Decomp {
                        raw_val,
                        derived: true,
                        slots,
                    },
                );
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // 5. Emit RecipeLinks for all derived configured items, ensuring every slot
    //    references only base items.
    let mut out = BTreeMap::new();
    for (id, p) in items {
        if p.sell <= 0 {
            continue;
        }
        let Some(d) = best.get(id) else {
            continue;
        };
        if !d.derived {
            continue;
        }
        let (reversible, display_source) = match rev_links.get(id) {
            Some((root, ratio)) => (true, Some((root.clone(), ratio.0, ratio.1))),
            None => (false, None),
        };
        let slots = flatten_slots(&d.slots, &best, 0);
        out.insert(
            id.clone(),
            RecipeLink {
                reversible,
                slots,
                display_source,
            },
        );
    }
    out
}

fn flatten_slots(
    slots: &[IngredientSlot],
    best: &BTreeMap<String, Decomp>,
    depth: u32,
) -> Vec<IngredientSlot> {
    if depth >= 16 || !has_derived_ref(slots, best) {
        return slots.to_vec();
    }
    let mut out = Vec::new();
    for s in slots {
        let scale = Rat(s.num, s.den);
        let mut base_choices = Vec::new();
        let mut derived_subs: Vec<&Decomp> = Vec::new();
        for c in &s.choices {
            match best.get(c) {
                Some(d) if d.derived => derived_subs.push(d),
                _ => base_choices.push(c.clone()),
            }
        }
        if derived_subs.is_empty() {
            out.push(s.clone());
            continue;
        }
        if !base_choices.is_empty() {
            out.push(IngredientSlot {
                choices: base_choices,
                num: s.num,
                den: s.den,
            });
            continue;
        }
        // All choices in this slot became derived: expand from their flattened slots.
        if let Some(first) = derived_subs.first() {
            if first.slots.len() == 1
                && derived_subs.iter().all(|d| {
                    d.slots.len() == 1
                        && d.slots[0].num == first.slots[0].num
                        && d.slots[0].den == first.slots[0].den
                })
            {
                let mut pooled = Vec::new();
                for d in &derived_subs {
                    pooled.extend(d.slots[0].choices.iter().cloned());
                }
                let ratio = Rat(first.slots[0].num, first.slots[0].den).mul(scale);
                out.push(IngredientSlot {
                    choices: pooled,
                    num: ratio.0,
                    den: ratio.1,
                });
            } else {
                for sub in &first.slots {
                    let ratio = Rat(sub.num, sub.den).mul(scale);
                    out.push(IngredientSlot {
                        choices: sub.choices.clone(),
                        num: ratio.0,
                        den: ratio.1,
                    });
                }
            }
        }
    }
    flatten_slots(&merge_slots(out), best, depth + 1)
}

/// Effective base prices when `recipe_sell` is active: each derived item's sell
/// price is replaced with its recipe-linked salvage/reversible value (capped by
/// its buy price) so [`loops`] checks for true buy→craft→sell exploits without
/// disabling legitimately derived items like `smoker`.
pub fn effective_sell_prices(
    items: &BTreeMap<String, Price>,
    links: &BTreeMap<String, RecipeLink>,
    salvage_percent: u32,
) -> BTreeMap<String, f64> {
    let haircut = f64::from(salvage_percent.clamp(1, 100)) / 100.0;
    let sell_of = |id: &str| items.get(id).map_or(0.0, |p| p.sell as f64);
    items
        .iter()
        .map(|(id, p)| {
            let sell = if p.sell <= 0 {
                0.0
            } else if let Some(link) = links.get(id) {
                let raw: f64 = link
                    .slots
                    .iter()
                    .map(|s| {
                        let unit = s
                            .choices
                            .iter()
                            .filter(|c| items.contains_key(*c))
                            .map(|c| net_of_container(id, c, sell_of))
                            .fold(f64::INFINITY, f64::min);
                        if unit.is_finite() {
                            unit * (s.num as f64 / s.den.max(1) as f64)
                        } else {
                            0.0
                        }
                    })
                    .sum();
                let eff = raw * if link.reversible { 1.0 } else { haircut };
                if p.buy > 0 {
                    eff.min(p.buy as f64)
                } else {
                    eff
                }
            } else {
                p.sell as f64
            };
            (id.clone(), sell)
        })
        .collect()
}

/// What one `ingredient` used up in making `item` is worth: its value, less
/// that of the container the recipe hands back (the player still has it, and
/// can sell it too).
pub(super) fn net_of_container(item: &str, ingredient: &str, value: impl Fn(&str) -> f64) -> f64 {
    let back = remainder_of(ingredient)
        .filter(|left| *left != item)
        .map_or(0.0, &value);
    (value(ingredient) - back).max(0.0)
}

#[cfg(test)]
/// An ingredient of a recipe file: an item, a `#tag`, or a list of either,
/// as the items it allows (`tags` maps a tag to its items, tags in tags
/// resolved).
fn choices(v: &serde_json::Value, tags: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    match v {
        serde_json::Value::String(s) => match s.strip_prefix('#') {
            Some(tag) => tags.get(tag).cloned().unwrap_or_default(),
            None => vec![s.clone()],
        },
        serde_json::Value::Array(a) => a.iter().flat_map(|x| choices(x, tags)).collect(),
        serde_json::Value::Object(o) => o
            .get("item")
            .or_else(|| o.get("tag"))
            .map(|x| choices(x, tags))
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
/// A recipe JSON file (`data/minecraft/recipe/*.json`) as a recipe, for the
/// optional local-data test (`SMP_VANILLA_DATA`).
pub fn parse(json: &serde_json::Value, tags: &BTreeMap<String, Vec<String>>) -> Option<Recipe> {
    let kind = json.get("type")?.as_str()?;
    let result = json.get("result")?;
    let (result, count) = match result {
        serde_json::Value::String(s) => (s.clone(), 1),
        r => (
            r.get("id")?.as_str()?.to_owned(),
            r.get("count").and_then(|c| c.as_u64()).unwrap_or(1) as u32,
        ),
    };
    let one = |key: &str| json.get(key).map(|v| (choices(v, tags), 1));
    let raw: Vec<(Vec<String>, u32)> = match kind.strip_prefix("minecraft:")? {
        "crafting_shaped" => {
            let key = json.get("key")?.as_object()?;
            let mut counts: BTreeMap<char, u32> = BTreeMap::new();
            for row in json.get("pattern")?.as_array()? {
                for c in row.as_str()?.chars().filter(|c| *c != ' ') {
                    *counts.entry(c).or_default() += 1;
                }
            }
            counts
                .into_iter()
                .map(|(c, n)| Some((choices(key.get(&c.to_string())?, tags), n)))
                .collect::<Option<_>>()?
        }
        "crafting_shapeless" => json
            .get("ingredients")?
            .as_array()?
            .iter()
            .map(|i| (choices(i, tags), 1))
            .collect(),
        "crafting_transmute" => vec![one("input")?, one("material")?],
        "crafting_dye" => vec![one("target")?, one("dye")?],
        "crafting_decorated_pot" => vec![one("back")?, one("left")?, one("right")?, one("front")?],
        "crafting_imbue" => vec![(choices(json.get("material")?, tags), 8), one("source")?],
        "crafting_special_firework_rocket" => vec![one("shell")?, one("fuel")?],
        "smelting" | "blasting" | "smoking" | "campfire_cooking" | "stonecutting" => {
            vec![one("ingredient")?]
        }
        "smithing_transform" => vec![one("template")?, one("base")?, one("addition")?],
        _ => return None,
    };
    let inputs = normalize_inputs(raw)?;
    Some(Recipe {
        result,
        count,
        inputs,
    })
}

#[cfg(test)]
/// Item tags (`data/minecraft/tags/item/*.json`, by name: `logs`) resolved
/// into items, as `minecraft:logs` → items.
pub fn resolve_tags(raw: &BTreeMap<String, Vec<String>>) -> BTreeMap<String, Vec<String>> {
    fn expand(name: &str, raw: &BTreeMap<String, Vec<String>>, depth: u32, out: &mut Vec<String>) {
        let Some(values) = raw.get(name) else {
            return;
        };
        for v in values {
            match v.strip_prefix('#') {
                Some(t) if depth < 16 => expand(t, raw, depth + 1, out),
                Some(_) => {}
                None => out.push(v.clone()),
            }
        }
    }
    raw.keys()
        .map(|name| {
            let mut out = Vec::new();
            expand(name, raw, 0, &mut out);
            (name.clone(), out)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::smp_market::{Config, Market};
    use super::*;
    use std::path::PathBuf;

    fn prices(list: &[(&str, i64, i64)]) -> BTreeMap<String, Price> {
        list.iter()
            .map(|(id, buy, sell)| {
                let full = if id.contains(':') {
                    (*id).to_owned()
                } else {
                    format!("test:{id}")
                };
                (
                    full,
                    Price {
                        buy: *buy,
                        sell: *sell,
                    },
                )
            })
            .collect()
    }

    fn recipe(result: &str, count: u32, inputs: &[(&[&str], u32)]) -> Recipe {
        let qualify = |id: &str| {
            if id.contains(':') {
                id.to_owned()
            } else {
                format!("test:{id}")
            }
        };
        Recipe {
            result: qualify(result),
            count,
            inputs: normalize_inputs(
                inputs
                    .iter()
                    .map(|(choices, n)| (choices.iter().map(|c| qualify(c)).collect(), *n))
                    .collect(),
            )
            .unwrap(),
        }
    }

    /// Purely synthetic recipe fixture with invented `test:*` IDs and invented
    /// quantities covering compression, decompression, single-material crafts,
    /// multi-ingredient crafts, choice inputs, container remainders, and
    /// unpriced intermediates.
    fn sample_recipes() -> Vec<Recipe> {
        finalize(vec![
            recipe("cube_a", 1, &[(&["bar_a"], 7)]),
            recipe("bar_a", 7, &[(&["cube_a"], 1)]),
            recipe("cube_b", 1, &[(&["bar_b"], 5)]),
            recipe("bar_b", 5, &[(&["cube_b"], 1)]),
            recipe("cart", 1, &[(&["bar_a"], 4)]),
            recipe("vat", 1, &[(&["bar_a"], 6)]),
            recipe("grate", 3, &[(&["bar_c"], 5)]),
            recipe("pick", 1, &[(&["gem"], 2), (&["rod"], 3)]),
            recipe("loaf", 1, &[(&["grain"], 4)]),
            recipe("biscuit", 6, &[(&["grain"], 3), (&["bean"], 2)]),
            recipe(
                "pudding",
                1,
                &[(&["minecraft:milk_bucket"], 2), (&["spice"], 5)],
            ),
            recipe("board", 5, &[(&["timber_a", "timber_b"], 1)]),
            recipe("rod", 6, &[(&["board"], 3)]),
            recipe("bundle", 1, &[(&["leaf"], 8)]),
            recipe("leaf", 8, &[(&["bundle"], 1)]),
            recipe("masonry", 1, &[(&["clay_tile"], 5)]),
            recipe("half_tile", 4, &[(&["masonry"], 2)]),
        ])
    }

    #[test]
    fn a_block_sold_dearer_than_its_ingots_is_a_loop() {
        let graph = sample_recipes();
        // 7 bar_a at 30 make a cube_a the market would buy for 250.
        let p = prices(&[("bar_a", 30, 8), ("cube_a", 0, 250)]);
        let found = loops(&p, &graph);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].item, "test:cube_a");
        assert!((found[0].cost - 210.0).abs() < 1e-9);
        // The other way: a cheap cube_a uncrafted into bar_a the market buys.
        let p = prices(&[("bar_a", 30, 8), ("cube_a", 49, 0)]);
        let found = loops(&p, &graph);
        assert_eq!(found[0].item, "test:bar_a", "{found:?}");
    }

    #[test]
    fn multi_step_and_choice_chains_are_detected_as_loops() {
        let graph = sample_recipes();
        // 4 grain at 1 -> 1 loaf bought for 5.
        let p = prices(&[("grain", 1, 0), ("loaf", 6, 5)]);
        assert_eq!(loops(&p, &graph)[0].item, "test:loaf");
        // Choice input (timber_a | timber_b): 1 timber at 5 -> 5 boards (cost 1 each), sold for 2.
        let p = prices(&[("timber_b", 5, 1), ("board", 0, 2)]);
        assert_eq!(loops(&p, &graph)[0].item, "test:board");
        // Through two recipes: 1 timber (cost 5) -> 5 boards (1 each) -> 3 boards make 6 rods (0.5 each).
        let p = prices(&[("timber_a", 5, 1), ("rod", 0, 1)]);
        assert_eq!(loops(&p, &graph)[0].item, "test:rod");
    }

    #[test]
    fn the_default_prices_have_no_loop() {
        let config = Config::default();
        assert_eq!(loops(&config.items, &emptying()), []);
        // One price an item (spread 0), or one side closed.
        for (id, p) in &config.items {
            assert!(
                p.buy == 0 || p.sell == 0 || p.sell == p.buy,
                "{id} sells for {} and buys for {}",
                p.sell,
                p.buy
            );
        }
    }

    #[test]
    fn crafting_and_uncrafting_loops_are_found_and_closed() {
        let graph = sample_recipes();
        // Single-material crafts, multi-ingredient crafts, remainder-bearing
        // recipes, and uncrafting loops must all be flagged and closed.
        let p = prices(&[
            ("bar_a", 9, 9),
            ("cart", 50, 50),
            ("vat", 70, 70),
            ("grain", 2, 2),
            ("bean", 3, 3),
            ("biscuit", 3, 3),
            ("minecraft:bucket", 40, 40),
            ("minecraft:milk_bucket", 12, 12),
            ("spice", 4, 4),
            ("pudding", 60, 60),
            ("bundle", 16, 16),
            ("leaf", 4, 4),
        ]);
        let all = loops(&p, &graph);
        let found: Vec<&str> = all.iter().map(|l| l.item.as_str()).collect();
        for item in [
            "test:cart",
            "test:vat",
            "test:biscuit",
            "minecraft:bucket",
            "test:pudding",
            "test:leaf",
        ] {
            assert!(found.contains(&item), "{item} not flagged: {found:?}");
        }
        let mut config = Config {
            items: p,
            ..Config::default()
        };
        super::super::smp_market::validate(&mut config, &graph);
        for item in [
            "test:cart",
            "test:vat",
            "test:biscuit",
            "minecraft:bucket",
            "test:pudding",
            "test:leaf",
        ] {
            assert_eq!(
                config.items.get(item).map_or(0, |price| price.sell),
                0,
                "{item} still sellable"
            );
        }
    }

    #[test]
    fn a_recipe_that_hands_back_its_container_is_not_free_money() {
        let graph = sample_recipes();
        // Container (bucket) priced at 40, filled form (milk_bucket) at 12,
        // pudding priced at its plain ingredient sum (2*12 + 5*4 = 44):
        // without remainder netting pudding looks break-even, but emptying
        // returns buckets worth 40 and pudding returns two buckets, so both
        // sell sides must close.
        let mut config = Config {
            items: prices(&[
                ("minecraft:bucket", 40, 40),
                ("minecraft:milk_bucket", 12, 12),
                ("spice", 4, 4),
                ("pudding", 44, 44),
            ]),
            ..Config::default()
        };
        super::super::smp_market::validate(&mut config, &graph);
        for item in ["minecraft:bucket", "test:pudding"] {
            assert_eq!(
                config.items.get(item).map_or(0, |price| price.sell),
                0,
                "{item} still sellable"
            );
        }
    }

    #[test]
    fn a_returned_container_comes_off_the_crafted_items_value() {
        let mut graph = emptying();
        graph.push(recipe(
            "minecraft:sugar",
            3,
            &[(&["minecraft:honey_bottle"], 1)],
        ));
        let mut config = Config {
            items: prices(&[
                ("minecraft:honey_bottle", 5, 5),
                ("minecraft:glass_bottle", 2, 2),
                ("minecraft:sugar", 2, 2),
            ]),
            recipe_sell: true,
            ..Config::default()
        };
        config.dynamic.enabled = false;
        super::super::smp_market::validate(&mut config, &graph);
        let market = Market::new(config, &graph);
        // One honey bottle (5) crafts 3 sugar and hands the glass bottle back.
        for crafts in [1, 100] {
            let paid = market.value("minecraft:sugar", 3 * crafts, false).0
                + market.value("minecraft:glass_bottle", crafts, false).0;
            assert!(paid <= 5 * i64::from(crafts), "{crafts}: {paid}");
        }
    }

    #[test]
    fn buying_a_cheaply_listed_crafted_item_and_selling_it_back_never_earns() {
        // As cake and its three full milk buckets: less the buckets handed
        // back it is worth about its price, so it is linked, while the milk
        // alone is worth several times that.
        let graph = [recipe("test:cake", 1, &[(&["minecraft:milk_bucket"], 3)])];
        let mut config = Config {
            items: prices(&[
                ("cake", 18, 18),
                ("minecraft:milk_bucket", 56, 56),
                ("minecraft:bucket", 50, 50),
            ]),
            recipe_sell: true,
            ..Config::default()
        };
        config.dynamic.spread_percent = 35.0;
        super::super::smp_market::validate(&mut config, &graph);
        assert!(
            Market::new(config.clone(), &graph)
                .recipe_link("test:cake")
                .is_some()
        );
        for count in [1, 36, 64, 2304] {
            let mut market = Market::new(config.clone(), &graph);
            let mut coins = 0;
            for _ in 0..3 {
                coins -= market.value("test:cake", count, true).0;
                market.moved("test:cake", count, true);
                let (paid, sold) = market.value("test:cake", count, false);
                coins += paid;
                market.moved("test:cake", sold, false);
                assert!(coins < 0, "{count}: {coins}");
            }
        }
    }

    #[test]
    fn emptying_a_container_does_not_charge_its_leftover_twice() {
        let graph = emptying();
        // Empty container priced below its filled form: emptying costs the
        // filled price, not filled minus empty, so legitimate containers stay
        // sellable.
        let mut config = Config {
            items: prices(&[
                ("minecraft:bucket", 27, 27),
                ("minecraft:milk_bucket", 30, 30),
                ("minecraft:glass_bottle", 3, 3),
                ("minecraft:honey_bottle", 5, 5),
            ]),
            ..Config::default()
        };
        super::super::smp_market::validate(&mut config, &graph);
        for (item, sell) in [
            ("minecraft:bucket", 27),
            ("minecraft:milk_bucket", 30),
            ("minecraft:glass_bottle", 3),
            ("minecraft:honey_bottle", 5),
        ] {
            assert_eq!(
                config.items.get(item).map_or(0, |price| price.sell),
                sell,
                "{item} wrongly closed"
            );
        }
    }

    #[test]
    fn validate_leaves_no_loop_in_a_fuzzed_price_list() {
        // Every item any synthetic recipe mentions, at pseudo-random
        // prices (some sides closed): after `validate`, no sell side may
        // exceed the cheapest crafted cost, whatever list a server runs.
        let mut seed = 0x5eed_u64;
        let mut rand = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed >> 33
        };
        let graph = sample_recipes();
        let mut ids = std::collections::BTreeSet::new();
        for r in &graph {
            ids.insert(r.result.clone());
            for (choices, _) in &r.inputs {
                ids.extend(choices.iter().cloned());
            }
        }
        let mut config = Config {
            items: ids
                .into_iter()
                .map(|id| {
                    (
                        id,
                        Price {
                            buy: (rand() % 40) as i64,
                            sell: (rand() % 40) as i64,
                        },
                    )
                })
                .collect(),
            ..Config::default()
        };
        let closed = super::super::smp_market::validate(&mut config, &graph);
        assert!(
            closed.iter().any(|l| l.contains("won't buy it")),
            "the fuzzed list closed nothing; the test would pass vacuously"
        );
        assert_eq!(
            loops(&config.items, &graph),
            [],
            "validate left a crafting loop open"
        );
    }

    #[test]
    fn single_ingredient_conversions_share_a_factor_but_multi_ingredient_crafts_do_not() {
        let graph = sample_recipes();
        // Single-ingredient conversions (`cart` from `bar_a`, `grate` from
        // `bar_c`) share a moving factor; multi-ingredient `pick` (`gem` +
        // `rod`) does not link its inputs or output.
        let p = prices(&[
            ("bar_c", 3, 3),
            ("grate", 12, 12),
            ("bar_a", 9, 9),
            ("cart", 50, 50),
            ("gem", 200, 200),
            ("pick", 300, 300),
        ]);
        let groups = super::super::smp_market::families(&p, &graph);
        let kin = |a: &str, b: &str| {
            groups
                .iter()
                .any(|g| g.iter().any(|x| x == a) && g.iter().any(|x| x == b))
        };
        assert!(kin("test:bar_c", "test:grate"), "{groups:?}");
        assert!(kin("test:bar_a", "test:cart"), "{groups:?}");
        assert!(!kin("test:bar_a", "test:gem"), "{groups:?}");
        assert!(!kin("test:gem", "test:pick"), "{groups:?}");
    }

    #[test]
    fn priced_items_linked_through_unpriced_intermediate_share_a_factor() {
        let graph = sample_recipes();
        // `clay_tile` and `half_tile` are priced, while `masonry` is NOT in
        // the price list. Single-input connectivity must still union through
        // `masonry` and return only the priced members.
        let p = prices(&[("clay_tile", 2, 2), ("half_tile", 4, 4), ("gem", 200, 200)]);
        let groups = super::super::smp_market::families(&p, &graph);
        assert_eq!(
            groups,
            vec![vec![
                "test:clay_tile".to_owned(),
                "test:half_tile".to_owned()
            ]],
            "{groups:?}"
        );
    }

    #[test]
    fn apply_recipes_on_reload_closes_new_loops_and_links_families() {
        let mut config = Config {
            items: prices(&[
                ("clay_tile", 2, 2),
                ("half_tile", 4, 4),
                ("bar_a", 9, 9),
                ("cart", 50, 50),
            ]),
            ..Config::default()
        };
        // Opened before a datapack adds recipes.
        super::super::smp_market::validate(&mut config, &[]);
        let mut market = Market::new(config, &[]);
        market.book.items.insert(
            "test:clay_tile".into(),
            super::super::smp_market_prices::Track {
                factor: 0.4,
                ..Default::default()
            },
        );
        assert_eq!(market.book.factor("test:half_tile"), 1.0);

        // Reload introduces the recipes: cart's sell side closes and
        // half_tile links to clay_tile at the lower factor (never raising clay_tile).
        let graph = sample_recipes();
        let problems = market.apply_recipes(&graph);
        assert!(
            problems
                .iter()
                .any(|l| l.contains("test:cart") && l.contains("won't buy it")),
            "{problems:?}"
        );
        assert_eq!(market.config.items["test:cart"].sell, 0);
        assert_eq!(market.book.factor("test:clay_tile"), 0.4);
        assert_eq!(market.book.factor("test:half_tile"), 0.4);
    }

    #[test]
    fn recipe_files_read_as_recipes() {
        let tags = resolve_tags(
            &[
                ("test:boards", vec!["test:board_a", "#test:x"]),
                ("test:x", vec![]),
                ("test:timbers", vec!["test:timber_a", "test:timber_b"]),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.into_iter().map(str::to_owned).collect()))
            .collect(),
        );
        let shaped: serde_json::Value = serde_json::from_str(
            r##"{"type":"minecraft:crafting_shaped","key":{"#":"test:bar","S":"#test:boards"},
            "pattern":["# #","#S#"," # "],"result":{"id":"test:vessel"}}"##,
        )
        .unwrap();
        let r = parse(&shaped, &tags).unwrap();
        assert_eq!(r.result, "test:vessel");
        assert_eq!(
            r.inputs,
            [
                (vec!["test:bar".to_owned()], 5),
                (vec!["test:board_a".to_owned()], 1)
            ]
        );
        let shapeless: serde_json::Value = serde_json::from_str(
            r##"{"type":"minecraft:crafting_shapeless","ingredients":["#test:timbers"],"result":{"count":5,"id":"test:board_a"}}"##,
        )
        .unwrap();
        let r = parse(&shapeless, &tags).unwrap();
        assert_eq!((r.count, r.inputs[0].0.len()), (5, 2));
        let smelt: serde_json::Value = serde_json::from_str(
            r#"{"type":"minecraft:smelting","ingredient":["test:a","test:b"],"result":{"id":"test:c"}}"#,
        )
        .unwrap();
        assert_eq!(parse(&smelt, &tags).unwrap().inputs[0].0.len(), 2);
        let special: serde_json::Value =
            serde_json::from_str(r#"{"type":"minecraft:crafting_special_repairitem"}"#).unwrap();
        assert_eq!(parse(&special, &tags), None);
    }

    /// The game's own recipe and tag files: `SMP_VANILLA_DATA` (a
    /// `data/minecraft` folder), or a Horizon checkout's prepared resources
    /// beside this repository. None when neither is there (CI).
    fn vanilla_data() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("SMP_VANILLA_DATA") {
            return Some(PathBuf::from(p));
        }
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let p = home.join("code/horizon/.local/horizon-client/26.3/data/minecraft");
        p.join("recipe").is_dir().then_some(p)
    }

    /// The worst drift: prices moved 0.2x..1.6x, an item sold at the top
    /// while what makes it is bought at the bottom, unless they share one
    /// price (a family), must not loop; and the checker must find the
    /// loops that are there.
    fn worst_drift_check(
        config: &Config,
        recipes: &[Recipe],
        break_even: (&str, i64),
        loop_probe: (&str, i64),
    ) {
        let families = super::super::smp_market::families(&config.items, recipes);
        let (lo, hi) = (config.dynamic.min_factor, config.dynamic.max_factor);
        let worst = |items: &BTreeMap<String, Price>, families: &[Vec<String>]| {
            let mut worst = Vec::new();
            for (id, p) in items.iter().filter(|(_, p)| p.sell > 0) {
                let kin = |other: &String| {
                    other == id || families.iter().any(|f| f.contains(id) && f.contains(other))
                };
                let moved: BTreeMap<String, Price> = items
                    .iter()
                    .map(|(other, q)| {
                        let f = if kin(other) { hi } else { lo };
                        // In hundredths, so rounding hides nothing.
                        let scale = |v: i64| (v as f64 * f * 100.0).round() as i64;
                        (
                            other.clone(),
                            Price {
                                buy: scale(q.buy),
                                sell: scale(q.sell),
                            },
                        )
                    })
                    .collect();
                if let Some(c) = costs(&moved, recipes).get(id)
                    && p.sell as f64 * hi * 100.0 > c + 1e-6
                {
                    worst.push((id.clone(), p.sell as f64 * hi, *c / 100.0));
                }
            }
            worst
        };
        assert_eq!(
            worst(&config.items, &families),
            [],
            "loops once prices move"
        );
        // A compressed item sold for exactly its input cost: no loop while they
        // share one family; a loop once the input drifts down and the output up.
        let mut blocks = config.items.clone();
        blocks.insert(
            break_even.0.to_owned(),
            Price {
                buy: 0,
                sell: break_even.1,
            },
        );
        assert_eq!(
            worst(
                &blocks,
                &super::super::smp_market::families(&blocks, recipes)
            ),
            []
        );
        assert_eq!(worst(&blocks, &[])[0].0, break_even.0);
        // The checker does find a loop through the recipes.
        let mut cheap = config.items.clone();
        cheap.insert(
            loop_probe.0.to_owned(),
            Price {
                buy: 0,
                sell: loop_probe.1,
            },
        );
        assert_eq!(loops(&cheap, recipes)[0].item, loop_probe.0);
    }

    #[test]
    fn worst_drift_is_guarded_on_synthetic_and_optional_local_data() {
        // Always check the drift invariant on the synthetic fixture in CI.
        let synthetic = sample_recipes();
        let synthetic_config = Config {
            items: prices(&[
                ("bar_a", 15, 15),
                ("bar_b", 20, 20),
                ("grain", 2, 2),
                ("loaf", 9, 0),
                ("gem", 200, 200),
                ("timber_a", 5, 5),
                ("pick", 410, 0),
            ]),
            ..Config::default()
        };
        assert_eq!(loops(&synthetic_config.items, &synthetic), []);
        worst_drift_check(
            &synthetic_config,
            &synthetic,
            ("test:cube_b", 100),
            ("test:cube_a", 200),
        );

        // When the player's own recipe files are available locally, also check
        // the full file-walked graph.
        let Some(data) = vanilla_data() else {
            return;
        };
        let read = |p: &std::path::Path| -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
        };
        // Tags in folders too: `tags/item/enchantable/sword.json` is
        // `minecraft:enchantable/sword`.
        fn walk(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "json") {
                    out.push(path);
                }
            }
        }
        let root = data.join("tags/item");
        let mut files = Vec::new();
        walk(&root, &mut files);
        let mut raw = BTreeMap::new();
        for path in files {
            let name = path.strip_prefix(&root).unwrap().with_extension("");
            let values = read(&path)["values"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| {
                    v.as_str()
                        .or_else(|| v.get("id")?.as_str())
                        .map(str::to_owned)
                })
                .collect();
            raw.insert(format!("minecraft:{}", name.to_string_lossy()), values);
        }
        let tags = resolve_tags(&raw);
        let mut recipes = Vec::new();
        for entry in std::fs::read_dir(data.join("recipe")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "json")
                && let Some(r) = parse(&read(&path), &tags)
            {
                recipes.push(r);
            }
        }
        let recipes = finalize(recipes);
        assert!(recipes.len() > 1000, "{} recipes", recipes.len());
        let config = Config::default();
        assert_eq!(loops(&config.items, &recipes), []);
        // Find a single-input compression recipe present in the local data
        // dynamically so the test embeds no game-data constants.
        let compression = recipes
            .iter()
            .find(|r| {
                r.count == 1
                    && r.inputs.len() == 1
                    && r.inputs[0].0.len() == 1
                    && r.inputs[0].1 > 1
                    && config
                        .items
                        .get(&r.inputs[0].0[0])
                        .is_some_and(|p| p.buy > 0)
                    && !config.items.contains_key(&r.result)
                    // The listed unit price must really be the acquisition cost.
                    // Exclude inputs made more cheaply via another recipe.
                    && !recipes.iter().any(|other| {
                        other.result == r.inputs[0].0[0]
                            && !other.inputs.iter().all(|(choices, _)| choices.as_slice() == std::slice::from_ref(&r.result))
                    })
            })
            .expect("local data has a single-input recipe from a priced item");
        let unit = config.items[&compression.inputs[0].0[0]].buy;
        let exact = unit * i64::from(compression.inputs[0].1);
        worst_drift_check(
            &config,
            &recipes,
            (&compression.result, exact),
            (&compression.result, exact * 2),
        );
    }

    #[test]
    fn option_b_verify_local_vanilla_data() {
        let (Some(data), Some(cfg_path)) = (
            vanilla_data(),
            std::env::var_os("SMP_MARKET_CONFIG").map(PathBuf::from),
        ) else {
            return;
        };
        let read = |p: &std::path::Path| -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
        };
        fn walk(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "json") {
                    out.push(path);
                }
            }
        }
        let root = data.join("tags/item");
        let mut files = Vec::new();
        walk(&root, &mut files);
        let mut raw = BTreeMap::new();
        for path in files {
            let name = path.strip_prefix(&root).unwrap().with_extension("");
            let values = read(&path)["values"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| {
                    v.as_str()
                        .or_else(|| v.get("id")?.as_str())
                        .map(str::to_owned)
                })
                .collect();
            raw.insert(format!("minecraft:{}", name.to_string_lossy()), values);
        }
        let tags = resolve_tags(&raw);
        let mut recipes = Vec::new();
        for entry in std::fs::read_dir(data.join("recipe")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "json")
                && let Some(r) = parse(&read(&path), &tags)
            {
                recipes.push(r);
            }
        }
        let recipes = finalize(recipes);
        let raw_cfg = read(&cfg_path);
        let mut config: Config =
            serde_json::from_value(raw_cfg["market"].clone()).expect("market config");
        config.recipe_sell = true;
        config.recipe_salvage_percent = 85;
        // Also enable smoker + netherite sample items if not sellable in the legacy v2.2 file
        // so we can inspect how Option B prices them.
        if let Some(p) = config.items.get_mut("minecraft:smoker") {
            p.sell = p.buy;
        }
        config
            .items
            .entry("minecraft:netherite_ingot".into())
            .or_insert(Price {
                buy: 2000,
                sell: 2000,
            });
        config
            .items
            .entry("minecraft:netherite_block".into())
            .or_insert(Price {
                buy: 18000,
                sell: 18000,
            });

        let problems = super::super::smp_market::validate(&mut config, &recipes);
        let market = Market::new(config.clone(), &recipes);
        let eff = effective_sell_prices(
            &market.config.items,
            &market.recipe_links,
            market.config.recipe_salvage_percent,
        );
        assert_eq!(
            loops_at(&config.items, &eff, &recipes),
            [],
            "zero loops invariant"
        );
        for (item, link) in &market.recipe_links {
            for slot in &link.slots {
                for ch in &slot.choices {
                    assert!(
                        !market.recipe_links.contains_key(ch),
                        "cycle/derived ref: {item} -> {ch}"
                    );
                }
            }
            let p = market.price(item);
            if p.buy > 0 {
                assert!(p.sell <= p.buy, "{item}: sell {} > buy {}", p.sell, p.buy);
            }
        }
        eprintln!(
            "Loaded {} recipes, {} items, {} derived links, {} validate notices",
            recipes.len(),
            market.config.items.len(),
            market.recipe_links.len(),
            problems.len()
        );
        for name in [
            "diamond",
            "diamond_block",
            "iron_ingot",
            "iron_block",
            "iron_nugget",
            "oak_log",
            "oak_planks",
            "oak_stairs",
            "smoker",
            "furnace",
            "anvil",
            "bookshelf",
            "cobblestone",
            "cut_copper",
            "netherite_ingot",
            "netherite_block",
        ] {
            let id = format!("minecraft:{name}");
            let p = market.price(&id);
            let stack64 = market.value(&id, 64, false);
            let mode = match market.recipe_link(&id) {
                Some(l) if l.reversible => "REV 100%",
                Some(l) if l.slots.is_empty() => "ZERO (base sell=0)",
                Some(_) => "SALV 85%",
                None => "BASE",
            };
            eprintln!(
                "  {name:18} | {mode:18} | buy={:6} | sell(1)={:6} | sell(64)={:7} (done={})",
                p.buy, p.sell, stack64.0, stack64.1
            );
        }
    }
}
