//! Staff mode in the game: the inventory behind `staffmode.rs`, `/staffmode`, the kit's right
//! clicks, and handing back what a held player threw.

use mod_api::{ActiveEffect, Compound, HostTransaction, ItemStack, PlayerRef, ServerHost, Tag};

use crate::invsee::Kind;
use crate::staffmode::{Bag, Joined, MARK, SLOTS, Tool};
use crate::state::{self, Actor, message, record, tell};
use crate::{actions, invsee_glue, menu, nbt_codec, perm, store};

const MAIN: usize = 36;
/// Ticks within which a second kit use is the same click.
const KIT_GAP: u64 = 4;

/// Creative drag-to-trash sends an empty slot. Only trust the existing server stack.
pub fn clears_non_kit_item(host: &dyn ServerHost, event: &mod_api::CreativeSlotEvent<'_>) -> bool {
    if event.item != "minecraft:air" || event.count != 0 {
        return false;
    }
    let slot = match event.slot {
        5..=8 => 44 - event.slot, // Menu armour is head first. Inventory armour is feet first.
        36..=44 => event.slot - 36,
        9..=35 => event.slot,
        45 => 40,
        _ => return false,
    };
    read_slots(host, event.player).is_ok_and(|slots| {
        slots[slot as usize]
            .as_ref()
            .is_some_and(|stack| tool_of(stack).is_none())
    })
}

fn read_slots(host: &dyn ServerHost, uuid: u128) -> Result<Vec<Option<ItemStack>>, String> {
    let held = host
        .player(uuid)
        .and_then(|p| p.inventory_slots(host))
        .ok_or("the inventory can't be read")?;
    let mut slots = vec![None; SLOTS];
    for (slot, stack) in held {
        if let Some(cell) = slots.get_mut(slot as usize) {
            *cell = Some(stack);
        }
    }
    Ok(slots)
}

/// Writes the slots that differ, all or none.
fn write_slots(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    slots: &[Option<ItemStack>],
) -> Result<(), String> {
    let before = read_slots(host, player.uuid())?;
    host.transaction(|host, _| {
        for (slot, (old, new)) in before.iter().zip(slots).enumerate() {
            if old != new {
                player
                    .set_inventory_slot(host, slot as u32, new.clone())
                    .map_err(|e| format!("slot {slot}: {e:?}"))?;
            }
        }
        Ok(())
    })
}

/// Puts a stack in the player's inventory (their held slot first), and drops what doesn't fit.
pub fn give(host: &mut dyn ServerHost, uuid: u128, mut stack: ItemStack) {
    // A kit item is never handed back nor dropped into the world: `restock` makes it again.
    if is_kit(&stack) {
        return;
    }
    let Some(player) = host.player(uuid) else {
        return;
    };
    if let Ok(mut slots) = read_slots(host, uuid) {
        let selected = player.selected_slot(host).unwrap_or(0);
        let max = host.max_stack_size(stack.item()).unwrap_or(64);
        let order = || std::iter::once(selected).chain((0..MAIN).filter(move |&i| i != selected));
        let mut left = stack.count();
        for i in order() {
            if let Some(held) = &mut slots[i]
                && held.is_stackable_with(&stack)
                && held.count() < max
            {
                let n = left.min(max - held.count());
                if held.set_count(held.count() + n).is_ok() {
                    left -= n;
                }
            }
            if left == 0 {
                break;
            }
        }
        if left > 0
            && let Some(empty) = order().find(|&i| slots[i].is_none())
        {
            let mut part = stack.clone();
            if part.set_count(left).is_ok() {
                slots[empty] = Some(part);
                left = 0;
            }
        }
        if write_slots(host, player, &slots).is_ok()
            && (left == 0 || stack.set_count(left).is_err())
        {
            return;
        }
    }
    let refused = player.drop_stack(host, stack, true);
    if !matches!(refused, Ok(None)) {
        eprintln!("[staff-tools] a stack of {uuid:032x} couldn't be handed back: {refused:?}");
    }
}

/// A stack as staff mode saves it. With the `ledger` feature (an engine with the anti-dupe
/// ledger's mod API) it keeps the stack's identity, so the ledger sees the same items go and come
/// back instead of items lost and new ones made. Files saved either way read with both.
#[cfg(feature = "ledger")]
pub(crate) fn saved_nbt(stack: &ItemStack, host: &dyn ServerHost) -> Option<Compound> {
    stack.to_saved_nbt(host)
}
#[cfg(not(feature = "ledger"))]
pub(crate) fn saved_nbt(stack: &ItemStack, host: &dyn ServerHost) -> Option<Compound> {
    stack.to_nbt(host)
}
#[cfg(feature = "ledger")]
pub(crate) fn from_saved_nbt(host: &dyn ServerHost, tag: &Compound) -> Option<ItemStack> {
    ItemStack::from_saved_nbt(host, tag)
}
#[cfg(not(feature = "ledger"))]
pub(crate) fn from_saved_nbt(host: &dyn ServerHost, tag: &Compound) -> Option<ItemStack> {
    ItemStack::from_nbt(host, tag)
}

struct HostBag<'a> {
    host: &'a mut dyn ServerHost,
    uuid: u128,
}

impl Bag for HostBag<'_> {
    type Stack = ItemStack;

    fn read(&mut self) -> Result<Vec<Option<ItemStack>>, String> {
        read_slots(self.host, self.uuid)
    }

    fn write(&mut self, slots: &[Option<ItemStack>]) -> Result<(), String> {
        let player = self.host.player(self.uuid).ok_or("the player is gone")?;
        write_slots(self.host, player, slots)
    }

    fn encode(&mut self, stack: &ItemStack) -> Option<String> {
        let tag = Tag::Compound(saved_nbt(stack, self.host)?);
        let bytes = nbt_codec::write_network(&tag)?;
        Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }

    fn decode(&mut self, saved: &str) -> Option<ItemStack> {
        if !saved.is_ascii() || !saved.len().is_multiple_of(2) {
            return None;
        }
        let bytes = (0..saved.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&saved[i..i + 2], 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        match nbt_codec::read_network(&bytes)? {
            Tag::Compound(tag) => from_saved_nbt(self.host, &tag),
            _ => None,
        }
    }

    fn kit(&mut self, tool: Tool) -> Option<ItemStack> {
        let name = message(&format!("kit-{}", tool.id()), &[]);
        let lore = [message(&format!("kit-{}-lore", tool.id()), &[])];
        let mut stack = menu::named(self.host, tool.item(), name, &lore)?;
        let mut mark = Compound::new();
        mark.insert(MARK.into(), Tag::String(tool.id().into()));
        let mut patch = Compound::new();
        patch.insert("minecraft:custom_data".into(), Tag::Compound(mark));
        stack.apply_components(&patch).ok()?;
        Some(stack)
    }

    fn is_kit(&self, stack: &ItemStack) -> bool {
        is_kit(stack)
    }

    fn give(&mut self, stack: ItemStack) {
        give(self.host, self.uuid, stack);
    }
}

/// The kit item `stack` is, by its mark.
pub fn tool_of(stack: &ItemStack) -> Option<Tool> {
    kit_mark(stack, Tool::from_id).flatten()
}

pub fn is_kit(stack: &ItemStack) -> bool {
    kit_mark(stack, crate::staffmode::is_kit_mark).unwrap_or(false)
}

fn kit_mark<T>(stack: &ItemStack, read: impl FnOnce(&str) -> T) -> Option<T> {
    let components = stack.components()?;
    let Tag::Compound(data) = components.as_nbt().get(&"minecraft:custom_data".into())? else {
        return None;
    };
    match data.get(&MARK.into())? {
        Tag::String(id) => Some(read(&id.to_string_lossy())),
        _ => None,
    }
}

/// Gives or takes staff mode's night vision: infinite, with no particles and no icon. Taking it
/// leaves any other night vision alone.
fn set_night_vision(host: &mut dyn ServerHost, player: PlayerRef, on: bool) {
    let (Some(living), Some(key)) = (
        host.living(player.entity()),
        host.effect_key("minecraft:night_vision"),
    ) else {
        return;
    };
    if on {
        let effect = ActiveEffect::new(key, -1, 0, false, false, false);
        living.add_effect(host, &effect);
    } else if living
        .effect(host, key)
        .is_some_and(|e| e.duration == -1 && !e.visible && !e.show_icon)
    {
        living.remove_effect(host, key);
    }
}

/// Gives staff mode's player flight and night vision (`on`), or takes them back.
pub fn set_powers(host: &mut dyn ServerHost, uuid: u128, on: bool) {
    if let Some(player) = host.player(uuid) {
        set_night_vision(host, player, on);
    }
    set_flight(host, uuid, on);
}

/// Lets staff mode's player fly (`on`), or puts back the flight their game mode gives.
pub fn set_flight(host: &mut dyn ServerHost, uuid: u128, on: bool) {
    let Some(player) = host.player(uuid) else {
        return;
    };
    let Some(mut abilities) = player.abilities(host) else {
        return;
    };
    let by_mode =
        player.is_creative(host).unwrap_or(false) || player.is_spectator(host).unwrap_or(false);
    abilities.may_fly = on || by_mode;
    if !abilities.may_fly {
        abilities.flying = false;
    }
    player.set_abilities(host, abilities);
}

/// A container block at `pos` shown as a read-only menu, so that opening it moves no lid and
/// plays no sound. False when nothing there is a container. `show` false only asks.
pub fn peek(host: &mut dyn ServerHost, viewer: u128, pos: [i32; 3], show: bool) -> bool {
    let Some(level) = host.player(viewer).and_then(|p| p.level(host)) else {
        return false;
    };
    let Some(items) = level.capability(host, &mod_api::ITEMS, pos, None) else {
        return false;
    };
    let size = items.size(host);
    if !(1..=54).contains(&size) {
        return false;
    }
    if show {
        let shown = (0..size)
            .map(|slot| {
                let resource = items.resource(host, slot)?;
                resource.to_stack(items.amount(host, slot))
            })
            .collect();
        menu::open_peek(host, viewer, shown, 1);
    }
    true
}

fn enter(host: &mut dyn ServerHost, actor: &Actor, uuid: u128) {
    // A mount's inventory isn't covered by `container_click`: off it, and any menu closed.
    actions::hold(host, uuid);
    let Some((modes, vanish)) = state::with(|s| {
        let vanish = s.config.staff_mode.vanish && !s.vanished(uuid);
        (s.modes.clone(), vanish)
    }) else {
        return;
    };
    let vanish = vanish && perm::has(host, uuid, perm::VANISH);
    let mut bag = HostBag { host, uuid };
    if let Err(error) = modes.enter(uuid, &actor.name, vanish, &mut bag) {
        return actor.answer(host, "mode-failed", &[("error", &error)]);
    }
    let original =
        crate::observer::saved(uuid).or_else(|| crate::observer::Original::capture(host, uuid));
    let entry = host.player(uuid).and_then(|p| {
        let at = p.entity().position(host)?;
        Some((p.dimension(host)?.to_string(), at))
    });
    state::with(|s| {
        s.in_mode.insert(uuid);
        if let Some(original) = original {
            s.before_kit.insert(uuid, original);
        }
        if let Ok(vanish) = &mut s.vanish {
            vanish.note_entry(uuid, entry);
        }
    });
    crate::observer::note_mode(host, uuid);
    if vanish {
        actions::set_vanish(host, actor, uuid, &actor.name, true);
    }
    set_powers(host, uuid, true);
    actor.answer(host, "mode-on", &[]);
    let _ = record(actor, "staffmode-on", None, "");
}

/// Puts the real inventory back. On an error they stay in staff mode, unless
/// `forced`: then they lose its powers now and only the inventory waits, locked, for a retry.
///
/// `appear` is for `/staffmode`: it also ends the vanish staff mode began. Leaving the server
/// doesn't, or the others would see them just as they go. `forced`: they didn't ask.
pub fn leave(host: &mut dyn ServerHost, actor: &Actor, uuid: u128, appear: bool, forced: bool) {
    let Some(modes) = state::with(|s| {
        s.in_mode.remove(&uuid);
        s.modes.clone()
    }) else {
        return;
    };
    host.close_menu(uuid);
    // Whether this staff mode began a vanish, to end with it.
    let began_vanish = match modes.leave(uuid, &mut HostBag { host, uuid }) {
        Ok(saved) => saved.vanished,
        Err(error) => {
            eprintln!(
                "[staff-tools] {}: inventory not put back: {error}",
                actor.name
            );
            actor.answer(host, "mode-failed", &[("error", &error)]);
            if !forced {
                state::with(|s| s.in_mode.insert(uuid));
                return;
            }
            let saved = modes.load(uuid).ok().flatten();
            state::with(|s| s.restores.insert(uuid));
            saved.is_none_or(|s| s.vanished)
        }
    };
    if let Some(player) = host.player(uuid) {
        set_night_vision(host, player, false);
    }
    let original = state::with(|s| s.before_kit.remove(&uuid)).flatten();
    let appear = appear && began_vanish;
    let mut ended = true;
    // A vanish that lasts keeps its own flight.
    if appear || state::with(|s| s.vanished(uuid)) != Some(true) {
        if let Err(error) = crate::observer::end(host, uuid, original, forced, true) {
            eprintln!("[staff-tools] {}: kit flight stays: {error}", actor.name);
            ended = false;
        }
        if appear {
            actions::set_vanish(host, actor, uuid, &actor.name, false);
        }
    }
    if ended {
        crate::observer::forget_entry(uuid);
    }
    if state::with(|s| s.restores.contains(&uuid)) != Some(true) {
        actor.answer(host, "mode-off", &[]);
    }
    let _ = record(actor, "staffmode-off", None, "");
}

pub fn toggle(host: &mut dyn ServerHost, actor: &Actor) {
    let Some(uuid) = actor.uuid else {
        return actor.answer(host, "needs-player", &[]);
    };
    if state::with(|s| s.in_mode.contains(&uuid)) == Some(true) {
        if crate::observer::must_land(host, uuid) {
            return actor.answer(host, "land-first", &[]);
        }
        leave(host, actor, uuid, true, false);
    } else {
        enter(host, actor, uuid);
    }
}

/// A player who joined with an inventory saved: after a crash, or a restart that didn't see
/// them leave. A dead or far player stays queued until their owning region restores them while
/// alive; failed restores are never dropped from the queue.
pub fn restore(host: &mut dyn ServerHost, uuid: u128) {
    let Some(player) = host.player(uuid) else {
        return;
    };
    if !state::is_local_player(host, player) {
        state::with(|s| s.restores.insert(uuid));
        return;
    }
    let alive = host
        .living(player.entity())
        .and_then(|l| l.health(host))
        .is_none_or(|health| health > 0.0);
    if !alive {
        state::with(|s| s.restores.insert(uuid));
        return;
    }
    let Some(modes) = state::with(|s| s.modes.clone()) else {
        return;
    };
    let actor = Actor::player(host, uuid);
    match modes.join(uuid, &mut HostBag { host, uuid }) {
        Ok(Joined::Nothing) => {
            state::with(|s| s.restores.remove(&uuid));
        }
        Ok(Joined::Restored) => {
            state::with(|s| s.restores.remove(&uuid));
            if let Some(player) = host.player(uuid) {
                set_night_vision(host, player, false);
            }
            let ended = if state::with(|s| s.vanished(uuid)) == Some(true) {
                Ok(())
            } else {
                crate::observer::end(host, uuid, None, true, true)
            };
            match ended {
                Ok(()) => crate::observer::forget_entry(uuid),
                Err(error) => eprintln!("[staff-tools] {}: kit flight stays: {error}", actor.name),
            }
            tell(host, uuid, message("mode-restored", &[]));
            let _ = record(&actor, "staffmode-restore", None, "after a restart");
        }
        Ok(Joined::Kept(saved)) => {
            state::with(|s| s.restores.remove(&uuid));
            eprintln!(
                "[staff-tools] {}'s player file is from before staff mode: kept; the saved copy is in staffmode/{}.{}.bak",
                actor.name,
                store::uuid_string(uuid),
                saved.at
            );
        }
        Err(error) => {
            // Keep queued so the next per-second tick in the player's region retries!
            state::with(|s| s.restores.insert(uuid));
            eprintln!(
                "[staff-tools] {}'s saved inventory wasn't restored: {error}",
                actor.name
            );
            tell(host, uuid, message("mode-failed", &[("error", &error)]));
        }
    }
}

/// A staff member died in staff mode: their saved inventory goes back at the next join whatever
/// they hold then.
pub fn died(uuid: u128) {
    let modes = state::with(|s| s.modes.clone());
    if let Some(Err(e)) = modes.map(|m| m.died(uuid)) {
        eprintln!("[staff-tools] {e}");
    }
}

/// The kit again, each missing tool in its own slot when that is empty: after a respawn emptied
/// a staff member's inventory, or a tossed kit item was destroyed.
pub fn restock(host: &mut dyn ServerHost, uuid: u128) {
    let Ok(mut slots) = read_slots(host, uuid) else {
        return;
    };
    let held: Vec<Tool> = slots.iter().flatten().filter_map(tool_of).collect();
    let mut bag = HostBag { host, uuid };
    let mut changed = false;
    for (slot, tool) in Tool::ALL.into_iter().enumerate() {
        if slots[slot].is_none() && !held.contains(&tool) {
            slots[slot] = bag.kit(tool);
            changed = true;
        }
    }
    if changed && let Err(e) = bag.write(&slots) {
        eprintln!("[staff-tools] the staff kit wasn't given back: {e}");
    }
}

/// A right click with a kit item, on a player or on nothing in particular.
pub fn use_tool(host: &mut dyn ServerHost, uuid: u128, tool: Tool, target: Option<u128>) {
    // The game doesn't tell the mods of a click on another player (`entity_interact` never
    // names one), so who the freeze and inventory items aim at is found from where the player
    // looks.
    let target = match (tool, target) {
        (Tool::Freeze | Tool::Invsee, None) => match looked_at(host, uuid) {
            Some(found) => Some(found),
            None => return,
        },
        (_, target) => target,
    };
    let fresh = state::with(|s| {
        let now = s.ticks;
        let before = s.kit_used.insert(uuid, now);
        before.is_none_or(|t| now >= t + KIT_GAP)
    });
    if fresh != Some(true) {
        return;
    }
    let actor = Actor::player(host, uuid);
    // A frozen staff member's kit is as frozen as their hands (the teleport would free them).
    if state::with(|s| s.frozen(uuid)) == Some(true) {
        return actor.answer(host, "frozen-command", &[]);
    }
    let node = match tool {
        Tool::Vanish => perm::VANISH,
        Tool::Freeze => perm::FREEZE,
        Tool::Invsee => perm::INVSEE,
        Tool::Teleport => perm::MODE,
    };
    if !perm::has(host, uuid, node) {
        return actor.answer(host, "no-permission", &[]);
    }
    match (tool, target) {
        (Tool::Vanish, _) => actions::vanish_command(host, &actor, false),
        (Tool::Freeze, Some(target)) => {
            let name = state::name_of(host, target);
            let frozen = state::with(|s| s.frozen(target)).unwrap_or(false);
            actions::set_frozen(host, &actor, target, &name, !frozen);
        }
        (Tool::Invsee, Some(target)) => {
            let name = state::name_of(host, target);
            invsee_glue::ask(host, &actor, target, &name, Kind::Player);
        }
        (Tool::Teleport, _) => random_teleport(host, &actor, uuid),
        _ => {}
    }
}

/// How far a kit item reaches for a player.
const REACH: f64 = 5.0;

/// The nearest other player in `uuid`'s line of sight within [`REACH`]: their eye along the
/// look direction against each player's box.
fn looked_at(host: &mut dyn ServerHost, uuid: u128) -> Option<u128> {
    let me = host.player(uuid)?;
    let [x, y, z] = me.entity().position(host)?;
    let [yaw, pitch] = me.entity().rotation(host)?;
    let level = me.dimension(host).map(|d| d.to_string());
    let (yaw, pitch) = (f64::from(yaw).to_radians(), f64::from(pitch).to_radians());
    let origin = [x, y + 1.62, z];
    let dir = [
        -yaw.sin() * pitch.cos(),
        -pitch.sin(),
        yaw.cos() * pitch.cos(),
    ];
    let mut best: Option<(f64, u128)> = None;
    for other in host.players().server_players() {
        if other.uuid() == uuid || other.dimension(host).map(|d| d.to_string()) != level {
            continue;
        }
        let Some([px, py, pz]) = other.entity().position(host) else {
            continue;
        };
        let min = [px - 0.4, py - 0.1, pz - 0.4];
        let max = [px + 0.4, py + 1.9, pz + 0.4];
        let (mut near, mut far) = (0.0_f64, REACH);
        for axis in 0..3 {
            if dir[axis].abs() < 1e-9 {
                if origin[axis] < min[axis] || origin[axis] > max[axis] {
                    far = -1.0;
                }
                continue;
            }
            let (a, b) = (
                (min[axis] - origin[axis]) / dir[axis],
                (max[axis] - origin[axis]) / dir[axis],
            );
            near = near.max(a.min(b));
            far = far.min(a.max(b));
        }
        if near <= far && best.is_none_or(|(t, _)| near < t) {
            best = Some((near, other.uuid()));
        }
    }
    best.map(|(_, found)| found)
}

/// The player visited longest ago; never-visited players come first, ties broken by `tiebreak`.
fn least_recent(
    others: &[u128],
    seen: &std::collections::HashMap<u128, u64>,
    tiebreak: usize,
) -> u128 {
    let oldest = others
        .iter()
        .map(|u| seen.get(u).copied().unwrap_or(0))
        .min()
        .unwrap_or(0);
    let pool: Vec<u128> = others
        .iter()
        .copied()
        .filter(|u| seen.get(u).copied().unwrap_or(0) == oldest)
        .collect();
    pool[tiebreak % pool.len()]
}

fn random_teleport(host: &mut dyn ServerHost, actor: &Actor, uuid: u128) {
    let others: Vec<u128> = host
        .players()
        .server_players()
        .iter()
        .map(|p| p.uuid())
        .filter(|&u| u != uuid)
        .collect();
    if others.is_empty() {
        return actor.answer(host, "teleport-nobody", &[]);
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as usize);
    let Some(target) =
        state::with(|s| least_recent(&others, s.teleport_visits.entry(uuid).or_default(), nanos))
    else {
        return;
    };
    let line = format!(
        "tp {} {}",
        store::uuid_string(uuid),
        store::uuid_string(target)
    );
    if host.commands().run_command(&line) {
        state::with(|s| {
            let seen = s.teleport_visits.entry(uuid).or_default();
            let stamp = seen.values().max().map_or(1, |m| m + 1);
            seen.insert(target, stamp);
        });
        let name = state::name_of(host, target);
        actor.answer(host, "teleport-done", &[("player", &name)]);
        let _ = record(actor, "random-teleport", Some((target, &name)), "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_teleport_visits_everyone_before_repeating() {
        let others = [1u128, 2, 3];
        let mut seen = std::collections::HashMap::new();
        let mut order = Vec::new();
        for (i, tiebreak) in [7usize, 0, 5, 2].into_iter().enumerate() {
            let t = least_recent(&others, &seen, tiebreak);
            seen.insert(t, i as u64 + 1);
            order.push(t);
        }
        let mut first = order[..3].to_vec();
        first.sort();
        assert_eq!(first, [1, 2, 3]);
        assert_eq!(
            order[3], order[0],
            "the one seen longest ago comes round again"
        );
    }
    use mod_api::__private::game::{BackendMutRefOf, BackendRefOf};
    use mod_api::__private::parts_installation::{effect_key, item_key, item_key_slot};
    use mod_api::prelude::{
        ItemsHost, KeysBackend, KeysHost, LivingBackend, LivingBackendMut, LivingClientBackend,
        LivingHost, ModStateServerHost, PlayersBackend, PlayersBackendMut, PlayersClientBackend,
        PlayersHost, PlayersServerHost,
    };
    use mod_api::testing::FakeHost;
    use mod_api::{
        Backend, BackendMut, BackendMutRef, BackendRef, DimensionKey, EffectKey, EntityRef, Host,
        Identifier, ItemKey, LevelRef, PlayerAbilities, PlayerDataRefusal, Text, TextFormError,
        TransactionSeal, WorldEpoch,
    };

    #[test]
    fn failed_teleport_leaves_the_new_player_first_in_line() {
        let _serial = state::test_serial();
        let dir = store::scratch("teleport-retry");
        state::set(Some(state::State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));
        let mut host = FakeHost::new();
        let level = host.level.level();
        let actor = Actor {
            uuid: Some(10),
            name: "Staff".into(),
            bypass: false,
        };
        let tp = |target| {
            format!(
                "tp {} {}",
                store::uuid_string(10),
                store::uuid_string(target)
            )
        };
        host.players.join(20, 2, level);
        host.commands.known(&tp(20));
        random_teleport(&mut host, &actor, 10);

        // The new player's first teleport fails. They must still be next when it succeeds.
        host.players.join(30, 3, level);
        random_teleport(&mut host, &actor, 10);
        host.commands.known(&tp(30));
        random_teleport(&mut host, &actor, 10);

        let rows = state::with(|s| s.log.page(Some(10), 1).rows).unwrap();
        let targets: Vec<_> = rows.iter().map(|row| row.target_name.as_str()).collect();
        assert_eq!(targets, ["Player3", "Player2"]);
        state::set(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct RestoreHost {
        fake: FakeHost,
        uuid: u128,
        mode: mod_api::GameMode,
        position: [f64; 3],
        hidden: bool,
        operator: bool,
        blocked: bool,
        /// False over the void.
        floor: bool,
        /// Where the floor is gone, as a range of x.
        hole: Option<[f64; 2]>,
        on_ground: bool,
        chunk_loaded: bool,
        local: bool,
        fail_write: bool,
        /// Where the return teleport fails, and where a block now stands.
        unreachable: Option<[f64; 3]>,
        built_over: Option<[f64; 3]>,
        slots: Vec<Option<ItemStack>>,
        abilities: PlayerAbilities,
        effect: Option<ActiveEffect>,
        told: Vec<Text>,
    }

    impl RestoreHost {
        fn new(uuid: u128, local: bool) -> Self {
            Self {
                fake: FakeHost::new(),
                uuid,
                mode: mod_api::GameMode::Adventure,
                position: [0.5, 64.0, 0.5],
                hidden: false,
                operator: true,
                blocked: false,
                floor: true,
                hole: None,
                on_ground: true,
                chunk_loaded: true,
                local,
                fail_write: false,
                unreachable: None,
                built_over: None,
                slots: vec![None; SLOTS],
                abilities: PlayerAbilities::from(mod_api::__private::built::PlayerAbilities {
                    invulnerable: false,
                    flying: false,
                    may_fly: false,
                    instabuild: false,
                    may_build: true,
                    fly_speed: 0.05,
                    walk_speed: 0.1,
                }),
                effect: None,
                told: Vec::new(),
            }
        }
        fn player_ref(&self) -> PlayerRef {
            mod_api::__private::game::player_ref(EntityRef::new(WorldEpoch::new(1), 1), self.uuid)
        }
    }

    impl Host for RestoreHost {
        fn backend(&self) -> Option<BackendRef<'_>> {
            Some(BackendRef::of(self))
        }
    }
    impl PlayersHost for RestoreHost {
        fn player(&self, uuid: u128) -> Option<PlayerRef> {
            (uuid == self.uuid).then(|| self.player_ref())
        }
    }
    impl ItemsHost for RestoreHost {
        fn item_key(&self, id: &Identifier) -> Option<ItemKey> {
            match id.to_string().as_str() {
                "minecraft:diamond" => Some(item_key(1)),
                _ => None,
            }
        }
    }
    impl LivingHost for RestoreHost {
        fn living(&self, entity: EntityRef) -> Option<mod_api::LivingRef> {
            self.local.then(|| mod_api::LivingRef::new(entity))
        }
    }
    impl KeysHost for RestoreHost {
        fn effect_key(&self, id: &str) -> Option<EffectKey> {
            (id == "minecraft:night_vision").then(|| effect_key(1))
        }
    }
    impl mod_api::prelude::BlockStatesHost for RestoreHost {
        fn block_state_string(&self, state: mod_api::BlockState) -> Option<String> {
            use mod_api::__private::parts_installation::block_key;
            let air = mod_api::BlockStateRecord::new(block_key(1), 0);
            Some(
                if state == air.into() {
                    "minecraft:air"
                } else {
                    "minecraft:stone"
                }
                .into(),
            )
        }
    }
    impl mod_api::prelude::EntitiesHost for RestoreHost {
        fn level(&self, _: &str) -> Option<LevelRef> {
            Some(LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD))
        }
    }
    mod_api::impl_host_areas!(
        RestoreHost,
        except(items, keys, living, players, block_states, entities)
    );

    impl ServerHost for RestoreHost {
        fn backend_mut(&mut self) -> Option<BackendMutRef<'_>> {
            Some(BackendMutRef::of(self))
        }
    }
    impl PlayersServerHost for RestoreHost {
        fn operator_level(&self, _uuid: u128) -> Option<u8> {
            Some(if self.operator { 4 } else { 0 })
        }
        fn permission_query(
            &mut self,
            _: &mod_api::PermissionNode,
            _: u128,
            _: &[mod_api::PermissionContext],
        ) -> Result<mod_api::PermissionValue, mod_api::PermissionError> {
            Err(mod_api::PermissionError::NotInitialized)
        }
    }
    impl ModStateServerHost for RestoreHost {
        fn transaction_open(&mut self) -> TransactionSeal {
            self.fake.transaction_open()
        }
        fn transaction_close(&mut self, seal: &TransactionSeal, commit: bool) {
            self.fake.transaction_close(seal, commit);
        }
    }
    impl mod_api::prelude::MenusServerHost for RestoreHost {
        fn close_menu(&mut self, _: u128) {}
    }
    impl mod_api::prelude::ServicesServerHost for RestoreHost {
        fn players(&self) -> &dyn mod_api::Players {
            self.fake.players()
        }
    }
    mod_api::impl_server_host_areas!(RestoreHost, except(mod_state, players, menus, services));

    impl Backend for RestoreHost {}
    impl KeysBackend for RestoreHost {
        fn item_key_id(&self, key: ItemKey) -> String {
            match item_key_slot(key) {
                1 => "minecraft:diamond".into(),
                2 => "minecraft:filled_map".into(),
                _ => "minecraft:stone".into(),
            }
        }
    }
    impl PlayersClientBackend for RestoreHost {}
    impl mod_api::prelude::EntitiesBackend for RestoreHost {
        fn entity_max_air_supply(&self, _: EntityRef) -> Option<i32> {
            None
        }
        fn entity_vehicle(&self, _: EntityRef) -> Option<EntityRef> {
            None
        }
        fn entity_position(&self, _: EntityRef) -> Option<[f64; 3]> {
            Some(self.position)
        }
        fn entity_on_ground(&self, _: EntityRef) -> Option<bool> {
            Some(self.on_ground)
        }
        fn entity_is_in_water(&self, _: EntityRef) -> Option<bool> {
            Some(false)
        }
    }
    impl mod_api::prelude::EntitiesBackendMut for RestoreHost {
        fn entity_clear_fire(&mut self, _: EntityRef) -> bool {
            true
        }
        fn entity_teleport_to(&mut self, _: EntityRef, pos: [f64; 3], _: Option<[f32; 2]>) -> bool {
            if self.unreachable == Some(pos) {
                return false;
            }
            self.position = pos;
            true
        }
    }
    impl mod_api::prelude::LevelsBackend for RestoreHost {
        fn level_has_collisions(&self, _: LevelRef, bounds: [f64; 6]) -> Option<bool> {
            let built = self.built_over.is_some_and(|[x, y, _]| {
                (bounds[0] - (x - 0.299)).abs() < 0.01 && (bounds[1] - y).abs() < 0.01
            });
            let dug = self
                .hole
                .is_some_and(|[from, to]| (from..to).contains(&bounds[0]));
            Some(built || self.blocked || (self.floor && !dug && bounds[1] < 64.0))
        }
        fn level_height(&self, _: LevelRef) -> Option<(i32, i32)> {
            Some((-64, 384))
        }
        fn level_respawn_data(&self, _: LevelRef) -> Option<mod_api::RespawnData> {
            Some(mod_api::RespawnData {
                pos: [100, 70, 100],
                yaw: 0.0,
                pitch: 0.0,
            })
        }
        fn level_is_loaded(&self, _: LevelRef, pos: [i32; 3]) -> bool {
            // The engine reads positions outside build height as unloaded.
            self.local && self.chunk_loaded && (-64..320).contains(&pos[1])
        }
        fn level_block_state(&self, _: LevelRef, pos: [i32; 3]) -> Option<mod_api::BlockState> {
            use mod_api::__private::parts_installation::block_key;
            Some(mod_api::BlockStateRecord::new(block_key(u32::from(pos[1] >= 64)), 0).into())
        }
    }
    impl mod_api::prelude::BlockStatesBackend for RestoreHost {}
    impl PlayersBackend for RestoreHost {
        fn player_dimension(&self, _: PlayerRef) -> Option<Identifier> {
            Identifier::parse("minecraft:overworld").ok()
        }
        fn player_container_menu(&self, _: PlayerRef) -> Option<mod_api::MenuRef> {
            None
        }
        fn player_game_mode(&self, _: PlayerRef) -> Option<mod_api::GameMode> {
            Some(self.mode)
        }
        fn player_name(&self, _player: PlayerRef) -> Option<String> {
            Some("Staffer".into())
        }
        fn player_level(&self, _player: PlayerRef) -> Option<LevelRef> {
            Some(LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD))
        }
        fn player_inventory_slots(&self, _player: PlayerRef) -> Option<Vec<(u32, ItemStack)>> {
            if !self.local {
                return None;
            }
            Some(
                self.slots
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.clone().map(|s| (i as u32, s)))
                    .collect(),
            )
        }
        fn player_abilities(&self, _player: PlayerRef) -> Option<PlayerAbilities> {
            self.local.then_some(self.abilities)
        }
        fn player_is_creative(&self, _player: PlayerRef) -> Option<bool> {
            Some(false)
        }
        fn player_is_spectator(&self, _player: PlayerRef) -> Option<bool> {
            Some(self.mode == mod_api::GameMode::Spectator)
        }
    }
    impl LivingClientBackend for RestoreHost {}
    impl LivingBackend for RestoreHost {
        fn living_health(&self, _: mod_api::LivingRef) -> Option<f32> {
            Some(20.0)
        }
        fn living_is_climbing(&self, _: mod_api::LivingRef) -> Option<bool> {
            Some(false)
        }
        fn living_effect(&self, _: mod_api::LivingRef, _: EffectKey) -> Option<ActiveEffect> {
            self.effect.clone()
        }
    }
    mod_api::impl_backend_areas!(
        RestoreHost,
        except(keys, living, players, entities, levels, block_states)
    );

    impl BackendMut for RestoreHost {}
    impl PlayersBackendMut for RestoreHost {
        fn player_set_sleep_ignored(&mut self, _: PlayerRef, _: bool) -> bool {
            true
        }
        fn player_action_bar(&mut self, _: PlayerRef, _: Text) -> Result<bool, TextFormError> {
            Ok(true)
        }
        fn player_hide_node(
            &mut self,
            _: PlayerRef,
            node: Option<&mod_api::PermissionNode>,
        ) -> bool {
            self.hidden = node.is_some();
            true
        }
        fn player_set_game_mode(&mut self, _: PlayerRef, mode: mod_api::GameMode) -> bool {
            self.mode = mode;
            self.abilities.flying = mode == mod_api::GameMode::Spectator;
            self.abilities.may_fly = self.abilities.flying || mode == mod_api::GameMode::Creative;
            true
        }
        fn player_tell(&mut self, _player: PlayerRef, line: Text) -> Result<bool, TextFormError> {
            self.told.push(line);
            Ok(true)
        }
        fn player_set_abilities(&mut self, _player: PlayerRef, abilities: PlayerAbilities) -> bool {
            if !self.local {
                return false;
            }
            self.abilities = abilities;
            true
        }
        fn player_set_inventory_slot(
            &mut self,
            _player: PlayerRef,
            slot: u32,
            stack: Option<ItemStack>,
        ) -> Result<(), PlayerDataRefusal> {
            if !self.local || self.fail_write {
                return Err(PlayerDataRefusal::Stale);
            }
            self.slots[slot as usize] = stack;
            Ok(())
        }
    }
    mod_api::impl_backend_mut_areas!(RestoreHost, except(living, players, entities));
    impl LivingBackendMut for RestoreHost {
        fn living_add_effect(&mut self, _: mod_api::LivingRef, effect: &ActiveEffect) -> bool {
            self.effect = Some(effect.clone());
            true
        }
        fn living_remove_effect(&mut self, _: mod_api::LivingRef, _: EffectKey) -> bool {
            self.effect.take().is_some()
        }
    }

    #[test]
    fn double_sneak_keeps_flight_mode_and_inventory() {
        use mod_api::GameMode::Survival;
        use mod_api::Hooks;
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir = store::scratch("vanish-sneak");
        state::set(Some(state::State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));
        let mut host = RestoreHost::new(42, true);
        host.mode = Survival;
        let diamond = ItemStack::new(item_key(1), 8).unwrap();
        host.slots[0] = Some(diamond.clone());
        let actor = Actor::player(&host, 42);
        let original = host.abilities;
        let sneak = |host: &mut RestoreHost, tick, sneaking| {
            state::with(|s| s.ticks = tick);
            crate::Mod.player_toggle_sneak(
                host,
                &mut mod_api::PlayerToggleSneakEvent {
                    player: 42,
                    name: "Staffer",
                    sneaking,
                },
            );
        };
        sneak(&mut host, 1, true);
        sneak(&mut host, 2, false);
        actions::vanish_command(&mut host, &actor, false);
        assert!(host.hidden && host.abilities.may_fly && !crate::held(42));
        assert_eq!(host.mode, Survival);
        host.abilities.flying = true;
        host.position[1] = 92.5;
        sneak(&mut host, 3, true);
        sneak(&mut host, 4, false);
        sneak(&mut host, 5, true);
        assert_eq!(host.mode, Survival);
        assert!(host.hidden && host.abilities.flying && host.abilities.may_fly && !crate::held(42));
        assert_eq!(host.position[1], 92.5);
        assert_eq!(host.slots[0], Some(diamond));
        actions::vanish_command(&mut host, &actor, false);
        assert_eq!(host.position[1], 92.5);
        assert_eq!(host.abilities, original);
        assert!(!host.hidden);
        state::set(None);
    }

    #[test]
    fn manual_gamemode_changes_win_while_vanished_and_when_appearing() {
        use mod_api::GameMode::{Adventure, Creative, Spectator};
        use mod_api::Hooks;
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir = store::scratch("vanish-manual-mode");
        state::set(Some(state::State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));
        let mut host = RestoreHost::new(42, true);
        let actor = Actor::player(&host, 42);
        let player = host.player_ref();
        let change = |host: &mut RestoreHost, to, cause| {
            let from = host.mode;
            assert!(player.set_game_mode(host, to));
            crate::Mod.player_game_mode_cause(
                host,
                &mut mod_api::PlayerGameModeCauseEvent {
                    player: 42,
                    name: "Staffer",
                    from,
                    to,
                    cause,
                },
            );
            crate::observer::maintain(host, player);
            assert_eq!(host.mode, to);
            assert!(host.hidden && host.abilities.may_fly);
            assert_eq!(crate::held(42), to == Spectator);
        };
        actions::vanish_command(&mut host, &actor, false);
        change(&mut host, Spectator, "command");
        change(&mut host, Adventure, "switcher");
        assert!(host.player_ref().set_game_mode(&mut host, Spectator));
        assert_eq!(host.mode, Spectator);
        change(&mut host, Creative, "switcher");
        actions::vanish_command(&mut host, &actor, false);
        assert_eq!(host.mode, Creative);
        assert!(!host.hidden && host.abilities.may_fly);
        state::set(None);
    }

    #[test]
    fn a_return_mode_that_failed_to_save_is_retried_and_never_restored_stronger() {
        use mod_api::GameMode::{Creative, Survival};
        use mod_api::Hooks;
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir = store::scratch("vanish-unsaved");
        let load = || {
            state::set(Some(state::State::open(
                &dir,
                None,
                Default::default(),
                Default::default(),
            )))
        };
        // A directory in the temporary file's place makes every write fail.
        let blocked = dir.join(".vanish.json.tmp");
        let demote = |host: &mut RestoreHost| {
            let player = host.player_ref();
            assert!(player.set_game_mode(host, Survival));
            crate::Mod.player_game_mode_cause(
                host,
                &mut mod_api::PlayerGameModeCauseEvent {
                    player: 42,
                    name: "Staffer",
                    from: Creative,
                    to: Survival,
                    cause: "command",
                },
            );
        };
        load();
        let mut host = RestoreHost::new(42, true);
        host.mode = Creative;
        let actor = Actor::player(&host, 42);
        actions::vanish_command(&mut host, &actor, false);
        std::fs::create_dir(&blocked).unwrap();
        demote(&mut host);

        // Restarting before any write took: the file still says creative.
        load();
        std::fs::remove_dir(&blocked).unwrap();
        crate::observer::confirm(&host, 42);
        actions::vanish_command(&mut host, &actor, false);
        assert_eq!(host.mode, Survival);
        assert!(!host.hidden && !host.abilities.may_fly);

        // With the server still up, the retry writes the change.
        assert!(host.player_ref().set_game_mode(&mut host, Creative));
        actions::vanish_command(&mut host, &actor, false);
        std::fs::create_dir(&blocked).unwrap();
        demote(&mut host);
        std::fs::remove_dir(&blocked).unwrap();
        state::with(|s| s.vanish.as_mut().unwrap().retry());
        let file = std::fs::read_to_string(dir.join("vanish.json")).unwrap();
        let data: serde_json::Value = serde_json::from_str(&file).unwrap();
        assert_eq!(
            data["original"][store::uuid_string(42)]["mode"],
            Survival.id()
        );
        state::set(None);
    }

    fn restart(dir: &std::path::Path) {
        state::set(Some(state::State::open(
            dir,
            None,
            Default::default(),
            Default::default(),
        )));
    }

    #[test]
    fn a_return_mode_left_stale_by_a_restart_never_gives_creative_back() {
        use mod_api::GameMode::{Creative, Survival};
        use mod_api::Hooks;
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        for revoked in [false, true] {
            let dir = store::scratch("vanish-stale");
            let path = dir.join("vanish.json");
            restart(&dir);
            let mut host = RestoreHost::new(42, true);
            host.mode = Creative;
            let actor = Actor::player(&host, 42);
            actions::vanish_command(&mut host, &actor, false);
            let stale = std::fs::read(&path).unwrap();
            // A directory in the file's place makes the write of the change fail.
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
            assert!(host.player_ref().set_game_mode(&mut host, Survival));
            crate::Mod.player_game_mode_cause(
                &mut host,
                &mut mod_api::PlayerGameModeCauseEvent {
                    player: 42,
                    name: "Staffer",
                    from: Creative,
                    to: Survival,
                    cause: "command",
                },
            );
            // The server stops before any write of it got through.
            state::set(None);
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, stale).unwrap();
            restart(&dir);
            if revoked {
                host.operator = false;
                actions::drop_lost_powers(&mut host, 42);
            } else {
                actions::vanish_command(&mut host, &actor, false);
            }
            assert!(!host.hidden);
            assert_eq!(host.mode, Survival, "revoked: {revoked}");
            assert!(!host.abilities.may_fly);
            state::set(None);
        }
    }

    #[test]
    fn a_staffer_vanished_in_survival_gets_survival_back_after_a_restart() {
        use mod_api::GameMode::{Spectator, Survival};
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        for revoked in [false, true] {
            let dir = store::scratch("vanish-survival");
            restart(&dir);
            let mut host = RestoreHost::new(42, true);
            host.mode = Survival;
            let actor = Actor::player(&host, 42);
            actions::vanish_command(&mut host, &actor, false);
            assert!(host.player_ref().set_game_mode(&mut host, Spectator));
            restart(&dir);
            if revoked {
                host.operator = false;
                actions::drop_lost_powers(&mut host, 42);
            } else {
                actions::vanish_command(&mut host, &actor, false);
            }
            assert!(!host.hidden);
            assert_eq!(host.mode, Survival, "revoked: {revoked}");
            state::set(None);
        }
    }

    #[test]
    fn losing_vanish_in_blocks_sends_the_observer_to_the_world_spawn_at_once() {
        use mod_api::GameMode::{Adventure, Spectator};
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir = store::scratch("observer-revoked");
        let load = || {
            state::set(Some(state::State::open(
                &dir,
                None,
                Default::default(),
                Default::default(),
            )))
        };
        load();
        let mut host = RestoreHost::new(42, true);
        let original = host.abilities;
        let actor = Actor::player(&host, 42);
        actions::vanish_command(&mut host, &actor, false);
        let player = host.player_ref();
        assert!(player.set_game_mode(&mut host, Spectator));
        crate::observer::maintain(&mut host, player);
        assert!(host.hidden && crate::held(42));

        host.operator = false;
        host.blocked = true;
        host.position[1] = 62.0;
        actions::drop_lost_powers(&mut host, 42);
        assert!(!host.hidden && !crate::held(42));
        assert_eq!(state::with(|s| s.vanished(42)), Some(false));
        assert_eq!(host.mode, Adventure);
        assert_eq!(host.position, [100.5, 70.0, 100.5]);
        assert_eq!(host.abilities, original);
        state::set(None);
    }

    #[test]
    fn vanish_rejoins_in_normal_mode_unless_the_observer_is_trapped() {
        use mod_api::GameMode::{Adventure, Spectator};
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir = store::scratch("observer");
        let load = || {
            state::set(Some(state::State::open(
                &dir,
                None,
                Default::default(),
                Default::default(),
            )))
        };
        load();
        let mut host = RestoreHost::new(42, true);
        host.abilities.may_fly = true;
        host.abilities.fly_speed = 0.08;
        let original = host.abilities;
        let actor = Actor::player(&host, 42);
        actions::vanish_command(&mut host, &actor, false);
        assert_eq!(host.mode, Adventure);
        assert!(host.hidden && host.abilities.may_fly);
        assert!(host.player_ref().set_game_mode(&mut host, Spectator));
        assert!(host.hidden && host.abilities.flying);
        assert_eq!(host.mode, Spectator);
        load();
        state::with(|s| s.returning_on_join.insert(42));
        host.blocked = true;
        let player = host.player_ref();
        crate::observer::maintain(&mut host, player);
        assert_eq!(host.mode, Spectator);
        actions::vanish_command(&mut host, &actor, false);
        assert!(host.hidden);
        assert_eq!(host.mode, Spectator);
        // No retry: only the next login looks again.
        host.blocked = false;
        crate::observer::maintain(&mut host, player);
        assert_eq!(host.mode, Spectator);
        state::with(|s| s.returning_on_join.insert(42));
        crate::observer::maintain(&mut host, player);
        assert!(host.hidden);
        assert_eq!(host.mode, Adventure);
        assert!(host.abilities.flying && host.abilities.may_fly);
        assert!(host.player_ref().set_game_mode(&mut host, Spectator));
        load();
        state::with(|s| s.returning_on_join.insert(42));
        host.chunk_loaded = false;
        crate::observer::maintain(&mut host, player);
        assert_eq!(host.mode, Spectator);
        host.chunk_loaded = true;
        crate::observer::maintain(&mut host, player);
        assert_eq!(host.mode, Adventure);
        actions::vanish_command(&mut host, &actor, false);
        assert!(!host.hidden);
        assert_eq!(host.mode, Adventure);
        assert_eq!(host.abilities, original);
        state::set(None);
    }

    #[test]
    fn staff_kit_flight_ends_with_the_kit_after_switching_between_modes() {
        use mod_api::GameMode::{Adventure, Spectator};
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir = store::scratch("observer-kit");
        state::set(Some(state::State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));
        let mut host = RestoreHost::new(42, true);
        let actor = Actor::player(&host, 42);
        let original = host.abilities;
        toggle(&mut host, &actor);
        assert_eq!(host.mode, Adventure);
        assert!(host.hidden && host.abilities.may_fly);
        assert!(host.slots[4].is_none());
        assert!(host.player_ref().set_game_mode(&mut host, Spectator));
        assert_eq!(host.mode, Spectator);
        toggle(&mut host, &actor);
        assert_eq!(host.mode, Adventure);
        assert!(!host.hidden);
        assert_eq!(host.abilities, original);

        // Closing the kit while flying in Interact takes the flight back where they are.
        let leave_in_flight = |host: &mut RestoreHost| {
            toggle(host, &actor);
            host.abilities.flying = true;
            host.position[1] = 76.0;
            toggle(host, &actor);
        };
        leave_in_flight(&mut host);
        assert_eq!(host.position[1], 76.0);
        assert_eq!(host.mode, Adventure);
        assert!(!host.hidden);
        assert_eq!(host.abilities, original);

        // A vanish the kit inherits stays, with its flight.
        host.position[1] = 64.0;
        actions::vanish_command(&mut host, &actor, false);
        leave_in_flight(&mut host);
        assert!(host.hidden && host.abilities.flying);
        assert_eq!(host.mode, Adventure);
        actions::vanish_command(&mut host, &actor, false);
        assert_eq!(host.abilities, original);
        state::set(None);
    }

    fn load(dir: &std::path::Path) {
        state::set(Some(state::State::open(
            dir,
            None,
            Default::default(),
            Default::default(),
        )))
    }

    /// Whether the next fall is free, and using it up.
    fn cushion() -> bool {
        state::with(|s| s.vanish.as_mut().unwrap().unprotect(42)).unwrap()
    }

    /// In staff mode but visible, flying at height `y`.
    fn flying_visibly(host: &mut RestoreHost, y: f64) -> Actor {
        let actor = Actor::player(host, 42);
        toggle(host, &actor);
        actions::vanish_command(host, &actor, false);
        assert!(!host.hidden && host.abilities.may_fly);
        host.abilities.flying = true;
        host.position[1] = y;
        host.on_ground = false;
        actor
    }

    #[test]
    fn leaving_staff_mode_in_the_air_ends_flight_at_once_and_cushions_one_fall() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir = store::scratch("kit-air");
        load(&dir);
        let mut host = RestoreHost::new(42, true);
        let original = host.abilities;
        let actor = flying_visibly(&mut host, 200.0);
        toggle(&mut host, &actor);
        assert_eq!(host.abilities, original);
        assert_eq!(host.position[1], 200.0);
        // Still owed after a restart, and only once.
        load(&dir);
        assert!(cushion());
        assert!(!cushion());
        // Switching on and off again while falling earns nothing.
        toggle(&mut host, &actor);
        toggle(&mut host, &actor);
        assert!(!cushion());
        state::set(None);
    }

    #[test]
    fn a_return_after_the_host_cleared_flight_still_cushions_the_fall() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir = store::scratch("kit-crash");
        load(&dir);
        let mut host = RestoreHost::new(42, true);
        flying_visibly(&mut host, 200.0);
        // A crash: the rejoined player has the kit, no flight and no ground.
        load(&dir);
        let mut rejoined = RestoreHost::new(42, true);
        rejoined.slots = host.slots.clone();
        rejoined.position[1] = 200.0;
        rejoined.on_ground = false;
        restore(&mut rejoined, 42);
        assert!(!rejoined.abilities.may_fly);
        assert_eq!(rejoined.position[1], 200.0);
        assert!(cushion());
        state::set(None);
    }

    #[test]
    fn lost_permission_ends_the_kit_and_moves_nobody_but_those_with_nothing_below() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        for floor in [true, false] {
            load(&store::scratch("kit-revoked"));
            let mut host = RestoreHost::new(42, true);
            flying_visibly(&mut host, 200.0);
            if !floor {
                host.hole = Some([10.0, 100.0]);
                host.position[0] = 30.5;
            }
            host.operator = false;
            actions::drop_lost_powers(&mut host, 42);
            assert!(!host.abilities.may_fly && !host.abilities.flying);
            // Over the void: back to where staff mode began.
            let expected = if floor {
                [0.5, 200.0, 0.5]
            } else {
                [0.5, 64.0, 0.5]
            };
            assert_eq!(host.position, expected);
            assert!(cushion());
            state::set(None);
        }
    }

    #[test]
    fn a_lost_rank_takes_the_powers_even_when_the_inventory_cannot_go_back() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        load(&store::scratch("kit-stuck"));
        let mut host = RestoreHost::new(42, true);
        let diamond = ItemStack::new(item_key(1), 8).unwrap();
        host.slots[0] = Some(diamond.clone());
        let actor = Actor::player(&host, 42);
        toggle(&mut host, &actor);
        host.abilities.flying = true;
        host.fail_write = true;
        host.operator = false;
        actions::drop_lost_powers(&mut host, 42);
        assert!(!host.abilities.may_fly && !host.abilities.flying);
        assert!(!host.hidden);
        assert_eq!(state::with(|s| crate::damage_protected(s, 42)), Some(false));
        // The kit stays locked until the inventory is back.
        assert!(crate::held(42));
        actions::drop_lost_powers(&mut host, 42);
        assert!(!host.abilities.may_fly);
        host.fail_write = false;
        restore(&mut host, 42);
        assert_eq!(host.slots[0], Some(diamond));
        assert!(!crate::held(42) && !host.abilities.may_fly);
        state::set(None);
    }

    #[test]
    fn above_the_build_height_or_over_an_unloaded_chunk_leaving_needs_ground_below() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        load(&store::scratch("kit-ceiling"));
        let mut host = RestoreHost::new(42, true);
        let actor = flying_visibly(&mut host, 400.0);
        let staffing = || state::with(|s| s.in_mode.contains(&42)).unwrap();
        host.floor = false;
        toggle(&mut host, &actor);
        assert!(staffing());
        host.floor = true;
        host.chunk_loaded = false;
        toggle(&mut host, &actor);
        assert!(staffing());
        host.chunk_loaded = true;
        toggle(&mut host, &actor);
        assert!(!staffing());
        state::set(None);
    }

    #[test]
    fn a_return_that_fails_or_was_built_over_ends_at_the_world_spawn() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        for built in [false, true] {
            load(&store::scratch("kit-return"));
            let mut host = RestoreHost::new(42, true);
            flying_visibly(&mut host, 200.0);
            if built {
                host.built_over = Some([0.5, 64.0, 0.5]);
            } else {
                host.unreachable = Some([0.5, 64.0, 0.5]);
            }
            host.position = [30.5, 90.0, 0.5];
            host.hole = Some([10.0, 100.0]);
            host.operator = false;
            actions::drop_lost_powers(&mut host, 42);
            assert_eq!(host.position, [100.5, 70.0, 100.5], "built over: {built}");
            state::set(None);
        }
    }

    #[test]
    fn a_later_revoke_does_not_return_to_an_old_sessions_place() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        load(&store::scratch("kit-old-entry"));
        let mut host = RestoreHost::new(42, true);
        let actor = Actor::player(&host, 42);
        // Vanished before staff mode, so vanish outlives it.
        actions::vanish_command(&mut host, &actor, false);
        toggle(&mut host, &actor);
        toggle(&mut host, &actor);
        assert!(host.hidden);
        let player = host.player_ref();
        assert!(player.set_game_mode(&mut host, mod_api::GameMode::Spectator));
        crate::observer::maintain(&mut host, player);
        host.position = [30.5, 90.0, 0.5];
        host.hole = Some([10.0, 100.0]);
        host.operator = false;
        actions::drop_lost_powers(&mut host, 42);
        assert_eq!(host.position, [100.5, 70.0, 100.5]);
        state::set(None);
    }

    #[test]
    fn a_return_to_a_place_dug_out_since_goes_to_the_world_spawn() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        load(&store::scratch("kit-dug"));
        let mut host = RestoreHost::new(42, true);
        flying_visibly(&mut host, 200.0);
        host.hole = Some([-1.0, 40.0]);
        host.position[0] = 30.5;
        host.operator = false;
        actions::drop_lost_powers(&mut host, 42);
        assert_eq!(host.position, [100.5, 70.0, 100.5]);
        state::set(None);
    }

    #[test]
    fn fall_protection_runs_out_only_over_time_online() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir = store::scratch("kit-offline");
        load(&dir);
        let mut host = RestoreHost::new(42, true);
        let actor = flying_visibly(&mut host, 200.0);
        toggle(&mut host, &actor);
        let tick = |host: &mut RestoreHost, ticks| {
            for _ in 0..ticks {
                let player = host.player_ref();
                crate::observer::settle_fall(host, player);
            }
        };
        let owed = || state::with(|s| s.vanish.as_ref().unwrap().protected(42)).unwrap();
        // Half a minute online, then away: what is left waits for them.
        tick(&mut host, 600);
        state::with(|s| s.vanish.as_mut().unwrap().retry());
        load(&dir);
        tick(&mut host, 599);
        assert!(owed());
        tick(&mut host, 1);
        assert!(!owed());
        state::set(None);
    }

    #[test]
    fn a_crash_in_spectator_without_the_rank_leaves_it_even_if_the_backup_is_unreadable() {
        use mod_api::GameMode::{Adventure, Spectator};
        use mod_api::Hooks;
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir = store::scratch("kit-crash-spectator");
        load(&dir);
        let mut host = RestoreHost::new(42, true);
        let actor = flying_visibly(&mut host, 200.0);
        assert!(host.player_ref().set_game_mode(&mut host, Spectator));
        crate::observer::manual_change(&mut host, actor.uuid.unwrap());
        let backup = dir
            .join("staffmode")
            .join(format!("{}.json", store::uuid_string(42)));
        std::fs::write(&backup, "not json").unwrap();
        load(&dir);
        let mut rejoined = RestoreHost::new(42, true);
        rejoined.mode = Spectator;
        rejoined.operator = false;
        crate::Mod.player_logged_in(
            &mut rejoined,
            &mut mod_api::PlayerLoggedInEvent {
                player: 42,
                name: "Staffer",
            },
        );
        assert_eq!(rejoined.mode, Adventure);
        state::set(None);
    }

    #[test]
    fn a_game_mode_set_by_someone_else_during_the_kit_stays() {
        use mod_api::GameMode::{Creative, Survival};
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        load(&store::scratch("kit-lowered"));
        let mut host = RestoreHost::new(42, true);
        assert!(host.player_ref().set_game_mode(&mut host, Creative));
        let actor = Actor::player(&host, 42);
        toggle(&mut host, &actor);
        // Another mod, so no command event.
        assert!(host.player_ref().set_game_mode(&mut host, Survival));
        host.operator = false;
        actions::drop_lost_powers(&mut host, 42);
        assert_eq!(host.mode, Survival);
        assert!(!host.abilities.may_fly);
        state::set(None);
    }

    #[test]
    fn leaving_over_the_void_is_refused_until_they_land() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        load(&store::scratch("kit-void"));
        let mut host = RestoreHost::new(42, true);
        let actor = flying_visibly(&mut host, 200.0);
        host.floor = false;
        toggle(&mut host, &actor);
        assert!(state::with(|s| s.in_mode.contains(&42)).unwrap());
        assert!(host.abilities.flying);
        host.floor = true;
        // An observer chosen with F3+F4 is refused inside blocks too.
        assert!(
            host.player_ref()
                .set_game_mode(&mut host, mod_api::GameMode::Spectator)
        );
        crate::observer::manual_change(&mut host, 42);
        host.blocked = true;
        toggle(&mut host, &actor);
        assert!(state::with(|s| s.in_mode.contains(&42)).unwrap());
        host.blocked = false;
        host.position[1] = 64.0;
        toggle(&mut host, &actor);
        assert_eq!(host.mode, mod_api::GameMode::Adventure);
        assert!(!host.abilities.may_fly);
        state::set(None);
    }

    #[test]
    fn creative_trash_protects_the_kit_mark_regardless_of_item_type() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let mut host = RestoreHost::new(42, true);
        host.slots[4] = ItemStack::new(item_key(2), 1);
        host.slots[0] = ItemStack::new(item_key(1), 1);
        let mut event = mod_api::CreativeSlotEvent {
            player: 42,
            name: "Staff",
            slot: 40,
            item: "minecraft:air",
            count: 0,
            cancelled: false,
        };
        assert!(clears_non_kit_item(&host, &event));
        event.slot = 36;
        assert!(clears_non_kit_item(&host, &event));

        let mut mark = Compound::new();
        mark.insert(MARK.into(), Tag::String(Tool::Freeze.id().into()));
        let mut patch = Compound::new();
        patch.insert("minecraft:custom_data".into(), Tag::Compound(mark));
        host.slots[0]
            .as_mut()
            .unwrap()
            .apply_components(&patch)
            .unwrap();
        assert!(!clears_non_kit_item(&host, &event));
        host.slots[39] = host.slots[0].clone();
        host.slots[36] = host.slots[4].clone();
        event.slot = 5;
        assert!(!clears_non_kit_item(&host, &event));
        event.slot = 8;
        assert!(clears_non_kit_item(&host, &event));
        event.slot = -1;
        assert!(!clears_non_kit_item(&host, &event));
        event.slot = 40;
        event.item = "minecraft:diamond";
        event.count = 1;
        assert!(!clears_non_kit_item(&host, &event));
    }

    #[test]
    fn restore_stays_queued_on_far_or_failed_attempt_until_local_restore_succeeds() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _serial = state::test_serial();
        let dir =
            std::env::temp_dir().join(format!("staff-tools-restore-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        state::set(Some(state::State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));

        let uuid = 42u128;
        let mut local = RestoreHost::new(uuid, true);
        let diamond = ItemStack::new(item_key(1), 8).unwrap();
        local.slots[0] = Some(diamond.clone());
        local.abilities.may_fly = true;
        local.abilities.flying = true;

        // Save a staff-mode backup (as if the server crashed while the staffer was in staff mode).
        let modes = state::with(|s| s.modes.clone()).unwrap();
        modes
            .enter(
                uuid,
                "Staffer",
                false,
                &mut HostBag {
                    host: &mut local,
                    uuid,
                },
            )
            .unwrap();
        assert_eq!(local.slots[0], None);
        set_powers(&mut local, uuid, true);
        let night_vision = ActiveEffect::new(effect_key(1), -1, 0, false, false, false);
        assert_eq!(local.effect, Some(night_vision));

        // 1. Far host (e.g. global server_tick) must keep `uuid` in `restores` and NOT fail loudly.
        let mut far = RestoreHost::new(uuid, false);
        restore(&mut far, uuid);
        assert_eq!(state::with(|s| s.restores.contains(&uuid)), Some(true));
        assert!(
            far.told.is_empty(),
            "far host must silently defer to owning region"
        );

        // 2. Local host with a transient write error must KEEP `uuid` queued for retry!
        local.fail_write = true;
        restore(&mut local, uuid);
        assert_eq!(
            state::with(|s| s.restores.contains(&uuid)),
            Some(true),
            "failed restore must NOT be dropped from the restore queue"
        );

        // 3. Next local retry succeeds, restores inventory + disables flight, and removes from queue.
        local.fail_write = false;
        restore(&mut local, uuid);
        assert_eq!(state::with(|s| s.restores.contains(&uuid)), Some(false));
        assert_eq!(local.slots[0], Some(diamond));
        assert!(!local.abilities.may_fly);
        assert!(!local.abilities.flying);
        assert_eq!(local.effect, None);

        state::set(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
