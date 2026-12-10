//! Characters that break chat: stacked combining marks (zalgo), direction overrides and private-use
//! characters.

/// What to take out.
#[derive(Clone, Copy, Debug)]
pub struct Strip {
    /// Combining marks kept on one letter; the rest go.
    pub max_combining: usize,
    pub bidi: bool,
    pub private_use: bool,
}

fn combining(c: char) -> bool {
    matches!(
        u32::from(c),
        0x300..=0x36F | 0x483..=0x489 | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

/// The embeddings, overrides and isolates. The plain direction marks (U+200E, U+200F) stay:
/// right-to-left languages write with them.
fn bidi(c: char) -> bool {
    matches!(u32::from(c), 0x202A..=0x202E | 0x2066..=0x2069)
}

fn private_use(c: char) -> bool {
    matches!(u32::from(c), 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

/// The text without them; None when it had none.
pub fn cleaned(text: &str, strip: Strip) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let (mut stacked, mut removed) = (0, false);
    for c in text.chars() {
        let drop = if combining(c) {
            stacked += 1;
            stacked > strip.max_combining
        } else {
            stacked = 0;
            (strip.bidi && bidi(c)) || (strip.private_use && private_use(c))
        };
        if drop {
            removed = true;
        } else {
            out.push(c);
        }
    }
    removed.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Strip = Strip {
        max_combining: 2,
        bidi: true,
        private_use: true,
    };

    #[test]
    fn zalgo_overrides_and_private_use_go_and_accents_stay() {
        let zalgo = "h\u{301}\u{302}\u{303}\u{304}i";
        assert_eq!(cleaned(zalgo, ALL).as_deref(), Some("h\u{301}\u{302}i"));
        assert_eq!(cleaned("a\u{202E}b\u{E000}c", ALL).as_deref(), Some("abc"));
        assert_eq!(cleaned("café e\u{301} עברית\u{200F}", ALL), None);
    }
}
