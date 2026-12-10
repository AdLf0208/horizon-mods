//! `/co`: its usages and permission nodes, what each subcommand does, and how lookups are answered.

use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, ItemStack, MenuReplace,
    NodeCommand, NodeDefault, PermissionError, PermissionLevel, PermissionNode, PermissionNodes,
    PermissionValueType, ServerHost, Tag, Text,
};

use crate::format;
use crate::glue::{self, MenuView, player_place};
use crate::params::{self, Params, Radius};
use crate::record::{Action, now};
use crate::store::{Area, Entry, Filter, LookupError, Page, Row};
use crate::text;
use crate::worker::{Answer, Asker, Shown};

/// The permission nodes (phase 0's list) and the operator level each grants by default.
pub const INSPECT: &str = "blocklog.inspect";
pub const LOOKUP: &str = "blocklog.lookup";
pub const LOOKUP_CHAT: &str = "blocklog.lookup.chat";
pub const ROLLBACK: &str = "blocklog.rollback";
pub const RESTORE: &str = "blocklog.restore";
pub const PURGE: &str = "blocklog.purge";
const NODES: [(&str, u8); 6] = [
    (INSPECT, 3),
    (LOOKUP, 3),
    (LOOKUP_CHAT, 3),
    // Declared now so roles can name them; `/co rollback` and `/co restore` come with the next version.
    (ROLLBACK, 3),
    (RESTORE, 3),
    (PURGE, 4),
];

fn node(name: &str) -> PermissionNode {
    PermissionNode::new(name, PermissionValueType::Boolean)
}

fn default_level(name: &str) -> u8 {
    NODES
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(4, |(_, l)| *l)
}

/// Declares the nodes with their defaults.
pub fn gather(nodes: &mut dyn PermissionNodes) {
    for (name, level) in NODES {
        let default = NodeDefault::Level(PermissionLevel::from_level(i32::from(level)));
        if let Err(e) = nodes.add(node(name), default) {
            eprintln!("[blocklog] could not declare {name}: {e}");
        }
    }
}

/// The `/co` usages, each behind its node.
pub fn usages(commands: &mut Vec<NodeCommand>) {
    let usages = [
        ("co inspect", INSPECT),
        ("co i", INSPECT),
        ("co lookup [params:text]", LOOKUP),
        ("co l [params:text]", LOOKUP),
        ("co menu [page:integer]", LOOKUP),
        ("co purge <params:text>", PURGE),
    ];
    for (usage, name) in usages {
        commands.push(Command::op(usage, default_level(name)).with_node(&node(name)));
    }
}

/// The help usages carry no node: `run` shows the help to a holder of any node.
pub fn help_usages(commands: &mut Vec<Command>) {
    for usage in ["co", "co help"] {
        commands.push(Command::new(usage));
    }
}

/// Whether `source` holds the node `name`. Without a permission service the operator level decides,
/// as the node's default does; a handler's refusal is never turned into a grant.
pub fn allowed(host: &mut dyn ServerHost, source: &CommandSource, name: &str) -> bool {
    let level = source.permission().level();
    match source {
        CommandSource::Player { player, .. } => match player.permission_bool(host, &node(name)) {
            Ok(granted) => granted,
            Err(PermissionError::NotInitialized | PermissionError::Unregistered) => {
                level >= default_level(name)
            }
            Err(_) => false,
        },
        _ => level >= default_level(name),
    }
}

/// Whether the online player `uuid` holds the node `name`. Without a permission service nothing can
/// have changed since the command that opened the menu checked the operator level, so it holds.
fn player_allowed(host: &mut dyn ServerHost, uuid: u128, name: &str) -> bool {
    let Some(player) = host.player(uuid) else {
        return false;
    };
    match player.permission_bool(host, &node(name)) {
        Ok(granted) => granted,
        Err(PermissionError::NotInitialized | PermissionError::Unregistered) => true,
        Err(_) => false,
    }
}

fn asker(source: &CommandSource) -> Asker {
    match source {
        CommandSource::Player { player, .. } => Asker::Player(player.uuid()),
        _ => Asker::Console,
    }
}

fn message(key: &str, args: &[(&str, &str)]) -> String {
    glue::with(|s| s.messages.get(key, args)).unwrap_or_else(|| key.to_owned())
}

fn prefixed(line: &str) -> Text {
    text::line(&format!("{}{line}", message("prefix", &[])))
}

/// Answers whoever ran the command, while it runs.
fn reply(host: &mut dyn ServerHost, line: &str) {
    let _ = host.commands().feedback(text::line(line));
}

/// Tells an asker later, from the tick's end.
fn tell(host: &mut dyn ServerHost, to: Asker, line: &str) {
    match to {
        Asker::Player(uuid) => {
            if let Some(p) = host.player(uuid) {
                let _ = p.tell(host, text::line(line));
            }
        }
        // The console's command has returned by now: its answer goes to the server's output.
        Asker::Console => println!("[blocklog] {}", text::plain(line)),
    }
}

fn text_argument(invocation: &CommandInvocation, name: &str) -> String {
    invocation
        .arguments
        .iter()
        .find(|a| a.name == name)
        .and_then(|a| match &a.value {
            CommandArgumentValue::String(s) => Some(s.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn integer_argument(invocation: &CommandInvocation, name: &str) -> Option<i32> {
    invocation
        .arguments
        .iter()
        .find(|a| a.name == name)
        .and_then(|a| match a.value {
            CommandArgumentValue::Integer(v) => Some(v),
            _ => None,
        })
}

/// Runs a `/co` command; false when it isn't one.
pub fn run(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> bool {
    let literals: Vec<&str> = invocation.literals.iter().map(String::as_str).collect();
    if literals.first() != Some(&"co") {
        return false;
    }
    let sub = literals.get(1).copied().unwrap_or("help");
    let needs: &[&str] = match sub {
        "inspect" | "i" => &[INSPECT],
        "lookup" | "l" | "menu" => &[LOOKUP],
        "purge" => &[PURGE],
        // The help is for anyone who holds any of the nodes.
        "help" => &[INSPECT, LOOKUP, LOOKUP_CHAT, ROLLBACK, RESTORE, PURGE],
        _ => return false,
    };
    if !needs.iter().any(|n| allowed(host, source, n)) {
        reply(host, &message("no-permission", &[]));
        return true;
    }
    let running = glue::with(|s| {
        s.worker()
            .and_then(|w| {
                if w.recording() {
                    Ok(())
                } else {
                    Err("the writer thread has ended, so nothing is being logged".to_owned())
                }
            })
            .map_err(|e| e.to_owned())
    });
    let running = match running {
        Some(r) => r,
        None => Err("this isn't a dedicated server".into()),
    };
    if let Err(error) = running
        && sub != "help"
    {
        reply(host, &message("not-running", &[("error", &error)]));
        return true;
    }
    match sub {
        "inspect" | "i" => inspect(host, source),
        "lookup" | "l" => lookup(host, source, &text_argument(invocation, "params")),
        "menu" => menu(host, source, integer_argument(invocation, "page")),
        "purge" => purge(host, source, &text_argument(invocation, "params")),
        _ => {
            for line in message("help", &[]).lines() {
                reply(host, line);
            }
        }
    }
    true
}

fn inspect(host: &mut dyn ServerHost, source: &CommandSource) {
    let CommandSource::Player { player, .. } = source else {
        reply(host, &message("needs-player", &[]));
        return;
    };
    let uuid = player.uuid();
    let on = glue::with(|s| {
        if s.inspecting.remove(&uuid) {
            false
        } else {
            s.inspecting.insert(uuid);
            true
        }
    })
    .unwrap_or(false);
    let key = if on { "inspect-on" } else { "inspect-off" };
    let line = message(key, &[]);
    let _ = host.commands().feedback(prefixed(&line));
}

/// The filter `params` asks for, from `source`'s place.
fn filter_of(
    host: &dyn ServerHost,
    source: &CommandSource,
    params: &Params,
) -> Result<Filter, String> {
    let now = now();
    let (since, until) = match params.time {
        Some((oldest, youngest)) => (Some(now - oldest), (youngest > 0).then(|| now - youngest)),
        None => (None, None),
    };
    let area = match &params.radius {
        None | Some(Radius::Global) => Area::Anywhere,
        Some(Radius::World(world)) => Area::World(world.clone()),
        Some(Radius::Blocks(r)) => {
            let CommandSource::Player { player, .. } = source else {
                return Err(message("lookup-needs-player", &[]));
            };
            let Some(place) = player_place(host, *player) else {
                return Err(message("lookup-needs-player", &[]));
            };
            let [x, _, z] = place.pos;
            box_around(place.world, [x, z], *r)
        }
    };
    let actions = if params.any_action {
        params.actions.clone()
    } else {
        Action::ALL.to_vec()
    };
    Ok(Filter {
        users: params.users.clone(),
        exclude: params.exclude.clone(),
        include: params.include.clone(),
        since,
        until,
        area,
        actions,
        texts: params.texts.clone(),
    })
}

/// The columns within `r` blocks of `at`, clamped at the ends of the number range.
fn box_around(world: String, [x, z]: [i32; 2], r: i32) -> Area {
    Area::Box {
        world,
        min: [x.saturating_sub(r), i32::MIN, z.saturating_sub(r)],
        max: [x.saturating_add(r), i32::MAX, z.saturating_add(r)],
    }
}

fn lookup(host: &mut dyn ServerHost, source: &CommandSource, words: &str) {
    let words: Vec<&str> = words.split_whitespace().collect();
    let params = match params::parse(&words) {
        Ok(params) => params,
        Err(refused) => {
            reply(host, &message(refused.key, &[("word", &refused.word)]));
            return;
        }
    };
    let to = asker(source);
    let page = params.page.unwrap_or(1);
    // `/co lookup 2`: the last lookup's page 2.
    let paging = Params {
        page: None,
        ..params.clone()
    } == Params::default()
        && params.page.is_some();
    let filter = if paging {
        match glue::with(|s| s.last.get(&to).cloned()).flatten() {
            Some(filter) => filter,
            None => {
                reply(host, &message("lookup-no-last", &[]));
                return;
            }
        }
    } else {
        match filter_of(host, source, &params) {
            Ok(filter) => filter,
            Err(line) => {
                reply(host, &line);
                return;
            }
        }
    };
    if !filter.texts.is_empty() && !allowed(host, source, LOOKUP_CHAT) {
        reply(host, &message("lookup-chat-needs-permission", &[]));
        return;
    }
    ask(host, to, Shown::Lookup, filter, page);
}

/// Sends a lookup to the reader thread; its answer comes at a tick's end (the console's in the
/// server log). A lookup never runs on the server thread: one over the whole log can take seconds.
fn ask(host: &mut dyn ServerHost, to: Asker, shown: Shown, filter: Filter, page: u32) {
    let per_page = match shown {
        Shown::Menu => MENU_ROWS,
        _ => glue::with(|s| s.config.lines_per_page).unwrap_or(7),
    };
    if shown != Shown::Menu || matches!(to, Asker::Console) {
        glue::with(|s| s.last.insert(to, filter.clone()));
    }
    let sent = glue::with(|s| {
        s.worker()
            .map(|w| w.lookup(to, shown, filter, page, per_page))
            .is_ok()
    })
    .unwrap_or(false);
    if sent && shown == Shown::Lookup {
        reply(host, &message("lookup-searching", &[]));
    }
}

/// A click while inspecting: the history of `pos`.
pub fn inspect_at(
    host: &mut dyn ServerHost,
    player: u128,
    dimension: &str,
    pos: [i32; 3],
    containers: bool,
) {
    let actions = if containers {
        vec![Action::ContainerAdd, Action::ContainerRemove]
    } else {
        vec![Action::Break, Action::Place, Action::Click, Action::Kill]
    };
    let filter = Filter {
        users: vec![],
        exclude: vec![],
        include: vec![],
        since: None,
        until: None,
        area: Area::Box {
            world: dimension.to_owned(),
            min: pos,
            max: pos,
        },
        actions,
        texts: vec![],
    };
    ask(host, Asker::Player(player), Shown::Inspect(pos), filter, 1);
}

fn page_lines(result: &Result<Page, LookupError>, shown: Shown) -> Vec<String> {
    let page = match result {
        Ok(page) => page,
        Err(LookupError::UnknownUser(user)) => {
            return vec![message("unknown-user", &[("user", user)])];
        }
        Err(LookupError::Database(error)) => {
            return vec![message("database-error", &[("error", error)])];
        }
    };
    let header = match shown {
        Shown::Inspect([x, y, z]) => {
            let [x, y, z] = [x, y, z].map(|v| v.to_string());
            message("inspect-header", &[("x", &x), ("y", &y), ("z", &z)])
        }
        _ => message("lookup-header", &[]),
    };
    if page.rows.is_empty() {
        return vec![header, message("lookup-none", &[])];
    }
    let now = now();
    let mut lines = vec![header];
    glue::with(|s| {
        lines.extend(page.rows.iter().map(|r| format::row(&s.messages, now, r)));
        lines.push(format::footer(&s.messages, page));
    });
    lines
}

fn purge(host: &mut dyn ServerHost, source: &CommandSource, words: &str) {
    let words: Vec<&str> = words.split_whitespace().collect();
    let age = match params::parse_purge(&words) {
        Ok(age) => age,
        Err(refused) => {
            reply(host, &message(refused.key, &[("word", &refused.word)]));
            return;
        }
    };
    let to = asker(source);
    glue::with(|s| {
        if let Ok(w) = s.worker() {
            w.purge(to, now() - age);
        }
    });
    let shown = words.join(" ");
    reply(host, &message("purge-started", &[("time", &shown)]));
}

// ---- the chest menu ----

/// Results a menu page shows: five rows, the sixth for its buttons.
const MENU_ROWS: u32 = 45;
const PREVIOUS: i32 = 45;
const CLOSE: i32 = 49;
const NEXT: i32 = 53;

fn menu(host: &mut dyn ServerHost, source: &CommandSource, page: Option<i32>) {
    let CommandSource::Player { player, .. } = source else {
        reply(host, &message("needs-player", &[]));
        return;
    };
    let to = Asker::Player(player.uuid());
    let Some(filter) = glue::with(|s| s.last.get(&to).cloned()).flatten() else {
        reply(host, &message("lookup-no-last", &[]));
        return;
    };
    let page = page.map_or(1, |p| p.max(1) as u32);
    if !filter.texts.is_empty() && !allowed(host, source, LOOKUP_CHAT) {
        reply(host, &message("lookup-chat-needs-permission", &[]));
        return;
    }
    ask(host, to, Shown::Menu, filter, page);
}

/// A name or lore line: not in italics, in `color`.
fn component(text: &str, color: &str) -> Tag {
    Tag::compound([
        ("text", Tag::String(text.into())),
        ("italic", Tag::Byte(0)),
        ("color", Tag::String(color.into())),
    ])
}

fn stack(host: &dyn ServerHost, item: &str, name: &str, lore: &[String]) -> Option<ItemStack> {
    let key = mod_api::Identifier::parse(item)
        .ok()
        .and_then(|id| host.item_key(&id))
        .or_else(|| host.item_key(&mod_api::Identifier::parse("minecraft:paper").ok()?))?;
    let mut stack = ItemStack::new(key, 1)?;
    let mut patch = mod_api::Compound::new();
    patch.insert("minecraft:custom_name".into(), component(name, "white"));
    patch.insert(
        "minecraft:lore".into(),
        Tag::List(lore.iter().map(|l| component(l, "gray")).collect()),
    );
    let _ = stack.apply_components(&patch);
    Some(stack)
}

/// The item a result shows as: the block or item itself, a spawn egg for a kill, paper for text.
fn icon(row: &Row) -> String {
    match &row.entry {
        Entry::Change {
            action: Action::Kill,
            material,
            ..
        } => format!("{material}_spawn_egg"),
        Entry::Change { material, .. } => material.clone(),
        Entry::Line { .. } => "minecraft:paper".into(),
    }
}

fn open_menu(host: &mut dyn ServerHost, uuid: u128, page: &Page) {
    let now = now();
    let Some((title, rows, buttons)) = glue::with(|s| {
        let rows: Vec<(String, String, String)> = page
            .rows
            .iter()
            .map(|r| {
                let line = text::plain(&format::row(&s.messages, now, r));
                // The menu's name is the line up to its position; the position goes in the lore.
                let (name, at) = line
                    .rsplit_once(" (")
                    .map_or((line.clone(), String::new()), |(a, b)| {
                        (a.to_owned(), format!("({b}"))
                    });
                (icon(r), name, at)
            })
            .collect();
        let [p, n] = [page.page, page.pages].map(|v| v.to_string());
        let title = text::plain(&s.messages.get("menu-title", &[("page", &p), ("pages", &n)]));
        let buttons = ["menu-previous", "menu-close", "menu-next"]
            .map(|k| text::plain(&s.messages.get(k, &[])));
        (title, rows, buttons)
    }) else {
        return;
    };
    let mut items: Vec<Option<ItemStack>> = vec![None; 54];
    for (slot, (item, name, at)) in rows.into_iter().enumerate().take(MENU_ROWS as usize) {
        items[slot] = stack(host, &item, &name, &[at]);
    }
    if page.page > 1 {
        items[PREVIOUS as usize] = stack(host, "minecraft:arrow", &buttons[0], &[]);
    }
    items[CLOSE as usize] = stack(host, "minecraft:barrier", &buttons[1], &[]);
    if page.page < page.pages {
        items[NEXT as usize] = stack(host, "minecraft:arrow", &buttons[2], &[]);
    }
    // The old page's menu closes inside this call: its state is replaced after.
    let window = host
        .open_menu(uuid, 6, text::line(&title), items, MenuReplace::CloseFirst)
        .ok()
        .flatten();
    let filter = glue::with(|s| s.last.get(&Asker::Player(uuid)).cloned()).flatten();
    if let (Some(window), Some(filter)) = (window, filter) {
        glue::with(|s| {
            s.menus.insert(
                uuid,
                MenuView {
                    window,
                    filter,
                    page: page.page,
                },
            )
        });
    }
}

/// A click in a menu: a page button of ours.
pub fn menu_clicked(host: &mut dyn ServerHost, uuid: u128, window: i32, slot: i32) {
    let Some(Some((filter, page))) = glue::with(|s| {
        s.menus
            .get(&uuid)
            .filter(|m| m.window == window)
            .map(|m| (m.filter.clone(), m.page))
    }) else {
        return;
    };
    if !filter.texts.is_empty() && !player_allowed(host, uuid, LOOKUP_CHAT) {
        return;
    }
    match slot {
        PREVIOUS if page > 1 => ask(host, Asker::Player(uuid), Shown::Menu, filter, page - 1),
        NEXT => ask(host, Asker::Player(uuid), Shown::Menu, filter, page + 1),
        CLOSE => host.close_menu(uuid),
        _ => {}
    }
}

pub fn menu_closed(uuid: u128, window: i32) {
    glue::with(|s| {
        if s.menus.get(&uuid).is_some_and(|m| m.window == window) {
            s.menus.remove(&uuid);
        }
    });
}

/// The tick's end: answers that came back.
pub fn deliver(host: &mut dyn ServerHost) {
    let answers =
        glue::with(|s| s.worker().map(|w| w.answers()).unwrap_or_default()).unwrap_or_default();
    for answer in answers {
        match answer {
            Answer::Page { to, shown, result } => {
                if let (Shown::Menu, Asker::Player(uuid), Ok(page)) = (shown, to, &result)
                    && !page.rows.is_empty()
                {
                    open_menu(host, uuid, page);
                    continue;
                }
                for line in page_lines(&result, shown) {
                    tell(host, to, &line);
                }
            }
            Answer::Purged { to, result } => {
                let line = match result {
                    Ok(rows) => message("purge-done", &[("rows", &rows.to_string())]),
                    Err(error) => message("purge-failed", &[("error", &error)]),
                };
                tell(host, to, &line);
            }
        }
    }
    glue::tick_ended();
}

/// Whether `player` is inspecting and still holds `blocklog.inspect`; one who lost it stops.
pub fn inspecting(host: &mut dyn ServerHost, player: u128) -> bool {
    if !glue::with(|s| s.inspecting.contains(&player)).unwrap_or(false) {
        return false;
    }
    if player_allowed(host, player, INSPECT) {
        return true;
    }
    glue::with(|s| s.inspecting.remove(&player));
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_huge_radius_clamps_instead_of_wrapping() {
        let Area::Box { min, max, .. } = box_around("w".into(), [100, -100], i32::MAX) else {
            panic!("a box");
        };
        assert_eq!([min[0], min[2]], [100 - i32::MAX, i32::MIN]);
        assert_eq!([max[0], max[2]], [i32::MAX, -100 + i32::MAX]);
    }
}
