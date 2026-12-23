//! CoreProtect's lookup parameters, read from the words after `/co lookup`: `u:<users>`, `t:<time>`,
//! `r:<radius>`, `a:<action>`, `b:<blocks>` (also `i:`), `e:<excluded>`, and a page number.

use crate::record::{Action, TextKind};

/// Seconds in each unit `t:` takes.
const UNITS: [(char, i64); 5] = [
    ('w', 604_800),
    ('d', 86_400),
    ('h', 3_600),
    ('m', 60),
    ('s', 1),
];

/// The radius a lookup searches in.
#[derive(Clone, Debug, PartialEq)]
pub enum Radius {
    /// Every world (`r:#global`, or no `r:` at all).
    Global,
    /// One world, all of it (`r:#nether`, `r:#minecraft:the_end`).
    World(String),
    /// A cube of this half-width around the caller (`r:10`).
    Blocks(i32),
}

/// What a lookup asks for. Times are seconds before now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Params {
    pub users: Vec<String>,
    /// From `t:`: the oldest age (seconds) a result may have, and the youngest (`t:2d-1d`).
    pub time: Option<(i64, i64)>,
    pub radius: Option<Radius>,
    /// The world-change actions asked for; empty with no `a:` means all of them.
    pub actions: Vec<Action>,
    /// The kinds of text asked for (`a:chat`, `a:command`, `a:session`, `a:death`...); empty with no
    /// `a:` means all of them.
    pub texts: Vec<TextKind>,
    /// Whether an `a:` was given: without one, a lookup shows every action and kind of text.
    pub any_action: bool,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub page: Option<u32>,
    /// `#preview`: a rollback or restore shown to its caller only.
    pub preview: bool,
    /// `#confirm`: a rollback or restore larger than `max-rollback-rows` goes ahead.
    pub confirm: bool,
    /// `#items`: a rollback or restore also moves items (container changes, and the items in
    /// block entities and killed mobs), which can make items that players already hold again.
    pub items: bool,
}

/// Why a parameter was refused: the message key and the word at fault.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    pub key: &'static str,
    pub word: String,
}

fn refused(key: &'static str, word: &str) -> Refused {
    Refused {
        key,
        word: word.to_owned(),
    }
}

/// Reads `2w5d7h2m10s` (decimals allowed: `1.5h`) as seconds.
pub fn parse_duration(text: &str) -> Option<i64> {
    let mut total = 0f64;
    let mut number = String::new();
    let mut any = false;
    for c in text.chars() {
        if c.is_ascii_digit() || c == '.' {
            number.push(c);
            continue;
        }
        let (_, seconds) = UNITS
            .iter()
            .find(|(unit, _)| *unit == c.to_ascii_lowercase())?;
        let value: f64 = number.parse().ok()?;
        total += value * *seconds as f64;
        number.clear();
        any = true;
    }
    if !number.is_empty() {
        // A bare number is seconds, as CoreProtect reads it.
        total += number.parse::<f64>().ok()?;
        any = true;
    }
    (any && total.is_finite() && total >= 0.0).then_some(total.round() as i64)
}

/// Reads `t:` as (oldest, youngest) ages: `3d` is the last three days, `3d-1d` from three days to one
/// day ago, in either order.
fn parse_time(text: &str) -> Option<(i64, i64)> {
    match text.split_once('-') {
        Some((a, b)) => {
            let (a, b) = (parse_duration(a)?, parse_duration(b)?);
            Some((a.max(b), a.min(b)))
        }
        None => Some((parse_duration(text)?, 0)),
    }
}

/// A block, item or entity name as the log stores it: `stone` is `minecraft:stone`.
pub fn material_id(name: &str) -> String {
    let name = name.trim().to_ascii_lowercase();
    if name.contains(':') || name.starts_with('#') {
        name
    } else {
        format!("minecraft:{name}")
    }
}

/// A world name as `r:#` takes it: `nether` and `the_nether` are the Nether.
pub fn world_id(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "overworld" | "world" => "minecraft:overworld".into(),
        "nether" | "the_nether" | "world_nether" => "minecraft:the_nether".into(),
        "end" | "the_end" | "world_the_end" => "minecraft:the_end".into(),
        other => material_id(other),
    }
}

fn add_action(params: &mut Params, word: &str) -> Result<(), Refused> {
    let list: &[Action] = match word {
        "block" => &[Action::Break, Action::Place],
        "+block" => &[Action::Place],
        "-block" => &[Action::Break],
        "container" => &[Action::ContainerAdd, Action::ContainerRemove],
        "+container" => &[Action::ContainerAdd],
        "-container" => &[Action::ContainerRemove],
        "click" | "interact" => &[Action::Click],
        "kill" => &[Action::Kill],
        "drop" => &[Action::Drop],
        "pickup" => &[Action::Pickup],
        "ignite" | "fire" => &[Action::Ignite],
        "chat" => {
            params.texts.push(TextKind::Chat);
            &[]
        }
        "command" => {
            params.texts.push(TextKind::Command);
            &[]
        }
        "session" => {
            params.texts.extend([TextKind::Login, TextKind::Logout]);
            &[]
        }
        "+session" => {
            params.texts.push(TextKind::Login);
            &[]
        }
        "-session" => {
            params.texts.push(TextKind::Logout);
            &[]
        }
        "sign" => {
            params.texts.push(TextKind::Sign);
            &[]
        }
        "trade" => {
            params.texts.push(TextKind::Trade);
            &[]
        }
        "death" => {
            params.texts.push(TextKind::Death);
            &[]
        }
        "teleport" | "move" => {
            params.texts.push(TextKind::Teleport);
            &[]
        }
        "respawn" => {
            params.texts.push(TextKind::Respawn);
            &[]
        }
        _ => return Err(refused("bad-action", word)),
    };
    params.actions.extend_from_slice(list);
    params.any_action = true;
    Ok(())
}

/// Reads the words after `/co lookup`.
pub fn parse(words: &[&str]) -> Result<Params, Refused> {
    let mut params = Params::default();
    for &word in words {
        if word.is_empty() {
            continue;
        }
        if word.eq_ignore_ascii_case("#preview") {
            params.preview = true;
            continue;
        }
        if word.eq_ignore_ascii_case("#confirm") {
            params.confirm = true;
            continue;
        }
        if word.eq_ignore_ascii_case("#items") {
            params.items = true;
            continue;
        }
        if let Ok(page) = word.parse::<u32>() {
            if page == 0 {
                return Err(refused("bad-page", word));
            }
            params.page = Some(page);
            continue;
        }
        let Some((key, value)) = word.split_once(':') else {
            return Err(refused("bad-parameter", word));
        };
        let values = value.split(',').filter(|v| !v.is_empty());
        match key.to_ascii_lowercase().as_str() {
            "u" | "user" | "users" | "p" | "player" => {
                params.users.extend(values.map(str::to_owned));
            }
            "t" | "time" => {
                params.time = Some(parse_time(value).ok_or_else(|| refused("bad-time", word))?);
            }
            "r" | "radius" => {
                params.radius = Some(match value.strip_prefix('#') {
                    Some("global") => Radius::Global,
                    Some(world) if !world.is_empty() => Radius::World(world_id(world)),
                    _ => match value.parse::<i32>() {
                        Ok(r) if r >= 0 => Radius::Blocks(r),
                        _ => return Err(refused("bad-radius", word)),
                    },
                });
            }
            "a" | "action" => {
                for action in values {
                    add_action(&mut params, &action.to_ascii_lowercase())?;
                }
            }
            "b" | "i" | "include" | "blocks" => params.include.extend(values.map(material_id)),
            "e" | "exclude" => params.exclude.extend(values.map(str::to_owned)),
            _ => return Err(refused("bad-parameter", word)),
        }
    }
    params.actions.sort();
    params.actions.dedup();
    params.texts.sort();
    params.texts.dedup();
    Ok(params)
}

/// What `/co purge` deletes: rows older than `age` seconds, of `users` (all of them with none).
#[derive(Clone, Debug, PartialEq)]
pub struct Purge {
    pub age: Option<i64>,
    pub users: Vec<String>,
}

/// The words `/co purge` takes: `t:` and `u:`, at least one. `t:` alone must be at least a day
/// (CoreProtect's rule from the console is an hour; a day here keeps a typo from wiping the log);
/// `u:` deletes every row of those players, of any age unless a `t:` is given too.
pub fn parse_purge(words: &[&str]) -> Result<Purge, Refused> {
    let mut purge = Purge {
        age: None,
        users: Vec::new(),
    };
    for &word in words {
        let (key, value) = word
            .split_once(':')
            .ok_or_else(|| refused("bad-parameter", word))?;
        match key.to_ascii_lowercase().as_str() {
            "t" | "time" => {
                purge.age = Some(parse_duration(value).ok_or_else(|| refused("bad-time", word))?);
            }
            "u" | "user" | "users" | "p" | "player" => purge.users.extend(
                value
                    .split(',')
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned),
            ),
            _ => return Err(refused("bad-parameter", word)),
        }
    }
    match purge.age {
        None if purge.users.is_empty() => Err(refused("purge-needs-time", "")),
        Some(age) if purge.users.is_empty() && age < 86_400 => {
            Err(refused("purge-too-recent", &format!("t:{age}s")))
        }
        _ => Ok(purge),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_add_their_units() {
        assert_eq!(parse_duration("2w5d7h2m10s"), Some(1_666_930));
        assert_eq!(parse_duration("1.5h"), Some(5_400));
        assert_eq!(parse_duration("90"), Some(90));
        assert_eq!(parse_duration("3x"), None);
        assert_eq!(parse_duration(""), None);
    }

    #[test]
    fn a_lookup_reads_coreprotects_parameters() {
        let params = parse(&[
            "u:Notch,Steve",
            "t:3d-1d",
            "r:10",
            "a:-block",
            "b:stone,minecraft:dirt",
            "e:diamond_ore",
            "2",
        ])
        .unwrap();
        assert_eq!(params.users, ["Notch", "Steve"]);
        assert_eq!(params.time, Some((259_200, 86_400)));
        assert_eq!(params.radius, Some(Radius::Blocks(10)));
        assert_eq!(params.actions, [Action::Break]);
        assert_eq!(params.include, ["minecraft:stone", "minecraft:dirt"]);
        assert_eq!(params.exclude, ["diamond_ore"]);
        assert_eq!(params.page, Some(2));
    }

    #[test]
    fn worlds_and_text_actions() {
        let params = parse(&["r:#nether", "a:chat,+session"]).unwrap();
        assert_eq!(
            params.radius,
            Some(Radius::World("minecraft:the_nether".into()))
        );
        assert!(params.actions.is_empty());
        assert_eq!(params.texts, [TextKind::Chat, TextKind::Login]);
        assert!(params.any_action);
        assert_eq!(parse(&["r:#global"]).unwrap().radius, Some(Radius::Global));
    }

    #[test]
    fn the_new_actions_are_named() {
        let params = parse(&["a:drop,pickup,ignite,trade,death,teleport,respawn"]).unwrap();
        assert_eq!(
            params.actions,
            [Action::Drop, Action::Pickup, Action::Ignite]
        );
        assert_eq!(
            params.texts,
            [
                TextKind::Trade,
                TextKind::Death,
                TextKind::Teleport,
                TextKind::Respawn
            ]
        );
    }

    #[test]
    fn bad_words_are_refused_by_name() {
        assert_eq!(parse(&["a:fly"]).unwrap_err().key, "bad-action");
        assert_eq!(parse(&["r:-3"]).unwrap_err().key, "bad-radius");
        assert_eq!(parse(&["t:soon"]).unwrap_err().key, "bad-time");
        assert_eq!(parse(&["hello"]).unwrap_err().key, "bad-parameter");
        assert_eq!(parse(&["0"]).unwrap_err().key, "bad-page");
    }

    #[test]
    fn purge_needs_a_day_or_a_player() {
        assert_eq!(parse_purge(&["t:30d"]).unwrap().age, Some(2_592_000));
        assert_eq!(parse_purge(&["t:2h"]).unwrap_err().key, "purge-too-recent");
        assert_eq!(parse_purge(&[]).unwrap_err().key, "purge-needs-time");
        // A player's rows go whatever their age.
        assert_eq!(
            parse_purge(&["u:Griefer"]),
            Ok(Purge {
                age: None,
                users: vec!["Griefer".into()]
            })
        );
        assert_eq!(
            parse_purge(&["u:Griefer", "t:2h"]).unwrap().age,
            Some(7_200)
        );
    }
}
