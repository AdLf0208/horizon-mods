//! The checks, in plain Rust: no game types, so `cargo test` covers them.
pub mod ads;
pub mod caps;
pub mod flood;
pub mod join;
mod normalize;
pub mod rate;
pub mod score;
pub mod settings;
pub mod similar;
mod slurs;
pub mod unicode;
pub mod words;

use std::collections::{HashMap, HashSet};

use score::Category;
use settings::{Action, Settings};
use words::Filter;

/// Where a text is going.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A chat message: it can be rewritten.
    Chat,
    /// A command's message (`/msg`, `/me`...): sent as typed or not at all.
    Command,
    /// A sign's lines: they can be rewritten.
    Sign,
    Book,
    Anvil,
    /// A joining player's name.
    Name,
}

impl Place {
    pub fn name(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Command => "command",
            Self::Sign => "sign",
            Self::Book => "book",
            Self::Anvil => "anvil",
            Self::Name => "name",
        }
    }

    /// Messages to other players, where rates, repeats and the chat lock apply.
    fn talks(self) -> bool {
        matches!(self, Self::Chat | Self::Command)
    }

    fn rewritable(self) -> bool {
        matches!(self, Self::Chat | Self::Sign)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// A word of the built-in slur list.
    Slur,
    /// A word of one of the server's own lists.
    Word,
    Locked,
    /// Slow mode, with the seconds still to wait.
    Slow(u32),
    JoinChat,
    JoinLinks,
    Rate,
    Repeat,
    SameLine,
    Ad,
    Characters,
    Caps,
    Flood,
}

impl Reason {
    /// As the log names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Slur => "slur",
            Self::Word => "word",
            Self::Locked => "locked",
            Self::Slow(_) => "slowmode",
            Self::JoinChat => "join-chat",
            Self::JoinLinks => "join-links",
            Self::Rate => "rate",
            Self::Repeat => "repeat",
            Self::SameLine => "same-line",
            Self::Ad => "ad",
            Self::Characters => "characters",
            Self::Caps => "caps",
            Self::Flood => "flood",
        }
    }

    /// The violation level a refusal raises; None for one that is no offence.
    pub fn category(self) -> Option<Category> {
        match self {
            Self::Slur | Self::Word => Some(Category::Words),
            Self::Rate | Self::Repeat | Self::SameLine => Some(Category::Spam),
            Self::Ad => Some(Category::Ads),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    /// Send this instead.
    Rewrite {
        text: String,
        reason: Reason,
    },
    /// Send nothing. `score` is what the hit adds to its category's level.
    Block {
        reason: Reason,
        score: u32,
    },
}

fn block(reason: Reason) -> Verdict {
    Verdict::Block {
        reason,
        score: u32::from(reason.category().is_some()),
    }
}

/// The compiled word lists.
pub struct Lists {
    slurs: Option<Filter>,
    /// Each extra list's file name, action and entries.
    extra: Vec<(String, Action, Filter)>,
}

impl Lists {
    /// The built-in list (unless turned off) and the server's own, as (name, action, text).
    pub fn new(default_list: bool, extra: &[(String, Action, String)]) -> Self {
        Self {
            slurs: default_list.then(|| Filter::new(words::DEFAULT_WORDS)),
            extra: extra
                .iter()
                .map(|(name, action, text)| (name.clone(), *action, Filter::new(text)))
                .collect(),
        }
    }

    pub fn words(&self) -> usize {
        self.slurs.as_ref().map_or(0, Filter::len)
            + self
                .extra
                .iter()
                .map(|(.., filter)| filter.len())
                .sum::<usize>()
    }

    fn refused(&self, text: &str) -> Option<Reason> {
        if self.slurs.as_ref().is_some_and(|f| f.matches(text)) {
            return Some(Reason::Slur);
        }
        self.extra
            .iter()
            .any(|(_, action, f)| *action == Action::Block && f.matches(text))
            .then_some(Reason::Word)
    }

    pub(crate) fn censored(&self, text: &str) -> Option<String> {
        let mut out: Option<String> = None;
        for (_, action, filter) in &self.extra {
            if *action == Action::Censor
                && let Some(next) = filter.censor(out.as_deref().unwrap_or(text))
            {
                out = Some(next);
            }
        }
        out
    }

    /// The alert list `text` matches, by file name.
    pub fn alert(&self, text: &str) -> Option<&str> {
        self.extra
            .iter()
            .find(|(_, action, f)| *action == Action::Alert && f.matches(text))
            .map(|(name, ..)| name.as_str())
    }
}

/// What the checks remember of one player.
#[derive(Debug, Default)]
struct Player {
    joined: Option<i64>,
    staff: bool,
    bucket: Option<rate::Bucket>,
    own: similar::Own,
    last_line: Option<i64>,
}

pub struct State {
    pub settings: Settings,
    pub lists: Lists,
    /// `/chatlock`.
    pub locked: bool,
    /// `/slowmode`, in seconds; 0: off.
    pub slow_seconds: u32,
    players: HashMap<u128, Player>,
    crowd: similar::Crowd,
}

impl State {
    pub fn new(settings: Settings, lists: Lists) -> Self {
        Self {
            settings,
            lists,
            locked: false,
            slow_seconds: 0,
            players: HashMap::new(),
            crowd: similar::Crowd::default(),
        }
    }

    /// `/chatguard reload`: what players did, the lock and slow mode stay.
    pub fn reconfigure(&mut self, settings: Settings, lists: Lists) {
        self.settings = settings;
        self.lists = lists;
    }

    pub fn joined(&mut self, player: u128, now: i64) {
        self.players.entry(player).or_default().joined = Some(now);
    }

    pub fn set_staff(&mut self, player: u128, staff: bool) {
        self.players.entry(player).or_default().staff = staff;
    }

    pub fn is_staff(&self, player: u128) -> bool {
        self.players.get(&player).is_some_and(|p| p.staff)
    }

    /// Forgets players who left (`online` says who is on) once nothing of theirs still counts.
    pub fn prune(&mut self, online: &HashSet<u128>, now: i64) {
        let window = self.window().max(self.per_ms());
        self.players.retain(|uuid, p| {
            online.contains(uuid)
                || p.last_line
                    .is_some_and(|at| now.saturating_sub(at) < window)
        });
    }

    fn window(&self) -> i64 {
        i64::from(self.settings.similar.seconds) * 1000
    }

    fn per_ms(&self) -> i64 {
        i64::from(self.settings.rate.per_seconds) * 1000
    }
}

/// Whether `player` may send `text` to `place`, and as what. Words are checked for everyone; the
/// rest not for staff. Sending changes what is remembered: call it once for each text sent.
pub fn check(state: &mut State, player: u128, place: Place, text: &str, now: i64) -> Verdict {
    // Words first: a slur counts however else the message would have been refused.
    if let Some(reason) = state.lists.refused(text) {
        return block(reason);
    }
    let staff = state.is_staff(player);
    let settings = &state.settings;
    let cleaned = (settings.unicode.enabled
        && !staff
        && matches!(place, Place::Chat | Place::Command | Place::Sign))
    .then(|| {
        unicode::cleaned(
            text,
            unicode::Strip {
                max_combining: settings.unicode.max_combining,
                bidi: settings.unicode.bidi,
                private_use: settings.unicode.private_use,
            },
        )
    })
    .flatten();
    let mut out = cleaned.clone().unwrap_or_else(|| text.to_owned());
    let mut rewritten = cleaned.map(|_| Reason::Characters);

    if !staff
        && !matches!(place, Place::Anvil | Place::Name)
        && let Some(reason) = refuse(state, player, place, &out, now)
    {
        return block(reason);
    }

    let settings = &state.settings;
    if place == Place::Chat && !staff {
        if settings.flood.enabled
            && let Some(next) = flood::collapsed(&out, settings.flood.max_repeat)
        {
            out = next;
            rewritten = rewritten.or(Some(Reason::Flood));
        }
        if settings.caps.enabled
            && let Some(next) =
                caps::lowered(&out, settings.caps.min_letters, settings.caps.max_percent)
        {
            out = next;
            rewritten = rewritten.or(Some(Reason::Caps));
        }
    }
    // A name can't be rewritten, and a censor entry (`ass`) would refuse `Assassin`'s login.
    if place != Place::Name
        && let Some(next) = state.lists.censored(&out)
    {
        // Censoring is no hit, but where the text can't be changed it can't be sent either.
        if !place.rewritable() {
            return block_unscored(Reason::Word);
        }
        out = next;
        rewritten = Some(Reason::Word);
    }
    match rewritten {
        None => Verdict::Pass,
        Some(reason) if !place.rewritable() => block_unscored(reason),
        Some(reason) if out.trim().is_empty() && !text.trim().is_empty() => block_unscored(reason),
        Some(reason) => Verdict::Rewrite { text: out, reason },
    }
}

fn block_unscored(reason: Reason) -> Verdict {
    Verdict::Block { reason, score: 0 }
}

/// The refusals that depend on the player: lock, newcomer, slow mode, rate, repeats and addresses.
fn refuse(state: &mut State, player: u128, place: Place, text: &str, now: i64) -> Option<Reason> {
    let window = state.window();
    let per_ms = state.per_ms();
    let State {
        settings,
        locked,
        slow_seconds,
        players,
        crowd,
        ..
    } = state;
    let known = players.entry(player).or_default();
    let talks = place.talks();
    if talks && *locked {
        return Some(Reason::Locked);
    }
    let links = ads::find(text, &settings.ads.tlds);
    if let Some(joined) = known.joined {
        let wait = join::wait(
            joined,
            i64::from(settings.join.chat_seconds) * 1000,
            i64::from(settings.join.links_seconds) * 1000,
            !links.is_empty(),
            talks,
            now,
        );
        match wait {
            Some(join::Wait::Chat) => return Some(Reason::JoinChat),
            Some(join::Wait::Links) => return Some(Reason::JoinLinks),
            None => {}
        }
    }
    if talks {
        let slow = i64::from(*slow_seconds) * 1000;
        if slow > 0
            && let Some(last) = known.last_line
            && now.saturating_sub(last) < slow
        {
            return Some(Reason::Slow(
                u32::try_from((slow - (now - last) + 999) / 1000).unwrap_or(*slow_seconds),
            ));
        }
        let rate = &settings.rate;
        if rate.enabled
            && !known
                .bucket
                .get_or_insert_with(|| rate::Bucket::full(rate.messages, now))
                .take(rate.messages, per_ms, now)
        {
            return Some(Reason::Rate);
        }
        let similar = &settings.similar;
        let line = similar::comparable(text);
        if similar.enabled && line.chars().count() >= similar.min_chars {
            let alike = known
                .own
                .repeats(&line, similar.lines, window, similar.threshold, now);
            if similar.repeats > 0 && alike >= similar.repeats {
                return Some(Reason::Repeat);
            }
            // This line would make `players` of them.
            let others = crowd.others(player, &line, window, now);
            if similar.players > 0 && others + 1 >= similar.players {
                return Some(Reason::SameLine);
            }
        }
    }
    if settings.ads.enabled && links.iter().any(|l| !ads::allowed(l, &settings.ads.allow)) {
        return Some(Reason::Ad);
    }
    if talks {
        known.last_line = Some(now);
    }
    None
}

#[cfg(test)]
mod tests;
