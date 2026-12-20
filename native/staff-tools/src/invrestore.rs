//! Pre-death snapshot capture and `/invrestore` in the game: reads/writes player inventories and
//! XP through `ServerHost`, with safe non-empty checks, clickable death coordinates, audit logging,
//! and multi-region routing via `level_tick_post`.

use mod_api::text::TextClick;
use mod_api::{GameRuleValue, HostTransaction, ItemStack, PlayerRef, ServerHost, Tag, Text};

use crate::deaths::{DeathSnapshot, progress_points};
use crate::staffmode::SLOTS;
use crate::state::{self, Actor, Queued, message, notify, plain, record, tell};
use crate::{lastpos, modes, nbt_codec, perm, store};

/// Maximum ticks (~3 seconds) to wait for a target player's owning region to apply a queued
/// cross-region restore before timing out.
const PENDING_TIMEOUT_TICKS: u64 = 60;

/// A restore queued for a player currently owned by another region thread.
#[derive(Clone, Debug)]
pub struct PendingRestore {
    pub actor: Actor,
    pub target: u128,
    pub name: String,
    pub snapshot_id: u64,
    pub snapshot: DeathSnapshot,
    pub purge_gen: u64,
    pub force: bool,
    pub expires_at: u64,
}

/// Encodes an [`ItemStack`] to lowercase network NBT hex for death snapshots.
///
/// Delegates through [`modes::saved_nbt`], so when the `ledger` feature is enabled the stack's
/// `horizon:provenance` identity is preserved — letting the Season 3 anti-dupe ledger detect
/// collisions if any original death drops remain in circulation.
pub fn encode_stack(host: &dyn ServerHost, stack: &ItemStack) -> Option<String> {
    let tag = Tag::Compound(modes::saved_nbt(stack, host)?);
    let bytes = nbt_codec::write_network(&tag)?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Decodes a lowercase network NBT hex string back into an [`ItemStack`].
pub fn decode_stack(host: &dyn ServerHost, saved: &str) -> Option<ItemStack> {
    if !saved.is_ascii() || !saved.len().is_multiple_of(2) {
        return None;
    }
    let bytes = (0..saved.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&saved[i..i + 2], 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    match nbt_codec::read_network(&bytes)? {
        Tag::Compound(tag) => modes::from_saved_nbt(host, &tag),
        _ => None,
    }
}

/// Captures a pre-death snapshot inside `Hooks::player_died` (before loot drops and inventory
/// clearing). Skips players in staff mode (or with a pending staff-mode kit restore), spectators,
/// and deaths under `keep_inventory = true` so kit items or retained inventories are never
/// snapshotted.
pub fn capture_death(host: &mut dyn ServerHost, uuid: u128, cause: Option<&str>) {
    let Some((in_mode, modes, deaths)) =
        state::with(|s| (s.in_mode.contains(&uuid), s.modes.clone(), s.deaths.clone()))
    else {
        return;
    };
    if in_mode || modes.holds(uuid) {
        return;
    }
    if matches!(
        host.game_rule("minecraft:keep_inventory"),
        Ok(GameRuleValue::Bool(true))
    ) {
        return;
    }
    let Some(player) = host.player(uuid) else {
        return;
    };
    if player.is_spectator(host).unwrap_or(false) {
        return;
    }
    let Some(held) = player.inventory_slots(host) else {
        eprintln!("[staff-tools] death snapshot for {uuid:032x}: inventory unavailable");
        return;
    };
    let name = player
        .name(host)
        .unwrap_or_else(|| state::name_of(host, uuid));
    let dimension = player
        .dimension(host)
        .map(|d| d.to_string())
        .unwrap_or_else(|| "minecraft:overworld".to_owned());
    let pos = player.entity().position(host).unwrap_or([0.0, 0.0, 0.0]);
    let xp = player.experience(host);
    let mut slots = Vec::new();
    let mut unencoded_slots = Vec::new();
    for (slot, stack) in held {
        if (slot as usize) >= SLOTS || modes::tool_of(&stack).is_some() {
            continue;
        }
        match encode_stack(host, &stack) {
            Some(hex) => slots.push((slot, hex)),
            None => unencoded_slots.push(slot),
        }
    }
    if !unencoded_slots.is_empty() {
        eprintln!(
            "[staff-tools] death snapshot for {uuid:032x}: {} slot(s) could not be encoded: {:?}",
            unencoded_slots.len(),
            unencoded_slots
        );
    }
    let snapshot = DeathSnapshot {
        id: 0,
        at: store::now_ms(),
        uuid: store::uuid_string(uuid),
        name,
        dimension,
        pos,
        cause: cause.filter(|c| !c.is_empty()).map(str::to_owned),
        xp_level: xp.as_ref().map_or(0, |x| x.level),
        xp_progress: xp.as_ref().map_or(0.0, |x| x.progress),
        xp_total: xp.as_ref().map_or(0, |x| x.total),
        slots,
        unencoded_slots,
        restored_by: None,
        restored_at: None,
        restores: Vec::new(),
    };
    if let Err(e) = deaths.record(uuid, snapshot) {
        eprintln!("[staff-tools] death snapshot for {uuid:032x}: {e}");
    }
}

fn clickable(key: &str, args: &[(&str, &str)], command: String) -> Text {
    let mut line = message(key, args);
    line.style.click = Some(TextClick::RunCommand(command));
    line
}

/// `/invrestore <player> list`: lists the player's saved death snapshots newest-first.
pub fn list(host: &mut dyn ServerHost, actor: &Actor, target: u128, name: &str) {
    if actor.uuid != Some(target) && !actor.may_act_on(host, target) {
        return actor.answer(host, "rank", &[("player", name)]);
    }
    let Some(deaths) = state::with(|s| s.deaths.clone()) else {
        return;
    };
    let snapshots = match deaths.list(target) {
        Ok(list) => list,
        Err(e) => {
            eprintln!("[staff-tools] invrestore list: {e}");
            return actor.answer(host, "invrestore-failed", &[("error", &e)]);
        }
    };
    if snapshots.is_empty() {
        return actor.answer(host, "invrestore-none", &[("player", name)]);
    }
    let count = snapshots.len().to_string();
    actor.answer(
        host,
        "invrestore-list-header",
        &[("player", name), ("count", &count)],
    );
    let now = store::now_ms();
    for (i, snap) in snapshots.iter().enumerate() {
        let display_id = if snap.id > 0 { snap.id } else { (i + 1) as u64 };
        let index = display_id.to_string();
        let time = store::utc_minute(snap.at);
        let ago = lastpos::ago(now.saturating_sub(snap.at));
        let where_str = lastpos::where_text(&snap.dimension, snap.pos[0], snap.pos[1], snap.pos[2]);
        let items = snap.item_count().to_string();
        let xp = snap.xp_level.to_string();
        let cause = snap
            .cause
            .as_deref()
            .map(|c| format!(" ({c})"))
            .unwrap_or_default();
        let status = if snap.restored_by.is_some() {
            " [restored]"
        } else {
            ""
        };
        let line = clickable(
            "invrestore-list-row",
            &[
                ("index", &index),
                ("time", &time),
                ("ago", &ago),
                ("where", &where_str),
                ("items", &items),
                ("xp", &xp),
                ("cause", &cause),
                ("status", status),
            ],
            lastpos::teleport_command(&snap.dimension, snap.pos[0], snap.pos[1], snap.pos[2]),
        );
        actor.say(host, line);
    }
}

/// `/invrestore <player> history`: lists every restore of the player's saved snapshots, newest
/// first, so staff can see whether someone already restored the same inventory.
pub fn history(host: &mut dyn ServerHost, actor: &Actor, target: u128, name: &str) {
    if actor.uuid != Some(target) && !actor.may_act_on(host, target) {
        return actor.answer(host, "rank", &[("player", name)]);
    }
    let Some(deaths) = state::with(|s| s.deaths.clone()) else {
        return;
    };
    let snapshots = match deaths.list(target) {
        Ok(list) => list,
        Err(e) => {
            eprintln!("[staff-tools] invrestore history: {e}");
            return actor.answer(host, "invrestore-failed", &[("error", &e)]);
        }
    };
    let mut rows: Vec<(i64, u64, crate::deaths::RestoreRecord)> = Vec::new();
    for (i, snap) in snapshots.iter().enumerate() {
        let id = if snap.id > 0 { snap.id } else { (i + 1) as u64 };
        rows.extend(snap.restore_history().into_iter().map(|r| (r.at, id, r)));
    }
    if rows.is_empty() {
        return actor.answer(host, "invrestore-history-none", &[("player", name)]);
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    let count = rows.len().to_string();
    actor.answer(
        host,
        "invrestore-history-header",
        &[("player", name), ("count", &count)],
    );
    let now = store::now_ms();
    for (at, id, rec) in rows {
        let index = id.to_string();
        let time = store::utc_minute(at);
        let ago = lastpos::ago(now.saturating_sub(at));
        let force = if rec.force { " [force]" } else { "" };
        actor.answer(
            host,
            "invrestore-history-row",
            &[
                ("index", &index),
                ("staff", &rec.by),
                ("time", &time),
                ("ago", &ago),
                ("force", force),
            ],
        );
    }
}

/// `/invrestore <player> [id] [force]`: restores inventory, armor, offhand, and XP from death
/// snapshot `#id` (or the newest snapshot when `id` is `None`).
pub fn restore(
    host: &mut dyn ServerHost,
    actor: &Actor,
    target: u128,
    name: &str,
    id: Option<u64>,
    force: bool,
) {
    if actor.uuid != Some(target) && !actor.may_act_on(host, target) {
        return actor.answer(host, "rank", &[("player", name)]);
    }
    let Some((in_staff_mode, deaths, ticks)) =
        state::with(|s| (s.modes.holds(target), s.deaths.clone(), s.ticks))
    else {
        return;
    };
    if in_staff_mode {
        return actor.answer(host, "invrestore-staff-mode", &[("player", name)]);
    }
    let (snapshot, purge_gen) = match deaths.resolve(target, id) {
        Ok((Some(snap), epoch)) => (snap, epoch),
        Ok((None, _)) => match id {
            None => return actor.answer(host, "invrestore-none", &[("player", name)]),
            Some(requested) => {
                return actor.answer(
                    host,
                    "invrestore-not-found",
                    &[("player", name), ("index", &requested.to_string())],
                );
            }
        },
        Err(e) => {
            eprintln!("[staff-tools] invrestore read: {e}");
            return actor.answer(host, "invrestore-failed", &[("error", &e)]);
        }
    };
    let snapshot_id = if snapshot.id > 0 {
        snapshot.id
    } else {
        id.unwrap_or(1)
    };
    if !force && let Some(prev_staff) = snapshot.restored_by.as_deref() {
        let id_s = snapshot_id.to_string();
        return actor.answer(
            host,
            "invrestore-already-restored",
            &[("player", name), ("index", &id_s), ("staff", prev_staff)],
        );
    }
    let online = host
        .players()
        .server_players()
        .iter()
        .any(|p| p.uuid() == target);
    if !online {
        return actor.answer(host, "invrestore-offline", &[("player", name)]);
    }
    // Fast path: target is owned by this region (or single-region server).
    if host
        .player(target)
        .and_then(|p| p.inventory_slots(host))
        .is_some()
    {
        apply_restore(
            host,
            actor,
            target,
            name,
            snapshot_id,
            &snapshot,
            purge_gen,
            force,
            false,
        );
        return;
    }
    // Cross-region path: route to the target's owning region via `level_tick_post`.
    let replaced = enqueue_pending(PendingRestore {
        actor: actor.clone(),
        target,
        name: name.to_owned(),
        snapshot_id,
        snapshot,
        purge_gen,
        force,
        expires_at: ticks.saturating_add(PENDING_TIMEOUT_TICKS),
    });
    notify_replaced(host, actor, replaced);
    actor.answer(
        host,
        "invrestore-queued",
        &[("player", name), ("index", &snapshot_id.to_string())],
    );
}

fn enqueue_pending(req: PendingRestore) -> Vec<PendingRestore> {
    let target = req.target;
    state::with(|s| {
        let mut removed = Vec::new();
        let mut i = 0;
        while i < s.invrestore_pending.len() {
            if s.invrestore_pending[i].target == target {
                removed.push(s.invrestore_pending.remove(i));
            } else {
                i += 1;
            }
        }
        s.invrestore_pending.push(req);
        removed
    })
    .unwrap_or_default()
}

fn notify_replaced(host: &mut dyn ServerHost, actor: &Actor, replaced: Vec<PendingRestore>) {
    for prev in replaced {
        let args = [
            ("player", prev.name.as_str()),
            ("staff", actor.name.as_str()),
        ];
        let line = message("invrestore-replaced", &args);
        reply_async(host, &prev.actor, line, "invrestore-replaced", &args);
    }
}

/// Notifies requesters whose queued cross-region restores were cancelled by `/staff purge`.
pub fn notify_purged(host: &mut dyn ServerHost, cancelled: Vec<PendingRestore>) {
    for req in cancelled {
        let args = [("player", req.name.as_str())];
        let line = message("invrestore-purged", &args);
        reply_async(host, &req.actor, line, "invrestore-purged", &args);
    }
}

/// Runs inside `Hooks::level_tick_post`: executes any queued restores whose target is owned by
/// the calling region, never holding `STATE` across host calls.
pub fn tick_region(host: &mut dyn ServerHost) {
    let candidates: Vec<u128> =
        state::with(|s| s.invrestore_pending.iter().map(|p| p.target).collect())
            .unwrap_or_default();
    if candidates.is_empty() {
        return;
    }
    let local: Vec<u128> = candidates
        .into_iter()
        .filter(|&uuid| {
            host.player(uuid)
                .and_then(|p| p.inventory_slots(host))
                .is_some()
        })
        .collect();
    if local.is_empty() {
        return;
    }
    let ready: Vec<PendingRestore> = state::with(|s| {
        let mut taken = Vec::new();
        let mut i = 0;
        while i < s.invrestore_pending.len() {
            if local.contains(&s.invrestore_pending[i].target) {
                taken.push(s.invrestore_pending.remove(i));
            } else {
                i += 1;
            }
        }
        taken
    })
    .unwrap_or_default();
    for req in ready {
        apply_restore(
            host,
            &req.actor,
            req.target,
            &req.name,
            req.snapshot_id,
            &req.snapshot,
            req.purge_gen,
            req.force,
            true,
        );
    }
}

/// Expires queued cross-region restores whose target disconnected or could not be reached.
pub fn expire_pending(host: &mut dyn ServerHost) {
    let expired: Vec<PendingRestore> = state::with(|s| {
        let now = s.ticks;
        let mut out = Vec::new();
        let mut i = 0;
        while i < s.invrestore_pending.len() {
            if now >= s.invrestore_pending[i].expires_at {
                out.push(s.invrestore_pending.remove(i));
            } else {
                i += 1;
            }
        }
        out
    })
    .unwrap_or_default();
    for req in expired {
        let line = message("invrestore-timeout", &[("player", &req.name)]);
        reply_async(
            host,
            &req.actor,
            line,
            "invrestore-timeout",
            &[("player", &req.name)],
        );
    }
}

fn reply(
    host: &mut dyn ServerHost,
    actor: &Actor,
    cross_region: bool,
    line: Text,
    key: &str,
    args: &[(&str, &str)],
) {
    if cross_region {
        reply_async(host, actor, line, key, args);
    } else {
        actor.say(host, line);
    }
}

fn reply_async(
    host: &mut dyn ServerHost,
    actor: &Actor,
    line: Text,
    key: &str,
    args: &[(&str, &str)],
) {
    match actor.uuid {
        Some(uuid) => {
            if host.player(uuid).is_some() {
                tell(host, uuid, line);
            } else {
                state::with(|s| {
                    s.outbox.push(Queued {
                        to: uuid,
                        node: None,
                        skip: None,
                        line,
                    });
                });
            }
        }
        None => println!("[staff-tools] {}", plain(key, args)),
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_restore(
    host: &mut dyn ServerHost,
    actor: &Actor,
    target: u128,
    name: &str,
    snapshot_id: u64,
    snapshot: &DeathSnapshot,
    expected_purge_gen: u64,
    force: bool,
    cross_region: bool,
) {
    // Re-enforce current permission and rank protection at the time the target region applies
    // a queued restore (never trust stale command-time authority).
    if cross_region && let Some(actor_uuid) = actor.uuid {
        let has_perm = perm::has(host, actor_uuid, perm::INVRESTORE);
        let may_act =
            actor_uuid == target || Actor::player(host, actor_uuid).may_act_on(host, target);
        if let Err(key) = verify_apply_authority(has_perm, may_act) {
            let args: &[(&str, &str)] = if key == "rank" {
                &[("player", name)]
            } else {
                &[]
            };
            let line = message(key, args);
            return reply(host, actor, cross_region, line, key, args);
        }
    }

    let Some((in_staff_mode, deaths)) = state::with(|s| {
        (
            s.in_mode.contains(&target) || s.modes.holds(target),
            s.deaths.clone(),
        )
    }) else {
        return;
    };

    // Honor any purge boundary that occurred after the snapshot was selected/queued.
    if deaths.purge_gen(target) != expected_purge_gen {
        let args = [("player", name)];
        let line = message("invrestore-purged", &args);
        return reply(host, actor, cross_region, line, "invrestore-purged", &args);
    }

    // Re-check one-time restore guard against current on-disk state for queued requests.
    if cross_region && !force && snapshot.id > 0 {
        match deaths.resolve(target, Some(snapshot.id)) {
            Ok((Some(fresh), epoch)) => {
                if epoch != expected_purge_gen {
                    let args = [("player", name)];
                    let line = message("invrestore-purged", &args);
                    return reply(host, actor, cross_region, line, "invrestore-purged", &args);
                }
                if let Some(prev_staff) = fresh.restored_by.as_deref() {
                    let id_s = snapshot_id.to_string();
                    let args = [
                        ("player", name),
                        ("index", id_s.as_str()),
                        ("staff", prev_staff),
                    ];
                    let line = message("invrestore-already-restored", &args);
                    return reply(
                        host,
                        actor,
                        cross_region,
                        line,
                        "invrestore-already-restored",
                        &args,
                    );
                }
            }
            Ok((None, epoch)) => {
                if epoch != expected_purge_gen {
                    let args = [("player", name)];
                    let line = message("invrestore-purged", &args);
                    return reply(host, actor, cross_region, line, "invrestore-purged", &args);
                }
                let id_s = snapshot_id.to_string();
                let args = [("player", name), ("index", id_s.as_str())];
                let line = message("invrestore-not-found", &args);
                return reply(
                    host,
                    actor,
                    cross_region,
                    line,
                    "invrestore-not-found",
                    &args,
                );
            }
            Err(e) => {
                let args = [("error", e.as_str())];
                let line = message("invrestore-failed", &args);
                return reply(host, actor, cross_region, line, "invrestore-failed", &args);
            }
        }
    }

    if in_staff_mode {
        let line = message("invrestore-staff-mode", &[("player", name)]);
        return reply(
            host,
            actor,
            cross_region,
            line,
            "invrestore-staff-mode",
            &[("player", name)],
        );
    }
    let Some(player) = host.player(target) else {
        let line = message("invrestore-offline", &[("player", name)]);
        return reply(
            host,
            actor,
            cross_region,
            line,
            "invrestore-offline",
            &[("player", name)],
        );
    };
    let alive = host
        .living(player.entity())
        .and_then(|l| l.health(host))
        .is_none_or(|health| health > 0.0);
    if !alive {
        let line = message("invrestore-dead", &[("player", name)]);
        return reply(
            host,
            actor,
            cross_region,
            line,
            "invrestore-dead",
            &[("player", name)],
        );
    }
    let Some(held) = player.inventory_slots(host) else {
        let line = message("invrestore-offline", &[("player", name)]);
        return reply(
            host,
            actor,
            cross_region,
            line,
            "invrestore-offline",
            &[("player", name)],
        );
    };
    let mut current = vec![None; SLOTS];
    let mut existing_count = 0usize;
    for (slot, stack) in held {
        if let Some(cell) = current.get_mut(slot as usize) {
            *cell = Some(stack);
            existing_count += 1;
        }
    }
    if !force && existing_count > 0 {
        let count_s = existing_count.to_string();
        let index_s = snapshot_id.to_string();
        let args = [
            ("player", name),
            ("count", count_s.as_str()),
            ("index", index_s.as_str()),
        ];
        let line = message("invrestore-not-empty", &args);
        return reply(
            host,
            actor,
            cross_region,
            line,
            "invrestore-not-empty",
            &args,
        );
    }

    let (desired, restored_count, skipped_count) = plan_slots(
        &current,
        &snapshot.slots,
        &snapshot.unencoded_slots,
        |hex| decode_stack(host, hex),
    );

    // Final purge boundary check right before mutating live player state.
    if deaths.purge_gen(target) != expected_purge_gen {
        let args = [("player", name)];
        let line = message("invrestore-purged", &args);
        return reply(host, actor, cross_region, line, "invrestore-purged", &args);
    }

    let prev_xp = player.experience(host);
    if let Err(error) = write_slots(host, player, &current, &desired) {
        let args = [("error", error.as_str())];
        let line = message("invrestore-failed", &args);
        return reply(host, actor, cross_region, line, "invrestore-failed", &args);
    }

    let level = snapshot.xp_level.max(0);
    if let Err(xp_err) = write_xp(host, player, level, snapshot.xp_progress) {
        // Attempt to roll back both XP and inventory so a failed XP write does not leave partial
        // state or block a retry behind the non-empty check.
        if let Some(prev) = prev_xp {
            let _ = write_xp(host, player, prev.level.max(0), prev.progress);
        }
        match write_slots(host, player, &desired, &current) {
            Ok(()) => {
                let err_msg = format!("{xp_err} (inventory rolled back)");
                let args = [("error", err_msg.as_str())];
                let line = message("invrestore-failed", &args);
                return reply(host, actor, cross_region, line, "invrestore-failed", &args);
            }
            Err(rb_err) => {
                let where_str = lastpos::where_text(
                    &snapshot.dimension,
                    snapshot.pos[0],
                    snapshot.pos[1],
                    snapshot.pos[2],
                );
                let detail = format!(
                    "#{snapshot_id} ({restored_count} stacks, xp-failed: {xp_err}, rollback-failed: {rb_err}, {where_str}{})",
                    if force { ", force" } else { "" }
                );
                let audit = record(actor, "invrestore", Some((target, name)), &detail);
                let err_msg = format!("{xp_err}; rollback: {rb_err}");
                let args = [("player", name), ("error", err_msg.as_str())];
                let line = message("invrestore-xp-failed", &args);
                reply(
                    host,
                    actor,
                    cross_region,
                    line,
                    "invrestore-xp-failed",
                    &args,
                );
                if let Err(log_err) = audit {
                    let log_args = [("error", log_err.as_str())];
                    let log_line = message("log-failed", &log_args);
                    reply(host, actor, cross_region, log_line, "log-failed", &log_args);
                }
                return;
            }
        }
    }

    if snapshot.id > 0
        && let Err(e) =
            deaths.mark_restored(target, snapshot.id, &actor.name, store::now_ms(), force)
    {
        eprintln!("[staff-tools] mark_restored for {target:032x} #{snapshot_id}: {e}");
    }

    let where_str = lastpos::where_text(
        &snapshot.dimension,
        snapshot.pos[0],
        snapshot.pos[1],
        snapshot.pos[2],
    );
    let index_s = snapshot_id.to_string();
    let items_s = restored_count.to_string();
    let xp_s = level.to_string();
    let detail = format!(
        "#{snapshot_id} ({items_s} stacks, lvl {xp_s}, {where_str}{}{})",
        if skipped_count > 0 {
            format!(", {skipped_count} skipped")
        } else {
            String::new()
        },
        if force { ", force" } else { "" }
    );
    // Append to staff.log before sending completion feedback/notifications, and surface any
    // audit write failure to the requester rather than silently discarding it.
    let audit = record(actor, "invrestore", Some((target, name)), &detail);

    let done_args = [
        ("player", name),
        ("index", index_s.as_str()),
        ("items", items_s.as_str()),
        ("xp", xp_s.as_str()),
        ("where", where_str.as_str()),
    ];
    let done_line = clickable(
        "invrestore-done",
        &done_args,
        lastpos::teleport_command(
            &snapshot.dimension,
            snapshot.pos[0],
            snapshot.pos[1],
            snapshot.pos[2],
        ),
    );
    reply(
        host,
        actor,
        cross_region,
        done_line,
        "invrestore-done",
        &done_args,
    );

    if skipped_count > 0 {
        let skipped_s = skipped_count.to_string();
        let skip_args = [("count", skipped_s.as_str())];
        let skip_line = message("invrestore-skipped", &skip_args);
        reply(
            host,
            actor,
            cross_region,
            skip_line,
            "invrestore-skipped",
            &skip_args,
        );
    }

    if let Err(log_err) = audit {
        let log_args = [("error", log_err.as_str())];
        let log_line = message("log-failed", &log_args);
        reply(host, actor, cross_region, log_line, "log-failed", &log_args);
    }

    if actor.uuid != Some(target) {
        if skipped_count > 0 {
            let skipped_s = skipped_count.to_string();
            tell(
                host,
                target,
                message(
                    "invrestore-player-partial",
                    &[("staff", &actor.name), ("count", &skipped_s)],
                ),
            );
        } else {
            tell(
                host,
                target,
                message("invrestore-player", &[("staff", &actor.name)]),
            );
        }
    }

    notify(
        host,
        perm::INVRESTORE,
        actor.uuid,
        "invrestore-staff",
        &[
            ("staff", &actor.name),
            ("player", name),
            ("index", &index_s),
            ("items", &items_s),
            ("xp", &xp_s),
        ],
    );
}

/// Builds the target inventory layout for a restore.
///
/// Any slot that could not be encoded at capture (`unencoded_slots`) or fails to decode at
/// restore preserves the player's current stack in that slot rather than wiping it to empty.
fn plan_slots<T: Clone>(
    current: &[Option<T>],
    snapshot_slots: &[(u32, String)],
    unencoded_slots: &[u32],
    mut decode: impl FnMut(&str) -> Option<T>,
) -> (Vec<Option<T>>, usize, usize) {
    let mut desired: Vec<Option<T>> = vec![None; SLOTS];
    let mut preserved = [false; SLOTS];
    let mut restored_count = 0usize;
    let mut skipped_count = 0usize;
    for &slot in unencoded_slots {
        skipped_count += 1;
        if let Some(cell) = desired.get_mut(slot as usize) {
            *cell = current.get(slot as usize).cloned().flatten();
            preserved[slot as usize] = true;
        }
    }
    for (slot, hex) in snapshot_slots {
        let Some(cell) = desired.get_mut(*slot as usize) else {
            skipped_count += 1;
            continue;
        };
        match decode(hex) {
            Some(stack) => {
                *cell = Some(stack);
                restored_count += 1;
            }
            None => {
                skipped_count += 1;
                if !preserved[*slot as usize] {
                    *cell = current.get(*slot as usize).cloned().flatten();
                    preserved[*slot as usize] = true;
                }
            }
        }
    }
    (desired, restored_count, skipped_count)
}

fn verify_apply_authority(has_perm: bool, may_act: bool) -> Result<(), &'static str> {
    if !has_perm {
        return Err("no-permission");
    }
    if !may_act {
        return Err("rank");
    }
    Ok(())
}

fn write_xp(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    level: i32,
    progress: f32,
) -> Result<(), String> {
    apply_xp_with(
        host,
        level,
        progress,
        |h, lvl| player.set_experience_levels(h, lvl),
        |h| player.xp_needed_for_next_level(h),
        |h, pts| player.set_experience_points(h, pts),
    )
}

fn apply_xp_with<C: ?Sized>(
    ctx: &mut C,
    level: i32,
    progress: f32,
    mut set_levels: impl FnMut(&mut C, i32) -> bool,
    mut xp_needed: impl FnMut(&C) -> Option<i32>,
    mut set_points: impl FnMut(&mut C, i32) -> bool,
) -> Result<(), String> {
    if !set_levels(ctx, level) {
        return Err("could not set XP level".into());
    }
    let needed = match xp_needed(ctx) {
        Some(n) => n,
        None if progress.is_finite() && progress > 0.0 => {
            return Err("could not read XP bar capacity".into());
        }
        None => 0,
    };
    let points = progress_points(progress, needed);
    if !set_points(ctx, points) {
        return Err("could not set XP progress".into());
    }
    Ok(())
}

fn write_slots(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    before: &[Option<ItemStack>],
    desired: &[Option<ItemStack>],
) -> Result<(), String> {
    host.transaction(|host, _| {
        for (slot, (old, new)) in before.iter().zip(desired).enumerate() {
            if old != new {
                player
                    .set_inventory_slot(host, slot as u32, new.clone())
                    .map_err(|e| format!("slot {slot}: {e:?}"))?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::State;
    use mod_api::testing::FakeHost;
    use mod_api::text::TextContent;
    use mod_api::{CommandInvocation, CommandSource, Compound, DimensionKey, PermissionLevel};

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        state::test_serial()
    }

    fn start(dir: &std::path::Path) -> impl Drop + use<> {
        let _ = mod_api::__private::initialize();
        state::set(Some(State::open(
            dir,
            None,
            Default::default(),
            Default::default(),
        )));
        mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World)
    }

    fn text_plain(text: &Text) -> String {
        let mut out = String::new();
        if let TextContent::Literal(s) = &text.content {
            out.push_str(s);
        }
        for child in &text.children {
            out.push_str(&text_plain(child));
        }
        out
    }

    #[test]
    fn nbt_hex_round_trip_preserves_components_enchantments_and_shulker_contents() {
        let mut enchants = Compound::new();
        enchants.insert("minecraft:sharpness".into(), Tag::Int(5));
        enchants.insert("minecraft:mending".into(), Tag::Int(1));

        let mut inner_item = Compound::new();
        inner_item.insert("id".into(), Tag::String("minecraft:diamond".into()));
        inner_item.insert("count".into(), Tag::Int(64));

        let mut container_entry = Compound::new();
        container_entry.insert("slot".into(), Tag::Int(0));
        container_entry.insert("item".into(), Tag::Compound(inner_item));

        let mut components = Compound::new();
        components.insert("minecraft:enchantments".into(), Tag::Compound(enchants));
        components.insert(
            "minecraft:custom_name".into(),
            Tag::String("\"Excalibur\"".into()),
        );
        components.insert(
            "minecraft:container".into(),
            Tag::List(vec![Tag::Compound(container_entry)]),
        );

        let mut root = Compound::new();
        root.insert("id".into(), Tag::String("minecraft:shulker_box".into()));
        root.insert("count".into(), Tag::Int(1));
        root.insert("components".into(), Tag::Compound(components));

        let bytes = nbt_codec::write_network(&Tag::Compound(root.clone())).unwrap();
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();

        let decoded_bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect::<Vec<u8>>();
        let decoded = nbt_codec::read_network(&decoded_bytes).unwrap();
        assert_eq!(decoded, Tag::Compound(root));
    }

    #[test]
    fn invrestore_command_registers_with_permission_node() {
        let mut commands = Vec::new();
        crate::command::usages(&mut commands);
        let invrestore_cmds: Vec<_> = commands
            .iter()
            .filter(|c| c.command.usage.starts_with("invrestore "))
            .collect();
        assert_eq!(invrestore_cmds.len(), 6);
        for cmd in invrestore_cmds {
            assert_eq!(cmd.node.name.as_str(), perm::INVRESTORE);
            assert_eq!(cmd.command.level, 3);
        }
    }

    #[test]
    fn restore_validates_rank_offline_and_index_bounds() {
        let _serial = serial();
        let dir = store::scratch("invrestore-validate");
        let mut host = FakeHost::new();
        let _phase = start(&dir);

        let target = 7u128;
        let snap = DeathSnapshot {
            id: 0,
            at: 1_765_850_000_000,
            uuid: store::uuid_string(target),
            name: "Alex".into(),
            dimension: "minecraft:overworld".into(),
            pos: [10.0, 64.0, -5.0],
            cause: Some("death.attack.lava".into()),
            xp_level: 25,
            xp_progress: 0.5,
            xp_total: 900,
            slots: vec![(0, "0a00".into())],
            unencoded_slots: Vec::new(),
            restored_by: None,
            restored_at: None,
            restores: Vec::new(),
        };
        let id = state::with(|s| s.deaths.record(target, snap).unwrap()).unwrap();
        assert_eq!(id, 1);

        let console_source = CommandSource::Console {
            permission: PermissionLevel::from_level(4),
        };
        let console = Actor::of(&host, &console_source);

        // Out-of-range index (#0 and #2 when only #1 exists) is refused cleanly.
        restore(&mut host, &console, target, "Alex", Some(0), false);
        assert_eq!(host.commands.feedback.len(), 1);
        assert!(text_plain(&host.commands.feedback[0]).contains("#0"));

        restore(&mut host, &console, target, "Alex", Some(2), false);
        assert_eq!(host.commands.feedback.len(), 2);
        assert!(text_plain(&host.commands.feedback[1]).contains("#2"));

        // Valid index (#1) for an offline player reports clearly that they must be online.
        restore(&mut host, &console, target, "Alex", Some(1), false);
        assert_eq!(host.commands.feedback.len(), 3);
        assert!(text_plain(&host.commands.feedback[2]).contains("must be online"));

        // Listing snapshots succeeds and shows #1 with coords and XP level.
        list(&mut host, &console, target, "Alex");
        assert_eq!(host.commands.feedback.len(), 5); // header + 1 row
        let row = text_plain(&host.commands.feedback[4]);
        assert!(row.contains("#1"));
        assert!(row.contains("overworld 10 64 -5"));
        assert!(row.contains("lvl 25"));

        // Staff-mode target is refused so a saved staff-mode inventory is never clobbered.
        let mode_file = dir
            .join("staffmode")
            .join(format!("{}.json", store::uuid_string(target)));
        store::write_json(&mode_file, &crate::staffmode::Saved::default()).unwrap();
        restore(&mut host, &console, target, "Alex", Some(1), false);
        assert!(text_plain(host.commands.feedback.last().unwrap()).contains("staff mode"));

        // Command dispatcher ignores unrelated commands cleanly.
        let other = CommandInvocation::new(
            vec!["unrelated".into()],
            Vec::new(),
            DimensionKey::OVERWORLD,
            [0.0, 64.0, 0.0],
        );
        assert!(!crate::command::run(&mut host, &console_source, &other));

        // Permission node is declared with default op level 3.
        assert!(
            perm::NODES
                .iter()
                .any(|&(name, lvl)| name == perm::INVRESTORE && lvl == 3)
        );

        state::set(None);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn make_snap(target: u128, at: i64, level: i32) -> DeathSnapshot {
        DeathSnapshot {
            id: 0,
            at,
            uuid: store::uuid_string(target),
            name: "Alex".into(),
            dimension: "minecraft:overworld".into(),
            pos: [10.0, 64.0, -5.0],
            cause: Some("death.attack.lava".into()),
            xp_level: level,
            xp_progress: 0.5,
            xp_total: 900,
            slots: vec![(0, "0a00".into())],
            unencoded_slots: Vec::new(),
            restored_by: None,
            restored_at: None,
            restores: Vec::new(),
        }
    }

    #[test]
    fn nbt_hex_round_trip_preserves_ledger_provenance_compound() {
        let mut provenance = Compound::new();
        provenance.insert("id".into(), Tag::Long(0x0123_4567_89ab_cdef));
        provenance.insert("origin".into(), Tag::String("loot:chest".into()));

        let mut root = Compound::new();
        root.insert("id".into(), Tag::String("minecraft:netherite_sword".into()));
        root.insert("count".into(), Tag::Int(1));
        root.insert("horizon:provenance".into(), Tag::Compound(provenance));

        let bytes = nbt_codec::write_network(&Tag::Compound(root.clone())).unwrap();
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let decoded_bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect::<Vec<u8>>();
        let decoded = nbt_codec::read_network(&decoded_bytes).unwrap();
        assert_eq!(decoded, Tag::Compound(root));
    }

    #[test]
    fn identity_stable_selection_survives_new_death_between_list_and_restore() {
        let _serial = serial();
        let dir = store::scratch("invrestore-stable-id");
        let mut host = FakeHost::new();
        let target = 11u128;
        let _phase = start(&dir);

        let id1 = state::with(|s| {
            s.deaths
                .record(target, make_snap(target, 1000, 10))
                .unwrap()
        })
        .unwrap();
        assert_eq!(id1, 1);

        let console_source = CommandSource::Console {
            permission: PermissionLevel::from_level(4),
        };
        let console = Actor::of(&host, &console_source);

        // Staff lists deaths and sees #1 (lvl 10).
        list(&mut host, &console, target, "Alex");
        assert!(text_plain(host.commands.feedback.last().unwrap()).contains("#1"));

        // Player dies again before staff submits `/invrestore Alex 1`.
        let id2 =
            state::with(|s| s.deaths.record(target, make_snap(target, 2000, 0)).unwrap()).unwrap();
        assert_eq!(id2, 2);

        // Resolving #1 still returns snapshot #1 (lvl 10), not #2 (lvl 0).
        let (resolved1, _) = state::with(|s| s.deaths.resolve(target, Some(id1)).unwrap()).unwrap();
        let resolved1 = resolved1.unwrap();
        assert_eq!(resolved1.id, id1);
        assert_eq!(resolved1.xp_level, 10);

        // Resolving without an explicit ID returns the latest (#2).
        let (latest, _) = state::with(|s| s.deaths.resolve(target, None).unwrap()).unwrap();
        let latest = latest.unwrap();
        assert_eq!(latest.id, id2);
        assert_eq!(latest.xp_level, 0);

        state::set(None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn plan_slots_preserves_existing_items_for_unencoded_and_undecodable_slots() {
        let mut current: Vec<Option<String>> = vec![None; SLOTS];
        current[0] = Some("existing_sword".into());
        current[1] = Some("existing_pick".into());
        current[2] = Some("existing_shovel".into());
        current[3] = Some("existing_torch".into());

        let snapshot_slots = vec![
            (0, "ok:restored_sword".to_owned()),
            (1, "bad:corrupt_nbt".to_owned()),
        ];
        let unencoded_slots = vec![2];

        let (desired, restored, skipped) =
            plan_slots(&current, &snapshot_slots, &unencoded_slots, |hex| {
                hex.strip_prefix("ok:").map(str::to_owned)
            });

        assert_eq!(restored, 1);
        assert_eq!(skipped, 2);
        // Slot 0 decoded cleanly -> replaced with restored item.
        assert_eq!(desired[0].as_deref(), Some("restored_sword"));
        // Slot 1 failed to decode -> existing item preserved instead of cleared.
        assert_eq!(desired[1].as_deref(), Some("existing_pick"));
        // Slot 2 failed to encode at capture -> existing item preserved instead of cleared.
        assert_eq!(desired[2].as_deref(), Some("existing_shovel"));
        // Slot 3 was genuinely empty at death -> cleared.
        assert_eq!(desired[3], None);
    }

    #[test]
    fn cross_region_apply_authority_and_purge_boundary_are_enforced() {
        // Permission revocation and rank protection recheck at apply time.
        assert_eq!(verify_apply_authority(false, true), Err("no-permission"));
        assert_eq!(verify_apply_authority(true, false), Err("rank"));
        assert_eq!(verify_apply_authority(true, true), Ok(()));

        let _serial = serial();
        let dir = store::scratch("invrestore-recheck");
        let mut host = FakeHost::new();
        let target = 21u128;
        let _phase = start(&dir);

        let id = state::with(|s| {
            s.deaths
                .record(target, make_snap(target, 1000, 15))
                .unwrap()
        })
        .unwrap();
        let (snap, purge_gen) =
            state::with(|s| s.deaths.resolve(target, Some(id)).unwrap()).unwrap();
        let snap = snap.unwrap();

        let console = Actor::of(
            &host,
            &CommandSource::Console {
                permission: PermissionLevel::from_level(4),
            },
        );
        let staff_a = 20u128;
        let actor_a = Actor {
            uuid: Some(staff_a),
            name: "Mod".into(),
            bypass: true,
        };

        // Queue a cross-region request for `target`, then run `/staff purge`.
        enqueue_pending(PendingRestore {
            actor: actor_a,
            target,
            name: "Alex".into(),
            snapshot_id: id,
            snapshot: snap.clone(),
            purge_gen,
            force: false,
            expires_at: 60,
        });
        assert_eq!(state::with(|s| s.invrestore_pending.len()), Some(1));

        // Clear external purge commands (`punishments`, `co`, `alts`) so `actions::purge` only
        // exercises staff-tools' own purge on `FakeHost`.
        state::with(|s| s.config.purge.commands.clear());
        crate::actions::purge(&mut host, &console, target, "Alex");
        assert_eq!(state::with(|s| s.invrestore_pending.len()), Some(0));
        // StaffA was notified via outbox that their queued restore was cancelled by purge.
        let purged_msgs: Vec<String> = state::with(|s| {
            s.outbox
                .iter()
                .filter(|q| q.to == staff_a)
                .map(|q| text_plain(&q.line))
                .collect()
        })
        .unwrap();
        assert_eq!(purged_msgs.len(), 1);
        assert!(purged_msgs[0].contains("purged"));

        // Even an already-claimed copy with the old `purge_gen` is rejected at `apply_restore`.
        let before_feedback = host.commands.feedback.len();
        apply_restore(
            &mut host, &console, target, "Alex", id, &snap, purge_gen, true, false,
        );
        assert!(host.commands.feedback.len() > before_feedback);
        assert!(
            text_plain(host.commands.feedback.last().unwrap()).contains("purged"),
            "expected purge boundary refusal, got: {}",
            text_plain(host.commands.feedback.last().unwrap())
        );

        state::set(None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn queue_replacement_notifies_superseded_requester() {
        let _serial = serial();
        let dir = store::scratch("invrestore-queue-replace");
        let mut host = FakeHost::new();
        let staff_a = 30u128;
        let target = 31u128;
        let _phase = start(&dir);

        let id = state::with(|s| {
            s.deaths
                .record(target, make_snap(target, 1000, 12))
                .unwrap()
        })
        .unwrap();
        let (snap, purge_gen) =
            state::with(|s| s.deaths.resolve(target, Some(id)).unwrap()).unwrap();
        let snap = snap.unwrap();

        let actor_a = Actor {
            uuid: Some(staff_a),
            name: "StaffA".into(),
            bypass: true,
        };
        let console = Actor::of(
            &host,
            &CommandSource::Console {
                permission: PermissionLevel::from_level(4),
            },
        );

        let replaced1 = enqueue_pending(PendingRestore {
            actor: actor_a,
            target,
            name: "Alex".into(),
            snapshot_id: id,
            snapshot: snap.clone(),
            purge_gen,
            force: false,
            expires_at: 60,
        });
        assert!(replaced1.is_empty());

        let replaced2 = enqueue_pending(PendingRestore {
            actor: console.clone(),
            target,
            name: "Alex".into(),
            snapshot_id: id,
            snapshot: snap,
            purge_gen,
            force: true,
            expires_at: 60,
        });
        assert_eq!(replaced2.len(), 1);
        notify_replaced(&mut host, &console, replaced2);

        let outbox_msgs: Vec<String> = state::with(|s| {
            s.outbox
                .iter()
                .filter(|q| q.to == staff_a)
                .map(|q| text_plain(&q.line))
                .collect()
        })
        .unwrap();
        assert_eq!(outbox_msgs.len(), 1);
        assert!(outbox_msgs[0].contains("replaced by console"));

        state::set(None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn already_restored_snapshot_is_refused_without_force_and_tagged_in_list() {
        let _serial = serial();
        let dir = store::scratch("invrestore-once");
        let mut host = FakeHost::new();
        let target = 41u128;
        let _phase = start(&dir);

        let id = state::with(|s| {
            s.deaths
                .record(target, make_snap(target, 1000, 20))
                .unwrap()
        })
        .unwrap();
        state::with(|s| {
            s.deaths
                .mark_restored(target, id, "Admin", 2000, false)
                .unwrap()
        });

        let console = Actor::of(
            &host,
            &CommandSource::Console {
                permission: PermissionLevel::from_level(4),
            },
        );

        list(&mut host, &console, target, "Alex");
        assert!(text_plain(host.commands.feedback.last().unwrap()).contains("[restored]"));

        // Without `force`, already-restored snapshot is refused before checking online state.
        restore(&mut host, &console, target, "Alex", Some(id), false);
        assert!(
            text_plain(host.commands.feedback.last().unwrap())
                .contains("already restored by Admin")
        );

        // With `force`, the already-restored check passes and reaches the online check.
        restore(&mut host, &console, target, "Alex", Some(id), true);
        assert!(text_plain(host.commands.feedback.last().unwrap()).contains("must be online"));

        state::set(None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xp_write_failure_is_detected_and_audit_log_failure_returns_err() {
        let mut ctx = ();
        // Level write failure, missing capacity with positive progress, and points write failure
        // must all return Err rather than silently reporting success.
        assert!(apply_xp_with(&mut ctx, 25, 0.5, |_, _| false, |_| Some(62), |_, _| true).is_err());
        assert!(apply_xp_with(&mut ctx, 25, 0.5, |_, _| true, |_| None, |_, _| true).is_err());
        assert!(apply_xp_with(&mut ctx, 25, 0.5, |_, _| true, |_| Some(62), |_, _| false).is_err());
        // Happy path succeeds with expected points (floor(0.5 * 62) = 31).
        let mut got_pts = -1;
        assert!(
            apply_xp_with(
                &mut ctx,
                25,
                0.5,
                |_, l| l == 25,
                |_| Some(62),
                |_, p| {
                    got_pts = p;
                    true
                }
            )
            .is_ok()
        );
        assert_eq!(got_pts, 31);

        let _serial = serial();
        let dir = store::scratch("invrestore-xp-audit");
        let host = FakeHost::new();
        let target = 51u128;
        let _phase = start(&dir);

        // Block `staff.log` by creating a directory at its path so `state::record` returns Err.
        std::fs::create_dir_all(dir.join("staff.log")).unwrap();
        let console = Actor::of(
            &host,
            &CommandSource::Console {
                permission: PermissionLevel::from_level(4),
            },
        );
        let audit_err = record(&console, "invrestore", Some((target, "Alex")), "#1");
        assert!(audit_err.is_err());

        state::set(None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
