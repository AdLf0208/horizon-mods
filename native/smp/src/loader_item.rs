use super::*;
use mod_api::{Compound, Tag};

pub(crate) static ITEM: OnceLock<mod_api::ItemKey> = OnceLock::new();
const MARK: &str = "smp:chunk_loader";

fn mark(stack: &mut ItemStack) -> Result<(), String> {
    use crate::host::component;
    let data = Compound::from([(MARK.into(), Tag::Byte(1))]);
    let patch = Compound::from([
        ("minecraft:custom_data".into(), Tag::Compound(data)),
        (
            "minecraft:custom_name".into(),
            component("Chunk Loader", "gold"),
        ),
        ("minecraft:enchantment_glint_override".into(), Tag::Byte(1)),
        (
            "minecraft:lore".into(),
            Tag::List(vec![
                component("Place on your claim or trusted land.", "white"),
                component("Right-click empty-handed to manage.", "yellow"),
                component("Pick up with a pickaxe.", "gray"),
            ]),
        ),
    ]);
    stack
        .apply_components(&patch)
        .map_err(|_| "Couldn't create a Chunk Loader.".into())
}

pub(super) fn device(game: &Game<'_>) -> Result<ItemStack, String> {
    let mut stack = game.stack_of(BLOCK, 1).ok_or("Loader item unavailable.")?;
    mark(&mut stack)?;
    Ok(stack)
}

pub(in crate::glue) fn marked(stack: &ItemStack) -> bool {
    if ITEM.get() != Some(&stack.item()) {
        return false;
    }
    let Some(components) = stack.components() else {
        return false;
    };
    matches!(components.as_nbt().get(&"minecraft:custom_data".into()),
        Some(Tag::Compound(data)) if matches!(data.get(&MARK.into()), Some(Tag::Byte(1))))
}

fn placement(smp: &Smp, who: u128, site: &Site) -> Result<Unit, String> {
    if !enabled(smp) {
        return Err("Chunk loaders are unavailable.".into());
    }
    let owner = site
        .owner(smp.claims.as_ref().unwrap(), who)
        .ok_or("Place a Chunk Loader on your claim or trusted land.")?;
    // Beside a claim the placer cannot use, a loader starts with its own chunk.
    let single = !site.accessible(smp.claims.as_ref().unwrap(), who, false);
    let payer = smp_store::uuid_string(who);
    let land = smp_store::uuid_string(owner);
    let data = &smp.loaders.data;
    if data.occupied(site) {
        return Err("This chunk already has a loader.".into());
    }
    if data.units.values().filter(|u| u.payer == payer).count() >= 27 {
        return Err("Mine one of your 27 placed loaders first.".into());
    }
    Ok(Unit {
        site: site.clone(),
        payer,
        land,
        seconds: 0,
        credit: 0,
        shares: Default::default(),
        basis: 0,
        single,
        running: false,
    })
}

fn placer(game: &Game<'_>, entity: Option<mod_api::EntityRef>) -> Option<mod_api::PlayerRef> {
    let entity = entity?;
    let players = game.h.players();
    players
        .acting_player()
        .filter(|p| p.entity() == entity)
        .or_else(|| {
            players
                .server_players()
                .into_iter()
                .find(|p| p.entity() == entity)
        })
}

pub(crate) fn refuse_placement(game: &mut Game<'_>, event: &mod_api::EntityPlaceEvent) -> bool {
    if game.h.block_key(BLOCK) != Some(event.state.block()) {
        return false;
    }
    let Some(p) = placer(game, event.placer) else {
        return false;
    };
    let who = p.uuid();
    let Some(slots) = game.native_player_stacks(who) else {
        return true;
    };
    let Some(selected) = p.selected_slot(&*game.h) else {
        return true;
    };
    let held = [selected, 40]
        .into_iter()
        .filter_map(|i| slots.get(i)?.as_ref())
        .find(|s| ITEM.get() == Some(&s.item()));
    let Some(stack) = held.filter(|s| marked(s)) else {
        return false;
    };
    let site = Site {
        dimension: game.h.dimension().to_owned(),
        pos: [event.pos.x, event.pos.y, event.pos.z],
    };
    let result = if stack.held_in_quarantine()
        || !game
            .player_info(who)
            .is_some_and(|p| matches!(p.game_mode, 0 | 2))
    {
        Err("Use a tradeable Chunk Loader in survival mode.".into())
    } else {
        let guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .ok_or_else(|| "Loaders unavailable.".to_string())
            .and_then(|s| placement(s, who, &site))
    };
    if let Err(message) = result {
        game.native_action_bar(who, Text::literal(message));
        return true;
    }
    false
}

pub(super) fn placed(game: &mut Game<'_>, event: &mod_api::OnBlockPlacedByEvent<'_>) {
    let site = Site {
        dimension: game.h.dimension().to_owned(),
        pos: event.pos,
    };
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(smp) = guard.as_mut() else { return };
    if let Some(id) = smp.loaders.data.id_at(&site) {
        SITES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&site);
        smp.loaders.data.detach(id);
        smp.loaders.dirty = true;
    }
    if smp.loaders.data.spare.remove(&site) {
        SITES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&site);
        smp.loaders.dirty = true;
    }
    if !marked(event.stack) {
        return;
    }
    let who = event.placer.map(|p| p.uuid());
    let registered = register(smp, who, site.dimension, site.pos);
    drop(guard);
    let Some(who) = who else { return };
    let message = match registered {
        Ok(true) => "Set to 1×1: the 3×3 area includes a claim you can't use.".into(),
        Ok(false) => return,
        Err(why) => format!("{why} Mine it to get your Chunk Loader back."),
    };
    game.native_action_bar(who, Text::literal(message));
}

/// Registers the device just placed, returning whether it runs at 1×1. A
/// refusal here comes after the item was used, so the block is kept as a
/// device: mining it gives it back.
pub(in crate::glue) fn register(
    smp: &mut Smp,
    who: Option<u128>,
    dimension: String,
    pos: [i32; 3],
) -> Result<bool, String> {
    let site = Site { dimension, pos };
    let unit = who
        .ok_or_else(|| "Chunk Loaders are placed by players.".to_string())
        .and_then(|who| placement(smp, who, &site));
    let loaders = &mut smp.loaders;
    let data = &mut loaders.data;
    let id = data.last_id.checked_add(1);
    BROKEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&site);
    SITES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(site.clone());
    let (unit, id) = match (unit, id) {
        (Ok(unit), Some(id)) => (unit, id),
        (unit, _) => {
            if !loaders.unreadable {
                data.spare.insert(site);
                loaders.dirty = true;
            }
            unit?;
            return Err("Chunk Loader IDs exhausted.".into());
        }
    };
    data.spare.remove(&site);
    data.last_id = id;
    let single = unit.single;
    data.units.insert(id, unit);
    loaders.dirty = true;
    Ok(single)
}

/// Whether mining the block at `site` gives the device back.
#[cfg(test)]
pub(in crate::glue) fn returns_device(dimension: &str, pos: [i32; 3]) -> bool {
    SITES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&Site {
            dimension: dimension.into(),
            pos,
        })
}

pub(crate) fn drops(level: &dyn mod_api::LevelHost, event: &mut mod_api::BlockDropsEvent<'_>) {
    let Some(drop) = event
        .drops
        .iter_mut()
        .find(|d| ITEM.get() == Some(&d.stack.item()))
    else {
        return;
    };
    if level.state_block(event.state) != Some(BLOCK) {
        return;
    }
    let site = Site {
        dimension: event.dimension.key().id().to_owned(),
        pos: [event.pos.x, event.pos.y, event.pos.z],
    };
    // Rewrite the actual drop once, even if a different mod causes another
    // block write before the next billing tick. Never mint an extra stack.
    if SITES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&site)
    {
        BROKEN
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(site);
        if let Err(error) = mark(&mut drop.stack) {
            log::error!("[smp] {error}");
        }
    }
}
