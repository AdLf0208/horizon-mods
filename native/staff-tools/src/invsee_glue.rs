//! `/invsee` and `/endersee` in the game: the menus, their clicks, the inventories through the
//! mod API. Each move is in `staff.log` before it is made, and closing the menu tells the staff
//! what moved. Ported from the SMP.

use mod_api::{ItemStack, PlayerInventoryKind, PlayerInventoryMove, ServerHost};

use crate::invsee::{self, Cell, Kind, Move, Stack, Summary, World};
use crate::staffmode::MARK;
use crate::state::{self, Actor};
use crate::{menu, perm};

/// A stack with its item id, which the stack alone can't give without the game.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    id: String,
    stack: ItemStack,
}

impl Stack for Held {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn count(&self) -> u32 {
        self.stack.count()
    }
}

fn held(host: &dyn ServerHost, stack: ItemStack) -> Held {
    Held {
        id: stack.item().id(host),
        stack,
    }
}

fn game_kind(kind: Kind) -> PlayerInventoryKind {
    match kind {
        Kind::Player => PlayerInventoryKind::Player,
        Kind::Ender => PlayerInventoryKind::Ender,
    }
}

/// Whether the stack is a staff kit item, which never leaves its holder.
pub fn is_kit(stack: &ItemStack) -> bool {
    stack.components().is_some_and(|c| {
        matches!(
            c.as_nbt().get(&"minecraft:custom_data".into()),
            Some(mod_api::Tag::Compound(data)) if data.contains_key(&MARK.into())
        )
    })
}

struct GameWorld<'a>(&'a mut dyn ServerHost);

impl World<Held> for GameWorld<'_> {
    fn read(&mut self, uuid: u128, kind: Kind) -> Result<(Vec<Option<Held>>, bool), String> {
        let snapshot = self
            .0
            .server_player_inventory(uuid, game_kind(kind))
            .map_err(|e| e.to_string())?;
        Ok((
            snapshot
                .slots
                .into_iter()
                .map(|s| s.map(|s| held(self.0, s)))
                .collect(),
            snapshot.online,
        ))
    }

    fn move_stack(
        &mut self,
        from: (u128, Kind, usize),
        expected: &Held,
        to: (u128, Kind),
    ) -> Result<(), String> {
        // A menu opened before its player entered staff mode shows their kit.
        if is_kit(&expected.stack) {
            return Err("that is a staff kit item".into());
        }
        let slot = u32::try_from(from.2).map_err(|_| "that stack changed")?;
        let request = PlayerInventoryMove::new(
            (from.0, game_kind(from.1), slot),
            expected.stack.clone(),
            (to.0, game_kind(to.1)),
        );
        self.0
            .server_move_inventory_stack(&request)
            .map_err(|e| e.to_string())
    }
}

/// `/invsee` and `/endersee`, and the kit's inventory book: queued to open at the next tick,
/// since inventories can't be reached while the asking player is the one acting.
pub fn ask(host: &mut dyn ServerHost, actor: &Actor, target: u128, name: &str, kind: Kind) {
    let Some(viewer) = actor.uuid else {
        return actor.answer(host, "needs-player", &[]);
    };
    // Your own inventory would move stacks into itself; your own ender chest is a second
    // container, so you may open it.
    if viewer == target && kind == Kind::Player {
        return actor.answer(host, "invsee-own", &[]);
    }
    if viewer != target && !actor.may_act_on(host, target) {
        return actor.answer(host, "rank", &[("player", name)]);
    }
    if kind == Kind::Player && state::with(|s| s.modes.holds(target)) == Some(true) {
        return actor.answer(host, "invsee-staff-mode", &[("player", name)]);
    }
    state::with(|s| {
        s.invsee_pending.retain(|p| p.0 != viewer);
        s.invsee_pending
            .push((viewer, target, name.to_owned(), kind));
    });
}

fn cells(host: &dyn ServerHost, viewer: u128) -> Vec<Option<ItemStack>> {
    let layout = state::with(|s| s.invsee.layout(viewer)).unwrap_or_default();
    layout
        .into_iter()
        .map(|cell| match cell {
            Cell::Empty => None,
            Cell::Stack(held) => Some(held.stack),
            Cell::Filler => menu::item(host, "minecraft:gray_stained_glass_pane", " "),
            Cell::OffHandLabel => menu::keyed(
                host,
                "minecraft:light_gray_stained_glass_pane",
                "invsee-offhand",
                &[],
            ),
            Cell::Close => menu::keyed(host, "minecraft:barrier", "invsee-close", &[]),
            Cell::Info { name, online, busy } => {
                let (key, error) = match &busy {
                    Some(error) => ("invsee-info-busy", error.as_str()),
                    None if online => ("invsee-info-online", ""),
                    None => ("invsee-info-offline", ""),
                };
                menu::keyed(
                    host,
                    "minecraft:player_head",
                    key,
                    &[("player", &name), ("error", error)],
                )
            }
        })
        .collect()
}

/// Opens the menus asked for, and once a second reads the open ones again.
pub fn tick(host: &mut dyn ServerHost, second: bool) {
    let pending = state::with(|s| std::mem::take(&mut s.invsee_pending)).unwrap_or_default();
    for (viewer, target, name, kind) in pending {
        open(host, viewer, target, &name, kind);
    }
    if !second {
        return;
    }
    let viewers: Vec<u128> =
        state::with(|s| s.invsee.views.keys().copied().collect()).unwrap_or_default();
    for viewer in viewers {
        if host.player(viewer).is_none() {
            close(host, viewer);
            continue;
        }
        // A viewer who lost the node or the rank since it opened stops seeing the inventory.
        if !still_allowed(host, viewer) {
            host.close_menu(viewer);
            close(host, viewer);
            continue;
        }
        let changed = with_view(host, |invsee, world| invsee.refresh(viewer, world));
        if changed == Some(true) {
            let items = cells(host, viewer);
            menu::set_items(host, viewer, items);
        }
    }
}

/// Whether `viewer` may still see the inventory their menu shows: the kind's node, and a rank
/// above the target's.
fn still_allowed(host: &mut dyn ServerHost, viewer: u128) -> bool {
    let view = state::with(|s| s.invsee.views.get(&viewer).map(|v| (v.kind, v.target))).flatten();
    let Some((kind, target)) = view else {
        return false;
    };
    let node = match kind {
        Kind::Ender => perm::ENDERSEE,
        Kind::Player => perm::INVSEE,
    };
    perm::has(host, viewer, node)
        && (viewer == target || Actor::player(host, viewer).may_act_on(host, target))
}

/// Lends the views and the game together, the state taken out so a host call can't meet it held.
fn with_view<R>(
    host: &mut dyn ServerHost,
    f: impl FnOnce(&mut invsee::Invsee<Held>, &mut dyn World<Held>) -> R,
) -> Option<R> {
    let mut views = state::with(|s| std::mem::take(&mut s.invsee))?;
    let result = f(&mut views, &mut GameWorld(host));
    state::with(|s| s.invsee = views);
    Some(result)
}

fn open(host: &mut dyn ServerHost, viewer: u128, target: u128, name: &str, kind: Kind) {
    let opened = with_view(host, |invsee, world| {
        invsee.open(viewer, target, name, kind, world)
    });
    match opened {
        Some(Ok(())) => {}
        Some(Err(error)) => {
            let line = state::message("invsee-failed", &[("player", name), ("error", &error)]);
            return state::tell(host, viewer, line);
        }
        None => return,
    }
    let title = match kind {
        Kind::Player => "invsee-title",
        Kind::Ender => "endersee-title",
    };
    let title = state::message(title, &[("player", name)]);
    let items = cells(host, viewer);
    // The view gets its window after the open, so the menu this replaces doesn't close it.
    let view = state::with(|s| s.invsee.views.remove(&viewer)).flatten();
    let window = menu::open(host, viewer, invsee::ROWS, title, items);
    if let (Some(window), Some(mut view)) = (window, view) {
        view.window = Some(window);
        state::with(|s| s.invsee.views.insert(viewer, view));
        let actor = Actor::player(host, viewer);
        let action = match kind {
            Kind::Player => "invsee",
            Kind::Ender => "endersee",
        };
        let _ = state::record(&actor, action, Some((target, name)), "opened");
    }
}

fn close(host: &mut dyn ServerHost, viewer: u128) {
    let Some(Some(moved)) = state::with(|s| s.invsee.close(viewer)) else {
        return;
    };
    let actor = Actor::player(host, viewer);
    let Summary {
        target,
        name,
        kind,
        took,
        put,
    } = moved;
    let what = match kind {
        Kind::Player => "inventory",
        Kind::Ender => "ender chest",
    };
    let mut changes = Vec::new();
    if !took.is_empty() {
        changes.push(format!("took {took}"));
    }
    if !put.is_empty() {
        changes.push(format!("put {put}"));
    }
    let line = format!(
        "{} edited {name}'s {what}: {}",
        actor.name,
        changes.join("; ")
    );
    let _ = state::record(
        &actor,
        "invsee-summary",
        Some((target, &name)),
        &changes.join("; "),
    );
    state::notify(
        host,
        perm::INVSEE,
        Some(viewer),
        "invsee-summary",
        &[("line", &line)],
    );
}

fn window_of(viewer: u128) -> Option<i32> {
    state::with(|s| s.invsee.views.get(&viewer).and_then(|v| v.window)).flatten()
}

/// A click in an `/invsee` menu: true when it was one.
pub fn clicked(host: &mut dyn ServerHost, viewer: u128, window: i32, slot: i32, mode: i32) -> bool {
    if window_of(viewer) != Some(window) {
        return false;
    }
    if !matches!(mode, 0 | 1) {
        return true;
    }
    let actor = Actor::player(host, viewer);
    // The permission may have gone since it opened.
    let node = match state::with(|s| s.invsee.views.get(&viewer).map(|v| v.kind)).flatten() {
        Some(Kind::Ender) => perm::ENDERSEE,
        _ => perm::INVSEE,
    };
    if !perm::has(host, viewer, node) {
        host.close_menu(viewer);
        return true;
    }
    let target = state::with(|s| {
        s.invsee
            .views
            .get(&viewer)
            .map(|v| (v.target, v.name.clone()))
    })
    .flatten();
    let Some((target, name)) = target else {
        return true;
    };
    // Nor may their rank have fallen to the target's or below since it opened.
    if viewer != target && !actor.may_act_on(host, target) {
        host.close_menu(viewer);
        return true;
    }
    // Each move is in the log before it is made; one the log refuses isn't made.
    let mut record = |m: &Move| {
        let action = if m.take { "invsee-take" } else { "invsee-put" };
        let detail = format!("{} {}", m.count, m.item);
        state::record(&actor, action, Some((target, &name)), &detail)
    };
    let own = menu::inventory_slot(invsee::SIZE, slot);
    let own_stack = own.and_then(|i| {
        let player = host.player(viewer)?;
        let stack = player
            .inventory_slots(host)?
            .into_iter()
            .find(|(n, _)| *n as usize == i)?
            .1;
        (!is_kit(&stack)).then(|| (i, held(host, stack)))
    });
    let result = with_view(host, |invsee, world| match (own, own_stack) {
        // Your own stack, never a kit item.
        (Some(_), Some((i, stack))) => invsee
            .click_own(viewer, i, &stack, world, &mut record)
            .map(|()| false),
        (Some(_), _) => Ok(false),
        (None, _) => match usize::try_from(slot) {
            Ok(m) if m < invsee::SIZE => invsee
                .click_menu(viewer, m, world, &mut record)
                .map(|c| c == Some(true)),
            _ => Ok(false),
        },
    });
    match result {
        Some(Ok(true)) => {
            close(host, viewer);
            host.close_menu(viewer);
            return true;
        }
        Some(Err(error)) => {
            let line = state::message("invsee-nothing-moved", &[("error", &error)]);
            state::tell(host, viewer, line);
        }
        _ => {}
    }
    let items = cells(host, viewer);
    menu::set_items(host, viewer, items);
    true
}

/// An `/invsee` menu closed: true when it was one.
pub fn closed(host: &mut dyn ServerHost, viewer: u128, window: i32) -> bool {
    if window_of(viewer) != Some(window) {
        return false;
    }
    close(host, viewer);
    true
}

/// The viewer left with a menu open.
pub fn left(host: &mut dyn ServerHost, viewer: u128) {
    state::with(|s| s.invsee_pending.retain(|p| p.0 != viewer));
    close(host, viewer);
}
