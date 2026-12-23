//! AFK disconnects and reconnect checks. Only the owning region can tell
//! whether a disconnect succeeded. Forwarding to it would only confirm delivery.

use super::{Game, INTERACTIONS, NativeServerPlayer, Out, Part, Smp, loaders, smp_store, state};
use crate::smp_presence::AfkAction;
use mod_api::{
    GameMode, LevelRef, PermissionError, PermissionNode, PermissionValue, PermissionValueType,
    ServerHost, Text,
};

/// Staff chat includes helpers. Custom roles can also hold vanish or staff mode
/// separately. On a handler failure leave the player connected.
fn staff(host: &mut dyn ServerHost, uuid: u128) -> bool {
    if host.operator_level(uuid).unwrap_or(0) >= crate::smp_perm::LEVEL {
        return true;
    }
    ["staff-tools.chat", "staff-tools.vanish", "staff-tools.mode"]
        .iter()
        .any(|name| {
            let node = PermissionNode::new(*name, PermissionValueType::Boolean);
            !matches!(
                host.permission_query(&node, uuid, &[]),
                Ok(PermissionValue::Boolean(false)) | Err(PermissionError::Unregistered)
            )
        })
}

fn message(mut line: String, loaders_enabled: bool) -> String {
    if loaders_enabled {
        line.push_str("\nUse /chunkloader to keep a chunk active while offline.");
    }
    line
}

pub(super) fn escalate(
    game: &mut Game<'_>,
    smp: &mut Smp,
    players: &[NativeServerPlayer],
    now: i64,
    out: &mut Vec<Out>,
) {
    let loaders_enabled = loaders::enabled(smp);
    let Ok(pr) = &mut smp.presence else { return };
    smp.region.afk_kicks.clear();
    for player in players {
        let uuid = player.uuid;
        match pr.afk_action(uuid, now, || player.game_mode == 3 || staff(game.h, uuid)) {
            Some(AfkAction::Warn(line)) => {
                out.push(Out::Tell(uuid, message(line, loaders_enabled)))
            }
            Some(AfkAction::Kick) => {
                smp.region.afk_kicks.insert(uuid, player.entity_id);
            }
            None => {}
        }
    }
}

pub(crate) fn login_denial(host: &mut dyn ServerHost, uuid: u128) -> Option<String> {
    let dir = host.world_dir()?.join(smp_store::DIR);
    let reason = {
        let guard = state(dir, host);
        let smp = guard.as_ref()?;
        if !smp.switches.on(Part::Presence) {
            return None;
        }
        let line = smp
            .presence
            .as_ref()
            .ok()?
            .login_denial(uuid, crate::now_ms())?;
        message(line, loaders::enabled(smp))
    };
    (!staff(host, uuid)).then_some(reason)
}

pub(super) fn disconnect_local(
    game: &mut Game<'_>,
    smp: &mut Smp,
    level: Option<LevelRef>,
    now: i64,
) {
    let loaders_enabled = loaders::enabled(smp);
    let Ok(pr) = &mut smp.presence else { return };
    smp.region.afk_kicks.retain(|&uuid, entity_id| {
        if !game.is_local_in_level(uuid, level) {
            return true;
        }
        let Some(player) = game.player_ref(uuid) else {
            return false;
        };
        if player.entity().id() as i32 != *entity_id
            || game.native_hidden(uuid)
            || player.game_mode(game.h) == Some(GameMode::Spectator)
            || staff(game.h, uuid)
            || INTERACTIONS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&uuid)
        {
            return false;
        }
        pr.disconnect_afk(uuid, now, |reason| {
            player
                .disconnect(game.h, Text::literal(message(reason, loaders_enabled)))
                .unwrap_or(false)
        });
        false
    });
    if let Err(err) = pr.save() {
        log::error!("[smp] {err}");
    }
}
