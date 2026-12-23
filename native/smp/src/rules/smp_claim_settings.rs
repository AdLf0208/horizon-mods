// `/claim settings`: the toggles an owner sets for all their chunks. Visitors are everyone who isn't the owner,
// trusted (`/trust`), trusted through a team or holding `smp.claims.override`; members keep full access. A visitor
// toggle says what visitors may do on the land; a world toggle lets a thing in from outside (default off: kept
// out); PvP says whether players may hurt each other there. This file names the toggles, sorts blocks, items and
// entities into them, and lays out the menu (chest menu, a click flips a toggle). Anything that is in no category
// stays protected, so a gap in these lists never gives visitors access. Stored by smp_claims.rs. No game types.
// Also a module of this crate, for its tests.

use super::smp_claims::PROTECTED;

/// One setting of an owner's land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    // What visitors may do (default off, except trading and homes).
    BreakBlocks,
    PlaceBlocks,
    Doors,
    Redstone,
    Containers,
    Stations,
    Beds,
    Farming,
    Buckets,
    Animals,
    Frames,
    Vehicles,
    Trading,
    Homes,
    // What the world may do on the land from outside it (default off: kept out).
    Fluids,
    Fire,
    Explosions,
    Projectiles,
    Pistons,
    MobGriefing,
    // Whether players may hurt each other on the land (default on).
    Pvp,
}

/// Which part of the menu a toggle is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Visitors,
    World,
    Players,
}

impl Toggle {
    pub const ALL: [Toggle; 21] = [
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
        Toggle::Fluids,
        Toggle::Fire,
        Toggle::Explosions,
        Toggle::Projectiles,
        Toggle::Pistons,
        Toggle::MobGriefing,
        Toggle::Pvp,
    ];

    /// The key in `claims.json`.
    pub fn key(self) -> &'static str {
        match self {
            Toggle::BreakBlocks => "break_blocks",
            Toggle::PlaceBlocks => "place_blocks",
            Toggle::Doors => "doors",
            Toggle::Redstone => "redstone",
            Toggle::Containers => "containers",
            Toggle::Stations => "stations",
            Toggle::Beds => "beds",
            Toggle::Farming => "farming",
            Toggle::Buckets => "buckets",
            Toggle::Animals => "animals",
            Toggle::Frames => "frames",
            Toggle::Vehicles => "vehicles",
            Toggle::Trading => "trading",
            Toggle::Homes => "homes",
            Toggle::Fluids => "fluids",
            Toggle::Fire => "fire",
            Toggle::Explosions => "explosions",
            Toggle::Projectiles => "projectiles",
            Toggle::Pistons => "pistons",
            Toggle::MobGriefing => "mob_griefing",
            Toggle::Pvp => "pvp",
        }
    }

    pub fn from_key(key: &str) -> Option<Toggle> {
        Toggle::ALL.into_iter().find(|t| t.key() == key)
    }

    /// What the toggle is without any setting: the land as it was before settings.
    pub fn default_on(self) -> bool {
        matches!(self, Toggle::Trading | Toggle::Homes | Toggle::Pvp)
    }

    pub fn group(self) -> Group {
        match self {
            Toggle::Fluids
            | Toggle::Fire
            | Toggle::Explosions
            | Toggle::Projectiles
            | Toggle::Pistons
            | Toggle::MobGriefing => Group::World,
            Toggle::Pvp => Group::Players,
            _ => Group::Visitors,
        }
    }

    /// The bit of the toggle in an owner's flipped set.
    pub(super) fn bit(self) -> u32 {
        1 << Toggle::ALL.iter().position(|&t| t == self).unwrap_or(0)
    }

    fn title(self) -> &'static str {
        match self {
            Toggle::BreakBlocks => "Break blocks",
            Toggle::PlaceBlocks => "Place blocks",
            Toggle::Doors => "Doors and gates",
            Toggle::Redstone => "Redstone",
            Toggle::Containers => "Containers",
            Toggle::Stations => "Crafting stations",
            Toggle::Beds => "Beds and anchors",
            Toggle::Farming => "Farming",
            Toggle::Buckets => "Buckets",
            Toggle::Animals => "Animals",
            Toggle::Frames => "Frames and stands",
            Toggle::Vehicles => "Boats and minecarts",
            Toggle::Trading => "Trading",
            Toggle::Homes => "Set homes",
            Toggle::Fluids => "Fluids from outside",
            Toggle::Fire => "Fire from outside",
            Toggle::Explosions => "Explosions",
            Toggle::Projectiles => "Projectiles from outside",
            Toggle::Pistons => "Pistons from outside",
            Toggle::MobGriefing => "Mob griefing",
            Toggle::Pvp => "PvP",
        }
    }

    /// The icon, an item id.
    fn icon(self) -> &'static str {
        match self {
            Toggle::BreakBlocks => "minecraft:iron_pickaxe",
            Toggle::PlaceBlocks => "minecraft:bricks",
            Toggle::Doors => "minecraft:oak_door",
            Toggle::Redstone => "minecraft:redstone",
            Toggle::Containers => "minecraft:chest",
            Toggle::Stations => "minecraft:crafting_table",
            Toggle::Beds => "minecraft:red_bed",
            Toggle::Farming => "minecraft:wheat",
            Toggle::Buckets => "minecraft:bucket",
            Toggle::Animals => "minecraft:lead",
            Toggle::Frames => "minecraft:item_frame",
            Toggle::Vehicles => "minecraft:oak_boat",
            Toggle::Trading => "minecraft:emerald",
            Toggle::Homes => "minecraft:compass",
            Toggle::Fluids => "minecraft:water_bucket",
            Toggle::Fire => "minecraft:flint_and_steel",
            Toggle::Explosions => "minecraft:tnt",
            Toggle::Projectiles => "minecraft:arrow",
            Toggle::Pistons => "minecraft:piston",
            Toggle::MobGriefing => "minecraft:creeper_head",
            Toggle::Pvp => "minecraft:iron_sword",
        }
    }

    /// What visitors may do with the toggle on, or what it lets in.
    fn about(self) -> &'static str {
        match self {
            Toggle::BreakBlocks => "Break any block.",
            Toggle::PlaceBlocks => "Place blocks.",
            Toggle::Doors => "Open doors, trapdoors and fence gates.",
            Toggle::Redstone => {
                "Use buttons, levers, repeaters, comparators, note blocks and daylight sensors."
            }
            Toggle::Containers => {
                "Open chests, barrels, shulker boxes, hoppers, droppers, dispensers and furnaces."
            }
            Toggle::Stations => {
                "Use crafting tables, anvils, enchanting and smithing tables, and the like."
            }
            Toggle::Beds => "Sleep in beds and set a spawn at respawn anchors.",
            Toggle::Farming => "Harvest and plant crops, use bone meal and composters.",
            Toggle::Buckets => "Fill and empty buckets.",
            Toggle::Animals => "Hurt, breed, feed, shear, milk, leash, name and saddle animals.",
            Toggle::Frames => "Use and break item frames, armor stands and paintings.",
            Toggle::Vehicles => "Ride, place and break boats and minecarts.",
            Toggle::Homes => "Set personal and team homes.",
            Toggle::Trading => "Trade with villagers and wandering traders.",
            Toggle::Fluids => "Water and lava may flow in from outside.",
            Toggle::Fire => "Fire and lava may spread in from outside.",
            Toggle::Explosions => "Allow other explosions alongside your own TNT.",
            Toggle::Projectiles => "Arrows and other shots from outside may hit your blocks.",
            Toggle::Pistons => "Pistons outside may push blocks into your land.",
            Toggle::MobGriefing => {
                "Creepers, endermen, ghasts and the like may break blocks near it."
            }
            Toggle::Pvp => "Players may hurt each other on your land.",
        }
    }
}

/// The entity kinds that are not animals: what `PROTECTED` holds besides them is.
fn is_vehicle(id: &str) -> bool {
    id.ends_with("minecart") || id.ends_with("_boat") || id.ends_with("_raft")
}

fn is_frame(id: &str) -> bool {
    matches!(
        id,
        "item_frame" | "glow_item_frame" | "armor_stand" | "painting"
    )
}

fn is_crop(id: &str) -> bool {
    matches!(
        id,
        "wheat"
            | "carrots"
            | "potatoes"
            | "beetroots"
            | "nether_wart"
            | "melon"
            | "pumpkin"
            | "melon_stem"
            | "pumpkin_stem"
            | "attached_melon_stem"
            | "attached_pumpkin_stem"
            | "sweet_berry_bush"
            | "cocoa"
            | "sugar_cane"
            | "cave_vines"
            | "cave_vines_plant"
            | "torchflower_crop"
            | "pitcher_crop"
            | "farmland"
            | "composter"
    )
}

/// The toggle that lets a visitor use (right click) the block `block` (`minecraft:lever`); None for a block in no
/// category, which stays protected.
pub fn use_toggle(block: &str) -> Option<Toggle> {
    let id = block.strip_prefix("minecraft:")?;
    Some(match id {
        _ if id.ends_with("_door") || id.ends_with("_trapdoor") || id.ends_with("_fence_gate") => {
            Toggle::Doors
        }
        "lever" | "tripwire" | "tripwire_hook" | "repeater" | "comparator" | "note_block"
        | "daylight_detector" => Toggle::Redstone,
        _ if id.ends_with("_button") || id.ends_with("_pressure_plate") => Toggle::Redstone,
        "chest" | "barrel" | "hopper" | "dispenser" | "dropper" | "furnace" | "smoker"
        | "blast_furnace" | "brewing_stand" | "crafter" => Toggle::Containers,
        _ if id.ends_with("_chest") || id.ends_with("shulker_box") => Toggle::Containers,
        "crafting_table" | "anvil" | "chipped_anvil" | "damaged_anvil" | "enchanting_table"
        | "smithing_table" | "grindstone" | "loom" | "stonecutter" | "cartography_table" => {
            Toggle::Stations
        }
        "respawn_anchor" => Toggle::Beds,
        _ if id.ends_with("_bed") => Toggle::Beds,
        _ if is_crop(id) => Toggle::Farming,
        _ => return None,
    })
}

/// The toggles of which any one on lets a visitor do `base` (breaking or placing) to the block `block`: `base`
/// always, and a crop (or its farmland) through farming too.
fn block_need(base: Toggle, block: Option<&str>) -> Vec<Toggle> {
    let mut need = vec![base];
    if block
        .and_then(|b| b.strip_prefix("minecraft:"))
        .is_some_and(is_crop)
    {
        need.push(Toggle::Farming);
    }
    need
}

/// What lets a visitor break the block `block` (None when it couldn't be read).
pub fn break_need(block: Option<&str>) -> Vec<Toggle> {
    block_need(Toggle::BreakBlocks, block)
}

/// What lets a visitor place the block `block`.
pub fn place_need(block: Option<&str>) -> Vec<Toggle> {
    block_need(Toggle::PlaceBlocks, block)
}

/// The toggle of what an item does when used on a block or beside it: a bucket fills or empties, bone meal, hoes
/// and seeds farm, a frame, stand or painting hangs, a boat or minecart is placed, a block or fire is placed
/// (`block_item`: it places a block). None for an item whose use is in no category.
pub fn item_toggle(item: &str, block_item: bool) -> Option<Toggle> {
    let id = item.strip_prefix("minecraft:")?;
    Some(match id {
        "bucket" => Toggle::Buckets,
        _ if id.ends_with("_bucket") => Toggle::Buckets,
        "bone_meal" => Toggle::Farming,
        _ if id.ends_with("_hoe") || id.ends_with("_seeds") => Toggle::Farming,
        "armor_stand" | "item_frame" | "glow_item_frame" | "painting" => Toggle::Frames,
        _ if is_vehicle(id) => Toggle::Vehicles,
        "flint_and_steel" | "fire_charge" => Toggle::PlaceBlocks,
        _ if block_item => Toggle::PlaceBlocks,
        _ => return None,
    })
}

/// The toggles any one of which lets a visitor right click the block `block` holding `item`: the block's own
/// category when it has one, else what the item does. A block that couldn't be read (None) or is in no category
/// with an item in none either stays protected.
pub fn click_need(block: Option<&str>, item: Option<Toggle>) -> Vec<Toggle> {
    match block {
        Some(b) => use_toggle(b).or(item).into_iter().collect(),
        None => Vec::new(),
    }
}

/// The toggle of the entities of type `kind` (`minecraft:cow`) that claims protect; None for what is in no
/// category (an end crystal, a kind added in `config.json`): protected whatever the toggles say.
pub fn entity_toggle(kind: &str) -> Option<Toggle> {
    let id = kind.strip_prefix("minecraft:")?;
    Some(match id {
        "villager" | "wandering_trader" => Toggle::Animals,
        _ if is_frame(id) => Toggle::Frames,
        _ if is_vehicle(id) => Toggle::Vehicles,
        _ if PROTECTED.contains(&id) && id != "end_crystal" => Toggle::Animals,
        _ => return None,
    })
}

/// One item of the menu.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub slot: usize,
    /// An item id.
    pub item: &'static str,
    pub name: String,
    /// A color name for the name.
    pub color: &'static str,
    pub lore: Vec<(String, &'static str)>,
}

pub const ROWS: u8 = 6;
pub const SIZE: usize = 54;
pub const BACK: usize = SIZE - 9;
const INFO: usize = 53;
const FILLER: &str = "minecraft:gray_stained_glass_pane";

/// Where a toggle's icon is, its on or off dye one row below: the 14 visitor toggles in two rows, then the world
/// toggles and PvP.
fn icon_slot(toggle: Toggle) -> usize {
    let n = Toggle::ALL.iter().position(|&t| t == toggle).unwrap_or(0);
    match n {
        0..=6 => 1 + n,
        7..=13 => 19 + (n - 7),
        _ => 37 + (n - 14),
    }
}

/// The toggle a click on `slot` flips (the icon or its dye), if any.
pub fn at_slot(slot: usize) -> Option<Toggle> {
    Toggle::ALL
        .into_iter()
        .find(|&t| slot == icon_slot(t) || slot == icon_slot(t) + 9)
}

/// The menu: every toggle's icon and dye, a note on who the visitors are, plain panes between. `on` says
/// whether a toggle is on.
pub fn layout(on: &dyn Fn(Toggle) -> bool) -> Vec<Cell> {
    let mut cells = Vec::new();
    for t in Toggle::ALL {
        let state = on(t);
        let (word, color) = if state {
            ("ON", "green")
        } else {
            ("OFF", "red")
        };
        let lines = |g: Group| -> Vec<(String, &'static str)> {
            let mut lore = vec![(t.about().to_owned(), "gray")];
            lore.push((
                match (g, state) {
                    (Group::Visitors, true) => "ON: visitors may.".to_owned(),
                    (Group::Visitors, false) => "OFF: only you and those you trust.".to_owned(),
                    (Group::World, true) => "ON: let in.".to_owned(),
                    (Group::World, false) => "OFF: kept out.".to_owned(),
                    (Group::Players, true) => "ON: players may fight here.".to_owned(),
                    (Group::Players, false) => "OFF: blocks melee hits between players.".to_owned(),
                },
                color,
            ));
            if t == Toggle::Homes {
                if state {
                    lore.push(("Turning this off deletes visitors' homes.".into(), "red"));
                } else {
                    lore.push(("Revoking trust also deletes their homes.".into(), "gray"));
                }
            }
            lore.push((
                format!("Click to turn {}.", if state { "off" } else { "on" }),
                "yellow",
            ));
            lore
        };
        let slot = icon_slot(t);
        cells.push(Cell {
            slot,
            item: t.icon(),
            name: format!("{}: {word}", t.title()),
            color,
            lore: lines(t.group()),
        });
        cells.push(Cell {
            slot: slot + 9,
            item: if state {
                "minecraft:lime_dye"
            } else {
                "minecraft:red_dye"
            },
            name: word.to_owned(),
            color,
            lore: lines(t.group()),
        });
    }
    cells.push(Cell {
        slot: INFO,
        item: "minecraft:book",
        name: "Your land's settings".into(),
        color: "aqua",
        lore: vec![
            (
                "They cover all your chunks and visitors only:".into(),
                "gray",
            ),
            (
                "anyone but you, those you /trust and your team's.".into(),
                "gray",
            ),
            ("Chunks you hold: /claims.".into(), "dark_gray"),
        ],
    });
    cells
}

/// The menu's filler: the slots `layout` leaves empty hold this pane.
pub fn filler() -> &'static str {
    FILLER
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_todays_behaviour() {
        let on: Vec<Toggle> = Toggle::ALL.into_iter().filter(|t| t.default_on()).collect();
        assert_eq!(on, vec![Toggle::Trading, Toggle::Homes, Toggle::Pvp]);
    }

    #[test]
    fn keys_are_unique_and_round_trip() {
        let mut keys: Vec<&str> = Toggle::ALL.iter().map(|t| t.key()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), 21);
        for t in Toggle::ALL {
            assert_eq!(Toggle::from_key(t.key()), Some(t));
        }
        assert_eq!(Toggle::from_key("nope"), None);
    }

    #[test]
    fn blocks_fall_into_their_categories_and_the_rest_stays_protected() {
        for (id, want) in [
            ("minecraft:oak_door", Some(Toggle::Doors)),
            ("minecraft:iron_trapdoor", Some(Toggle::Doors)),
            ("minecraft:cherry_fence_gate", Some(Toggle::Doors)),
            ("minecraft:stone_button", Some(Toggle::Redstone)),
            ("minecraft:lever", Some(Toggle::Redstone)),
            ("minecraft:repeater", Some(Toggle::Redstone)),
            ("minecraft:comparator", Some(Toggle::Redstone)),
            ("minecraft:note_block", Some(Toggle::Redstone)),
            ("minecraft:daylight_detector", Some(Toggle::Redstone)),
            ("minecraft:chest", Some(Toggle::Containers)),
            ("minecraft:trapped_chest", Some(Toggle::Containers)),
            ("minecraft:barrel", Some(Toggle::Containers)),
            ("minecraft:shulker_box", Some(Toggle::Containers)),
            ("minecraft:red_shulker_box", Some(Toggle::Containers)),
            ("minecraft:hopper", Some(Toggle::Containers)),
            ("minecraft:blast_furnace", Some(Toggle::Containers)),
            ("minecraft:brewing_stand", Some(Toggle::Containers)),
            ("minecraft:crafting_table", Some(Toggle::Stations)),
            ("minecraft:damaged_anvil", Some(Toggle::Stations)),
            ("minecraft:cartography_table", Some(Toggle::Stations)),
            ("minecraft:blue_bed", Some(Toggle::Beds)),
            ("minecraft:respawn_anchor", Some(Toggle::Beds)),
            ("minecraft:wheat", Some(Toggle::Farming)),
            ("minecraft:composter", Some(Toggle::Farming)),
            ("minecraft:farmland", Some(Toggle::Farming)),
            // In no category: protected whatever the toggles say.
            ("minecraft:stone", None),
            ("minecraft:cauldron", None),
            ("minecraft:oak_sign", None),
            ("minecraft:beacon", None),
            ("minecraft:lectern", None),
            ("somemod:door", None),
            ("oak_door", None),
        ] {
            assert_eq!(use_toggle(id), want, "{id}");
        }
    }

    #[test]
    fn a_crop_may_be_broken_by_a_farmer_and_anything_else_only_by_a_breaker() {
        assert_eq!(
            break_need(Some("minecraft:stone")),
            vec![Toggle::BreakBlocks]
        );
        assert_eq!(break_need(None), vec![Toggle::BreakBlocks]);
        assert_eq!(
            break_need(Some("minecraft:carrots")),
            vec![Toggle::BreakBlocks, Toggle::Farming]
        );
    }

    #[test]
    fn planting_a_crop_is_placing_or_farming() {
        assert_eq!(
            place_need(Some("minecraft:stone")),
            vec![Toggle::PlaceBlocks]
        );
        assert_eq!(
            place_need(Some("minecraft:potatoes")),
            vec![Toggle::PlaceBlocks, Toggle::Farming]
        );
    }

    #[test]
    fn items_say_what_their_use_does() {
        for (id, block, want) in [
            ("minecraft:water_bucket", false, Some(Toggle::Buckets)),
            ("minecraft:bucket", false, Some(Toggle::Buckets)),
            ("minecraft:bone_meal", false, Some(Toggle::Farming)),
            ("minecraft:diamond_hoe", false, Some(Toggle::Farming)),
            ("minecraft:wheat_seeds", false, Some(Toggle::Farming)),
            ("minecraft:item_frame", false, Some(Toggle::Frames)),
            ("minecraft:painting", false, Some(Toggle::Frames)),
            ("minecraft:oak_boat", false, Some(Toggle::Vehicles)),
            ("minecraft:hopper_minecart", false, Some(Toggle::Vehicles)),
            (
                "minecraft:flint_and_steel",
                false,
                Some(Toggle::PlaceBlocks),
            ),
            ("minecraft:stone", true, Some(Toggle::PlaceBlocks)),
            ("minecraft:diamond", false, None),
            ("minecraft:zombie_spawn_egg", false, None),
            ("minecraft:end_crystal", false, None),
        ] {
            assert_eq!(item_toggle(id, block), want, "{id}");
        }
    }

    #[test]
    fn a_right_click_follows_the_block_before_the_item() {
        // A door asks for doors even holding a block; plain stone asks what the item does.
        assert_eq!(
            click_need(Some("minecraft:oak_door"), Some(Toggle::PlaceBlocks)),
            vec![Toggle::Doors]
        );
        assert_eq!(
            click_need(Some("minecraft:stone"), Some(Toggle::PlaceBlocks)),
            vec![Toggle::PlaceBlocks]
        );
        assert!(click_need(Some("minecraft:stone"), None).is_empty());
        // An unreadable block is never opened by an item.
        assert!(click_need(None, Some(Toggle::PlaceBlocks)).is_empty());
    }

    #[test]
    fn entities_fall_into_animals_frames_vehicles_or_stay_protected() {
        for (id, want) in [
            ("minecraft:cow", Some(Toggle::Animals)),
            ("minecraft:wolf", Some(Toggle::Animals)),
            ("minecraft:iron_golem", Some(Toggle::Animals)),
            ("minecraft:leash_knot", Some(Toggle::Animals)),
            ("minecraft:villager", Some(Toggle::Animals)),
            ("minecraft:item_frame", Some(Toggle::Frames)),
            ("minecraft:armor_stand", Some(Toggle::Frames)),
            ("minecraft:painting", Some(Toggle::Frames)),
            ("minecraft:minecart", Some(Toggle::Vehicles)),
            ("minecraft:chest_minecart", Some(Toggle::Vehicles)),
            ("minecraft:oak_boat", Some(Toggle::Vehicles)),
            ("minecraft:bamboo_chest_raft", Some(Toggle::Vehicles)),
            ("minecraft:end_crystal", None),
            ("minecraft:zombie", None),
            ("cow", None),
        ] {
            assert_eq!(entity_toggle(id), want, "{id}");
        }
    }

    #[test]
    fn the_menu_has_every_toggle_once_in_its_own_slots() {
        let cells = layout(&|t| t.default_on());
        let mut slots: Vec<usize> = cells.iter().map(|c| c.slot).collect();
        slots.sort_unstable();
        let before = slots.len();
        slots.dedup();
        assert_eq!(before, slots.len(), "no slot twice");
        assert_eq!(before, 43, "21 icons, 21 dyes and the note");
        assert!(slots.iter().all(|&s| s < SIZE));
        for t in Toggle::ALL {
            assert_eq!(at_slot(icon_slot(t)), Some(t));
            assert_eq!(at_slot(icon_slot(t) + 9), Some(t));
        }
        assert_eq!(at_slot(INFO), None);
        assert!(!slots.contains(&BACK));
        assert_eq!(at_slot(0), None);
    }

    #[test]
    fn a_toggle_shows_on_or_off_in_its_name_and_dye() {
        let cells = layout(&|t| t == Toggle::Doors);
        let icon = cells
            .iter()
            .find(|c| c.slot == icon_slot(Toggle::Doors))
            .unwrap();
        assert_eq!(icon.name, "Doors and gates: ON");
        let dye = cells
            .iter()
            .find(|c| c.slot == icon_slot(Toggle::Doors) + 9)
            .unwrap();
        assert_eq!((dye.item, dye.name.as_str()), ("minecraft:lime_dye", "ON"));
        let off = cells
            .iter()
            .find(|c| c.slot == icon_slot(Toggle::Redstone))
            .unwrap();
        assert_eq!(off.name, "Redstone: OFF");
        let dye = cells
            .iter()
            .find(|c| c.slot == icon_slot(Toggle::Redstone) + 9)
            .unwrap();
        assert_eq!((dye.item, dye.name.as_str()), ("minecraft:red_dye", "OFF"));
    }
}
