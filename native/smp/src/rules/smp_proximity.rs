// Proximity chat: `/pc <message>` is heard by the players within `RADIUS` blocks of the sender, in the same
// dimension, and by the sender. The sender is never told who or how many heard it, so `/pc` finds nobody
// through walls. No game types. Added to the game as
// `game::smp_proximity`; also a module of this crate, for its tests.

use super::smp_economy::Out;
use super::smp_places::Body;

pub const COMMANDS: [&str; 1] = ["pc"];
/// How far a proximity message carries, in blocks.
pub const RADIUS: f64 = 64.0;
/// The longest message, in characters (the chat box's own limit).
const MAX: usize = 256;

/// `/pc <message>` said by `me`, shown as `shown` (a nickname, or their name), to those of `others` in
/// earshot, vanished staff too: nothing tells the sender who heard.
pub fn command(me: &Body, shown: &str, others: &[Body], line: &str) -> Vec<Out> {
    let message = line.split_once(' ').map_or("", |(_, m)| m.trim());
    if message.is_empty() {
        return vec![Out::Error("Usage: /pc <message>".into())];
    }
    let message: String = message.chars().take(MAX).collect();
    let said = format!("[Nearby] {shown}: {message}");
    let heard = others
        .iter()
        .filter(|o| o.uuid != me.uuid && o.at.dimension == me.at.dimension)
        .filter(|o| {
            let (dx, dy, dz) = (o.at.x - me.at.x, o.at.y - me.at.y, o.at.z - me.at.z);
            dx * dx + dy * dy + dz * dz <= RADIUS * RADIUS
        });
    std::iter::once(me.uuid)
        .chain(heard.map(|o| o.uuid))
        .map(|uuid| Out::Tell(uuid, said.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::smp_places::Place;
    use super::*;

    fn body(uuid: u128, dimension: &str, x: f64, y: f64, z: f64) -> Body {
        Body {
            uuid,
            name: format!("p{uuid}"),
            at: Place {
                dimension: dimension.into(),
                x,
                y,
                z,
            },
            health: 20.0,
        }
    }

    fn told(out: &[Out]) -> Vec<u128> {
        out.iter()
            .filter_map(|o| match o {
                Out::Tell(u, _) => Some(*u),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn only_those_within_the_radius_in_the_same_dimension_hear() {
        let ow = "minecraft:overworld";
        let me = body(1, ow, 0.0, 64.0, 0.0);
        let others = [
            body(2, ow, 40.0, 64.0, 30.0),                   // 50 away
            body(3, ow, 64.0, 64.0, 0.0),                    // exactly 64
            body(4, ow, 50.0, 64.0, 50.0),                   // 70.7 away
            body(5, "minecraft:the_nether", 1.0, 64.0, 1.0), // next to us, another dimension
        ];
        let out = command(&me, "Alex", &others, "pc hello there");
        assert_eq!(told(&out), vec![1, 2, 3]);
        assert!(
            matches!(&out[0], Out::Tell(_, s) if s == "[Nearby] Alex: hello there"),
            "{out:?}"
        );
        assert_eq!(out.len(), 3, "no 'nobody heard' note when someone did");
    }

    #[test]
    fn a_lone_sender_is_not_told_nobody_heard() {
        // Telling them would show through walls whether anyone is near.
        let me = body(1, "minecraft:overworld", 0.0, 64.0, 0.0);
        let out = command(&me, "Alex", std::slice::from_ref(&me), "pc hi");
        assert_eq!(out, vec![Out::Tell(1, "[Nearby] Alex: hi".into())]);
    }

    #[test]
    fn a_message_is_needed() {
        let me = body(1, "minecraft:overworld", 0.0, 64.0, 0.0);
        for line in ["pc", "pc   "] {
            let out = command(&me, "Alex", &[], line);
            assert!(
                matches!(&out[..], [Out::Error(s)] if s.starts_with("Usage")),
                "{line:?}"
            );
        }
    }
}
