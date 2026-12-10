//! Items inside saved data: a block entity's (a chest's `Items`, a jukebox's record, a lectern's
//! book) or a killed mob's (its equipment, a donkey's chest). A rollback that writes them back
//! makes items that already exist again: the chest's contents dropped when it was broken and
//! were picked up, the mob's equipment dropped when it died. So a rollback leaves them out unless
//! its caller asks for them (`#items`).

use mod_api::{Compound, Tag};

/// Keys whose items aren't held items: a villager's trades name the items it buys and sells.
const NOT_HELD: [&str; 1] = ["Offers"];

/// Keys that make items on their own: a loot table not yet rolled fills the container again.
const LOOT: [&str; 2] = ["LootTable", "LootTableSeed"];

/// How deep the search goes; anything deeper is treated as items (and taken out).
const MAX_DEPTH: usize = 64;

/// An item stack's saved form: `{id: "minecraft:...", count: N}` (`Count` before 1.20.5).
fn is_stack(c: &Compound) -> bool {
    let has = |key: &str| c.get(&key.into()).is_some();
    matches!(c.get(&"id".into()), Some(Tag::String(_))) && (has("count") || has("Count"))
}

/// Takes every item stack and loot table out of `data`: how many it took.
pub fn strip(data: &mut Compound) -> u64 {
    strip_compound(data, 0)
}

fn strip_compound(c: &mut Compound, depth: usize) -> u64 {
    let mut taken = 0;
    for key in LOOT {
        if c.remove(&key.into()).is_some() {
            taken += 1;
        }
    }
    let keys: Vec<_> = c.keys().cloned().collect();
    for key in keys {
        if NOT_HELD.contains(&key.to_string_lossy().as_str()) {
            continue;
        }
        let Some(value) = c.get_mut(&key) else {
            continue;
        };
        let remove = match value {
            Tag::Compound(inner) if is_stack(inner) || depth >= MAX_DEPTH => true,
            Tag::List(_) if depth >= MAX_DEPTH => true,
            other => {
                taken += strip_tag(other, depth + 1);
                false
            }
        };
        if remove {
            c.remove(&key);
            taken += 1;
        }
    }
    taken
}

fn strip_tag(tag: &mut Tag, depth: usize) -> u64 {
    match tag {
        Tag::Compound(c) => strip_compound(c, depth),
        Tag::List(list) => {
            let before = list.len();
            list.retain(|t| !matches!(t, Tag::Compound(c) if is_stack(c)));
            let mut taken = (before - list.len()) as u64;
            for t in list.iter_mut() {
                taken += strip_tag(t, depth + 1);
            }
            taken
        }
        _ => 0,
    }
}

/// Whether `data` holds any item stack or an unrolled loot table.
pub fn holds(data: &Compound) -> bool {
    let mut copy = data.clone();
    strip(&mut copy) > 0
}

/// `data` (network NBT) with its items taken out, and how many were.
pub fn strip_bytes(bytes: &[u8]) -> Option<(Vec<u8>, u64)> {
    let Tag::Compound(mut c) = Tag::from_network_bytes(bytes, None).ok()?.0 else {
        return None;
    };
    let taken = strip(&mut c);
    if taken == 0 {
        return Some((bytes.to_vec(), 0));
    }
    Some((Tag::Compound(c).to_network_bytes().ok()?, taken))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(id: &str, count: i32) -> Tag {
        Tag::compound([("id", Tag::String(id.into())), ("count", Tag::Int(count))])
    }

    #[test]
    fn a_chests_items_and_loot_table_are_taken_out_and_its_name_kept() {
        let mut slot = match stack("minecraft:diamond", 64) {
            Tag::Compound(c) => c,
            _ => unreachable!(),
        };
        slot.insert("Slot".into(), Tag::Byte(0));
        let Tag::Compound(mut chest) = Tag::compound([
            ("Items", Tag::List(vec![Tag::Compound(slot)])),
            ("CustomName", Tag::String("Loot".into())),
            ("LootTable", Tag::String("minecraft:chests/village".into())),
        ]) else {
            unreachable!()
        };
        assert!(holds(&chest));
        assert_eq!(strip(&mut chest), 2);
        assert_eq!(chest.get(&"Items".into()), Some(&Tag::List(vec![])));
        assert!(chest.contains_key(&"CustomName".into()));
        assert!(!holds(&chest));
    }

    #[test]
    fn a_mobs_equipment_goes_but_its_trades_stay() {
        let Tag::Compound(mut villager) = Tag::compound([
            (
                "equipment",
                Tag::compound([("mainhand", stack("minecraft:iron_sword", 1))]),
            ),
            ("Inventory", Tag::List(vec![stack("minecraft:bread", 3)])),
            (
                "Offers",
                Tag::compound([(
                    "Recipes",
                    Tag::List(vec![Tag::compound([
                        ("buy", stack("minecraft:emerald", 1)),
                        ("sell", stack("minecraft:bread", 6)),
                    ])]),
                )]),
            ),
            ("UUID", Tag::IntArray(vec![1, 2, 3, 4])),
        ]) else {
            unreachable!()
        };
        assert_eq!(strip(&mut villager), 2);
        assert!(villager.contains_key(&"Offers".into()));
        assert!(villager.contains_key(&"UUID".into()));
        assert!(!holds(&villager));
        // A sign or a mob without items is left as it is.
        let Tag::Compound(plain) = Tag::compound([("id", Tag::String("minecraft:pig".into()))])
        else {
            unreachable!()
        };
        assert!(!holds(&plain));
    }
}
