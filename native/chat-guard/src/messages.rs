//! What players and staff read.
use crate::rules::{Place, Reason, score::Category};

/// Why a text was refused, without a final period: a mute shows it too.
pub fn why(reason: Reason) -> String {
    match reason {
        Reason::Slur => "slurs aren't allowed here".into(),
        Reason::Word => "that word isn't allowed here".into(),
        Reason::Locked => "chat is locked".into(),
        Reason::Slow(seconds) => format!("slow mode is on, wait {seconds} s"),
        Reason::JoinChat => "wait a moment after joining".into(),
        Reason::JoinLinks => "new players can't post links yet".into(),
        Reason::Rate => "slow down".into(),
        Reason::Repeat => "don't repeat yourself".into(),
        Reason::SameLine => "too many players are saying that".into(),
        Reason::Ad => "advertising isn't allowed here".into(),
        Reason::Characters => "those characters aren't allowed here".into(),
        Reason::Caps => "don't shout".into(),
        Reason::Flood => "don't flood the chat".into(),
    }
}

/// The reason a mute for a category's levels carries, in the punishments' history.
pub fn punishment(category: Category) -> &'static str {
    match category {
        Category::Words => "Slurs aren't allowed here (Chat Guard)",
        Category::Spam => "Spamming (Chat Guard)",
        Category::Ads => "Advertising (Chat Guard)",
    }
}

/// The reason a temporary ban gives at login.
pub fn ban(category: Category) -> &'static str {
    match category {
        Category::Words => "Hate speech in chat (Chat Guard)",
        Category::Spam => "Spamming (Chat Guard)",
        Category::Ads => "Advertising (Chat Guard)",
    }
}

/// What the sender reads about a refused text.
pub fn refused(place: Place, reason: Reason, warn: bool) -> String {
    let warning = if warn { " This is a warning." } else { "" };
    let why = why(reason);
    let mut chars = why.chars();
    let first = chars
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default();
    let why = format!("{first}{}", chars.as_str());
    match place {
        Place::Name => format!("You can't join with this name: {why}.{warning}"),
        _ => format!("{why}.{warning}"),
    }
}
