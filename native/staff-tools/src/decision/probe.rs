//! Compare the chosen wall with unbroken alternatives before the next break.
//! All arms use the same height, entry material and search depth.
use crate::aim::{Ore, geometry::Block};
use crate::xray::{self, Dimension};

const DIRECTIONS: [[i32; 2]; 4] = [[1, 0], [-1, 0], [0, 1], [0, -1]];
const RANGE: i32 = 8;
const MAX_VEIN: usize = 32;

#[derive(Debug)]
pub struct Choice {
    pub ore: Ore,
    pub chosen: bool,
    pub arms: u8,
    pub side: bool,
    pub vein: Vec<Block>,
}

pub fn rock(id: &str) -> bool {
    matches!(
        id,
        "minecraft:stone"
            | "minecraft:deepslate"
            | "minecraft:tuff"
            | "minecraft:granite"
            | "minecraft:diorite"
            | "minecraft:andesite"
            | "minecraft:netherrack"
            | "minecraft:basalt"
            | "minecraft:blackstone"
    )
}

fn offset([x, y, z]: Block, [dx, dz]: [i32; 2], steps: i32) -> Block {
    [x + steps * dx, y, z + steps * dz]
}

// Only one air neighbor may serve as the origin. Unknown terrain aborts
// the whole comparison, while an ambiguous entrance just excludes that wall.
fn entrance<'a>(wall: Block, read: &impl Fn(Block) -> Option<&'a str>) -> Option<Option<Block>> {
    let mut opening = None;
    for dir in DIRECTIONS {
        let p = offset(wall, dir, 1);
        let id = read(p)?;
        if xray::is_air(id) && opening.is_none() {
            opening = Some(p);
        } else if !xray::is_solid_opaque_terrain(id) {
            return Some(None);
        }
    }
    Some(opening)
}

pub fn inspect<'a>(
    dim: Dimension,
    wall: Block,
    original: &'a str,
    lookup: impl Fn(Block) -> Option<&'a str>,
) -> Option<Choice> {
    // The change hook runs after the break. Reconstruct the one removed cell.
    let read = |p| if p == wall { Some(original) } else { lookup(p) };
    let pivot = entrance(wall, &read)??;
    let mut arms = [false; 4];
    let mut side = false;
    for (i, dir) in DIRECTIONS.into_iter().enumerate() {
        let p = offset(pivot, dir, 1);
        let id = read(p)?;
        // A lateral opening identifies a side-wall decision from geometry
        // alone, before inspecting any deposits behind those walls.
        if xray::is_air(id) && p[0] != wall[0] && p[2] != wall[2] {
            side = true;
        }
        arms[i] = p == wall || (id == original && entrance(p, &read)? == Some(pivot));
    }
    let count = arms.iter().filter(|&&arm| arm).count() as u8;
    if count < 2 {
        return None;
    }

    // Sample the tunnel and a block above and below it. Compare like heights.
    // Prefer the existing CUSUM targets, otherwise use the nearest discovery.
    // Resolve ties and priority before checking whether the player chose it.
    let mut fallback = None;
    for depth in 2..=RANGE {
        'height: for dy in [0, -1, 1] {
            let mut found = None;
            for (i, dir) in DIRECTIONS.into_iter().enumerate() {
                if !arms[i] {
                    continue;
                }
                let mut p = offset(pivot, dir, depth);
                p[1] += dy;
                let id = read(p)?;
                if let Some(ore) = Ore::parse(dim, id) {
                    if found.is_some() {
                        continue 'height;
                    }
                    found = Some((ore, p, dir));
                } else if !rock(id) {
                    continue 'height;
                }
            }
            let Some((ore, target, dir)) = found else {
                continue;
            };
            let preferred = matches!(ore, Ore::Diamond | Ore::Debris);
            if !preferred && fallback.is_some() {
                continue;
            }
            let Some(vein) = sealed(dim, target, ore, &read)? else {
                continue;
            };
            let choice = Choice {
                ore,
                chosen: offset(pivot, dir, 1) == wall,
                arms: count,
                side,
                vein,
            };
            if preferred {
                return Some(choice);
            }
            fallback = Some(choice);
        }
    }
    fallback
}

// Require the entire connected seam to be surrounded, including diagonals.
// Missing terrain aborts the comparison. Exposed or oversized seams are ineligible.
fn sealed<'a>(
    dim: Dimension,
    target: Block,
    ore: Ore,
    read: &impl Fn(Block) -> Option<&'a str>,
) -> Option<Option<Vec<Block>>> {
    let mut vein = vec![target];
    let mut cursor = 0;
    while cursor < vein.len() {
        let [x, y, z] = vein[cursor];
        cursor += 1;
        for a in x - 1..=x + 1 {
            for b in y - 1..=y + 1 {
                for c in z - 1..=z + 1 {
                    let p = [a, b, c];
                    let id = read(p)?;
                    if !xray::is_solid_opaque_terrain(id) {
                        return Some(None);
                    }
                    if Ore::parse(dim, id) == Some(ore) && !vein.contains(&p) {
                        if vein.len() == MAX_VEIN {
                            return Some(None);
                        }
                        vein.push(p);
                    }
                }
            }
        }
    }
    Some(Some(vein))
}
