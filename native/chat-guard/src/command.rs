//! The message of a typed command (`player_command` gives the line without its slash).
use crate::perm;
use crate::rules::settings::MessageCommand;

/// A command that carries a message.
#[derive(Debug, PartialEq, Eq)]
pub struct Message<'a> {
    /// The first argument before the message: `/msg`'s target.
    pub target: Option<&'a str>,
    pub text: &'a str,
}

/// The staff commands and the node that gates each; `/ignore` and `/unignore` are open to everyone.
pub const STAFF: [(&str, &str); 5] = [
    (perm::SLOWMODE, "slowmode"),
    (perm::SLOWMODE, "slowmode <seconds:integer>"),
    (perm::CHATLOCK, "chatlock"),
    (perm::CLEARCHAT, "clearchat"),
    (perm::RELOAD, "chatguard reload"),
];

/// The node a command's first word needs; none for one open to everyone.
pub fn node_of(literal: &str) -> Option<&'static str> {
    Some(match literal {
        "slowmode" => perm::SLOWMODE,
        "chatlock" => perm::CHATLOCK,
        "clearchat" => perm::CLEARCHAT,
        "chatguard" => perm::RELOAD,
        _ => return None,
    })
}

/// The first argument of `text` and the rest: a selector keeps its bracketed options, quotes
/// included.
fn argument(text: &str) -> (&str, &str) {
    let (mut depth, mut quote, mut escaped) = (0u32, None, false);
    for (at, c) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some(_), '\\') => escaped = true,
            (Some(open), c) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') if depth > 0 => quote = Some(c),
            (None, '[' | '{') if text.starts_with('@') => depth += 1,
            (None, ']' | '}') => depth = depth.saturating_sub(1),
            (None, ' ') if depth == 0 => return (&text[..at], &text[at + 1..]),
            _ => {}
        }
    }
    (text, "")
}

/// The message of `command`, when it is one of `commands` and has one.
pub fn message<'a>(command: &'a str, commands: &[MessageCommand]) -> Option<Message<'a>> {
    let (root, mut rest) = command.split_once(' ')?;
    // `/minecraft:msg` runs the same command as `/msg`.
    let root = root.strip_prefix("minecraft:").unwrap_or(root);
    let known = commands.iter().find(|c| c.name == root)?;
    let mut target = None;
    for _ in 0..known.skip {
        let (first, left) = argument(rest);
        target.get_or_insert(first);
        rest = left;
    }
    (!rest.trim().is_empty()).then_some(Message { target, text: rest })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::settings::Commands;

    fn of(command: &str) -> Option<(Option<&str>, &str)> {
        message(command, &Commands::default().messages).map(|m| (m.target, m.text))
    }

    #[test]
    fn the_message_follows_the_target() {
        assert_eq!(
            of("msg Bob hello  there"),
            Some((Some("Bob"), "hello  there"))
        );
        assert_eq!(
            of(r#"w @a[name="a ] b",limit=1] hi"#),
            Some((Some(r#"@a[name="a ] b",limit=1]"#), "hi"))
        );
        assert_eq!(of("minecraft:msg Bob hello"), Some((Some("Bob"), "hello")));
        assert_eq!(of("me waves"), Some((None, "waves")));
        assert_eq!(of("tm go now"), Some((None, "go now")));
        for other in ["msg Bob", "gamemode creative", "me", "messages hi"] {
            assert_eq!(of(other), None, "{other}");
        }
    }
}
