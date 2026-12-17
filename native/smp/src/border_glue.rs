//! `/claim show`: the walls between the claims around a player, drawn for that player alone as
//! text displays that only their client holds (`player.spawn_client_entity`: nothing in the world,
//! nothing saved, no other player sees them). A text display whose text is one space is a plain
//! background rectangle; stretched to the length of a border and the height of the level it is a
//! translucent wall. It has no collision, so the player walks through it, and it shows from far
//! away in the colour of the claim: green yours, red someone else's, white free.
//!
//! A wall is drawn where two neighbouring chunks have different holders, so a claim of many chunks
//! gets one barrier around it, not a grid of chunk borders, and along each border the chunks'
//! edges are joined into one long wall. The chunk the player stands in always shows its edges,
//! also against free land, so `/claim show` in the wild still draws the chunk.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use mod_api::{ClientEntitySpec, EntityDataItem, Identifier, ServerHost};

/// How many chunks around the player's are looked at for walls.
const RADIUS: i32 = 2;
/// The walls are spawned again this often, beside the old ones and with no gap between, in case
/// the client lost them without the server knowing.
const REFRESH_MS: i64 = 30_000;
/// A display this far (in blocks) from its wall's plane, on the side it is seen from, so it does
/// not fight the faces of the blocks that stand in the plane.
const LIFT: f32 = 0.02;
/// The display's render distance, as a multiple of the default 64 blocks.
const VIEW_RANGE: f32 = 2.0;

// `EntityDataSerializers` ids and the data indices of `Display` and `TextDisplay`.
const BYTE: i32 = 0;
const INT: i32 = 1;
const FLOAT: i32 = 3;
const COMPONENT: i32 = 5;
const VECTOR3: i32 = 39;
const TRANSLATION: u8 = 11;
const SCALE: u8 = 12;
const BRIGHTNESS: u8 = 16;
const VIEW_RANGE_DATA: u8 = 17;
const TEXT: u8 = 23;
const BACKGROUND: u8 = 25;
// A text display's `TextDisplay.DATA_STYLE_FLAGS_ID` is left at its default, no shadow, not see
// through (a wall stops at the hill in front of it) and not the default background.
const STYLE_FLAGS: u8 = 27;

/// Block light 15 and sky light 15 (`Brightness.pack`): the wall keeps its colour at night.
const FULL_BRIGHT: i32 = 15 << 4 | 15 << 20;

/// What a wall looks like. The alpha is well above the 26 below which the text background shader
/// drops a pixel.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Colour {
    Green,
    Red,
    White,
}

impl Colour {
    fn argb(self) -> i32 {
        match self {
            Self::Green => 0x6655_FF55,
            Self::Red => 0x66FF_5555,
            Self::White => 0x66FF_FFFF,
        }
    }
}

/// One straight wall: the plane `line` (a block coordinate) along the x axis (`along_x`, at that z)
/// or the z axis, from block `from` to `to` along it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Wall {
    along_x: bool,
    line: i32,
    from: i32,
    to: i32,
    colour: Colour,
}

/// Who holds a chunk: its owner, and whether that is the viewer or someone who trusts them.
pub(crate) type Holder = Option<(u128, bool)>;

/// The colour of the wall between two chunks, if there is one. `near` is whether one of them is
/// the chunk the player stands in.
fn edge(a: Holder, b: Holder, near: bool) -> Option<Colour> {
    if a.map(|h| h.0) == b.map(|h| h.0) {
        return (a.is_none() && near).then_some(Colour::White);
    }
    let mine = |h: Holder| h.is_some_and(|h| h.1);
    Some(if mine(a) || mine(b) {
        Colour::Green
    } else {
        Colour::Red
    })
}

/// The walls around chunk (`cx`, `cz`), with `holder` telling who holds a chunk.
pub(crate) fn walls(holder: impl Fn(i32, i32) -> Holder, cx: i32, cz: i32) -> Vec<Wall> {
    let mut walls = Vec::new();
    for along_x in [false, true] {
        // `across` runs over the lines (chunk edges) and `along` over the chunks beside each.
        let (c_across, c_along) = if along_x { (cz, cx) } else { (cx, cz) };
        let chunk = |across: i32, along: i32| {
            if along_x {
                holder(along, across)
            } else {
                holder(across, along)
            }
        };
        for across in (c_across - RADIUS)..=(c_across + RADIUS + 1) {
            let mut run: Option<(Colour, i32)> = None;
            for along in (c_along - RADIUS)..=(c_along + RADIUS + 1) {
                let colour = (along <= c_along + RADIUS)
                    .then(|| {
                        let near =
                            along == c_along && (across == c_across || across == c_across + 1);
                        edge(chunk(across - 1, along), chunk(across, along), near)
                    })
                    .flatten();
                match (run, colour) {
                    (Some((c, _)), Some(now)) if c == now => {}
                    _ => {
                        if let Some((c, start)) = run.take() {
                            walls.push(Wall {
                                along_x,
                                line: across * 16,
                                from: start * 16,
                                to: along * 16,
                                colour: c,
                            });
                        }
                        run = colour.map(|c| (c, along));
                    }
                }
            }
        }
    }
    walls
}

fn varint(mut v: u32) -> Vec<u8> {
    let mut out = Vec::new();
    while v >= 0x80 {
        out.push((v & 0x7F) as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
    out
}

fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// The two displays of a wall, one for each side it is seen from (a text display is not drawn
/// from behind), for a level whose lowest block is `min_y` and which is `height` blocks high.
///
/// A text display of one space has a background of 5 by 10 font pixels (`TextDisplayRenderer`:
/// from -1 to the text's width of 4, and from -1 to its height of 9), 40 of which are a block and
/// whose bottom edge is the display's own y. So scaling by 8 along x and 4 along y gives a block
/// each, and the rectangle sits half a pixel off centre along x, which the translation takes out.
fn specs(wall: &Wall, min_y: i32, height: i32) -> [ClientEntitySpec; 2] {
    let length = (wall.to - wall.from) as f32;
    let middle = f64::from(wall.from + wall.to) / 2.0;
    let kind = Identifier::parse("minecraft:text_display").expect("a valid id");
    let data = vec![
        EntityDataItem::new(TRANSLATION, VECTOR3, floats(&[-0.1 * length, 0.0, LIFT])),
        EntityDataItem::new(
            SCALE,
            VECTOR3,
            floats(&[8.0 * length, 4.0 * height as f32, 1.0]),
        ),
        EntityDataItem::new(BRIGHTNESS, INT, varint(FULL_BRIGHT as u32)),
        EntityDataItem::new(VIEW_RANGE_DATA, FLOAT, floats(&[VIEW_RANGE])),
        // The text is the string tag " ", in network NBT (no root name).
        EntityDataItem::new(TEXT, COMPONENT, vec![8, 0, 1, b' ']),
        EntityDataItem::new(BACKGROUND, INT, varint(wall.colour.argb() as u32)),
        EntityDataItem::new(STYLE_FLAGS, BYTE, vec![0]),
    ];
    let (position, yaw) = if wall.along_x {
        ([middle, f64::from(min_y), f64::from(wall.line)], 0.0)
    } else {
        ([f64::from(wall.line), f64::from(min_y), middle], 90.0)
    };
    [0.0, 180.0].map(|turn| {
        let mut spec = ClientEntitySpec::new(kind.clone(), position);
        spec.yaw = yaw + turn;
        spec.data = data.clone();
        spec
    })
}

struct Shown {
    level: String,
    /// The two entity ids of each wall.
    walls: HashMap<Wall, [i32; 2]>,
    /// The level's lowest block and height the walls were made for.
    height: (i32, i32),
    /// When the walls were last all spawned.
    at: i64,
    /// The client may have lost its walls (the player respawned).
    stale: bool,
}

fn shown() -> std::sync::MutexGuard<'static, HashMap<u128, Shown>> {
    static SHOWN: OnceLock<Mutex<HashMap<u128, Shown>>> = OnceLock::new();
    SHOWN
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Puts `wanted` in front of the player and takes away the walls that no longer belong. Cheap
/// when nothing changed since the last call.
pub(crate) fn update(host: &mut dyn ServerHost, uuid: u128, wanted: &[Wall], now: i64) {
    let Some(player) = host.player(uuid) else {
        return;
    };
    let Some(level) = player.level(host) else {
        return;
    };
    let Some(height) = level.height(&*host) else {
        return;
    };
    let level_name = player
        .dimension(host)
        .map(|d| d.to_string())
        .unwrap_or_default();
    let old = shown().remove(&uuid);
    let wanted: HashSet<Wall> = wanted.iter().copied().collect();
    let rebuild = old.as_ref().is_none_or(|s| {
        s.level != level_name || s.height != height || s.stale || now - s.at >= REFRESH_MS
    });
    let spawned_at = old.as_ref().map_or(now, |s| s.at);
    if !rebuild
        && let Some(s) = &old
        && s.walls.len() == wanted.len()
        && wanted.iter().all(|w| s.walls.contains_key(w))
    {
        if let Some(s) = old {
            shown().insert(uuid, s);
        }
        return;
    }
    let (mut kept, gone) = match old {
        Some(s) if !rebuild => (s.walls, HashMap::new()),
        Some(s) => (HashMap::new(), s.walls),
        None => (HashMap::new(), HashMap::new()),
    };
    // What the client no longer needs goes after the new walls are spawned, so a refresh has no gap.
    let mut leave: Vec<i32> = gone.into_values().flatten().collect();
    kept.retain(|wall, ids| {
        let keep = wanted.contains(wall);
        if !keep {
            leave.extend(*ids);
        }
        keep
    });
    for wall in &wanted {
        if kept.contains_key(wall) {
            continue;
        }
        let mut ids = [0; 2];
        let mut made = 0;
        for spec in specs(wall, height.0, height.1) {
            match player.spawn_client_entity(host, spec) {
                Ok(id) => {
                    ids[made] = id;
                    made += 1;
                }
                Err(e) => {
                    log::warn!("[smp] claim show: no wall for {uuid:032x}: {e:?}");
                    break;
                }
            }
        }
        if made == 2 {
            kept.insert(*wall, ids);
        } else {
            leave.extend(&ids[..made]);
        }
    }
    for id in leave {
        let _ = player.remove_client_entity(host, id);
    }
    let at = if rebuild { now } else { spawned_at };
    shown().insert(
        uuid,
        Shown {
            level: level_name,
            walls: kept,
            height,
            at,
            stale: false,
        },
    );
}

/// Takes the walls away from the player's client.
pub(crate) fn clear(host: &mut dyn ServerHost, uuid: u128) {
    let Some(old) = shown().remove(&uuid) else {
        return;
    };
    let Some(player) = host.player(uuid) else {
        return;
    };
    for id in old.walls.into_values().flatten() {
        let _ = player.remove_client_entity(host, id);
    }
}

/// The player left: their client, and the walls it held, are gone.
pub(crate) fn forget(uuid: u128) {
    shown().remove(&uuid);
}

/// The player respawned: the client may have dropped the walls, so the next update spawns them again.
pub(crate) fn respawned(uuid: u128) {
    if let Some(s) = shown().get_mut(&uuid) {
        s.stale = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u128 = 1;
    const OTHER: u128 = 2;

    fn grid(mine: &[(i32, i32)], other: &[(i32, i32)]) -> impl Fn(i32, i32) -> Holder {
        let (mine, other) = (mine.to_vec(), other.to_vec());
        move |x, z| {
            if mine.contains(&(x, z)) {
                Some((ME, true))
            } else if other.contains(&(x, z)) {
                Some((OTHER, false))
            } else {
                None
            }
        }
    }

    fn sorted(mut w: Vec<Wall>) -> Vec<(bool, i32, i32, i32, Colour)> {
        w.sort_by_key(|w| (w.along_x, w.line, w.from));
        w.iter()
            .map(|w| (w.along_x, w.line, w.from, w.to, w.colour))
            .collect()
    }

    #[test]
    fn a_claim_of_four_chunks_gets_one_barrier_with_no_walls_inside() {
        // Chunks (0,0)..(1,1) are mine: blocks 0..32 on both axes.
        let claim = [(0, 0), (1, 0), (0, 1), (1, 1)];
        let got = sorted(walls(grid(&claim, &[]), 1, 1));
        assert_eq!(
            got,
            vec![
                (false, 0, 0, 32, Colour::Green),
                (false, 32, 0, 32, Colour::Green),
                (true, 0, 0, 32, Colour::Green),
                (true, 32, 0, 32, Colour::Green),
            ]
        );
    }

    #[test]
    fn standing_in_free_land_draws_only_that_chunk_in_white() {
        let got = sorted(walls(grid(&[], &[]), 3, -2));
        // Chunk (3, -2): x 48..64, z -32..-16.
        assert_eq!(
            got,
            vec![
                (false, 48, -32, -16, Colour::White),
                (false, 64, -32, -16, Colour::White),
                (true, -32, 48, 64, Colour::White),
                (true, -16, 48, 64, Colour::White),
            ]
        );
    }

    #[test]
    fn a_stranger_is_red_my_claim_green_and_the_players_own_free_chunk_white() {
        // The player stands in free chunk (0,0). I hold (-1,0); a stranger holds (1,0) and (1,1).
        let got = sorted(walls(grid(&[(-1, 0)], &[(1, 0), (1, 1)]), 0, 0));
        assert_eq!(
            got,
            vec![
                (false, -16, 0, 16, Colour::Green),
                (false, 0, 0, 16, Colour::Green),
                (false, 16, 0, 32, Colour::Red),
                (false, 32, 0, 32, Colour::Red),
                // Along z = 0: mine, then the player's free chunk, then the stranger's.
                (true, 0, -16, 0, Colour::Green),
                (true, 0, 0, 16, Colour::White),
                (true, 0, 16, 32, Colour::Red),
                // Along z = 16: nothing between the stranger's two chunks, so none under them.
                (true, 16, -16, 0, Colour::Green),
                (true, 16, 0, 16, Colour::White),
                (true, 32, 16, 32, Colour::Red),
            ]
        );
    }

    #[test]
    fn a_wall_is_two_displays_with_the_geometry_of_a_chunk_edge_of_any_height() {
        let wall = Wall {
            along_x: true,
            line: 64,
            from: 16,
            to: 32,
            colour: Colour::Green,
        };
        let [front, back] = specs(&wall, -64, 384);
        assert_eq!(front.position, [24.0, -64.0, 64.0]);
        assert_eq!(back.position, front.position);
        assert_eq!((front.yaw, back.yaw), (0.0, 180.0));
        let item = |i: u8| {
            front
                .data
                .iter()
                .find(|d| d.index == i)
                .unwrap()
                .value
                .clone()
        };
        // 16 blocks wide is 128 along x, 384 high is 1536 along y; the half pixel is 1.6 blocks.
        assert_eq!(item(SCALE), floats(&[128.0, 1536.0, 1.0]));
        assert_eq!(item(TRANSLATION), floats(&[-1.6, 0.0, 0.02]));
        assert_eq!(item(TEXT), vec![8, 0, 1, 0x20]);
        // 0x6655FF55 as a varint (five bytes: the value needs 31 bits).
        assert_eq!(item(BACKGROUND), vec![0xD5, 0xFE, 0xD7, 0xB2, 0x06]);
        // Full block and sky light is 15 << 4 | 15 << 20 = 15_728_880.
        assert_eq!(item(BRIGHTNESS), vec![0xF0, 0x81, 0xC0, 0x07]);
        let along_z = Wall {
            along_x: false,
            line: -16,
            from: 0,
            to: 80,
            colour: Colour::Red,
        };
        let [front, back] = specs(&along_z, 0, 256);
        assert_eq!(front.position, [-16.0, 0.0, 40.0]);
        assert_eq!((front.yaw, back.yaw), (90.0, 270.0));
    }
}
