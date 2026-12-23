//! `/invsee` and `/endersee` in the game: the menus, their clicks, the inventories through the
//! mod API. Each move is in `staff.log` before it is made, and closing the menu tells the staff
//! what moved. Ported from the SMP.

use mod_api::{
    HostTransaction, ItemStack, LevelRef, PlayerInventoryKind, PlayerInventoryMove, PlayerRef,
    ServerHost,
};

use crate::invsee::{self, Cell, Kind, Move, Stack, Summary, World};
use crate::staffmode::MARK;
use crate::state::{self, Actor};
use crate::{menu, modes, perm};

const PLAYER_SLOTS: usize = 41;
const PLAYER_MAIN: usize = 36;
const ENDER_SLOTS: usize = 27;

/// A pre-read target inventory snapshot waiting for the viewer's owning region to open the menu.
#[derive(Clone, Debug)]
pub struct ReadyOpen {
    pub viewer: u128,
    pub target: u128,
    pub name: String,
    pub kind: Kind,
    pub slots: Vec<Option<Held>>,
    pub online: bool,
}

/// Two-phase, dupe-proof cross-region stack transfer between viewer and target.
#[derive(Clone, Debug)]
pub enum CrossMove {
    /// Take `expected` from `target`'s `slot` in `target`'s region, then deliver to `viewer`.
    TakeFromTarget {
        viewer: u128,
        target: u128,
        name: String,
        kind: Kind,
        slot: usize,
        expected: Held,
    },
    /// Deliver a taken stack into `viewer`'s inventory in `viewer`'s region; refund to `target` on failure.
    GiveToViewer {
        viewer: u128,
        target: u128,
        kind: Kind,
        stack: Held,
        fallback_slot: usize,
    },
    /// Refund a stack back to `target` in `target`'s region when delivery to `viewer` failed.
    RefundToTarget {
        target: u128,
        kind: Kind,
        stack: Held,
        fallback_slot: usize,
    },
    /// Deliver a stack already removed from `viewer` into `target` in `target`'s region; refund on failure.
    GiveToTarget {
        viewer: u128,
        target: u128,
        kind: Kind,
        stack: Held,
        return_slot: usize,
    },
    /// Refund a stack back to `viewer` in `viewer`'s region when delivery to `target` failed.
    RefundToViewer {
        viewer: u128,
        stack: Held,
        return_slot: usize,
        error: String,
    },
}

impl CrossMove {
    fn viewer(&self) -> Option<u128> {
        match self {
            Self::TakeFromTarget { viewer, .. }
            | Self::GiveToViewer { viewer, .. }
            | Self::GiveToTarget { viewer, .. }
            | Self::RefundToViewer { viewer, .. } => Some(*viewer),
            Self::RefundToTarget { .. } => None,
        }
    }
}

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

fn is_local_in_level(host: &dyn ServerHost, uuid: u128, level: Option<LevelRef>) -> bool {
    let Some(player) = host.player(uuid) else {
        return false;
    };
    state::is_local_player(host, player) && level.is_none_or(|l| player.level(host) == Some(l))
}

fn check_alive(host: &dyn ServerHost, player: PlayerRef) -> Result<(), String> {
    if host
        .living(player.entity())
        .and_then(|l| l.health(host))
        .is_some_and(|h| h <= 0.0)
    {
        return Err("the player is dead".into());
    }
    Ok(())
}

fn read_local_raw(
    host: &dyn ServerHost,
    uuid: u128,
    kind: Kind,
) -> Result<(PlayerRef, Vec<Option<ItemStack>>), String> {
    let player = host.player(uuid).ok_or("the player is not here")?;
    check_alive(host, player)?;
    let (len, entries) = match kind {
        Kind::Player => (
            PLAYER_SLOTS,
            player
                .inventory_slots(host)
                .ok_or("the inventory can't be read here")?,
        ),
        Kind::Ender => (
            ENDER_SLOTS,
            player
                .ender_chest(host)
                .ok_or("the ender chest can't be read here")?,
        ),
    };
    let mut slots = vec![None; len];
    for (idx, stack) in entries {
        if let Some(cell) = slots.get_mut(idx as usize) {
            *cell = Some(stack);
        }
    }
    Ok((player, slots))
}

fn read_local_held(
    host: &dyn ServerHost,
    uuid: u128,
    kind: Kind,
) -> Result<(Vec<Option<Held>>, bool), String> {
    let (_, raw) = read_local_raw(host, uuid, kind)?;
    Ok((
        raw.into_iter().map(|s| s.map(|s| held(host, s))).collect(),
        true,
    ))
}

fn write_local_slots(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    kind: Kind,
    before: &[Option<ItemStack>],
    after: &[Option<ItemStack>],
) -> Result<(), String> {
    host.transaction(|host, _| {
        for (i, (old, new)) in before.iter().zip(after).enumerate() {
            if old != new {
                match kind {
                    Kind::Player => player
                        .set_inventory_slot(host, i as u32, new.clone())
                        .map_err(|e| format!("{e:?}"))?,
                    Kind::Ender => player
                        .set_ender_chest_slot(host, i as u32, new.clone())
                        .map_err(|e| format!("{e:?}"))?,
                }
            }
        }
        Ok(())
    })
}

fn take_local_stack(
    host: &mut dyn ServerHost,
    uuid: u128,
    kind: Kind,
    slot: usize,
    expected: &ItemStack,
) -> Result<(), String> {
    if is_kit(expected) {
        return Err("that is a staff kit item".into());
    }
    let (player, before) = read_local_raw(host, uuid, kind)?;
    let mut after = before.clone();
    match after.get_mut(slot) {
        Some(cell) if cell.as_ref() == Some(expected) => *cell = None,
        _ => return Err("that stack changed".into()),
    }
    write_local_slots(host, player, kind, &before, &after)
}

fn insert_local_stack(
    host: &mut dyn ServerHost,
    uuid: u128,
    kind: Kind,
    stack: &ItemStack,
) -> Result<(), String> {
    let (player, before) = read_local_raw(host, uuid, kind)?;
    let mut after = before.clone();
    let limit = match kind {
        Kind::Player => PLAYER_MAIN,
        Kind::Ender => ENDER_SLOTS,
    };
    let max = host.max_stack_size(stack.item()).unwrap_or(64).max(1);
    let mut left = stack.count();
    for cell in after.iter_mut().take(limit) {
        if let Some(existing) = cell.as_mut()
            && existing.is_stackable_with(stack)
            && existing.count() < max
        {
            let add = left.min(max - existing.count());
            existing
                .set_count(existing.count() + add)
                .map_err(|e| format!("{e:?}"))?;
            left -= add;
        }
        if left == 0 {
            break;
        }
    }
    if left > 0 {
        for cell in after.iter_mut().take(limit) {
            if cell.is_none() {
                let add = left.min(max);
                let mut part = stack.clone();
                part.set_count(add).map_err(|e| format!("{e:?}"))?;
                *cell = Some(part);
                left -= add;
            }
            if left == 0 {
                break;
            }
        }
    }
    if left > 0 {
        return Err("no room".into());
    }
    write_local_slots(host, player, kind, &before, &after)
}

fn put_back_local(
    host: &mut dyn ServerHost,
    uuid: u128,
    kind: Kind,
    preferred_slot: usize,
    stack: ItemStack,
) {
    if let Ok((player, before)) = read_local_raw(host, uuid, kind)
        && before.get(preferred_slot).is_some_and(Option::is_none)
    {
        let mut after = before.clone();
        after[preferred_slot] = Some(stack.clone());
        if write_local_slots(host, player, kind, &before, &after).is_ok() {
            return;
        }
    }
    if insert_local_stack(host, uuid, kind, &stack).is_ok() {
        return;
    }
    if kind == Kind::Player {
        modes::give(host, uuid, stack);
    } else if let Some(player) = host.player(uuid) {
        let _ = player.drop_stack(host, stack, true);
    }
}

/// Processes queued invsee opens, cross-region moves, refreshes, and menu redraws/closes
/// for players held locally in `(host, level)`.
pub fn level_ticked(host: &mut dyn ServerHost, level: LevelRef) {
    process_region(host, Some(level));
}

fn process_region(host: &mut dyn ServerHost, level: Option<LevelRef>) {
    // 1. Close menus queued for viewers in this region.
    let closes = state::with(|s| std::mem::take(&mut s.invsee_close_due)).unwrap_or_default();
    if !closes.is_empty() {
        let mut keep = Vec::new();
        for viewer in closes {
            if is_local_in_level(host, viewer, level) {
                host.close_menu(viewer);
            } else {
                keep.push(viewer);
            }
        }
        if !keep.is_empty() {
            state::with(|s| s.invsee_close_due.extend(keep));
        }
    }

    // 2. Open requests: handle directly when target is local or offline (and viewer is local);
    // otherwise read target in target's region and hand snapshot to viewer's region.
    let pending = state::with(|s| std::mem::take(&mut s.invsee_pending)).unwrap_or_default();
    if !pending.is_empty() {
        let mut keep = Vec::new();
        for (viewer, target, name, kind) in pending {
            let target_online = host.player(target).is_some();
            let target_here = is_local_in_level(host, target, level);
            let viewer_here = is_local_in_level(host, viewer, level);
            if target_here && is_local_in_level(host, viewer, None) {
                open(host, viewer, target, &name, kind);
            } else if target_here {
                match read_local_held(host, target, kind) {
                    Ok((slots, online)) => {
                        state::with(|s| {
                            s.invsee_ready_open.retain(|r| r.viewer != viewer);
                            s.invsee_ready_open.push(ReadyOpen {
                                viewer,
                                target,
                                name,
                                kind,
                                slots,
                                online,
                            });
                        });
                    }
                    Err(error) => {
                        let line = state::message(
                            "invsee-failed",
                            &[("player", &name), ("error", &error)],
                        );
                        state::tell(host, viewer, line);
                    }
                }
            } else if !target_online && viewer_here {
                open(host, viewer, target, &name, kind);
            } else {
                keep.push((viewer, target, name, kind));
            }
        }
        if !keep.is_empty() {
            state::with(|s| s.invsee_pending.extend(keep));
        }
    }

    // 3. Open menus in viewer's region from snapshots captured in target's region.
    let ready = state::with(|s| std::mem::take(&mut s.invsee_ready_open)).unwrap_or_default();
    if !ready.is_empty() {
        let mut keep = Vec::new();
        for r in ready {
            if is_local_in_level(host, r.viewer, level) {
                open_from_snapshot(host, r);
            } else {
                keep.push(r);
            }
        }
        if !keep.is_empty() {
            state::with(|s| s.invsee_ready_open.extend(keep));
        }
    }

    // 4. Advance two-phase cross-region moves whose active player is local to this region.
    let moves = state::with(|s| std::mem::take(&mut s.invsee_moves)).unwrap_or_default();
    if !moves.is_empty() {
        let mut next_moves = Vec::new();
        for m in moves {
            match m {
                CrossMove::TakeFromTarget {
                    viewer,
                    target,
                    name,
                    kind,
                    slot,
                    expected,
                } => {
                    if !is_local_in_level(host, target, level) {
                        next_moves.push(CrossMove::TakeFromTarget {
                            viewer,
                            target,
                            name,
                            kind,
                            slot,
                            expected,
                        });
                        continue;
                    }
                    let staff_held = kind == Kind::Player
                        && state::with(|s| s.modes.holds(target)) == Some(true);
                    let taken = if staff_held {
                        Err("that player is in staff mode".into())
                    } else {
                        take_local_stack(host, target, kind, slot, &expected.stack)
                    };
                    let snap = read_local_held(host, target, kind);
                    state::with(|s| {
                        s.invsee.apply_snapshot(viewer, snap);
                        s.invsee_redraw_due.insert(viewer);
                    });
                    match taken {
                        Ok(()) => {
                            next_moves.push(CrossMove::GiveToViewer {
                                viewer,
                                target,
                                kind,
                                stack: expected,
                                fallback_slot: slot,
                            });
                        }
                        Err(error) => {
                            let line = state::message("invsee-nothing-moved", &[("error", &error)]);
                            state::tell(host, viewer, line);
                        }
                    }
                }
                CrossMove::GiveToViewer {
                    viewer,
                    target,
                    kind,
                    stack,
                    fallback_slot,
                } => {
                    if !is_local_in_level(host, viewer, level) {
                        next_moves.push(CrossMove::GiveToViewer {
                            viewer,
                            target,
                            kind,
                            stack,
                            fallback_slot,
                        });
                        continue;
                    }
                    match insert_local_stack(host, viewer, Kind::Player, &stack.stack) {
                        Ok(()) => {
                            state::with(|s| {
                                s.invsee.record_moved(
                                    viewer,
                                    true,
                                    stack.id.clone(),
                                    stack.count(),
                                );
                                s.invsee_redraw_due.insert(viewer);
                            });
                        }
                        Err(error) => {
                            let line = state::message("invsee-nothing-moved", &[("error", &error)]);
                            state::tell(host, viewer, line);
                            next_moves.push(CrossMove::RefundToTarget {
                                target,
                                kind,
                                stack,
                                fallback_slot,
                            });
                        }
                    }
                }
                CrossMove::RefundToTarget {
                    target,
                    kind,
                    stack,
                    fallback_slot,
                } => {
                    if !is_local_in_level(host, target, level) {
                        next_moves.push(CrossMove::RefundToTarget {
                            target,
                            kind,
                            stack,
                            fallback_slot,
                        });
                        continue;
                    }
                    put_back_local(host, target, kind, fallback_slot, stack.stack);
                }
                CrossMove::GiveToTarget {
                    viewer,
                    target,
                    kind,
                    stack,
                    return_slot,
                } => {
                    if !is_local_in_level(host, target, level) {
                        next_moves.push(CrossMove::GiveToTarget {
                            viewer,
                            target,
                            kind,
                            stack,
                            return_slot,
                        });
                        continue;
                    }
                    let staff_held = kind == Kind::Player
                        && state::with(|s| s.modes.holds(target)) == Some(true);
                    let given = if staff_held {
                        Err("that player is in staff mode".into())
                    } else {
                        insert_local_stack(host, target, kind, &stack.stack)
                    };
                    let snap = read_local_held(host, target, kind);
                    match given {
                        Ok(()) => {
                            state::with(|s| {
                                s.invsee.apply_snapshot(viewer, snap);
                                s.invsee.record_moved(
                                    viewer,
                                    false,
                                    stack.id.clone(),
                                    stack.count(),
                                );
                                s.invsee_redraw_due.insert(viewer);
                            });
                        }
                        Err(error) => {
                            state::with(|s| {
                                s.invsee.apply_snapshot(viewer, snap);
                                s.invsee_redraw_due.insert(viewer);
                            });
                            next_moves.push(CrossMove::RefundToViewer {
                                viewer,
                                stack,
                                return_slot,
                                error,
                            });
                        }
                    }
                }
                CrossMove::RefundToViewer {
                    viewer,
                    stack,
                    return_slot,
                    error,
                } => {
                    if !is_local_in_level(host, viewer, level) {
                        next_moves.push(CrossMove::RefundToViewer {
                            viewer,
                            stack,
                            return_slot,
                            error,
                        });
                        continue;
                    }
                    put_back_local(host, viewer, Kind::Player, return_slot, stack.stack);
                    let line = state::message("invsee-nothing-moved", &[("error", &error)]);
                    state::tell(host, viewer, line);
                    state::with(|s| s.invsee_redraw_due.insert(viewer));
                }
            }
        }
        if !next_moves.is_empty() {
            state::with(|s| s.invsee_moves.extend(next_moves));
        }
    }

    // 5. Refresh target snapshots in target's region (or offline target in viewer's region).
    let refreshes = state::with(|s| {
        std::mem::take(&mut s.invsee_refresh_due)
            .into_iter()
            .filter_map(|viewer| {
                let v = s.invsee.views.get(&viewer)?;
                Some((viewer, v.target, v.kind))
            })
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    if !refreshes.is_empty() {
        let mut keep = Vec::new();
        for (viewer, target, kind) in refreshes {
            let target_online = host.player(target).is_some();
            if is_local_in_level(host, target, level) {
                let snap = read_local_held(host, target, kind);
                if state::with(|s| s.invsee.apply_snapshot(viewer, snap)) == Some(true) {
                    state::with(|s| s.invsee_redraw_due.insert(viewer));
                }
            } else if !target_online && is_local_in_level(host, viewer, level) {
                let changed = with_view(host, |invsee, world| invsee.refresh(viewer, world));
                if changed == Some(true) {
                    state::with(|s| s.invsee_redraw_due.insert(viewer));
                }
            } else {
                keep.push(viewer);
            }
        }
        if !keep.is_empty() {
            state::with(|s| s.invsee_refresh_due.extend(keep));
        }
    }

    // 6. Redraw open invsee menus in viewer's region.
    let redraws = state::with(|s| std::mem::take(&mut s.invsee_redraw_due)).unwrap_or_default();
    if !redraws.is_empty() {
        let mut keep = Vec::new();
        for viewer in redraws {
            if is_local_in_level(host, viewer, level) {
                if window_of(viewer).is_some() {
                    let items = cells(host, viewer);
                    menu::set_items(host, viewer, items);
                }
            } else {
                keep.push(viewer);
            }
        }
        if !keep.is_empty() {
            state::with(|s| s.invsee_redraw_due.extend(keep));
        }
    }
}

/// Global tick housekeeping: prunes disconnected viewers, resolves offline fallbacks for
/// cross-region moves, runs local fallback for single-threaded servers, and schedules 1s refreshes.
pub fn tick(host: &mut dyn ServerHost, second: bool) {
    // Prune queues for disconnected viewers.
    let pending = state::with(|s| std::mem::take(&mut s.invsee_pending)).unwrap_or_default();
    if !pending.is_empty() {
        let keep: Vec<_> = pending
            .into_iter()
            .filter(|(viewer, ..)| host.player(*viewer).is_some())
            .collect();
        if !keep.is_empty() {
            state::with(|s| s.invsee_pending.extend(keep));
        }
    }
    let ready = state::with(|s| std::mem::take(&mut s.invsee_ready_open)).unwrap_or_default();
    if !ready.is_empty() {
        let keep: Vec<_> = ready
            .into_iter()
            .filter(|r| host.player(r.viewer).is_some())
            .collect();
        if !keep.is_empty() {
            state::with(|s| s.invsee_ready_open.extend(keep));
        }
    }
    // Resolve offline fallbacks for any cross-region move whose active side disconnected.
    let moves = state::with(|s| std::mem::take(&mut s.invsee_moves)).unwrap_or_default();
    if !moves.is_empty() {
        let mut next_moves = Vec::new();
        for m in moves {
            match m {
                CrossMove::TakeFromTarget {
                    viewer,
                    target,
                    name,
                    kind,
                    slot,
                    expected,
                } => {
                    if host.player(viewer).is_none() {
                        continue;
                    }
                    if host.player(target).is_none() {
                        let line =
                            state::message("invsee-nothing-moved", &[("error", "player left")]);
                        state::tell(host, viewer, line);
                    } else {
                        next_moves.push(CrossMove::TakeFromTarget {
                            viewer,
                            target,
                            name,
                            kind,
                            slot,
                            expected,
                        });
                    }
                }
                CrossMove::GiveToViewer {
                    viewer,
                    target,
                    kind,
                    stack,
                    fallback_slot,
                } => {
                    if host.player(viewer).is_none() {
                        next_moves.push(CrossMove::RefundToTarget {
                            target,
                            kind,
                            stack,
                            fallback_slot,
                        });
                    } else {
                        next_moves.push(CrossMove::GiveToViewer {
                            viewer,
                            target,
                            kind,
                            stack,
                            fallback_slot,
                        });
                    }
                }
                CrossMove::GiveToTarget {
                    viewer,
                    target,
                    kind,
                    stack,
                    return_slot,
                } => {
                    if host.player(target).is_none() {
                        next_moves.push(CrossMove::RefundToViewer {
                            viewer,
                            stack,
                            return_slot,
                            error: "player left".into(),
                        });
                    } else {
                        next_moves.push(CrossMove::GiveToTarget {
                            viewer,
                            target,
                            kind,
                            stack,
                            return_slot,
                        });
                    }
                }
                other => next_moves.push(other),
            }
        }
        if !next_moves.is_empty() {
            state::with(|s| s.invsee_moves.extend(next_moves));
        }
    }
    // Single-threaded fallback: process anything whose players are local to the global host.
    process_region(host, None);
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
            if is_local_in_level(host, viewer, None) {
                host.close_menu(viewer);
            } else {
                state::with(|s| s.invsee_close_due.insert(viewer));
            }
            close(host, viewer);
            continue;
        }
        state::with(|s| s.invsee_refresh_due.insert(viewer));
    }
    process_region(host, None);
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

fn open_from_snapshot(host: &mut dyn ServerHost, ready: ReadyOpen) {
    let ReadyOpen {
        viewer,
        target,
        name,
        kind,
        slots,
        online,
    } = ready;
    state::with(|s| {
        s.invsee
            .open_snapshot(viewer, target, &name, kind, slots, online);
    });
    finish_open(host, viewer, target, &name, kind);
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
    finish_open(host, viewer, target, name, kind);
}

fn finish_open(host: &mut dyn ServerHost, viewer: u128, target: u128, name: &str, kind: Kind) {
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
    let target_info = state::with(|s| {
        s.invsee
            .views
            .get(&viewer)
            .map(|v| (v.target, v.name.clone(), v.kind))
    })
    .flatten();
    let Some((target, name, kind)) = target_info else {
        return true;
    };
    // Nor may their rank have fallen to the target's or below since it opened.
    if viewer != target && !actor.may_act_on(host, target) {
        host.close_menu(viewer);
        return true;
    }
    let own = menu::inventory_slot(invsee::SIZE, slot);
    // Cross-region path when target is online in another region.
    let target_far = host.player(target).is_some() && !is_local_in_level(host, target, None);
    if target_far {
        let busy = state::with(|s| s.invsee_moves.iter().any(|m| m.viewer() == Some(viewer)))
            == Some(true);
        if busy {
            let line = state::message(
                "invsee-nothing-moved",
                &[("error", "previous move still in progress")],
            );
            state::tell(host, viewer, line);
            return true;
        }
        if let Some(i) = own {
            let own_stack = host.player(viewer).and_then(|player| {
                let stack = player
                    .inventory_slots(host)?
                    .into_iter()
                    .find(|(n, _)| *n as usize == i)?
                    .1;
                (!is_kit(&stack)).then(|| held(host, stack))
            });
            if let Some(stack) = own_stack {
                let detail = format!("{} {}", stack.count(), stack.id());
                if let Err(error) =
                    state::record(&actor, "invsee-put", Some((target, &name)), &detail)
                {
                    let line = state::message("invsee-nothing-moved", &[("error", &error)]);
                    state::tell(host, viewer, line);
                    return true;
                }
                match take_local_stack(host, viewer, Kind::Player, i, &stack.stack) {
                    Ok(()) => {
                        state::with(|s| {
                            s.invsee_moves.push(CrossMove::GiveToTarget {
                                viewer,
                                target,
                                kind,
                                stack,
                                return_slot: i,
                            });
                        });
                    }
                    Err(error) => {
                        let line = state::message("invsee-nothing-moved", &[("error", &error)]);
                        state::tell(host, viewer, line);
                    }
                }
            }
            return true;
        }
        if let Ok(m) = usize::try_from(slot)
            && let Some(target_slot) = invsee::inventory_slot(kind, m)
        {
            let shown = state::with(|s| {
                s.invsee
                    .views
                    .get(&viewer)
                    .and_then(|v| v.shown.get(target_slot).cloned().flatten())
            })
            .flatten();
            if let Some(stack) = shown {
                if is_kit(&stack.stack) {
                    let line = state::message(
                        "invsee-nothing-moved",
                        &[("error", "that is a staff kit item")],
                    );
                    state::tell(host, viewer, line);
                    return true;
                }
                let detail = format!("{} {}", stack.count(), stack.id());
                if let Err(error) =
                    state::record(&actor, "invsee-take", Some((target, &name)), &detail)
                {
                    let line = state::message("invsee-nothing-moved", &[("error", &error)]);
                    state::tell(host, viewer, line);
                    return true;
                }
                state::with(|s| {
                    s.invsee_moves.push(CrossMove::TakeFromTarget {
                        viewer,
                        target,
                        name: name.clone(),
                        kind,
                        slot: target_slot,
                        expected: stack,
                    });
                });
            }
        }
        return true;
    }
    // Same-region or offline target: direct synchronous path.
    // Each move is in the log before it is made; one the log refuses isn't made.
    let mut record = |m: &Move| {
        let action = if m.take { "invsee-take" } else { "invsee-put" };
        let detail = format!("{} {}", m.count, m.item);
        state::record(&actor, action, Some((target, &name)), &detail)
    };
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

/// A player is leaving their owning region while their inventory is still live and writable:
/// flush any in-flight cross-region invsee deliveries/refunds targeting them immediately so
/// nothing can be lost across disconnect.
pub fn left(host: &mut dyn ServerHost, uuid: u128) {
    let moves = state::with(|s| {
        s.invsee_pending.retain(|p| p.0 != uuid);
        s.invsee_ready_open.retain(|r| r.viewer != uuid);
        s.invsee_refresh_due.remove(&uuid);
        s.invsee_redraw_due.remove(&uuid);
        s.invsee_close_due.remove(&uuid);
        std::mem::take(&mut s.invsee_moves)
    })
    .unwrap_or_default();
    if !moves.is_empty() {
        let local = is_local_in_level(host, uuid, None);
        let mut keep = Vec::new();
        for m in moves {
            match m {
                CrossMove::GiveToViewer {
                    viewer,
                    target,
                    kind,
                    stack,
                    fallback_slot,
                } if viewer == uuid => {
                    keep.push(CrossMove::RefundToTarget {
                        target,
                        kind,
                        stack,
                        fallback_slot,
                    });
                }
                CrossMove::RefundToViewer {
                    viewer,
                    stack,
                    return_slot,
                    error,
                } if viewer == uuid => {
                    if local {
                        put_back_local(host, uuid, Kind::Player, return_slot, stack.stack);
                    } else {
                        keep.push(CrossMove::RefundToViewer {
                            viewer,
                            stack,
                            return_slot,
                            error,
                        });
                    }
                }
                CrossMove::RefundToTarget {
                    target,
                    kind,
                    stack,
                    fallback_slot,
                } if target == uuid => {
                    if local {
                        put_back_local(host, uuid, kind, fallback_slot, stack.stack);
                    } else {
                        keep.push(CrossMove::RefundToTarget {
                            target,
                            kind,
                            stack,
                            fallback_slot,
                        });
                    }
                }
                CrossMove::TakeFromTarget { viewer, .. } if viewer == uuid => {}
                CrossMove::TakeFromTarget { viewer, target, .. } if target == uuid => {
                    let line = state::message("invsee-nothing-moved", &[("error", "player left")]);
                    state::tell(host, viewer, line);
                }
                CrossMove::GiveToTarget {
                    viewer,
                    stack,
                    return_slot,
                    ..
                } if viewer == uuid && local => {
                    put_back_local(host, uuid, Kind::Player, return_slot, stack.stack);
                }
                CrossMove::GiveToTarget {
                    viewer,
                    target,
                    stack,
                    return_slot,
                    ..
                } if target == uuid => {
                    keep.push(CrossMove::RefundToViewer {
                        viewer,
                        stack,
                        return_slot,
                        error: "player left".into(),
                    });
                }
                other => keep.push(other),
            }
        }
        if !keep.is_empty() {
            state::with(|s| s.invsee_moves.extend(keep));
        }
    }
    close(host, uuid);
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::__private::game::{BackendMutRefOf, BackendRefOf};
    use mod_api::__private::parts_installation::{item_key, item_key_slot};
    use mod_api::prelude::{
        ItemsHost, KeysBackend, LivingHost, MenusServerHost, ModStateServerHost, PlayersBackend,
        PlayersBackendMut, PlayersClientBackend, PlayersHost, PlayersServerHost, TextHost,
    };
    use mod_api::testing::FakeHost;
    use mod_api::{
        Backend, BackendMut, BackendMutRef, BackendRef, DimensionKey, EntityRef, Host, Identifier,
        ItemKey, MenuItemsRefusal, MenuReplace, PlayerAbilities, PlayerDataRefusal,
        StackWriteError, Text, TextFormError, TransactionSeal, WorldEpoch,
    };
    use std::collections::HashMap;

    struct RegionPlayer {
        local: bool,
        name: String,
        inv: Vec<Option<ItemStack>>,
        ender: Vec<Option<ItemStack>>,
        open_window: Option<(i32, Vec<Option<ItemStack>>)>,
        told: Vec<Text>,
    }

    struct RegionInvseeHost {
        fake: FakeHost,
        level: LevelRef,
        players: HashMap<u128, RegionPlayer>,
        next_window: i32,
    }

    impl RegionInvseeHost {
        fn new() -> Self {
            Self {
                fake: FakeHost::new(),
                level: LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD),
                players: HashMap::new(),
                next_window: 1,
            }
        }
        fn add(&mut self, uuid: u128, name: &str, local: bool) {
            self.players.insert(
                uuid,
                RegionPlayer {
                    local,
                    name: name.into(),
                    inv: vec![None; PLAYER_SLOTS],
                    ender: vec![None; ENDER_SLOTS],
                    open_window: None,
                    told: Vec::new(),
                },
            );
        }
        fn pref(uuid: u128) -> PlayerRef {
            mod_api::__private::game::player_ref(
                EntityRef::new(WorldEpoch::new(1), uuid as u32),
                uuid,
            )
        }
    }

    impl Host for RegionInvseeHost {
        fn backend(&self) -> Option<BackendRef<'_>> {
            Some(BackendRef::of(self))
        }
    }
    impl PlayersHost for RegionInvseeHost {
        fn player(&self, uuid: u128) -> Option<PlayerRef> {
            self.players.contains_key(&uuid).then(|| Self::pref(uuid))
        }
    }
    impl ItemsHost for RegionInvseeHost {
        fn item_key(&self, id: &Identifier) -> Option<ItemKey> {
            match id.to_string().as_str() {
                "minecraft:diamond" => Some(item_key(1)),
                "minecraft:emerald" => Some(item_key(2)),
                "minecraft:arrow" => Some(item_key(4)),
                "minecraft:spectral_arrow" => Some(item_key(5)),
                _ => Some(item_key(3)),
            }
        }
        fn max_stack_size(&self, _key: ItemKey) -> Option<u32> {
            Some(64)
        }
        fn item_default_component(&self, _item: ItemKey, _component: &str) -> Option<mod_api::Tag> {
            None
        }
    }
    impl LivingHost for RegionInvseeHost {
        fn living(&self, _entity: EntityRef) -> Option<mod_api::LivingRef> {
            None
        }
    }
    impl TextHost for RegionInvseeHost {
        fn text_to_nbt(&self, _text: &Text) -> Result<mod_api::Tag, TextFormError> {
            Ok(mod_api::Tag::String("".into()))
        }
    }
    mod_api::impl_host_areas!(RegionInvseeHost, except(items, living, players, text));

    impl ServerHost for RegionInvseeHost {
        fn backend_mut(&mut self) -> Option<BackendMutRef<'_>> {
            Some(BackendMutRef::of(self))
        }
    }
    impl PlayersServerHost for RegionInvseeHost {
        fn operator_level(&self, uuid: u128) -> Option<u8> {
            Some(if uuid == 1 { 4 } else { 0 })
        }
        fn permission_query(
            &mut self,
            _node: &mod_api::PermissionNode,
            _uuid: u128,
            _contexts: &[mod_api::PermissionContext],
        ) -> Result<mod_api::PermissionValue, mod_api::PermissionError> {
            Err(mod_api::PermissionError::NotInitialized)
        }
    }
    impl ModStateServerHost for RegionInvseeHost {
        fn transaction_open(&mut self) -> TransactionSeal {
            self.fake.transaction_open()
        }
        fn transaction_close(&mut self, seal: &TransactionSeal, commit: bool) {
            self.fake.transaction_close(seal, commit);
        }
    }
    impl MenusServerHost for RegionInvseeHost {
        fn open_menu(
            &mut self,
            uuid: u128,
            _rows: u8,
            _title: Text,
            items: Vec<Option<ItemStack>>,
            _replace: MenuReplace,
        ) -> Result<Option<i32>, StackWriteError> {
            let Some(p) = self.players.get_mut(&uuid).filter(|p| p.local) else {
                return Ok(None);
            };
            let w = self.next_window;
            self.next_window += 1;
            p.open_window = Some((w, items));
            Ok(Some(w))
        }
        fn menu_set_items(
            &mut self,
            uuid: u128,
            window: i32,
            items: Vec<Option<ItemStack>>,
        ) -> Result<(), MenuItemsRefusal> {
            let Some(p) = self.players.get_mut(&uuid).filter(|p| p.local) else {
                return Err(MenuItemsRefusal::NoPlayer);
            };
            if p.open_window.as_ref().map(|(w, _)| *w) != Some(window) {
                return Err(MenuItemsRefusal::NotOpen);
            }
            p.open_window = Some((window, items));
            Ok(())
        }
        fn close_menu(&mut self, uuid: u128) {
            if let Some(p) = self.players.get_mut(&uuid).filter(|p| p.local) {
                p.open_window = None;
            }
        }
    }
    mod_api::impl_server_host_areas!(RegionInvseeHost, except(menus, mod_state, players));

    impl Backend for RegionInvseeHost {}
    impl KeysBackend for RegionInvseeHost {
        fn item_key_id(&self, key: ItemKey) -> String {
            match item_key_slot(key) {
                1 => "minecraft:diamond".into(),
                2 => "minecraft:emerald".into(),
                _ => "minecraft:stone".into(),
            }
        }
    }
    impl PlayersClientBackend for RegionInvseeHost {}
    impl PlayersBackend for RegionInvseeHost {
        fn player_name(&self, player: PlayerRef) -> Option<String> {
            self.players.get(&player.uuid()).map(|p| p.name.clone())
        }
        fn player_level(&self, _player: PlayerRef) -> Option<LevelRef> {
            Some(self.level)
        }
        fn player_inventory_slots(&self, player: PlayerRef) -> Option<Vec<(u32, ItemStack)>> {
            let p = self.players.get(&player.uuid()).filter(|p| p.local)?;
            Some(
                p.inv
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.clone().map(|s| (i as u32, s)))
                    .collect(),
            )
        }
        fn player_ender_chest(&self, player: PlayerRef) -> Option<Vec<(u32, ItemStack)>> {
            let p = self.players.get(&player.uuid()).filter(|p| p.local)?;
            Some(
                p.ender
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.clone().map(|s| (i as u32, s)))
                    .collect(),
            )
        }
        fn player_abilities(&self, player: PlayerRef) -> Option<PlayerAbilities> {
            self.players
                .get(&player.uuid())
                .filter(|p| p.local)
                .map(|_| {
                    PlayerAbilities::from(mod_api::__private::built::PlayerAbilities {
                        invulnerable: false,
                        flying: false,
                        may_fly: false,
                        instabuild: false,
                        may_build: true,
                        fly_speed: 0.05,
                        walk_speed: 0.1,
                    })
                })
        }
        fn player_container_menu(&self, _player: PlayerRef) -> Option<mod_api::MenuRef> {
            None
        }
    }
    mod_api::impl_backend_areas!(RegionInvseeHost, except(keys, players));

    impl BackendMut for RegionInvseeHost {}
    impl PlayersBackendMut for RegionInvseeHost {
        fn player_tell(&mut self, player: PlayerRef, line: Text) -> Result<bool, TextFormError> {
            if let Some(p) = self.players.get_mut(&player.uuid()) {
                p.told.push(line);
                Ok(true)
            } else {
                Ok(false)
            }
        }
        fn player_set_inventory_slot(
            &mut self,
            player: PlayerRef,
            slot: u32,
            stack: Option<ItemStack>,
        ) -> Result<(), PlayerDataRefusal> {
            let p = self
                .players
                .get_mut(&player.uuid())
                .filter(|p| p.local)
                .ok_or(PlayerDataRefusal::Stale)?;
            p.inv[slot as usize] = stack;
            Ok(())
        }
        fn player_set_ender_chest_slot(
            &mut self,
            player: PlayerRef,
            slot: u32,
            stack: Option<ItemStack>,
        ) -> Result<(), PlayerDataRefusal> {
            let p = self
                .players
                .get_mut(&player.uuid())
                .filter(|p| p.local)
                .ok_or(PlayerDataRefusal::Stale)?;
            p.ender[slot as usize] = stack;
            Ok(())
        }
    }
    mod_api::impl_backend_mut_areas!(RegionInvseeHost, except(players));

    #[test]
    fn cross_region_invsee_opens_takes_puts_and_refunds_without_loss_or_dupe() {
        let _serial = state::test_serial();
        let dir =
            std::env::temp_dir().join(format!("staff-tools-cross-invsee-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        state::set(Some(state::State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));

        let viewer = 1u128;
        let target = 2u128;
        let diamonds = ItemStack::new(item_key(1), 5).unwrap();
        let emeralds = ItemStack::new(item_key(2), 3).unwrap();

        // Region V owns viewer (local=true), sees target as far (local=false).
        let mut reg_v = RegionInvseeHost::new();
        reg_v.add(viewer, "Mod", true);
        reg_v.add(target, "Target", false);
        reg_v.players.get_mut(&viewer).unwrap().inv[0] = Some(emeralds.clone());

        // Region T owns target (local=true), sees viewer as far (local=false).
        let mut reg_t = RegionInvseeHost::new();
        reg_t.add(viewer, "Mod", false);
        reg_t.add(target, "Target", true);
        reg_t.players.get_mut(&target).unwrap().inv[0] = Some(diamonds.clone());

        let ow = reg_v.level;
        let actor = Actor::player(&reg_v, viewer);
        ask(&mut reg_v, &actor, target, "Target", Kind::Player);

        // Global tick where neither player is local must NOT lose the pending request.
        let mut global = RegionInvseeHost::new();
        global.add(viewer, "Mod", false);
        global.add(target, "Target", false);
        tick(&mut global, false);
        assert_eq!(state::with(|s| s.invsee_pending.len()), Some(1));

        // 1. Target's region reads snapshot; viewer's region opens the menu.
        level_ticked(&mut reg_t, ow);
        assert!(reg_v.players[&viewer].open_window.is_none());
        level_ticked(&mut reg_v, ow);
        let (window, _) = reg_v.players[&viewer]
            .open_window
            .clone()
            .expect("viewer menu opened in viewer's region");

        // 2. Cross-region TAKE: viewer clicks menu slot 27 (target hotbar slot 0).
        assert!(clicked(&mut reg_v, viewer, window, 27, 0));
        level_ticked(&mut reg_t, ow); // takes diamonds from target
        assert_eq!(reg_t.players[&target].inv[0], None);
        level_ticked(&mut reg_v, ow); // delivers diamonds to viewer
        assert_eq!(reg_v.players[&viewer].inv[1], Some(diamonds.clone()));

        // 3. Cross-region PUT + REFUND when target's inventory is full!
        let filler = ItemStack::new(item_key(3), 64).unwrap();
        for slot in 0..PLAYER_MAIN {
            reg_t.players.get_mut(&target).unwrap().inv[slot] = Some(filler.clone());
        }
        // Viewer clicks own hotbar slot 0 (menu slot = 54 + 27 = 81).
        assert!(clicked(&mut reg_v, viewer, window, 81, 0));
        assert_eq!(
            reg_v.players[&viewer].inv[0], None,
            "taken from viewer immediately"
        );
        level_ticked(&mut reg_t, ow); // target full -> queues RefundToViewer
        level_ticked(&mut reg_v, ow); // refunds emeralds cleanly back to viewer slot 0
        assert_eq!(
            reg_v.players[&viewer].inv[0],
            Some(emeralds),
            "failed cross-region put must refund to viewer with zero loss"
        );

        state::set(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn silent_preview_keeps_all_slots_and_wraps_without_reusing_old_clicks() {
        let _serial = state::test_serial();
        let dir = crate::store::scratch("staff-tools-peek");
        state::set(Some(state::State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));
        state::with(|s| s.in_mode.insert(1));
        let mut host = RegionInvseeHost::new();
        host.add(1, "Mod", true);
        let snapshot = (1..=54).map(|n| ItemStack::new(item_key(1), n)).collect();
        menu::open_peek(&mut host, 1, snapshot, 1);
        let (first, items) = host.players[&1].open_window.clone().unwrap();
        assert_eq!(items[44].as_ref().unwrap().count(), 45);
        assert!(items[45].is_none(), "no close button");
        for slot in [47, 51] {
            assert_eq!(items[slot].as_ref().unwrap().item(), item_key(5));
        }
        menu::clicked(&mut host, 1, first, 47);
        let (last, items) = host.players[&1].open_window.clone().unwrap();
        assert_eq!(items[0].as_ref().unwrap().count(), 46);
        assert_eq!(items[8].as_ref().unwrap().count(), 54);
        menu::clicked(&mut host, 1, first, 47);
        menu::clicked(&mut host, 1, last, 51);
        let (_, items) = host.players[&1].open_window.clone().unwrap();
        assert_eq!(items[0].as_ref().unwrap().count(), 1);

        menu::open_peek(&mut host, 1, vec![None; 27].into(), 1);
        let (window, items) = host.players[&1].open_window.clone().unwrap();
        assert_eq!(items.len(), 27, "one page has no button row");
        menu::clicked(&mut host, 1, window, 33);
        assert_eq!(host.players[&1].open_window.as_ref().unwrap().0, window);
        state::set(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
