//! `/claim show`: the border of the chunk a player stands in, drawn for that player alone as
//! banners standing on its edge blocks (`player_show_block`, a block only their client holds).
//! A banner has no collision, so the player walks through it, and it shows from far away in the
//! colour of the claim: green theirs, red someone else's, white free. Nothing in the world
//! changes: a banner is put back as the real block when the border moves on.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use mod_api::{LevelRef, ServerHost};

/// Rows of the border looked at above and below the player, for the ground to put a banner on.
const REACH: i32 = 8;
/// The border is sent again this often, since a reloaded chunk shows the real blocks.
const RESEND_MS: i64 = 5_000;

struct Shown {
    level: String,
    key: (i32, i32, i32, u8),
    blocks: HashSet<[i32; 3]>,
    at: i64,
}

fn shown() -> std::sync::MutexGuard<'static, HashMap<u128, Shown>> {
    static SHOWN: OnceLock<Mutex<HashMap<u128, Shown>>> = OnceLock::new();
    SHOWN
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn is_air(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> Option<bool> {
    let state = level.block_state(host, pos)?;
    Some(matches!(
        state.block().id(host).as_str(),
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
    ))
}

/// The blocks along the chunk's outer edge, as columns.
fn edge_columns(cx: i32, cz: i32) -> Vec<[i32; 2]> {
    let (x0, z0) = (cx * 16, cz * 16);
    let mut columns = Vec::with_capacity(60);
    for i in 0..16 {
        columns.push([x0 + i, z0]);
        columns.push([x0 + i, z0 + 15]);
        if i != 0 && i != 15 {
            columns.push([x0, z0 + i]);
            columns.push([x0 + 15, z0 + i]);
        }
    }
    columns
}

/// Puts the border of chunk (`cx`, `cz`) in front of the player, in the colour of `relation`
/// (true theirs, false someone else's, none free). Cheap when nothing moved since the last call.
pub(crate) fn update(
    host: &mut dyn ServerHost,
    uuid: u128,
    cx: i32,
    cz: i32,
    y: i32,
    relation: Option<bool>,
    now: i64,
) {
    let Some(player) = host.player(uuid) else {
        return;
    };
    let Some(level) = player.level(host) else {
        return;
    };
    let level_name = player
        .dimension(host)
        .map(|d| d.to_string())
        .unwrap_or_default();
    let colour = match relation {
        Some(true) => 0,
        Some(false) => 1,
        None => 2,
    };
    let key = (cx, cz, y.div_euclid(6), colour);
    let (old, fresh) = {
        let mut all = shown();
        match all.get(&uuid) {
            Some(s) if s.level == level_name && s.key == key && now - s.at < RESEND_MS => return,
            Some(s) if s.level == level_name => (s.blocks.clone(), false),
            _ => {
                all.remove(&uuid);
                (HashSet::new(), true)
            }
        }
    };
    let banner = [
        "minecraft:lime_banner",
        "minecraft:red_banner",
        "minecraft:white_banner",
    ][usize::from(colour)];
    let Some(banner) = host.block_state_id(banner) else {
        return;
    };
    let base = key.2 * 6;
    let mut wanted = HashSet::new();
    for [x, z] in edge_columns(cx, cz) {
        for yy in ((base - REACH)..=(base + REACH + 6)).rev() {
            let (here, below) = (
                is_air(&*host, level, [x, yy, z]),
                is_air(&*host, level, [x, yy - 1, z]),
            );
            if here == Some(true) && below == Some(false) {
                wanted.insert([x, yy, z]);
                break;
            }
        }
    }
    for pos in &wanted {
        let _ = player.show_block(host, *pos, banner);
    }
    if !fresh {
        for pos in old.difference(&wanted) {
            if let Some(real) = level.block_state(host, *pos) {
                let _ = player.show_block(host, *pos, real);
            }
        }
    }
    shown().insert(
        uuid,
        Shown {
            level: level_name,
            key,
            blocks: wanted,
            at: now,
        },
    );
}

/// Takes the border away from the player's client.
pub(crate) fn clear(host: &mut dyn ServerHost, uuid: u128) {
    let Some(old) = shown().remove(&uuid) else {
        return;
    };
    let Some(player) = host.player(uuid) else {
        return;
    };
    let Some(level) = player.level(host) else {
        return;
    };
    if player.dimension(host).map(|d| d.to_string()) != Some(old.level.clone()) {
        return;
    }
    for pos in old.blocks {
        if let Some(real) = level.block_state(host, pos) {
            let _ = player.show_block(host, pos, real);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::edge_columns;

    #[test]
    fn the_edge_of_a_chunk_is_its_sixty_outer_columns() {
        let columns = edge_columns(-1, 2);
        assert_eq!(columns.len(), 60);
        assert!(columns.iter().all(|[x, z]| {
            (-16..0).contains(x)
                && (32..48).contains(z)
                && (*x == -16 || *x == -1 || *z == 32 || *z == 47)
        }));
        let unique: std::collections::HashSet<_> = columns.iter().collect();
        assert_eq!(unique.len(), 60);
    }
}
