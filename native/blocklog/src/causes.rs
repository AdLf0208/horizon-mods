//! Who the log names for a block change the engine reports (`block_changed_by`): the player, or a
//! `#` name for everything else, as CoreProtect's users read them (`#creeper`, `#fire`, `#water`).

use mod_api::BlockChangeCause;

/// The `[mod] id` of this mod: its own rollbacks aren't changes to log.
pub const OWN_ID: &str = "blocklog";

/// What kind of cause a change had, for the `log-*` settings that turn each one off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Player,
    Explosion,
    Fire,
    Fluid,
    Piston,
    /// A mob's own doing: an enderman, a ravager, a sheep eating grass.
    Entity,
    /// The world itself: decay, growth, melting, spreading.
    Natural,
    Command,
    Mod,
    /// A falling block (sand, gravel, concrete powder) landing.
    FallingBlock,
    Unknown,
}

/// Who a change is logged under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Who {
    Player(u128),
    /// A `#` name.
    Other(String),
}

/// `creeper` for `minecraft:creeper`; a mod's id keeps its namespace.
fn short(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// The kind and name of a change of `old` to `new` (block ids) by `cause`; None for a change the
/// log leaves out (this mod's own rollbacks).
pub fn describe(cause: &BlockChangeCause, old: &str, new: &str) -> Option<(Kind, Who)> {
    let other = |kind, name: &str| Some((kind, Who::Other(format!("#{name}"))));
    match cause {
        BlockChangeCause::Player { uuid } => Some((Kind::Player, Who::Player(*uuid))),
        BlockChangeCause::Entity { kind, .. } if short(kind) == "falling_block" => {
            other(Kind::FallingBlock, "falling_block")
        }
        BlockChangeCause::Entity { kind, .. } => other(Kind::Entity, short(kind)),
        BlockChangeCause::Explosion { kind, .. } => {
            other(Kind::Explosion, kind.as_deref().map_or("explosion", short))
        }
        BlockChangeCause::Fire => other(Kind::Fire, "fire"),
        BlockChangeCause::Fluid => {
            let lava = old.contains("lava") || new.contains("lava");
            other(Kind::Fluid, if lava { "lava" } else { "water" })
        }
        BlockChangeCause::Piston => other(Kind::Piston, "piston"),
        BlockChangeCause::Natural => other(Kind::Natural, natural_name(old, new)),
        BlockChangeCause::Command => other(Kind::Command, "command"),
        BlockChangeCause::Mod { id } if id == OWN_ID => None,
        BlockChangeCause::Mod { id } => other(Kind::Mod, id),
        _ => other(Kind::Unknown, "unknown"),
    }
}

/// CoreProtect's names for the world's own changes: leaves decaying, trees and mushrooms growing,
/// vines spreading; `#natural` for the rest.
fn natural_name(old: &str, new: &str) -> &'static str {
    let grown = |id: &str| {
        id.ends_with("_log")
            || id.ends_with("_leaves")
            || id.ends_with("_wood")
            || id.ends_with("_stem")
            || id.ends_with("mushroom_block")
    };
    if old.ends_with("_leaves") && is_air(new) {
        "decay"
    } else if id_has(new, "mushroom_block") || id_has(new, "mushroom_stem") {
        "mushroom"
    } else if grown(new) {
        "tree"
    } else if id_has(new, "vine") || id_has(old, "vine") {
        "vine"
    } else {
        "natural"
    }
}

fn id_has(id: &str, part: &str) -> bool {
    short(id).contains(part)
}

/// Air, cave air and void air: a change to one of them takes the block away.
pub fn is_air(id: &str) -> bool {
    matches!(
        id,
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(cause: BlockChangeCause, old: &str, new: &str) -> Option<String> {
        describe(&cause, old, new).map(|(_, who)| match who {
            Who::Player(uuid) => format!("{uuid}"),
            Who::Other(name) => name,
        })
    }

    #[test]
    fn causes_read_as_coreprotects_names() {
        let stone = "minecraft:stone";
        let air = "minecraft:air";
        assert_eq!(
            name(BlockChangeCause::Player { uuid: 7 }, stone, air).as_deref(),
            Some("7")
        );
        assert_eq!(
            name(
                BlockChangeCause::Explosion {
                    kind: Some("minecraft:creeper".into()),
                    uuid: Some(1)
                },
                stone,
                air
            )
            .as_deref(),
            Some("#creeper")
        );
        assert_eq!(
            name(
                BlockChangeCause::Explosion {
                    kind: None,
                    uuid: None
                },
                stone,
                air
            )
            .as_deref(),
            Some("#explosion")
        );
        assert_eq!(
            name(
                BlockChangeCause::Entity {
                    kind: "minecraft:enderman".into(),
                    uuid: 2
                },
                "minecraft:grass_block",
                air
            )
            .as_deref(),
            Some("#enderman")
        );
        assert_eq!(
            name(
                BlockChangeCause::Fluid,
                "minecraft:lava",
                "minecraft:cobblestone"
            )
            .as_deref(),
            Some("#lava")
        );
        assert_eq!(
            name(BlockChangeCause::Fluid, air, "minecraft:water").as_deref(),
            Some("#water")
        );
        assert_eq!(
            name(BlockChangeCause::Natural, "minecraft:oak_leaves", air).as_deref(),
            Some("#decay")
        );
        assert_eq!(
            name(
                BlockChangeCause::Natural,
                "minecraft:oak_sapling",
                "minecraft:oak_log"
            )
            .as_deref(),
            Some("#tree")
        );
        assert_eq!(
            name(
                BlockChangeCause::Mod {
                    id: "worldedit".into()
                },
                stone,
                air
            )
            .as_deref(),
            Some("#worldedit")
        );
        // This mod's own rollback writes aren't logged.
        assert_eq!(
            name(BlockChangeCause::Mod { id: OWN_ID.into() }, stone, air),
            None
        );
    }
}
