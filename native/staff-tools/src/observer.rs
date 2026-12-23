//! Normal vanish keeps the hotbar. Vanished spectators are observers.
//! Visibility is independent of the mode and stays in place during both transitions.
use mod_api::{GameMode, LevelRef, PlayerRef, ServerHost};
use serde::{Deserialize, Serialize};

use crate::{actions, modes, perm, state};

/// How long fall protection lasts for someone who never lands.
const FALL_MS: i64 = 60_000;
const TICK_MS: i64 = 50;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Original {
    mode: i32,
    flying: bool,
    may_fly: bool,
    fly_speed: f32,
}

impl Original {
    pub fn capture(host: &dyn ServerHost, uuid: u128) -> Option<Self> {
        let player = host.player(uuid)?;
        let abilities = player.abilities(host)?;
        Some(Self {
            mode: player.game_mode(host)?.id(),
            flying: abilities.flying,
            may_fly: abilities.may_fly,
            fly_speed: abilities.fly_speed,
        })
    }

    #[cfg(test)]
    pub fn survival() -> Self {
        Self {
            mode: 0,
            flying: false,
            may_fly: false,
            fly_speed: 0.05,
        }
    }
}

/// How much a game mode lets a player do.
fn power(mode: i32) -> u8 {
    match GameMode::from_id(mode) {
        Some(GameMode::Survival) => 1,
        Some(GameMode::Spectator) => 2,
        Some(GameMode::Creative) => 3,
        _ => 0,
    }
}

/// Their own mode as it is now; switching to observe doesn't change it.
pub fn note_mode(host: &dyn ServerHost, uuid: u128) {
    let Some(now) = Original::capture(host, uuid) else {
        return;
    };
    state::with(|s| {
        if let Ok(vanish) = &mut s.vanish
            && (now.mode != GameMode::Spectator.id() || vanish.own_mode(uuid).is_none())
        {
            vanish.note_mode(uuid, now.mode);
        }
    });
}

/// Lowers a saved return mode stronger than the player's mode to the player's own.
pub fn lower(host: &dyn ServerHost, uuid: u128) {
    let Some(current) = Original::capture(host, uuid) else {
        return;
    };
    state::with(|s| {
        let Ok(vanish) = &mut s.vanish else {
            return;
        };
        vanish.confirm(uuid);
        let Some(saved) = vanish.original(uuid) else {
            return;
        };
        if power(saved.mode) <= power(current.mode) {
            return;
        }
        let flies = [GameMode::Creative, GameMode::Spectator]
            .map(GameMode::id)
            .contains(&current.mode);
        let lowered = Original {
            may_fly: flies,
            flying: flies && current.flying,
            ..current
        };
        if let Err(error) = vanish.remember_mode(uuid, lowered) {
            eprintln!("[staff-tools] saving return game mode: {error}");
        }
    });
}

/// After a restart the file may hold a mode older than the player's: check it, once,
/// before anything restores it.
pub fn confirm(host: &dyn ServerHost, uuid: u128) {
    if state::with(|s| s.vanish.as_ref().is_ok_and(|v| v.unconfirmed(uuid))) == Some(true) {
        lower(host, uuid);
    }
}

pub fn saved(uuid: u128) -> Option<Original> {
    state::with(|s| s.vanish.as_ref().ok()?.original(uuid)).flatten()
}

/// Never record the kit's temporary flight grant as a permanent ability.
pub fn before_vanish(host: &dyn ServerHost, uuid: u128) -> Option<Original> {
    saved(uuid)
        .or_else(|| state::with(|s| s.before_kit.get(&uuid).copied()).flatten())
        .or_else(|| Original::capture(host, uuid))
}

/// Capture legacy entries before either temporary flight or spectator can be saved.
fn ensure_original(host: &dyn ServerHost, uuid: u128) -> Option<Original> {
    if let Some(original) = saved(uuid) {
        return Some(original);
    }
    let original = before_vanish(host, uuid)?;
    let name = state::name_of(host, uuid);
    actions::save_vanish(uuid, &name, Some(original)).then_some(original)
}

/// A successful /gamemode or F3+F4 selection replaces the return mode. Capture the
/// new mode's abilities before granting temporary flight for vanish or the staff kit.
pub fn manual_change(host: &mut dyn ServerHost, uuid: u128) {
    if state::with(|s| s.in_mode.contains(&uuid) || s.vanished(uuid)) == Some(true) {
        note_mode(host, uuid);
    }
    let Some(original) = Original::capture(host, uuid) else {
        return;
    };
    let Some((vanished, kit)) = state::with(|s| {
        let kit = s.in_mode.contains(&uuid);
        let vanished = s.vanished(uuid);
        if kit {
            s.before_kit.insert(uuid, original);
        }
        if vanished {
            s.reset_observer(uuid);
            if let Ok(vanish) = &mut s.vanish
                && let Err(error) = vanish.remember_mode(uuid, original)
            {
                eprintln!("[staff-tools] saving manual game mode: {error}");
            }
        } else if !kit && let Ok(vanish) = &mut s.vanish {
            vanish.finish_return(uuid);
        }
        (vanished, kit)
    }) else {
        return;
    };
    if vanished {
        if let Some(player) = host.player(uuid) {
            maintain(host, player);
            show_hint(host, player);
        }
    } else if kit {
        modes::set_flight(host, uuid, true);
    }
}

pub fn maintain(host: &mut dyn ServerHost, player: PlayerRef) {
    let uuid = player.uuid();
    let Some(returning) = state::with(|s| {
        s.vanished(uuid)
            .then(|| s.returning_on_join.contains(&uuid))
    })
    .flatten() else {
        return;
    };
    let Some(mode) = player.game_mode(host) else {
        return;
    };
    let Some(original) = ensure_original(host, uuid) else {
        return;
    };
    if mode == GameMode::Spectator {
        state::with(|s| s.observers.insert(uuid));
        // Only an interrupted Observer session can need a safe return. A manual
        // change cancels this retry even if the destination is still loading.
        if returning && original.mode != GameMode::Spectator.id() {
            let (Some(level), Some(at)) = (player.level(host), player.entity().position(host))
            else {
                return;
            };
            if !level.is_loaded(host, at.map(|v| v.floor() as i32)) {
                return;
            }
            // In blocks they stay an observer.
            if !inside_blocks(host, level, at)
                && let Some(mode) = GameMode::from_id(original.mode)
            {
                player.set_game_mode(host, mode);
                if let Some(mut abilities) = player.abilities(host) {
                    abilities.may_fly = true;
                    abilities.flying = true;
                    abilities.fly_speed = original.fly_speed;
                    player.set_abilities(host, abilities);
                }
                state::with(|s| s.reset_observer(uuid));
            }
        }
        state::with(|s| s.returning_on_join.remove(&uuid));
    } else {
        state::with(|s| s.reset_observer(uuid));
        if player.abilities(host).is_some_and(|a| !a.may_fly) {
            modes::set_flight(host, uuid, true);
        }
    }
}

pub fn show_hint(host: &mut dyn ServerHost, player: PlayerRef) {
    let uuid = player.uuid();
    let key = state::with(|s| {
        if s.frozen(uuid) {
            Some("frozen-bar")
        } else if s.observing(uuid) {
            Some("observer-hint")
        } else if s.vanished(uuid) {
            Some("vanish-hint")
        } else {
            None
        }
    })
    .flatten();
    if let Some(key) = key {
        let _ = player.action_bar(host, state::message(key, &[]));
    }
}

/// Whether the body of a player standing at `at` would be in blocks.
fn inside_blocks(host: &dyn ServerHost, level: LevelRef, [x, y, z]: [f64; 3]) -> bool {
    let body = [
        x - 0.299,
        y + 0.001,
        z - 0.299,
        x + 0.299,
        y + 1.799,
        z + 0.299,
    ];
    level.has_collisions(host, body) == Some(true)
}

/// In blocks, or over the void: no place to give up flight.
fn stranded(host: &dyn ServerHost, player: PlayerRef) -> bool {
    let (Some(level), Some(at)) = (player.level(host), player.entity().position(host)) else {
        return false;
    };
    stranded_at(host, level, at)
}

fn stranded_at(host: &dyn ServerHost, level: LevelRef, at: [f64; 3]) -> bool {
    let [x, y, z] = at;
    let (min, height) = level.height(host).unwrap_or((-64, 384));
    let (bottom, top) = (f64::from(min), f64::from(min + height));
    // Positions outside build height always read as unloaded: ask within it.
    let block = at.map(|v| v.floor() as i32);
    let within = [block[0], block[1].clamp(min, min + height - 1), block[2]];
    if y < bottom || !level.is_loaded(host, within) {
        return true;
    }
    let below = [x - 0.3, bottom, z - 0.3, x + 0.3, y.min(top), z + 0.3];
    inside_blocks(host, level, at) || level.has_collisions(host, below) != Some(true)
}

/// Whether the player has to land before they may give up flight or Observer.
pub fn must_land(host: &dyn ServerHost, uuid: u128) -> bool {
    let (Some(player), Some(now)) = (host.player(uuid), Original::capture(host, uuid)) else {
        return false;
    };
    let original =
        saved(uuid).or_else(|| state::with(|s| s.before_kit.get(&uuid).copied()).flatten());
    let takes = if now.mode == GameMode::Spectator.id() {
        // F3+F4 in the kit records the observer, so their own mode decides there.
        let (own, kit) = state::with(|s| {
            let own = s.vanish.as_ref().ok().and_then(|v| v.own_mode(uuid));
            (own, s.in_mode.contains(&uuid))
        })
        .unwrap_or_default();
        own != Some(now.mode) && (kit || original.is_some_and(|o| o.mode != now.mode))
    } else {
        now.flying
            && now.mode != GameMode::Creative.id()
            && !original.is_some_and(|o| o.flying && o.mode == now.mode)
    };
    takes && stranded(host, player)
}

/// Where staff mode began counts for that session only.
pub fn forget_entry(uuid: u128) {
    state::with(|s| {
        if let Ok(vanish) = &mut s.vanish
            && vanish.entry(uuid).is_some()
        {
            vanish.note_entry(uuid, None);
        }
    });
}

/// Back to where staff mode began, else to the world spawn.
fn send_back(host: &mut dyn ServerHost, player: PlayerRef) {
    let uuid = player.uuid();
    let entry = state::with(|s| s.vanish.as_ref().ok()?.entry(uuid)).flatten();
    // Built over, dug out or not loaded to tell: the spawn is the safe one.
    let entry = entry.filter(|(dimension, at)| {
        host.level(dimension)
            .is_some_and(|level| !stranded_at(host, level, *at))
    });
    if entry.is_some_and(|(dimension, at)| teleport(host, player, &dimension, at)) {
        return;
    }
    let spawn = player
        .level(host)
        .and_then(|level| level.respawn_data(host));
    let sent = spawn.is_some_and(|spawn| {
        let [x, y, z] = spawn.pos.map(f64::from);
        teleport(host, player, "minecraft:overworld", [x + 0.5, y, z + 0.5])
    });
    if !sent {
        eprintln!("[staff-tools] a player couldn't be sent back");
    }
}

fn teleport(host: &mut dyn ServerHost, player: PlayerRef, dimension: &str, at: [f64; 3]) -> bool {
    let here = player.dimension(host).map(|d| d.to_string());
    if here.as_deref() == Some(dimension) {
        player.entity().teleport_to(host, at, None)
    } else {
        let [x, y, z] = at;
        let id = crate::store::uuid_string(player.uuid());
        host.commands()
            .run_command(&format!("execute in {dimension} run tp {id} {x} {y} {z}"))
    }
}

/// After a crash someone may join in Spectator with the kit saved and the rank gone. That ends
/// at once, whether or not the inventory can go back.
pub fn leave_spectator(host: &mut dyn ServerHost, uuid: u128) {
    let Some(modes) = state::with(|s| (!s.vanished(uuid)).then(|| s.modes.clone())).flatten()
    else {
        return;
    };
    let spectator =
        Original::capture(host, uuid).is_some_and(|now| now.mode == GameMode::Spectator.id());
    if spectator
        && modes.holds(uuid)
        && perm::denied(host, uuid, perm::MODE)
        && let Err(error) = end(host, uuid, None, true, true)
    {
        eprintln!("[staff-tools] a player stays in Spectator: {error}");
    }
}

/// Ends the flight and Observer that vanish or the kit gave, at once. `before` is what they had
/// before the kit. `forced`: not their choice (lost permission, disconnect, crash), so they are
/// moved out of blocks and off the void. `kit`: a staff mode or permission exit, which also ends
/// a spectator mode chosen on the way.
pub fn end(
    host: &mut dyn ServerHost,
    uuid: u128,
    before: Option<Original>,
    forced: bool,
    kit: bool,
) -> Result<(), &'static str> {
    let player = host.player(uuid).ok_or("observer-failed")?;
    confirm(host, uuid);
    let now = Original::capture(host, uuid).ok_or("observer-failed")?;
    let original = saved(uuid).or(before);
    let own = state::with(|s| s.vanish.as_ref().ok()?.own_mode(uuid)).flatten();
    let spectator = GameMode::Spectator.id();
    // Any other mode is someone's choice since, and stays.
    let chosen = original.is_some_and(|o| o.mode == spectator);
    let mode = if now.mode == spectator && (kit || (original.is_some() && !chosen)) {
        own.or(original.map(|o| o.mode).filter(|&m| m != spectator))
            .unwrap_or(GameMode::Survival.id())
    } else {
        now.mode
    };
    let by_mode = mode == spectator || mode == GameMode::Creative.id();
    let same = original.filter(|o| o.mode == mode);
    let may_fly = by_mode || same.is_some_and(|o| o.may_fly);
    let flying = may_fly && (same.is_some_and(|o| o.flying) || (by_mode && now.flying));
    if forced && mode != spectator && stranded(host, player) {
        send_back(host, player);
    }
    if mode != now.mode {
        host.close_menu(uuid);
        player.set_game_mode(host, GameMode::from_id(mode).ok_or("observer-failed")?);
        if player.game_mode(host).map(GameMode::id) != Some(mode) {
            return Err("observer-failed");
        }
    }
    let mut abilities = player.abilities(host).ok_or("observer-failed")?;
    abilities.may_fly = may_fly;
    abilities.flying = flying;
    abilities.fly_speed = original.map_or(now.fly_speed, |o| o.fly_speed);
    if !player.set_abilities(host, abilities) {
        return Err("observer-failed");
    }
    // Only flight really taken earns it, so switching in mid-fall gets nothing.
    let took = now.flying || now.mode == spectator;
    let airborne = forced && player.entity().on_ground(host) == Some(false);
    state::with(|s| {
        let done = !s.vanished(uuid) && !s.in_mode.contains(&uuid);
        let Ok(vanish) = &mut s.vanish else {
            return;
        };
        if !flying && !by_mode && (took || (airborne && !vanish.protected(uuid))) {
            vanish.protect(uuid, FALL_MS);
        }
        if done {
            vanish.finish_return(uuid);
        }
    });
    Ok(())
}

/// Unvanishing. In staff mode the kit's flight stays.
pub fn restore(host: &mut dyn ServerHost, uuid: u128) -> Result<(), &'static str> {
    confirm(host, uuid);
    // A legacy entry may have no saved mode yet.
    if saved(uuid).is_none() {
        return Ok(());
    }
    end(host, uuid, None, false, false)?;
    if state::with(|s| s.in_mode.contains(&uuid)) == Some(true) {
        modes::set_flight(host, uuid, true);
    }
    Ok(())
}

/// Ends fall protection once they stand, swim or climb, or when it runs out. Called once a tick
/// while they are online.
pub fn settle_fall(host: &mut dyn ServerHost, player: PlayerRef) {
    let entity = player.entity();
    let landed = entity.on_ground(host) == Some(true)
        || entity.is_in_water(host) == Some(true)
        || host.living(entity).and_then(|l| l.is_climbing(host)) == Some(true);
    state::with(|s| {
        let Ok(vanish) = &mut s.vanish else {
            return;
        };
        let uuid = player.uuid();
        if vanish.age(uuid, TICK_MS) || landed {
            vanish.unprotect(uuid);
        }
    });
}
