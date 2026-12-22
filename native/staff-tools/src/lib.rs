//! Staff Tools, a native server mod for dedicated servers: vanish, invsee and endersee, reports,
//! last positions (ported from the SMP), freeze, staff chat, social spy, staff mode, one
//! `staff.log` and `/staff purge`.
//!
//! The hooks below hand the game's moments to the features: `command.rs` the commands,
//! `actions.rs` what they do, `invsee*.rs` the inventory menus, `modes.rs` and `staffmode.rs`
//! staff mode, `freeze.rs` the freeze's rules. A frozen player and a staff member in staff mode
//! can't touch the world: those hooks are the block "hands off" below.

// A method that only calls itself aborts the whole server (a stack overflow is no panic).
#![deny(unconditional_recursion)]

mod actions;
mod aim;
mod command;
mod config;
mod deaths;
mod decision;
mod freeze;
mod invrestore;
mod invsee;
mod invsee_glue;
mod lag;
mod lastpos;
mod log;
mod menu;
mod messages;
mod migrate;
mod modes;
mod nbt_codec;
mod observer;
mod perm;
mod player_activity;
use player_activity::Event as ActivityEvent;
mod reports;
mod save;
mod staffmode;
mod state;
mod store;
mod text;
mod vanish;
mod whispers;
mod xray;

use mod_api::{
    Flow, Hand, Hooks, HostSide, InteractionResult, LevelHost, LevelSide, ServerHost,
    ServerTickPhase, TriState,
};

use crate::lastpos::LastPosition;
use crate::state::{Actor, Queued, State, message, tell};

#[derive(Default)]
struct Mod;

const PLAYER: &str = "minecraft:player";

/// Saves what is unsaved and drops the state, waiting `save::CLOSE_WAIT` for the writer.
fn close() {
    state::with(|s| {
        if let Ok(vanish) = &mut s.vanish {
            vanish.retry();
        }
        if s.xray_dirty {
            s.save_xray();
        }
    });
    let Some(mut old) = state::replace(None) else {
        return;
    };
    save::close_all(&mut old.xray_saver, None::<&mut save::Saver<()>>);
}

fn cancel(canceled: bool) -> Flow {
    if canceled {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

/// Observers and frozen players have their hands off the world. The staff kit stays locked.
fn held(uuid: u128) -> bool {
    state::with(|s| {
        s.frozen(uuid)
            || s.in_mode.contains(&uuid)
            || s.restores.contains(&uuid)
            || s.observing(uuid)
    }) == Some(true)
}

/// Frozen, in staff mode, or vanished: never pick up dropped items or XP orbs.
fn no_pickup(uuid: u128) -> bool {
    state::with(|s| {
        s.frozen(uuid)
            || s.in_mode.contains(&uuid)
            || s.restores.contains(&uuid)
            || s.vanished(uuid)
    }) == Some(true)
}

/// Staff in staff mode, vanished staff, and (when configured) frozen players take no damage.
fn damage_protected(s: &State, uuid: u128) -> bool {
    s.in_mode.contains(&uuid)
        || s.vanished(uuid)
        || (s.config.freeze.invulnerable && s.frozen(uuid))
}

fn acting(host: &dyn ServerHost) -> Option<u128> {
    host.players().acting_player().map(|p| p.uuid())
}

fn online_player_uuid(host: &dyn ServerHost, name: &str) -> Option<u128> {
    host.players()
        .server_players()
        .into_iter()
        .find(|p| p.name(host).is_some_and(|n| n.eq_ignore_ascii_case(name)))
        .map(|p| p.uuid())
}

/// The SMP's `/pc`: social spy shows it to every spy but the sender, as typed. Who else hears it is the
/// SMP's to decide (and it may refuse it), so the spy copy doesn't depend on that.
fn spy_on_proximity(s: &mut State, from: u128, name: &str, text: &str) {
    let line = s
        .messages
        .text("spy-proximity-format", &[("from", name), ("message", text)]);
    let spies: Vec<u128> = s
        .toggles
        .socialspy
        .iter()
        .filter_map(|k| store::parse_uuid(k))
        .filter(|&u| u != from)
        .filter(|&u| s.entities.values().any(|&on| on == u))
        .collect();
    s.outbox.extend(spies.into_iter().map(|u| Queued {
        to: u,
        node: Some(perm::SOCIALSPY),
        skip: None,
        line: line.clone(),
    }));
}

fn acting_held(host: &dyn ServerHost) -> Flow {
    cancel(acting(host).is_some_and(held))
}

fn read_config(host: &dyn ServerHost, name: &str) -> Option<String> {
    let path = mod_api::ConfigPath::new(&format!("staff_tools/{name}")).ok()?;
    let bytes = host.config_files().read(&path).ok()?;
    String::from_utf8(bytes)
        .map_err(|e| eprintln!("[staff-tools] config/staff_tools/{name}: {e}"))
        .ok()
}

fn load(host: &dyn ServerHost) -> State {
    fn parsed<T: Default>(name: &str, result: Result<T, String>) -> T {
        result.unwrap_or_else(|e| {
            eprintln!("[staff-tools] config/staff_tools/{name}: {e}; using the defaults");
            T::default()
        })
    }
    let config = read_config(host, "staff_tools.toml").map_or_else(Default::default, |text| {
        parsed(
            "staff_tools.toml",
            toml::from_str(&text).map_err(|e| e.to_string()),
        )
    });
    let messages = read_config(host, "messages.toml").map_or_else(Default::default, |text| {
        parsed("messages.toml", messages::Messages::parse(&text))
    });
    let dir = host
        .instance_dir()
        .join("horizon-mod-data")
        .join("staff_tools");
    State::open(&dir, host.world_dir().as_deref(), config, messages)
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_command_argument(
            "chunk_filter",
            mod_api::ChoiceArgument::new([
                "all", "items", "xp", "mobs", "passive", "hostile", "vehicles", "blocks", "hoppers",
            ]),
        );
    }

    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        perm::declare(event.nodes);
    }

    fn register_commands(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        command::help_usages(event.commands);
    }

    fn register_node_commands(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        command::usages(event.commands);
    }

    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> Flow {
        cancel(command::run(host, event.source, event.command))
    }

    /// Track player underground mining for the live Buried-Vein Wald CUSUM detector.
    fn block_changed_by(
        &self,
        level: &dyn LevelHost,
        event: &mut mod_api::BlockChangedByEvent<'_>,
    ) {
        let uuid = match event.cause {
            mod_api::BlockChangeCause::Player { uuid } => *uuid,
            _ => return,
        };
        let Some(dim) = crate::xray::Dimension::from_id(event.dimension.key().id()) else {
            return;
        };
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        let Some(cfg) = state::with(|s| s.config.xray.clone()) else {
            return;
        };
        if !cfg.enabled || (!cfg.aim_enabled && !cfg.decisions_enabled && pos[1] > dim.y_max()) {
            return;
        }
        let (Some(old_id), Some(new_id)) =
            (level.state_block(event.old), level.state_block(event.new))
        else {
            return;
        };
        if old_id == new_id {
            return;
        }
        if cfg.aim_enabled || cfg.decisions_enabled {
            aim::changed(level, uuid, dim, pos, old_id, new_id, &cfg);
        }
        if pos[1] > dim.y_max() {
            return;
        }
        // Player placed a target ore (Silk Touch / build) -> ignore it for future scoring.
        if crate::xray::is_target_ore(dim, new_id) {
            state::with(|s| {
                s.xray.mark_target_placed(dim, pos);
                s.xray_dirty = true;
            });
            return;
        }
        if !crate::xray::is_air(new_id) {
            return;
        }
        // Fast local block reader using LevelHost (no State lock held while inspecting chunks).
        let mut local_cache: std::collections::HashMap<mod_api::BlockState, String> =
            std::collections::HashMap::new();
        let mut read_block = |p: [i32; 3]| -> Option<String> {
            let st = level.block_state(p)?;
            if let Some(id) = local_cache.get(&st) {
                return Some(id.clone());
            }
            let full = level.state_string(st)?;
            let id = crate::xray::block_id(&full).to_owned();
            local_cache.insert(st, id.clone());
            Some(id)
        };
        if crate::xray::is_target_ore(dim, old_id) {
            let vein = crate::xray::flood_vein(dim, pos, &mut read_block);
            state::with(|s| {
                s.xray.direct_target_break(dim, &vein);
                s.xray_dirty = true;
            });
            return;
        }
        if crate::xray::is_underground_rock(dim, old_id) {
            let thresholds = crate::xray::Thresholds {
                alert_threshold: cfg.alert_threshold,
                repeat_step: cfg.repeat_step,
                cooldown_ms: cfg.cooldown_seconds.saturating_mul(1000),
            };
            let veins = crate::xray::discover_adjacent_veins(dim, pos, &mut read_block);
            let sealed_faces = cfg.buried_review_enabled.then(|| {
                crate::xray::pattern::sealed_faces(pos, |p| {
                    level
                        .block_state(p)
                        .and_then(|state| level.state_block(state))
                        .is_none_or(crate::xray::is_solid_opaque_terrain)
                })
            });
            let rock = crate::xray::RockBreak {
                position: pos,
                at: crate::store::now_ms(),
                veins: &veins,
                sealed_faces,
            };
            state::with(|s| {
                let alert = s.xray.rock_break(uuid, dim, rock, thresholds);
                if let Some(name) = s.online_names.get(&uuid).cloned() {
                    s.xray.set_name(uuid, &name);
                }
                if let Some(alert) = alert {
                    s.xray_alerts.push(alert);
                    s.save_xray();
                } else {
                    s.xray_dirty = true;
                }
            });
        }
    }

    fn server_started(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerStartedEvent) {
        state::set(event.dedicated.then(|| load(host)));
    }

    fn world_lifecycle(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::WorldLifecycleEvent<'_>,
    ) {
        if matches!(
            event.phase,
            mod_api::WorldPhase::WorldCloseFinal | mod_api::WorldPhase::WorldCloseFailed
        ) {
            close();
        }
    }

    fn level_tick_post(&self, host: HostSide<'_>, event: &mut mod_api::LevelTickPostEvent) {
        let HostSide::Server(host) = host else {
            return;
        };
        let level = event.level;
        lag::on_level_tick_post(host, level);
        invrestore::tick_region(host);
        command::open_menus_in_level(host, level);
        invsee_glue::level_ticked(host, level);
        // Drain restock_due for staff members local to this region and level.
        let restock_candidates =
            state::with(|s| std::mem::take(&mut s.restock_due)).unwrap_or_default();
        if !restock_candidates.is_empty() {
            let mut keep = Vec::new();
            for uuid in restock_candidates {
                if let Some(player) = host.player(uuid)
                    && state::is_local_player(host, player)
                    && player.level(host) == Some(level)
                {
                    if state::with(|s| s.in_mode.contains(&uuid)) == Some(true) {
                        modes::restock(host, uuid);
                    }
                } else {
                    keep.push(uuid);
                }
            }
            if !keep.is_empty() {
                state::with(|s| s.restock_due.extend(keep));
            }
        }
        let protected = state::with(|s| s.vanish.as_ref().map(|v| v.protected_players()).ok())
            .flatten()
            .unwrap_or_default();
        for uuid in protected {
            let Some(player) = host.player(uuid) else {
                continue;
            };
            if state::is_local_player(host, player) && player.level(host) == Some(level) {
                observer::settle_fall(host, player);
            }
        }
        // Per-second region-local housekeeping: lost-power flight/mode cleanup, staff-mode
        // restore retries, and vanish fire/air protection run in each player's owning region.
        let Some((epoch, second_seeded, pending_uuids, sample_tick)) = state::with(|s| {
            let pending = if s.second_seeded {
                s.second_pending.iter().copied().collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let sample = s.ticks > 0
                && s.config.xray.enabled
                && (s.config.xray.aim_enabled || s.config.xray.decisions_enabled)
                && s.ticks.is_multiple_of(aim::geometry::INTERVAL);
            (
                s.second_epoch,
                s.second_seeded,
                pending,
                sample.then_some(s.ticks),
            )
        }) else {
            return;
        };
        if second_seeded && pending_uuids.is_empty() && sample_tick.is_none() {
            return;
        }
        let local_players: Vec<mod_api::PlayerRef> = if second_seeded && sample_tick.is_none() {
            pending_uuids
                .into_iter()
                .filter_map(|uuid| host.player(uuid))
                .filter(|&p| state::is_local_player(host, p) && p.level(host) == Some(level))
                .collect()
        } else {
            host.players()
                .server_players()
                .into_iter()
                .filter(|&p| state::is_local_player(host, p) && p.level(host) == Some(level))
                .collect()
        };
        for player in local_players {
            if let Some(tick) = sample_tick {
                aim::sample(host, player, tick);
            }
            let uuid = player.uuid();
            let todo = state::with(|s| {
                s.second_pending.remove(&uuid);
                if s.player_second.get(&uuid) == Some(&epoch) {
                    return None;
                }
                s.player_second.insert(uuid, epoch);
                Some(s.restores.contains(&uuid))
            })
            .flatten();
            let Some(needs_restore) = todo else {
                continue;
            };
            actions::drop_lost_powers(host, uuid);
            player_activity::sample(host, player, epoch);
            if needs_restore {
                modes::restore(host, uuid);
            }
            if state::with(|s| s.vanished(uuid)) == Some(true) {
                observer::maintain(host, player);
                let entity = player.entity();
                if entity.fire_ticks(host).is_some_and(|t| t > 0) {
                    entity.clear_fire(host);
                }
                if let (Some(air), Some(max)) =
                    (entity.air_supply(host), entity.max_air_supply(host))
                    && air < max
                {
                    entity.set_air_supply(host, max);
                }
            }
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        let Some((ticks, second, lines, xray_alerts)) = state::with(|s| {
            s.ticks += 1;
            let second = s.ticks % 20 == 0;
            if second {
                s.second_epoch = s.second_epoch.wrapping_add(1);
                if let Ok(vanish) = &mut s.vanish {
                    vanish.retry();
                }
                // A save waiting for a thread that didn't start.
                s.xray_saver.revive();
            }
            if s.ticks % 600 == 0 && s.xray_dirty {
                s.save_xray();
            }
            (
                s.ticks,
                second,
                std::mem::take(&mut s.outbox),
                std::mem::take(&mut s.xray_alerts),
            )
        }) else {
            return;
        };
        for alert in xray_alerts {
            let name = state::name_of(host, alert.player);
            let rpb = if alert.buried_veins > 0 {
                format!(
                    "{:.1}",
                    alert.rock_broken as f64 / alert.buried_veins as f64
                )
            } else {
                "-".into()
            };
            let [x, y, z] = alert.position;
            let detail = format!(
                "{} CUSUM {:.1} (peak {:.1}), {} buried veins, {} blk/vein at {} {} {}",
                alert.dimension.short(),
                alert.cusum,
                alert.max_cusum,
                alert.buried_veins,
                rpb,
                x,
                y,
                z
            );
            state::with(|s| {
                s.xray.set_name(alert.player, &name);
                let _ = s.log.append(&crate::log::Entry {
                    time: store::now_ms(),
                    by: String::new(),
                    by_name: "xray".into(),
                    action: "xray-alert".into(),
                    target: store::uuid_string(alert.player),
                    target_name: name.clone(),
                    detail: detail.clone(),
                });
            });
            for staff_uuid in perm::holders(host, perm::XRAY) {
                if staff_uuid == alert.player {
                    continue;
                }
                let same_dim = host
                    .player(staff_uuid)
                    .and_then(|p| p.dimension(host))
                    .is_some_and(|d| d.to_string() == alert.dimension.id());
                let line = command::xray_alert_text(&name, &alert, &rpb, same_dim);
                tell(host, staff_uuid, line);
            }
        }
        for q in lines {
            let theirs = q
                .skip
                .is_some_and(|name| name.eq_ignore_ascii_case(&state::name_of(host, q.to)));
            if !theirs && q.node.is_none_or(|node| perm::has(host, q.to, node)) {
                tell(host, q.to, q.line);
            }
        }
        // Fallback for restocks local to the global host (single-threaded servers) and prune offline.
        let restock_candidates =
            state::with(|s| std::mem::take(&mut s.restock_due)).unwrap_or_default();
        if !restock_candidates.is_empty() {
            let mut keep = Vec::new();
            for uuid in restock_candidates {
                match host.player(uuid) {
                    None => {}
                    Some(p) if state::is_local_player(host, p) => {
                        if state::with(|s| s.in_mode.contains(&uuid)) == Some(true) {
                            modes::restock(host, uuid);
                        }
                    }
                    Some(_) => keep.push(uuid),
                }
            }
            if !keep.is_empty() {
                state::with(|s| s.restock_due.extend(keep));
            }
        }
        command::open_menus(host);
        actions::pull_back(host);
        invsee_glue::tick(host, second);
        lag::tick(host, ticks);
        if !second {
            return;
        }
        if ticks.is_multiple_of(1200) {
            player_activity::flush();
        }
        invrestore::expire_pending(host);
        // Single-threaded fallback for restores local to the global host (far players stay queued
        // for their owning region's `level_tick_post`), plus prune offline restores.
        let restores =
            state::with(|s| s.restores.iter().copied().collect::<Vec<_>>()).unwrap_or_default();
        for uuid in restores {
            match host.player(uuid) {
                None => {
                    state::with(|s| s.restores.remove(&uuid));
                }
                Some(p) if state::is_local_player(host, p) => modes::restore(host, uuid),
                Some(_) => {}
            }
        }
        // Action-bar reminders forward across regions via the shared roster.
        // For players local to the global host (single-threaded servers / tests without
        // `level_tick_post`), also run the per-second housekeeping once per epoch.
        let epoch = state::with(|s| {
            s.second_seeded = true;
            s.second_pending.clear();
            s.second_epoch
        })
        .unwrap_or(0);
        let online: Vec<u128> = host
            .players()
            .server_players()
            .iter()
            .map(|p| p.uuid())
            .collect();
        let mut far_pending = Vec::new();
        for uuid in online {
            if let Some(player) = host.player(uuid) {
                if state::is_local_player(host, player) {
                    let due = state::with(|s| s.player_second.insert(uuid, epoch) != Some(epoch));
                    if due == Some(true) {
                        actions::drop_lost_powers(host, uuid);
                        if state::with(|s| s.vanished(uuid)) == Some(true) {
                            observer::maintain(host, player);
                            let entity = player.entity();
                            if entity.fire_ticks(host).is_some_and(|t| t > 0) {
                                entity.clear_fire(host);
                            }
                            if let (Some(air), Some(max)) =
                                (entity.air_supply(host), entity.max_air_supply(host))
                                && air < max
                            {
                                entity.set_air_supply(host, max);
                            }
                        }
                        player_activity::sample(host, player, epoch);
                    }
                } else {
                    far_pending.push(uuid);
                }
                observer::show_hint(host, player);
            }
        }
        if !far_pending.is_empty() {
            state::with(|s| s.second_pending.extend(far_pending));
        }
    }

    fn player_game_mode_cause(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerGameModeCauseEvent<'_>,
    ) {
        if matches!(event.cause, "command" | "switcher") {
            observer::manual_change(host, event.player);
        }
    }

    fn player_spawn_location(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerSpawnLocationEvent<'_>,
    ) {
        // Restore visibility before the join announcement and first Tab packet.
        if state::with(|s| s.vanished(event.player)) == Some(true)
            && let Some(player) = host.player(event.player)
        {
            player.hide_node(host, Some(&perm::node(perm::VANISH_SEE)));
        }
    }

    fn player_logged_in(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        let (uuid, name) = (event.player, event.name);
        let Some(player) = host.player(uuid) else {
            return;
        };
        let entity = player.entity().id() as i32;
        let Some((vanished, frozen)) = state::with(|s| {
            s.aim.forget(uuid);
            s.entities.retain(|_, u| *u != uuid);
            s.activity.remove(&uuid);
            s.entities.insert(entity, uuid);
            s.online_names.insert(uuid, name.to_owned());
            s.reset_observer(uuid);
            if s.vanished(uuid) {
                s.returning_on_join.insert(uuid);
            }
            s.xray.set_name(uuid, name);
            (s.vanished(uuid), s.frozen(uuid))
        }) else {
            return;
        };
        if vanished {
            actions::apply_vanish(host, uuid, true);
        }
        observer::confirm(host, uuid);
        actions::drop_lost_powers(host, uuid);
        observer::leave_spectator(host, uuid);
        modes::restore(host, uuid);
        if vanished && state::with(|s| s.vanished(uuid)) == Some(true) {
            observer::maintain(host, player);
            observer::show_hint(host, player);
        }
        if frozen {
            actions::hold(host, uuid);
            tell(host, uuid, message("frozen-you", &[]));
            state::notify(
                host,
                perm::FREEZE,
                Some(uuid),
                "frozen-joined",
                &[("player", name)],
            );
        }
        let day = state::with(|s| s.reports.last_day(store::now_ms())).unwrap_or(0);
        if day > 0 && perm::has(host, uuid, perm::REPORTS) {
            let line = message("reports-day", &[("count", &day.to_string())]);
            tell(host, uuid, line);
        }
    }

    /// Before they are gone: where they stood, and staff mode ends so their own inventory is
    /// the one saved.
    fn player_leaving(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLeavingEvent<'_>,
    ) {
        let (uuid, name) = (event.player, event.name);
        invsee_glue::left(host, uuid);
        if state::with(|s| s.in_mode.contains(&uuid)) == Some(true) {
            let actor = Actor::player(host, uuid);
            modes::leave(host, &actor, uuid, false, true);
        }
        let position = host.player(uuid).and_then(|p| {
            let [x, y, z] = p.entity().position(host)?;
            Some(LastPosition {
                name: name.to_owned(),
                dimension: p.dimension(host)?.to_string(),
                x,
                y,
                z,
                at: store::now_ms(),
            })
        });
        let frozen = state::with(|s| {
            if let (Ok(last), Some(position)) = (&mut s.last, position)
                && let Err(e) = last.left(uuid, position)
            {
                eprintln!("[staff-tools] {e}");
            }
            if s.xray_dirty {
                s.save_xray();
            }
            s.frozen(uuid)
        });
        if frozen == Some(true) {
            let args = [("player", name)];
            state::notify(host, perm::FREEZE, Some(uuid), "frozen-left", &args);
        }
    }

    fn player_logged_out(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedOutEvent<'_>,
    ) {
        let uuid = event.player;
        state::with(|s| {
            if let Ok(vanish) = &mut s.vanish {
                vanish.retry();
            }
            s.aim.forget(uuid);
            s.entities.retain(|_, u| *u != uuid);
            s.activity.remove(&uuid);
            s.online_names.remove(&uuid);
            s.in_mode.remove(&uuid);
            s.reset_observer(uuid);
            s.before_kit.remove(&uuid);
            s.second_pending.remove(&uuid);
            s.teleport_visits.remove(&uuid);
            for visits in s.teleport_visits.values_mut() {
                visits.remove(&uuid);
            }
            s.restores.remove(&uuid);
            s.restock_due.remove(&uuid);
            s.player_second.remove(&uuid);
            s.kit_used.remove(&uuid);
            s.menus.remove(&uuid);
            s.anchors.remove(&uuid);
        });
    }

    fn player_died(&self, host: &mut dyn ServerHost, event: &mut mod_api::PlayerDiedEvent<'_>) {
        state::with(|s| s.aim.forget(event.player));
        invrestore::capture_death(host, event.player, event.cause);
    }

    fn player_respawned(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerRespawnedEvent<'_>,
    ) {
        let uuid = event.player;
        if let Some(player) = host.player(uuid) {
            let entity = player.entity().id() as i32;
            state::with(|s| {
                s.aim.forget(uuid);
                s.entities.retain(|_, u| *u != uuid);
                s.activity.remove(&uuid);
                s.entities.insert(entity, uuid);
            });
        }
        let Some((in_mode, vanished)) =
            state::with(|s| (s.in_mode.contains(&uuid), s.vanished(uuid)))
        else {
            return;
        };
        if in_mode {
            modes::restock(host, uuid);
            modes::set_powers(host, uuid, true);
        }
        if vanished {
            actions::apply_vanish(host, uuid, true);
            if let Some(player) = host.player(uuid) {
                observer::maintain(host, player);
                observer::show_hint(host, player);
            }
        }
        // A frozen player who died is held where they respawned.
        actions::anchor(host, uuid);
    }

    fn player_input(&self, host: &mut dyn ServerHost, event: &mut mod_api::PlayerInputEvent<'_>) {
        player_activity::record(host, event.player, ActivityEvent::Input(event.flags));
    }

    /// A frozen player's commands, and social spy. Early, so no mod acts on a command a freeze
    /// refuses; social spy therefore shows what was typed, even if a later mod refuses it.
    #[listener(priority = 1000)]
    fn player_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerCommandEvent<'_>,
    ) -> Flow {
        let (uuid, name, line) = (event.player, event.name, event.command);
        player_activity::record(host, uuid, ActivityEvent::Social);
        let whisper = actions::private_message(line);
        let (anyone_vanished, log_whispers) = state::with(|s| {
            (
                s.vanish.as_ref().is_ok_and(|v| !v.is_empty()),
                s.config.socialspy.log_whispers,
            )
        })
        .unwrap_or((false, false));
        let recipient_uuid = if anyone_vanished || log_whispers {
            whisper.and_then(|(to, _)| online_player_uuid(host, to))
        } else {
            None
        };
        // A private message to a vanished player is answered as if nobody had that name.
        if anyone_vanished
            && let Some(target) = recipient_uuid
            && target != uuid
            && state::with(|s| s.vanished(target)) == Some(true)
            && !perm::has(host, uuid, perm::VANISH_SEE)
        {
            let none = mod_api::Text::translate("argument.entity.notfound.player", Vec::new());
            event.replies.push(none);
            return Flow::Cancel;
        }
        let proximity = actions::proximity_message(line);
        let refused = state::with(|s| {
            if s.frozen(uuid) && !freeze::command_allowed(line, &s.config.freeze.allowed_commands) {
                return Some(s.messages.text("frozen-command", &[]));
            }
            if let Some((to, text)) = whisper {
                let spy = s.messages.text(
                    "spy-format",
                    &[("from", name), ("to", to), ("message", text)],
                );
                // Not to who sent it. Sent at the tick's end: nobody can be told here.
                let spies: Vec<u128> = s
                    .toggles
                    .socialspy
                    .iter()
                    .filter_map(|k| store::parse_uuid(k))
                    .filter(|&u| u != uuid && s.entities.values().any(|&on| on == u))
                    .collect();
                let recipient = to.to_owned();
                s.outbox.extend(spies.into_iter().map(|u| Queued {
                    to: u,
                    node: Some(perm::SOCIALSPY),
                    skip: Some(recipient.clone()),
                    line: spy.clone(),
                }));
                if s.config.socialspy.log_whispers {
                    let now = store::now_ms();
                    let entry = whispers::Entry {
                        time: now,
                        utc: store::utc_iso(now),
                        from: store::uuid_string(uuid),
                        from_name: name.to_owned(),
                        to: recipient,
                        to_uuid: recipient_uuid.map(store::uuid_string),
                        message: text.to_owned(),
                    };
                    if let Err(e) = s.whispers.append(&entry) {
                        eprintln!("[staff-tools] whispers.log: {e}");
                    }
                }
            }
            if let Some(text) = &proximity {
                spy_on_proximity(s, uuid, name, text);
            }
            None
        })
        .flatten();
        match refused {
            Some(line) => {
                event.replies.push(line);
                Flow::Cancel
            }
            None => Flow::Continue,
        }
    }

    /// A vanished player's chat line reaches only the staff who see them. Everyone else gets it
    /// as an unsigned line: a client that doesn't know the sender rejects a signed one as a
    /// chat validation error.
    fn chat_recipient(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ChatRecipientEvent<'_>,
    ) -> Flow {
        let (sender, recipient) = (event.sender, event.recipient);
        if sender == recipient || state::with(|s| s.vanished(sender)) != Some(true) {
            return Flow::Continue;
        }
        if perm::has(host, recipient, perm::VANISH_SEE) {
            return Flow::Continue;
        }
        let line = mod_api::Text::literal(format!("<{}> {}", event.sender_name, event.message));
        state::with(|s| {
            s.outbox.push(Queued {
                to: recipient,
                node: None,
                skip: None,
                line,
            });
        });
        Flow::Cancel
    }

    /// The server list doesn't count or name vanished players.
    fn server_list_ping(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ServerListPingEvent<'_>,
    ) -> Flow {
        let any_vanished = state::with(|s| s.vanish.as_ref().is_ok_and(|v| !v.is_empty()));
        if any_vanished != Some(true) {
            return Flow::Continue;
        }
        let online: Vec<u128> = host
            .players()
            .server_players()
            .iter()
            .map(|p| p.uuid())
            .collect();
        let hidden: Vec<u128> =
            state::with(|s| online.into_iter().filter(|u| s.vanished(*u)).collect())
                .unwrap_or_default();
        if !hidden.is_empty() {
            let count = i32::try_from(hidden.len()).unwrap_or(i32::MAX);
            event.online = event.online.saturating_sub(count).max(0);
            event.sample.retain(|(_, u)| !hidden.contains(u));
        }
        Flow::Continue
    }

    /// Staff chat left on: the line goes to the staff and nowhere else. Early, before chat
    /// filters and relays hear it.
    #[listener(priority = 1000)]
    fn server_chat(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ServerChatEvent<'_>,
    ) -> Flow {
        let uuid = event.player;
        player_activity::record(host, uuid, ActivityEvent::Social);
        let on = state::with(|s| s.toggles.staffchat.contains(&store::uuid_string(uuid)));
        if on != Some(true) {
            return Flow::Continue;
        }
        // A line meant for the staff never turns public because the permission went.
        if !perm::has(host, uuid, perm::CHAT) {
            state::with(|s| {
                s.toggles.staffchat.remove(&store::uuid_string(uuid));
                s.save_toggles();
            });
            event.replies.push(message("chat-lost", &[]));
            return Flow::Cancel;
        }
        let line = message(
            "chat-format",
            &[("player", event.username), ("message", event.raw_text)],
        );
        println!(
            "[staff-tools] {}",
            state::plain(
                "chat-format",
                &[("player", event.username), ("message", event.raw_text)]
            )
        );
        let staff = perm::holders(host, perm::CHAT);
        state::with(|s| {
            s.outbox.extend(staff.into_iter().map(|u| Queued {
                to: u,
                node: Some(perm::CHAT),
                skip: None,
                line: line.clone(),
            }));
        });
        Flow::Cancel
    }

    // ---- hands off ----

    /// A frozen player stays where they are.
    fn player_move(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerMoveEvent,
    ) -> Flow {
        cancel(
            freeze::blocks_move(event.from, event.to)
                && state::with(|s| s.frozen(event.player)) == Some(true),
        )
    }

    /// A teleport that isn't a staff command (an ender pearl thrown before the freeze, a portal
    /// or gateway they stood in, a spectator's jump) doesn't free a frozen player: they are put
    /// back. A staff member's `/tp` moves where they are held.
    fn player_teleport_cause(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerTeleportCauseEvent<'_>,
    ) {
        let uuid = event.player;
        state::with(|s| {
            s.aim.forget(uuid);
            if !s.frozen(uuid) {
                return;
            }
            if event.cause == "command" {
                s.anchors
                    .insert(uuid, (event.dimension.to_owned(), event.to));
            } else {
                s.pull_back.push(uuid);
            }
        });
    }

    fn player_teleport_end_gateway(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerTeleportEndGatewayEvent<'_>,
    ) -> Flow {
        cancel(state::with(|s| s.frozen(event.player)) == Some(true))
    }

    /// Chorus fruit eaten while frozen.
    fn item_consumption_teleport(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::ItemConsumptionTeleportEvent<'_>,
    ) -> Flow {
        cancel(acting(host).is_some_and(|u| state::with(|s| s.frozen(u)) == Some(true)))
    }

    fn player_toggle_flight(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerToggleFlightEvent<'_>,
    ) -> Flow {
        cancel(state::with(|s| s.frozen(event.player)) == Some(true))
    }

    fn break_block(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::BreakBlockEvent<'_>,
    ) -> Flow {
        if let Some(uuid) = acting(host) {
            player_activity::record(host, uuid, ActivityEvent::Action(player_activity::BREAK));
        }
        acting_held(host)
    }

    fn left_click_block(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::LeftClickBlockEvent,
    ) -> Flow {
        acting_held(host)
    }

    fn right_click_block(
        &self,
        host: HostSide,
        event: &mut mod_api::RightClickBlockEvent<'_>,
    ) -> Flow {
        let HostSide::Server(host) = host else {
            return Flow::Continue;
        };
        let uuid = event.click.player;
        player_activity::record(host, uuid, ActivityEvent::Action(player_activity::USE));
        let Some((frozen, in_mode, vanished)) = state::with(|s| {
            let hands_off = s.frozen(uuid) || s.restores.contains(&uuid);
            (hands_off, s.in_mode.contains(&uuid), s.vanished(uuid))
        }) else {
            return Flow::Continue;
        };
        if !(frozen || in_mode || vanished) {
            return Flow::Continue;
        }
        if in_mode && let Some(tool) = event.click.stack.and_then(modes::tool_of) {
            modes::use_tool(host, uuid, tool, None);
            *event.cancellation_result = InteractionResult::Fail;
            return Flow::Cancel;
        }
        // A frozen player's hands are off the world. Staff in staff mode or vanish look into
        // a container without opening it: its lid and sound would tell everyone.
        let looks =
            !frozen && modes::peek(host, uuid, event.click.pos, event.click.hand == Hand::Main);
        if frozen || looks || state::with(|s| s.observing(uuid)) == Some(true) {
            *event.cancellation_result = InteractionResult::Fail;
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn use_item_on_block(
        &self,
        host: HostSide,
        event: &mut mod_api::UseItemOnBlockEvent<'_>,
    ) -> Flow {
        if !matches!(host, HostSide::Server(_)) || !held(event.click.player) {
            return Flow::Continue;
        }
        *event.cancellation_result = InteractionResult::Fail;
        Flow::Cancel
    }

    fn right_click_item(
        &self,
        host: HostSide,
        event: &mut mod_api::RightClickItemEvent<'_>,
    ) -> Flow {
        let HostSide::Server(host) = host else {
            return Flow::Continue;
        };
        let uuid = event.click.player;
        player_activity::record(host, uuid, ActivityEvent::Action(player_activity::USE));
        if !held(uuid) {
            return Flow::Continue;
        }
        if state::with(|s| s.in_mode.contains(&uuid)) == Some(true)
            && let Some(tool) = modes::tool_of(event.click.stack)
        {
            modes::use_tool(host, uuid, tool, None);
        }
        *event.cancellation_result = InteractionResult::Fail;
        Flow::Cancel
    }

    fn entity_interact(
        &self,
        host: HostSide,
        event: &mut mod_api::EntityInteractEvent<'_>,
    ) -> Option<InteractionResult> {
        let HostSide::Server(host) = host else {
            return None;
        };
        let uuid = acting(host)?;
        player_activity::record(host, uuid, ActivityEvent::Action(player_activity::USE));
        if !held(uuid) {
            return None;
        }
        if state::with(|s| s.in_mode.contains(&uuid)) == Some(true)
            && event.hand == Hand::Main
            && let Some(tool) = event.stack.and_then(modes::tool_of)
        {
            let target = (event.kind == PLAYER)
                .then(|| {
                    host.players()
                        .server_players()
                        .iter()
                        .find(|p| p.entity().id() as i32 == event.entity)
                        .map(|p| p.uuid())
                })
                .flatten();
            modes::use_tool(host, uuid, tool, target);
        }
        Some(InteractionResult::Fail)
    }

    /// A click on a point of an entity (an armor stand's slots). A player is left to
    /// `entity_interact`, which knows the hand.
    fn entity_interact_specific(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityInteractSpecificEvent<'_>,
    ) -> Flow {
        cancel(event.kind != PLAYER && acting(host).is_some_and(held))
    }

    fn attack_entity(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::AttackEntityEvent<'_>,
    ) -> Flow {
        if let Some(uuid) = acting(host) {
            player_activity::record(host, uuid, ActivityEvent::Action(player_activity::ATTACK));
        }
        acting_held(host)
    }

    fn armor_stand_manipulate(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::ArmorStandManipulateEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn bucket_empty(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::BucketEmptyEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn fill_bucket(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::FillBucketEvent<'_>,
    ) -> Flow {
        acting_held(host)
    }

    fn player_edit_book(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerEditBookEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    /// Nothing moves in their inventory or a container's. A mod's menu (`/invsee`) isn't asked.
    fn container_click(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ContainerClickEvent<'_>,
    ) -> Flow {
        player_activity::record(
            host,
            event.player,
            ActivityEvent::Action(player_activity::INVENTORY),
        );
        cancel(held(event.player))
    }

    fn creative_slot(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::CreativeSlotEvent<'_>,
    ) -> Flow {
        let (locked, staff) = state::with(|s| {
            let locked = s.frozen(event.player) || s.restores.contains(&event.player);
            (locked, s.in_mode.contains(&event.player))
        })
        .unwrap_or_default();
        cancel(locked || staff && !modes::clears_non_kit_item(host, event))
    }

    fn player_swap_hands(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerSwapHandsEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn player_pick_item(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerPickItemEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn inventory_block_start(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::InventoryBlockStartEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn item_picked_up(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::ItemPickedUpEvent<'_>,
    ) {
        if no_pickup(event.player) {
            *event.can_pickup = TriState::False;
        }
    }

    /// Frozen, staff-mode, and vanished players don't vacuum up XP orbs.
    fn pickup_xp(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PickupXpEvent<'_>,
    ) -> Flow {
        cancel(no_pickup(event.player))
    }

    /// XP orbs don't fly toward vanished, staff-mode, or frozen players (which would reveal a
    /// vanished staff member or stall orbs near them). Redirect to the nearest visible player in
    /// range when one exists.
    fn xp_orb_targeting(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::XpOrbTargetingEvent<'_>,
    ) {
        let Some(target) = *event.following else {
            return;
        };
        if !no_pickup(target.uuid()) {
            return;
        }
        let Some(orb_pos) = event.orb.position(host) else {
            *event.following = None;
            return;
        };
        let orb_level = event.orb.level(host);
        let max_sq = event.scan_distance * event.scan_distance;
        let mut best: Option<(f64, mod_api::PlayerRef)> = None;
        for candidate in host.players().server_players() {
            if no_pickup(candidate.uuid()) || candidate.is_spectator(host).unwrap_or(false) {
                continue;
            }
            if orb_level.is_some() && candidate.level(host) != orb_level {
                continue;
            }
            if host
                .living(candidate.entity())
                .and_then(|l| l.health(host))
                .is_some_and(|h| h <= 0.0)
            {
                continue;
            }
            let Some(pos) = candidate.entity().position(host) else {
                continue;
            };
            let dx = pos[0] - orb_pos[0];
            let dy = pos[1] - orb_pos[1];
            let dz = pos[2] - orb_pos[2];
            let dist_sq = dx * dx + dy * dy + dz * dz;
            if dist_sq < max_sq && best.is_none_or(|(d, _)| dist_sq < d) {
                best = Some((dist_sq, candidate));
            }
        }
        *event.following = best.map(|(_, p)| p);
    }

    /// A staff kit item never lands in the world: its toss is cancelled (which destroys the
    /// tossed stack) and the kit is filled up again at the tick's end. Any other toss goes
    /// through, a frozen player's too: handing a cancelled toss back would copy a stack another
    /// mod drops through the API, which gets it back itself when the toss is refused.
    fn item_toss(&self, host: &mut dyn ServerHost, event: &mut mod_api::ItemTossEvent) -> Flow {
        let uuid = event.player;
        let kit = event
            .item
            .stack(host)
            .is_some_and(|stack| modes::is_kit(&stack));
        if !kit {
            return Flow::Continue;
        }
        state::with(|s| s.restock_due.insert(uuid));
        Flow::Cancel
    }

    /// A staff member's kit doesn't drop when they die.
    fn living_drops(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::LivingDropsEvent<'_>,
    ) -> Flow {
        if let Some(uuid) = event.player
            && state::with(|s| s.in_mode.contains(&uuid) || s.restores.contains(&uuid))
                == Some(true)
        {
            event.drops.retain(|d| !modes::is_kit(&d.stack));
            modes::died(uuid);
        }
        Flow::Continue
    }

    /// Frozen players, vanished staff, and staff in staff mode take no damage; `/kill` and the
    /// void still do.
    fn entity_invulnerability_check(
        &self,
        _level: LevelSide,
        event: &mut mod_api::EntityInvulnerabilityCheckEvent<'_>,
    ) {
        if matches!(
            event.source.damage_type,
            "minecraft:generic_kill" | "minecraft:out_of_world"
        ) {
            return;
        }
        let protected = state::with(|s| {
            s.entities
                .get(&event.entity)
                .is_some_and(|&u| damage_protected(s, u))
        });
        if protected == Some(true) {
            event.invulnerable = true;
        }
    }

    /// Vanished staff, staff in staff mode, and invulnerable frozen players don't drown or emit
    /// drowning bubbles.
    fn living_drown(
        &self,
        _context: &dyn mod_api::LoopContext,
        event: &mut mod_api::LivingDrownEvent<'_>,
    ) -> Flow {
        if event.kind != PLAYER {
            return Flow::Continue;
        }
        let Ok(entity) = i32::try_from(event.entity) else {
            return Flow::Continue;
        };
        cancel(
            state::with(|s| {
                s.entities
                    .get(&entity)
                    .is_some_and(|&u| damage_protected(s, u))
            }) == Some(true),
        )
    }

    /// The one fall after the kit's flight ends does no damage.
    fn living_fall(
        &self,
        _context: &dyn mod_api::LoopContext,
        event: &mut mod_api::LivingFallEvent<'_>,
    ) -> Flow {
        let Ok(entity) = i32::try_from(event.entity) else {
            return Flow::Continue;
        };
        let protected = state::with(|s| {
            let uuid = *s.entities.get(&entity)?;
            Some(s.vanish.as_mut().ok()?.unprotect(uuid))
        })
        .flatten();
        if protected == Some(true) {
            event.multiplier = 0.0;
        }
        Flow::Continue
    }

    /// Mobs don't target vanished staff or staff in staff mode.
    fn living_change_target(
        &self,
        _host: &dyn mod_api::Host,
        event: &mut mod_api::LivingChangeTargetEvent<'_>,
    ) -> Flow {
        let Some(target) = *event.new_target else {
            return Flow::Continue;
        };
        let Ok(entity) = i32::try_from(target.entity().id()) else {
            return Flow::Continue;
        };
        let hidden = state::with(|s| {
            s.entities
                .get(&entity)
                .is_some_and(|&u| s.vanished(u) || s.in_mode.contains(&u))
        });
        if hidden == Some(true) {
            *event.new_target = None;
        }
        Flow::Continue
    }

    /// Phantoms don't spawn around vanished staff.
    fn player_spawn_phantoms(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerSpawnPhantomsEvent<'_>,
    ) -> Option<mod_api::PhantomSpawnResult> {
        (state::with(|s| s.vanished(event.player)) == Some(true))
            .then_some(mod_api::PhantomSpawnResult::Deny)
    }

    /// Vanished staff don't alert sculk sensors, wardens, or allays.
    fn vanilla_game_event(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::VanillaGameEventEvent<'_>,
    ) -> Flow {
        let Some(cause) = event.cause.and_then(|id| i32::try_from(id).ok()) else {
            return Flow::Continue;
        };
        cancel(
            state::with(|s| s.entities.get(&cause).is_some_and(|&u| s.vanished(u))) == Some(true),
        )
    }

    fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut mod_api::MenuClickedEvent) {
        if !invsee_glue::clicked(host, event.uuid, event.window, event.slot, event.mode) {
            menu::clicked(host, event.uuid, event.window, event.slot);
        }
    }

    fn menu_closed(&self, host: &mut dyn ServerHost, event: &mut mod_api::MenuClosedEvent) {
        if !invsee_glue::closed(host, event.uuid, event.window) {
            menu::closed(event.uuid, event.window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::freeze::Frozen;
    use mod_api::testing::FakeHost;

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        state::test_serial()
    }

    fn start(dir: &std::path::Path) {
        state::set(Some(State::open(
            dir,
            None,
            Default::default(),
            Default::default(),
        )));
    }

    /// Whether the mod lets the player walk, run `command` and click in their inventory.
    fn lets(host: &mut FakeHost, player: u128, command: &str) -> [bool; 3] {
        let mut moved = mod_api::PlayerMoveEvent {
            player,
            from: [0.0, 64.0, 0.0],
            from_rotation: [0.0; 2],
            to: [0.5, 64.0, 0.0],
            to_rotation: [0.0; 2],
            cancelled: false,
        };
        let mut replies = Vec::new();
        let mut ran = mod_api::PlayerCommandEvent {
            player,
            name: "Steve",
            command,
            replies: &mut replies,
            cancelled: false,
        };
        let mut clicked = mod_api::ContainerClickEvent {
            player,
            window: 0,
            slot: 36,
            button: 0,
            mode: 0,
            carried: None,
            clicked: None,
            cancelled: false,
        };
        [
            Mod.player_move(host, &mut moved) == Flow::Continue,
            Mod.player_command(host, &mut ran) == Flow::Continue,
            Mod.container_click(host, &mut clicked) == Flow::Continue,
        ]
    }

    #[cfg(unix)]
    #[test]
    fn closing_gives_stalled_writes_a_few_seconds_and_holds_no_lock() {
        use std::io::Read;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        let _serial = state::test_serial();
        let dir = store::scratch("close-stalled");
        // Opening a pipe for writing waits for a reader.
        let pipes = [dir.join(".xray.json.tmp")];
        let mut state = State::open(&dir, None, Default::default(), Default::default());
        for pipe in &pipes {
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(pipe)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        state.xray_dirty = true;
        state::set(Some(state));
        let (done, closed) = mpsc::channel();
        let started = Instant::now();
        let closing = std::thread::spawn(move || {
            close();
            let _ = done.send(());
        });
        std::thread::sleep(Duration::from_millis(500));
        let (answered, asked) = mpsc::channel();
        std::thread::spawn(move || {
            state::with(|_| ());
            let _ = answered.send(());
        });
        let free = asked.recv_timeout(Duration::from_secs(1)).is_ok();
        let in_time = closed.recv_timeout(Duration::from_secs(5)).is_ok();
        let waited = started.elapsed();
        // Let the writers go.
        for pipe in &pipes {
            if let Ok(mut reader) = std::fs::File::options().read(true).write(true).open(pipe) {
                let _ = std::fs::remove_file(pipe);
                std::thread::sleep(Duration::from_millis(100));
                let mut rest = [0u8; 4096];
                let _ = reader.read(&mut rest);
            }
        }
        closing.join().unwrap();
        assert!(free, "the state stayed locked");
        assert!(in_time && waited < Duration::from_secs(5), "{waited:?}");
    }

    #[test]
    fn closing_the_world_saves_the_mining_records_still_unsaved() {
        let _serial = state::test_serial();
        let dir = store::scratch("xray-close");
        state::set(Some(State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));
        state::with(|s| {
            s.xray.players.entry(store::uuid_string(1)).or_default();
            s.xray_dirty = true;
        });
        close();
        let written: crate::xray::XrayState = store::read_json(&dir.join("xray.json")).unwrap();
        assert_eq!(written.players.len(), 1);
    }

    #[test]
    fn a_freeze_holds_over_a_restart_until_unfreeze() {
        let _serial = serial();
        let dir = store::scratch("freeze");
        let mut host = FakeHost::new();
        start(&dir);
        state::with(|s| {
            let entry = Frozen {
                name: "Steve".into(),
                ..Frozen::default()
            };
            s.freeze.as_mut().unwrap().freeze(2, entry).unwrap()
        });
        // The server restarts.
        start(&dir);
        assert_eq!(lets(&mut host, 2, "home"), [false; 3]);
        assert_eq!(lets(&mut host, 2, "msg Alex why?"), [false, true, false]);
        assert_eq!(lets(&mut host, 3, "home"), [true; 3], "nobody else");
        state::with(|s| s.freeze.as_mut().unwrap().unfreeze(2).unwrap());
        start(&dir);
        assert_eq!(lets(&mut host, 2, "home"), [true; 3]);
        state::set(None);
    }

    #[test]
    fn a_teleport_that_is_not_a_staff_command_puts_a_frozen_player_back() {
        let _serial = serial();
        let dir = store::scratch("freeze-teleport");
        let mut host = FakeHost::new();
        start(&dir);
        state::with(|s| {
            let entry = Frozen {
                name: "Steve".into(),
                ..Frozen::default()
            };
            s.freeze.as_mut().unwrap().freeze(2, entry).unwrap();
            s.anchors
                .insert(2, ("minecraft:overworld".into(), [1.0, 64.0, 2.0]));
        });
        let mut teleported = |cause: &str, dimension: &str, to: [f64; 3]| {
            let mut event = mod_api::PlayerTeleportCauseEvent {
                player: 2,
                name: "Steve",
                from: [1.0, 64.0, 2.0],
                to,
                dimension,
                cause,
            };
            Mod.player_teleport_cause(&mut host, &mut event);
        };
        // An ender pearl thrown before the freeze lands.
        teleported("ender_pearl", "minecraft:overworld", [40.0, 70.0, 9.0]);
        // A staff member's /tp moves where they are held.
        teleported("command", "minecraft:the_nether", [5.0, 80.0, 6.0]);
        // A nether portal they stood in.
        teleported("nether_portal", "minecraft:overworld", [40.0, 70.0, 5.0]);
        actions::pull_back(&mut host);
        let back =
            "execute in minecraft:the_nether run tp 00000000-0000-0000-0000-000000000002 5 80 6";
        assert_eq!(host.commands.ran, [back]);
        // Nobody else is held.
        let mut event = mod_api::PlayerTeleportCauseEvent {
            player: 3,
            name: "Alex",
            from: [0.0; 3],
            to: [9.0; 3],
            dimension: "minecraft:overworld",
            cause: "ender_pearl",
        };
        Mod.player_teleport_cause(&mut host, &mut event);
        assert_eq!(state::with(|s| s.pull_back.len()), Some(0));
        state::set(None);
    }

    struct EmptyLevel;
    impl mod_api::LevelHost for EmptyLevel {}

    struct EmptyLoop;
    impl mod_api::LoopContext for EmptyLoop {
        fn mod_recipe_property_contains(&self, _set: &str, _item: mod_api::ItemKey) -> bool {
            false
        }

        fn side(&self) -> mod_api::LoopSide {
            mod_api::LoopSide::Server
        }

        fn registry(&self, _name: &str) -> Option<std::sync::Arc<[String]>> {
            None
        }

        fn setting(&self, _mod_id: &str, _key: &str) -> Option<String> {
            None
        }

        fn mods(&self) -> mod_api::LoadedMods {
            unimplemented!()
        }
    }

    fn invulnerable_to(entity: i32, damage_type: &str) -> bool {
        let source = mod_api::HurtSource {
            damage_type,
            causing: 0,
            direct: 0,
            position: None,
        };
        let mut event = mod_api::EntityInvulnerabilityCheckEvent {
            entity,
            kind: PLAYER,
            source: &source,
            original_invulnerability: false,
            invulnerable: false,
        };
        Mod.entity_invulnerability_check(LevelSide::Server(&EmptyLevel), &mut event);
        event.invulnerable
    }

    #[test]
    fn vanished_player_is_invulnerable_except_kill_and_void() {
        let _serial = serial();
        let dir = store::scratch("vanish-invulnerable");
        start(&dir);

        // Vanish player 10 (not in staff mode and not frozen) and track both players' entities.
        state::with(|s| {
            s.vanish
                .as_mut()
                .unwrap()
                .set(10, "rdbt", Some(observer::Original::survival()))
                .unwrap();
            s.entities.insert(100, 10);
            s.entities.insert(101, 11);
        });

        assert!(state::with(|s| !s.in_mode.contains(&10) && !s.frozen(10)).unwrap());
        for damage_type in [
            "minecraft:on_fire",
            "minecraft:in_fire",
            "minecraft:lava",
            "minecraft:drown",
            "minecraft:mob_attack",
            "minecraft:player_attack",
            "minecraft:fall",
        ] {
            assert!(
                invulnerable_to(100, damage_type),
                "vanished player should be invulnerable to {damage_type}"
            );
            assert!(
                !invulnerable_to(101, damage_type),
                "non-vanished player should take {damage_type}"
            );
        }
        // `/kill` and the void still bypass invulnerability, matching staff mode.
        assert!(!invulnerable_to(100, "minecraft:generic_kill"));
        assert!(!invulnerable_to(100, "minecraft:out_of_world"));

        // Rejoin/respawn refreshes the entity mapping and removes the stale entity id.
        state::with(|s| {
            s.entities.retain(|_, u| *u != 10);
            s.entities.insert(200, 10);
        });
        assert!(invulnerable_to(200, "minecraft:on_fire"));
        assert!(!invulnerable_to(100, "minecraft:on_fire"));

        // Unvanishing restores normal damage.
        state::with(|s| {
            s.vanish.as_mut().unwrap().set(10, "rdbt", None).unwrap();
        });
        assert!(!invulnerable_to(200, "minecraft:on_fire"));
        state::set(None);
    }

    #[test]
    fn vanished_player_cannot_pick_up_items_or_xp() {
        let _serial = serial();
        let dir = store::scratch("vanish-pickup");
        let mut host = FakeHost::new();
        start(&dir);

        state::with(|s| {
            s.vanish
                .as_mut()
                .unwrap()
                .set(10, "rdbt", Some(observer::Original::survival()))
                .unwrap();
        });
        assert!(state::with(|s| !s.in_mode.contains(&10) && !s.frozen(10)).unwrap());

        let item =
            mod_api::ItemEntityRef::new(mod_api::EntityRef::new(mod_api::WorldEpoch::new(1), 500));
        let mut can_pickup = TriState::Default;
        let mut pickup = mod_api::ItemPickedUpEvent {
            player: 10,
            item,
            can_pickup: &mut can_pickup,
        };
        Mod.item_picked_up(&mut host, &mut pickup);
        assert_eq!(can_pickup, TriState::False);

        let mut other_can_pickup = TriState::Default;
        let mut other_pickup = mod_api::ItemPickedUpEvent {
            player: 11,
            item,
            can_pickup: &mut other_can_pickup,
        };
        Mod.item_picked_up(&mut host, &mut other_pickup);
        assert_eq!(other_can_pickup, TriState::Default);

        let mut xp = mod_api::PickupXpEvent {
            player: 10,
            dimension: "minecraft:overworld",
            orb: 501,
            value: 5,
            count: 1,
            cancelled: false,
        };
        assert_eq!(Mod.pickup_xp(&mut host, &mut xp), Flow::Cancel);

        let mut other_xp = mod_api::PickupXpEvent {
            player: 11,
            dimension: "minecraft:overworld",
            orb: 502,
            value: 5,
            count: 1,
            cancelled: false,
        };
        assert_eq!(Mod.pickup_xp(&mut host, &mut other_xp), Flow::Continue);

        // Unvanishing restores item and XP pickup.
        state::with(|s| {
            s.vanish.as_mut().unwrap().set(10, "rdbt", None).unwrap();
        });
        let mut restored_can_pickup = TriState::Default;
        let mut restored_pickup = mod_api::ItemPickedUpEvent {
            player: 10,
            item,
            can_pickup: &mut restored_can_pickup,
        };
        Mod.item_picked_up(&mut host, &mut restored_pickup);
        assert_eq!(restored_can_pickup, TriState::Default);
        let mut restored_xp = mod_api::PickupXpEvent {
            player: 10,
            dimension: "minecraft:overworld",
            orb: 503,
            value: 5,
            count: 1,
            cancelled: false,
        };
        assert_eq!(Mod.pickup_xp(&mut host, &mut restored_xp), Flow::Continue);
        state::set(None);
    }

    #[test]
    fn vanished_player_does_not_drown_or_alert_mobs_phantoms_or_sculk() {
        let _serial = serial();
        let dir = store::scratch("vanish-leaks");
        let mut host = FakeHost::new();
        let level = host.level.level();
        host.players.join(10, 100, level);
        host.players.join(11, 101, level);
        start(&dir);

        state::with(|s| {
            s.vanish
                .as_mut()
                .unwrap()
                .set(10, "rdbt", Some(observer::Original::survival()))
                .unwrap();
            s.entities.insert(100, 10);
            s.entities.insert(101, 11);
        });

        let mut drown_vanished = mod_api::LivingDrownEvent {
            entity: 100,
            kind: PLAYER,
            is_drowning: true,
            damage_amount: 2.0,
            bubble_count: 8,
            cancelled: false,
        };
        assert_eq!(
            Mod.living_drown(&EmptyLoop, &mut drown_vanished),
            Flow::Cancel
        );

        let mut drown_other = mod_api::LivingDrownEvent {
            entity: 101,
            kind: PLAYER,
            is_drowning: true,
            damage_amount: 2.0,
            bubble_count: 8,
            cancelled: false,
        };
        assert_eq!(
            Mod.living_drown(&EmptyLoop, &mut drown_other),
            Flow::Continue
        );

        let epoch = mod_api::WorldEpoch::new(1);
        let mob = mod_api::MobRef::new(mod_api::EntityRef::new(epoch, 300));
        let vanished_living = mod_api::LivingRef::new(mod_api::EntityRef::new(epoch, 100));
        let other_living = mod_api::LivingRef::new(mod_api::EntityRef::new(epoch, 101));

        let mut new_target = Some(vanished_living);
        let mut target_vanished = mod_api::LivingChangeTargetEvent {
            mob,
            original_target: Some(vanished_living),
            new_target: &mut new_target,
            is_brain: false,
            cancelled: false,
        };
        assert_eq!(
            Mod.living_change_target(&host, &mut target_vanished),
            Flow::Continue
        );
        assert_eq!(new_target, None);

        let mut other_new_target = Some(other_living);
        let mut target_other = mod_api::LivingChangeTargetEvent {
            mob,
            original_target: Some(other_living),
            new_target: &mut other_new_target,
            is_brain: false,
            cancelled: false,
        };
        assert_eq!(
            Mod.living_change_target(&host, &mut target_other),
            Flow::Continue
        );
        assert_eq!(other_new_target, Some(other_living));

        let mut phantoms = Some(2);
        let mut spawn_vanished = mod_api::PlayerSpawnPhantomsEvent {
            player: 10,
            name: "rdbt",
            pos: [0, 70, 0],
            phantoms: &mut phantoms,
        };
        assert_eq!(
            Mod.player_spawn_phantoms(&mut host, &mut spawn_vanished),
            Some(mod_api::PhantomSpawnResult::Deny)
        );

        let mut spawn_other = mod_api::PlayerSpawnPhantomsEvent {
            player: 11,
            name: "Steve",
            pos: [0, 70, 0],
            phantoms: &mut phantoms,
        };
        assert_eq!(Mod.player_spawn_phantoms(&mut host, &mut spawn_other), None);

        let mut game_event_vanished = mod_api::VanillaGameEventEvent {
            dimension: "minecraft:overworld",
            event: "minecraft:step",
            pos: [0.0, 64.0, 0.0],
            cause: Some(100),
            affected_state: None,
            cancelled: false,
        };
        assert_eq!(
            Mod.vanilla_game_event(&mut host, &mut game_event_vanished),
            Flow::Cancel
        );

        let mut game_event_other = mod_api::VanillaGameEventEvent {
            dimension: "minecraft:overworld",
            event: "minecraft:step",
            pos: [0.0, 64.0, 0.0],
            cause: Some(101),
            affected_state: None,
            cancelled: false,
        };
        assert_eq!(
            Mod.vanilla_game_event(&mut host, &mut game_event_other),
            Flow::Continue
        );

        state::set(None);
    }

    #[test]
    fn whisper_log_is_off_by_default_and_writes_structured_private_lines_when_enabled() {
        let _serial = serial();
        let dir = store::scratch("whisper-hook");
        let mut host = FakeHost::new();

        // Default config: log_whispers is false and creates no whispers.log file.
        let default_cfg: config::Config = toml::from_str("").unwrap();
        assert!(!default_cfg.socialspy.log_whispers);
        state::set(Some(State::open(
            &dir,
            None,
            default_cfg,
            Default::default(),
        )));

        let mut replies = Vec::new();
        let mut ev = mod_api::PlayerCommandEvent {
            player: 10,
            name: "Alice",
            command: "msg Bob secret default off",
            replies: &mut replies,
            cancelled: false,
        };
        assert_eq!(Mod.player_command(&mut host, &mut ev), Flow::Continue);
        assert!(
            !dir.join("whispers.log").exists(),
            "whispers.log must not be created when log_whispers is false"
        );

        // Opt-in config: log_whispers = true logs /msg, /tell, /w without IPs and with 0600 mode.
        let enabled_cfg: config::Config =
            toml::from_str("[socialspy]\nlog_whispers = true\n").unwrap();
        assert!(enabled_cfg.socialspy.log_whispers);
        state::set(Some(State::open(
            &dir,
            None,
            enabled_cfg,
            Default::default(),
        )));

        for cmd in ["msg Bob meet at spawn", "w Bob ping", "say not a whisper"] {
            let mut replies = Vec::new();
            let mut ev = mod_api::PlayerCommandEvent {
                player: 10,
                name: "Alice",
                command: cmd,
                replies: &mut replies,
                cancelled: false,
            };
            assert_eq!(Mod.player_command(&mut host, &mut ev), Flow::Continue);
        }

        let path = dir.join("whispers.log");
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let raw = std::fs::read_to_string(&path).unwrap();
        let entries: Vec<whispers::Entry> = raw
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].from, store::uuid_string(10));
        assert_eq!(entries[0].from_name, "Alice");
        assert_eq!(entries[0].to, "Bob");
        assert_eq!(entries[0].message, "meet at spawn");
        assert!(entries[0].utc.ends_with('Z'));
        assert_eq!(entries[1].message, "ping");
        assert!(!raw.contains("\"ip\""), "whispers.log must not record IPs");

        state::set(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn console_commands_return_feedback_including_staff_chat() {
        let _serial = serial();
        let dir = store::scratch("console-cmds");
        let mut host = FakeHost::new();
        start(&dir);

        let console = mod_api::CommandSource::Console {
            permission: mod_api::PermissionLevel::Owners,
        };
        let run = |host: &mut FakeHost,
                   literals: &[&str],
                   args: Vec<(&str, mod_api::CommandArgumentValue)>| {
            fn render(t: &mod_api::Text, out: &mut String) {
                if let mod_api::text::TextContent::Literal(s) = &t.content {
                    out.push_str(s);
                }
                for child in &t.children {
                    render(child, out);
                }
            }
            let invocation = mod_api::CommandInvocation::new(
                literals.iter().map(|s| (*s).to_owned()).collect(),
                args.into_iter()
                    .map(|(k, v)| mod_api::CommandArgument::new(k.to_owned(), v))
                    .collect(),
                mod_api::DimensionKey::OVERWORLD,
                [0.0; 3],
            );
            let handled = command::run(host, &console, &invocation);
            let feedback: Vec<String> = std::mem::take(&mut host.commands.feedback)
                .into_iter()
                .map(|t| {
                    let mut s = String::new();
                    render(&t, &mut s);
                    s
                })
                .collect();
            (handled, feedback)
        };

        let (handled, lines) = run(&mut host, &["reports"], vec![]);
        assert!(handled);
        assert_eq!(lines, vec!["No reports."]);

        let (handled, lines) = run(&mut host, &["vanish", "list"], vec![]);
        assert!(handled);
        assert_eq!(lines, vec!["Nobody is vanished."]);

        let (handled, lines) = run(&mut host, &["freeze", "list"], vec![]);
        assert!(handled);
        assert_eq!(lines, vec!["Nobody is frozen."]);

        let (handled, lines) = run(&mut host, &["staff", "log"], vec![]);
        assert!(handled);
        assert!(!lines.is_empty());

        let (handled, lines) = run(
            &mut host,
            &["sc"],
            vec![(
                "message",
                mod_api::CommandArgumentValue::String("hello team".into()),
            )],
        );
        assert!(handled);
        assert_eq!(lines, vec!["[Staff] console: hello team"]);

        let (handled, lines) = run(&mut host, &["socialspy"], vec![]);
        assert!(handled);
        assert_eq!(lines, vec!["Only a player can do this."]);

        state::set(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn whisper_hook_records_recipient_uuid_and_purge_survives_rename_and_store_errors() {
        let _serial = serial();
        let dir = store::scratch("whisper-rename-e2e");
        let mut host = FakeHost::new();
        host.join(20, 20).name = "Bob".into();

        let cfg: config::Config =
            toml::from_str("[socialspy]\nlog_whispers = true\n[purge]\ncommands = []\n").unwrap();
        state::set(Some(State::open(&dir, None, cfg, Default::default())));

        // Case-insensitive match for online "Bob" resolves UUID 20; offline "Ghost" stays None.
        for cmd in ["msg bob secret before rename", "msg Ghost nobody home"] {
            let mut replies = Vec::new();
            let mut ev = mod_api::PlayerCommandEvent {
                player: 10,
                name: "Alice",
                command: cmd,
                replies: &mut replies,
                cancelled: false,
            };
            assert_eq!(Mod.player_command(&mut host, &mut ev), Flow::Continue);
        }

        let path = dir.join("whispers.log");
        let entries: Vec<whispers::Entry> = store::read_recent(&path, store::READ_TAIL_BYTES);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].to, "bob");
        assert_eq!(entries[0].to_uuid, Some(store::uuid_string(20)));
        assert_eq!(entries[1].to, "Ghost");
        assert_eq!(entries[1].to_uuid, None);

        // Bob renames to "Bobby"; console purge under the new name removes Bob's received whisper.
        let console = Actor::of(
            &host,
            &mod_api::CommandSource::Console {
                permission: mod_api::PermissionLevel::Owners,
            },
        );
        actions::purge(&mut host, &console, 20, "Bobby");
        let remaining: Vec<whispers::Entry> = store::read_recent(&path, store::READ_TAIL_BYTES);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].to, "Ghost");

        // P2-10: a whispers.log purge error does not stop last_positions from being purged.
        state::with(|s| {
            s.last
                .as_mut()
                .unwrap()
                .left(
                    30,
                    LastPosition {
                        name: "Cara".into(),
                        dimension: "minecraft:overworld".into(),
                        x: 1.0,
                        y: 64.0,
                        z: 2.0,
                        at: 1000,
                    },
                )
                .unwrap();
        });
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        actions::purge(&mut host, &console, 30, "Cara");
        assert_eq!(
            state::with(|s| s.last.as_ref().unwrap().get(30).is_none()),
            Some(true),
            "last_positions must still be purged even when whispers.log fails"
        );

        state::set(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn social_spy_shows_proximity_chat_to_every_spy_but_the_sender() {
        let _serial = serial();
        let dir = store::scratch("spy-proximity");
        start(&dir);
        let queued = state::with(|s| {
            for uuid in [10, 30, 40, 50] {
                s.entities.insert(uuid as i32, uuid);
            }
            // 10 says it, 30 and 40 are spies, 50 is no spy.
            for uuid in [10, 30, 40] {
                s.toggles.socialspy.insert(store::uuid_string(uuid));
            }
            spy_on_proximity(s, 10, "Alice", "hello there");
            let line = s.messages.text(
                "spy-proximity-format",
                &[("from", "Alice"), ("message", "hello there")],
            );
            (
                s.outbox.iter().map(|q| q.to).collect::<Vec<_>>(),
                s.outbox.iter().all(|q| q.line == line),
            )
        })
        .unwrap();
        assert_eq!(queued, (vec![30, 40], true));
        state::set(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_player_actor_bypass_requires_console_or_level_3() {
        let _serial = serial();
        let dir = store::scratch("actor-gate");
        let mut host = FakeHost::new();
        host.join(1, 1).name = "Target".into();
        start(&dir);

        let console = mod_api::CommandSource::Console {
            permission: mod_api::PermissionLevel::Owners,
        };
        let fn_lvl2 = mod_api::CommandSource::Function {
            id: mod_api::Identifier::parse("test:low").unwrap(),
            permission: mod_api::PermissionLevel::Gamemasters,
        };
        let fn_lvl3 = mod_api::CommandSource::Function {
            id: mod_api::Identifier::parse("test:admin").unwrap(),
            permission: mod_api::PermissionLevel::Admins,
        };
        let block_lvl2 = mod_api::CommandSource::CommandBlock {
            position: [0, 64, 0],
            level: mod_api::DimensionKey::OVERWORLD,
            permission: mod_api::PermissionLevel::Gamemasters,
        };
        let minecart_lvl2 = mod_api::CommandSource::CommandBlockMinecart {
            entity: mod_api::prelude::PlayersHost::player(&host, 1)
                .unwrap()
                .entity(),
            permission: mod_api::PermissionLevel::Gamemasters,
        };

        let console_actor = Actor::of(&host, &console);
        assert!(console_actor.uuid.is_none());
        assert!(console_actor.bypass);
        assert!(console_actor.may_act_on(&mut host, 1));

        let fn_lvl3_actor = Actor::of(&host, &fn_lvl3);
        assert!(fn_lvl3_actor.uuid.is_none());
        assert!(fn_lvl3_actor.bypass);
        assert!(fn_lvl3_actor.may_act_on(&mut host, 1));

        for low_src in [&fn_lvl2, &block_lvl2, &minecart_lvl2] {
            let actor = Actor::of(&host, low_src);
            assert!(actor.uuid.is_none());
            assert!(
                !actor.bypass,
                "level-2 non-player origin must not get bypass: {low_src:?}"
            );
            assert!(
                !actor.may_act_on(&mut host, 1),
                "level-2 non-player origin must not pass rank protection: {low_src:?}"
            );
        }

        // Level-2 non-player `/sc` does not emit console-style feedback.
        let mut sc_host = FakeHost::new();
        let invocation = mod_api::CommandInvocation::new(
            vec!["sc".into()],
            vec![mod_api::CommandArgument::new(
                "message".into(),
                mod_api::CommandArgumentValue::String("from low function".into()),
            )],
            mod_api::DimensionKey::OVERWORLD,
            [0.0; 3],
        );
        assert!(command::run(&mut sc_host, &fn_lvl2, &invocation));
        assert!(sc_host.commands.feedback.is_empty());

        // Level-2 non-player cannot freeze a target because rank protection refuses it.
        let low_actor = Actor::of(&sc_host, &fn_lvl2);
        actions::set_frozen(&mut sc_host, &low_actor, 1, "Target", true);
        assert_eq!(state::with(|s| s.frozen(1)), Some(false));
        assert!(!sc_host.commands.feedback.is_empty());

        state::set(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn region_second_pending_fast_paths_when_empty_and_ping_skips_without_vanished() {
        let _serial = serial();
        let dir = store::scratch("second_pending_and_ping");
        let mut host = FakeHost::new();
        let level = host.level.level();
        host.players.join(11, 101, level);
        start(&dir);

        // When second_seeded is true and second_pending is empty, level_tick_post takes the
        // fast path and returns before querying server_players or player_inventory_slots
        // (which would panic on FakeHost if reached).
        state::with(|s| {
            s.second_epoch = 1;
            s.second_seeded = true;
            s.second_pending.clear();
        });
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let mut tick = mod_api::LevelTickPostEvent { level };
        Mod.level_tick_post(mod_api::HostSide::Server(&mut host), &mut tick);
        assert_eq!(state::with(|s| s.second_pending.is_empty()), Some(true));

        // Disconnecting a player removes any queued pending entry.
        state::with(|s| {
            s.second_pending.insert(11);
        });
        let mut quit = mod_api::PlayerLoggedOutEvent {
            player: 11,
            name: "Alex",
        };
        Mod.player_logged_out(&mut host, &mut quit);
        assert_eq!(state::with(|s| s.second_pending.is_empty()), Some(true));

        // Server list ping with nobody vanished takes the fast path without modifying players.
        let mut motd = mod_api::Text::literal("Horizon");
        let mut favicon = None;
        let mut sample = vec![("Alex".to_string(), 11u128)];
        let mut ping = mod_api::ServerListPingEvent {
            protocol: 770,
            virtual_host: "localhost",
            address: "127.0.0.1",
            motd: &mut motd,
            favicon: &mut favicon,
            online: 1,
            max_players: 20,
            sample: &mut sample,
            hide_players: false,
            cancelled: false,
        };
        assert_eq!(Mod.server_list_ping(&mut host, &mut ping), Flow::Continue);
        assert_eq!(sample, vec![("Alex".to_string(), 11u128)]);

        state::set(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
