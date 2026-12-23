//! A temporary sign visible only to the requesting player. All value checks and
//! transactions still go through the trading menu on the player's owning region.
use super::Game;
use mod_api::{ClientboundPlayPacket, Compound, HostBlockStates, Identifier, LevelRef, Tag};

pub(super) struct Sign {
    level: LevelRef,
    pos: [i32; 3],
}

fn packed([x, y, z]: [i32; 3]) -> [u8; 8] {
    (((i64::from(x) & 0x3ff_ffff) << 38)
        | ((i64::from(z) & 0x3ff_ffff) << 12)
        | (i64::from(y) & 0xfff))
        .to_be_bytes()
}

impl Sign {
    pub fn open(
        g: &mut Game<'_>,
        who: u128,
        token: u64,
        what: &str,
        hint: &str,
        value: Option<i64>,
    ) -> Option<Self> {
        let p = g.player_ref(who)?;
        let level = p.level(g.h)?;
        let [x, y, z] = p.entity().position(g.h)?.map(|v| v.floor() as i32);
        let state = g.h.block_state_id("minecraft:oak_sign")?;
        // Use nearby air so no real block entity can be hidden or edited. Rotate
        // locations so the preceding editor's close cannot answer the next one.
        let pos = [3, 4, 5, 2, 1].into_iter().find_map(|height| {
            (0..9).find_map(|offset| {
                // Prefer overhead space, then try beside the player under a low ceiling.
                let n = ((token % 9) as i32 + offset) % 9;
                if height == 1 && n == 4 {
                    return None;
                }
                let pos = [x + n % 3 - 1, y + height, z + n / 3 - 1];
                let real = level.block_state(g.h, pos)?;
                g.h.block_states().is_air(real)?.then_some(pos)
            })
        })?;
        let sign = Self { level, pos };
        let initial = value.map(|n| n.to_string()).unwrap_or_default();
        let lines = [initial.as_str(), "^^^^^^^^^^^^", what, hint];
        let mut front = Compound::new();
        front.insert(
            "messages".into(),
            Tag::List(lines.map(|s| Tag::String(s.into())).into()),
        );
        let mut tag = Compound::new();
        tag.insert("front_text".into(), Tag::Compound(front));
        let id = Identifier::parse("minecraft:open_sign_editor").ok()?;
        let mut body = packed(pos).to_vec();
        body.push(1); // SignTextSlot::FRONT
        p.show_block_entity(g.h, pos, state, tag).ok()?;
        if g.h
            .player_send_packet(p, ClientboundPlayPacket::new(id, body))
            .is_err()
        {
            sign.restore(g, who);
            return None;
        }
        Some(sign)
    }

    pub fn restore(&self, g: &mut Game<'_>, who: u128) {
        if let Some(p) = g.player_ref(who) {
            let _ = p.revert_block_change(g.h, self.level, self.pos);
        }
    }

    pub fn read<'a>(&self, g: &Game<'_>, who: u128, body: &'a [u8]) -> Option<&'a str> {
        if g.player_ref(who)?.level(g.h)? != self.level {
            return None;
        }
        first_line(body.strip_prefix(&packed(self.pos))?)
    }
}

// The host supplies a decoded and re-encoded SignUpdate. 26.3 puts the four
// UTF-8 strings before the face. Only the first line is an input field.
fn first_line(mut body: &[u8]) -> Option<&str> {
    let mut result = None;
    for _ in 0..4 {
        let (&first, rest) = body.split_first()?;
        body = rest;
        let mut len = usize::from(first & 127);
        if first >= 128 {
            let (&high, rest) = body.split_first()?;
            if high >= 128 {
                return None;
            }
            len += usize::from(high) << 7;
            body = rest;
        }
        let (text, rest) = body.split_at_checked(len)?;
        result.get_or_insert(std::str::from_utf8(text).ok()?);
        body = rest;
    }
    if body != [1] {
        return None;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_front_sign_submits_its_first_line() {
        let mut data = vec![3, b'1', b'2', b'3', 1, b'^', 0, 0, 1];
        assert_eq!(first_line(&data), Some("123"));
        data.pop();
        assert_eq!(first_line(&data), None);
        data.push(0);
        assert_eq!(first_line(&data), None);
        assert_eq!(first_line(&[0, 0, 0, 0, 1]), Some(""));
    }
}
