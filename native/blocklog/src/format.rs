//! Lookup results as the lines a player reads.

use crate::config::Messages;
use crate::record::TextKind;
use crate::store::{Entry, Page, Row};

/// How long ago `then` was, in CoreProtect's short form: `42s`, `5m`, `3.25h`, `1.50d`.
pub fn ago(now: i64, then: i64) -> String {
    let s = (now - then).max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3_600 => format!("{}m", s / 60),
        3_600..86_400 => format!("{:.2}h", s as f64 / 3_600.0),
        _ => format!("{:.2}d", s as f64 / 86_400.0),
    }
}

/// `stone` for `minecraft:stone`; a mod's id keeps its namespace.
pub fn short(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// The world as a line's position shows it: nothing for the Overworld.
fn world_suffix(world: &str) -> String {
    if world == "minecraft:overworld" {
        String::new()
    } else {
        format!(" {}", short(world))
    }
}

/// One result line.
pub fn row(messages: &Messages, now: i64, row: &Row) -> String {
    let ago = messages.get("ago", &[("time", &ago(now, row.time))]);
    let [x, y, z] = row.pos.map(|v| v.to_string());
    let world = world_suffix(&row.world);
    let at = [
        ("ago", ago.as_str()),
        ("user", row.user.as_str()),
        ("x", &x),
        ("y", &y),
        ("z", &z),
        ("world", &world),
    ];
    match &row.entry {
        Entry::Change {
            action,
            material,
            amount,
            rolled_back,
        } => {
            let verb = messages.get(action.verb_key(), &[]);
            let amount = if *amount > 1 || action.is_counted() {
                format!("{amount} ")
            } else {
                String::new()
            };
            let mut args = at.to_vec();
            args.extend([
                ("verb", verb.as_str()),
                ("amount", amount.as_str()),
                ("material", short(material)),
            ]);
            let mut line = messages.get("line-change", &args);
            if *rolled_back {
                line.push_str(&messages.get("rolled-back", &[]));
            }
            line
        }
        Entry::Line { kind, message } => {
            let verb = messages.get(kind.verb_key(), &[]);
            let mut args = at.to_vec();
            args.extend([("verb", verb.as_str()), ("message", message.as_str())]);
            let key = match kind {
                TextKind::Chat => "line-chat",
                TextKind::Command => "line-command",
                TextKind::Login | TextKind::Logout => "line-text",
                TextKind::Sign => "line-sign",
                TextKind::Trade | TextKind::Death | TextKind::Teleport | TextKind::Respawn => {
                    "line-event"
                }
            };
            messages.get(key, &args)
        }
    }
}

/// The footer under a page: where the next one is.
pub fn footer(messages: &Messages, page: &Page) -> String {
    let [p, n, t, next] =
        [page.page, page.pages, page.total as u32, page.page + 1].map(|v| v.to_string());
    let args = [
        ("page", p.as_str()),
        ("pages", &n),
        ("total", &t),
        ("next", &next),
    ];
    if page.page < page.pages {
        messages.get("lookup-page", &args)
    } else {
        messages.get("lookup-last-page", &args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Action;

    #[test]
    fn ages_read_short() {
        assert_eq!(ago(1_000, 958), "42s");
        assert_eq!(ago(1_000, 700), "5m");
        assert_eq!(ago(20_000, 8_300), "3.25h");
        assert_eq!(ago(200_000, 70_400), "1.50d");
        assert_eq!(ago(0, 10), "0s");
    }

    #[test]
    fn a_pickup_names_its_count() {
        let line = row(
            &Messages::default(),
            100,
            &Row {
                time: 40,
                user: "Alex".into(),
                world: "minecraft:overworld".into(),
                pos: [1, 2, 3],
                entry: Entry::Change {
                    action: Action::Pickup,
                    material: "minecraft:apple".into(),
                    amount: 1,
                    rolled_back: false,
                },
            },
        );
        assert_eq!(
            crate::text::plain(&line),
            "1m ago - Alex picked up 1 apple. (1 2 3)"
        );
    }

    #[test]
    fn a_death_line_reads_as_a_sentence() {
        let line = row(
            &Messages::default(),
            100,
            &Row {
                time: 40,
                user: "Alex".into(),
                world: "minecraft:overworld".into(),
                pos: [1, 2, 3],
                entry: Entry::Line {
                    kind: TextKind::Death,
                    message: "(lava)".into(),
                },
            },
        );
        assert_eq!(
            crate::text::plain(&line),
            "1m ago - Alex died (lava) (1 2 3)"
        );
    }

    #[test]
    fn a_container_line_names_its_count_and_world() {
        let line = row(
            &Messages::default(),
            100,
            &Row {
                time: 40,
                user: "Alex".into(),
                world: "minecraft:the_nether".into(),
                pos: [1, 2, 3],
                entry: Entry::Change {
                    action: Action::ContainerRemove,
                    material: "minecraft:diamond".into(),
                    amount: 3,
                    rolled_back: false,
                },
            },
        );
        assert_eq!(
            crate::text::plain(&line),
            "1m ago - Alex removed 3 diamond. (1 2 3 the_nether)"
        );
    }
}
