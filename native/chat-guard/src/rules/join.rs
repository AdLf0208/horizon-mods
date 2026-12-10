//! A newcomer waits: no chat for some seconds after joining, and no links for some more.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Chat,
    Links,
}

/// What a player who joined at `joined` may not do yet.
pub fn wait(
    joined: i64,
    chat_ms: i64,
    links_ms: i64,
    has_link: bool,
    chatting: bool,
    now: i64,
) -> Option<Wait> {
    let since = now.saturating_sub(joined);
    if chatting && since < chat_ms {
        Some(Wait::Chat)
    } else if has_link && since < links_ms {
        Some(Wait::Links)
    } else {
        None
    }
}
