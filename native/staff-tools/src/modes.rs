//! Staff mode in the game: the inventory behind `staffmode.rs`, `/staffmode`, the kit's right
//! clicks, and handing back what a held player threw.

use mod_api::{Compound, HostTransaction, ItemStack, PlayerRef, ServerHost, Tag, Text};

use crate::invsee::Kind;
use crate::staffmode::{Bag, Joined, MARK, SLOTS, Tool};
use crate::state::{self, Actor, message, record, tell};
use crate::{actions, invsee_glue, menu, nbt_codec, perm, store};

const MAIN: usize = 36;
/// Ticks within which a second kit use is the same click.
const KIT_GAP: u64 = 4;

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
    if tool_of(&stack).is_some() {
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

    fn tool(&self, stack: &ItemStack) -> Option<Tool> {
        tool_of(stack)
    }

    fn give(&mut self, stack: ItemStack) {
        give(self.host, self.uuid, stack);
    }
}

/// The kit item `stack` is, by its mark.
pub fn tool_of(stack: &ItemStack) -> Option<Tool> {
    let components = stack.components()?;
    let Tag::Compound(data) = components.as_nbt().get(&"minecraft:custom_data".into())? else {
        return None;
    };
    match data.get(&MARK.into())? {
        Tag::String(id) => Tool::from_id(&id.to_string_lossy()),
        _ => None,
    }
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
        let mut shown: Vec<Option<ItemStack>> = (0..size)
            .map(|slot| {
                let resource = items.resource(host, slot)?;
                resource.to_stack(items.amount(host, slot))
            })
            .collect();
        let rows = size.div_ceil(9);
        shown.resize(rows * 9, None);
        let title = Text::literal(state::plain("peek-title", &[]));
        menu::open(host, viewer, rows as u8, title, shown);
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
    let mut bag = HostBag { host, uuid };
    if let Err(error) = modes.enter(uuid, &actor.name, vanish, &mut bag) {
        return actor.answer(host, "mode-failed", &[("error", &error)]);
    }
    state::with(|s| s.in_mode.insert(uuid));
    set_flight(host, uuid, true);
    if vanish {
        actions::set_vanish(host, actor, uuid, &actor.name, true);
    }
    actor.answer(host, "mode-on", &[]);
    let _ = record(actor, "staffmode-on", None, "");
}

/// Puts the real inventory back. On an error they stay in staff mode.
///
/// `appear` is for `/staffmode`: it also ends the vanish staff mode began. Leaving the server
/// doesn't, or the others would see them just as they go.
pub fn leave(host: &mut dyn ServerHost, actor: &Actor, uuid: u128, appear: bool) {
    let Some(modes) = state::with(|s| {
        s.in_mode.remove(&uuid);
        s.modes.clone()
    }) else {
        return;
    };
    host.close_menu(uuid);
    let saved = modes.leave(uuid, &mut HostBag { host, uuid });
    match saved {
        Ok(saved) => {
            set_flight(host, uuid, false);
            if appear && saved.vanished {
                actions::set_vanish(host, actor, uuid, &actor.name, false);
            }
            actor.answer(host, "mode-off", &[]);
            let _ = record(actor, "staffmode-off", None, "");
        }
        Err(error) => {
            state::with(|s| s.in_mode.insert(uuid));
            eprintln!("[staff-tools] {} stays in staff mode: {error}", actor.name);
            actor.answer(host, "mode-failed", &[("error", &error)]);
        }
    }
}

pub fn toggle(host: &mut dyn ServerHost, actor: &Actor) {
    let Some(uuid) = actor.uuid else {
        return actor.answer(host, "needs-player", &[]);
    };
    if state::with(|s| s.in_mode.contains(&uuid)) == Some(true) {
        leave(host, actor, uuid, true);
    } else {
        enter(host, actor, uuid);
    }
}

/// A player who joined with an inventory saved: after a crash, or a restart that didn't see
/// them leave. A dead player is looked at again once they respawned.
pub fn restore(host: &mut dyn ServerHost, uuid: u128) {
    let Some(player) = host.player(uuid) else {
        return;
    };
    let alive = host
        .living(player.entity())
        .and_then(|l| l.health(host))
        .is_none_or(|health| health > 0.0);
    if !alive {
        state::with(|s| s.restores.insert(uuid));
        return;
    }
    let Some(modes) = state::with(|s| {
        s.restores.remove(&uuid);
        s.modes.clone()
    }) else {
        return;
    };
    let actor = Actor::player(host, uuid);
    match modes.join(uuid, &mut HostBag { host, uuid }) {
        Ok(Joined::Nothing) => {}
        Ok(Joined::Restored) => {
            set_flight(host, uuid, false);
            tell(host, uuid, message("mode-restored", &[]));
            let _ = record(&actor, "staffmode-restore", None, "after a restart");
        }
        Ok(Joined::Kept(saved)) => {
            eprintln!(
                "[staff-tools] {}'s player file is from before staff mode: kept; the saved copy is in staffmode/{}.{}.bak",
                actor.name,
                store::uuid_string(uuid),
                saved.at
            );
        }
        Err(error) => {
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
    let pick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as usize);
    let target = others[pick % others.len()];
    let line = format!(
        "tp {} {}",
        store::uuid_string(uuid),
        store::uuid_string(target)
    );
    if host.commands().run_command(&line) {
        let name = state::name_of(host, target);
        actor.answer(host, "teleport-done", &[("player", &name)]);
        let _ = record(actor, "random-teleport", Some((target, &name)), "");
    }
}
