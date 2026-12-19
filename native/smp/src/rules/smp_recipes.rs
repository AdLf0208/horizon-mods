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
    pub sell: i64,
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
fn remainder_of(item: &str) -> Option<&'static str> {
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
    let cost = costs(prices, recipes);
    prices
        .iter()
        .filter(|(_, p)| p.sell > 0)
        .filter_map(|(id, p)| {
            let c = *cost.get(id)?;
            (p.sell as f64 > c + 1e-9).then(|| Loop {
                item: id.clone(),
                sell: p.sell,
                cost: c,
            })
        })
        .collect()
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
}
