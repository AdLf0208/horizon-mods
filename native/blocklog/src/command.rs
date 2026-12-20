//! `/co`: its usages and permission nodes, what each subcommand does, and how lookups are answered.

use std::sync::Mutex;

use mod_api::text::{TextClick, TextHover, TextStyle};
use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, ItemStack, LevelRef,
    MenuReplace, NodeCommand, NodeDefault, PermissionError, PermissionLevel, PermissionNode,
    PermissionNodes, PermissionValueType, ServerHost, Tag, Text,
};

use crate::format;
use crate::glue::{self, MenuView, player_place};
use crate::params::{self, Params, Radius};
use crate::record::{Action, TextKind, now};
use crate::rollback::{self, Finished};
use crate::store::{
    Area, Entry, Filter, ItemTarget, LookupError, Op, Page, Plan, Row, Selection, UNDOABLE,
};
use crate::text;
use crate::worker::{Answer, Asker, PurgeOrder, Shown};

/// The permission nodes (phase 0's list) and the operator level each grants by default.
pub const INSPECT: &str = "blocklog.inspect";
pub const LOOKUP: &str = "blocklog.lookup";
pub const LOOKUP_CHAT: &str = "blocklog.lookup.chat";
pub const ROLLBACK: &str = "blocklog.rollback";
pub const RESTORE: &str = "blocklog.restore";
pub const PURGE: &str = "blocklog.purge";
/// `#items`: a rollback or restore that moves items, which can duplicate them.
pub const ITEMS: &str = "blocklog.rollback.items";
/// `/co record`: other mods write a line of their own to the log (`/trade`).
pub const RECORD: &str = "blocklog.record";
/// Each node with the operator level that holds it by default; None for nobody.
const NODES: [(&str, Option<u8>); 8] = [
    (INSPECT, Some(3)),
    (LOOKUP, Some(3)),
    (LOOKUP_CHAT, Some(3)),
    (ROLLBACK, Some(3)),
    (RESTORE, Some(3)),
    (PURGE, Some(4)),
    // Items a rollback writes back are new to the anti-dupe ledger, and a duplicate when players
    // already took them: no operator level holds it, a role must grant it.
    (ITEMS, None),
    // Writes lines into the log: the server's console, which another mod's command runs as, or a
    // role that grants it. Nobody's operator level.
    (RECORD, None),
];

fn node(name: &str) -> PermissionNode {
    PermissionNode::new(name, PermissionValueType::Boolean)
}

/// The operator level that holds `name` by default; None for a node no level holds.
fn default_level(name: &str) -> Option<u8> {
    NODES
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(Some(4), |(_, l)| *l)
}

/// Whether operator level `level` holds `name` by default.
fn level_holds(level: u8, name: &str) -> bool {
    default_level(name).is_some_and(|needed| level >= needed)
}

/// Declares the nodes with their defaults.
pub fn gather(nodes: &mut dyn PermissionNodes) {
    for (name, level) in NODES {
        let default = match level {
            Some(level) => NodeDefault::Level(PermissionLevel::from_level(i32::from(level))),
            None => NodeDefault::Nobody,
        };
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
        ("co rollback <params:text>", ROLLBACK),
        ("co rb <params:text>", ROLLBACK),
        ("co restore <params:text>", RESTORE),
        ("co rs <params:text>", RESTORE),
        ("co purge <params:text>", PURGE),
        ("co record <params:text>", RECORD),
    ];
    for (usage, name) in usages {
        let level = default_level(name).unwrap_or(4);
        commands.push(Command::op(usage, level).with_node(&node(name)));
    }
}

/// These usages carry no node: `run` shows the help to a holder of any node, and checks the node
/// of the pending operation's kind (rollback or restore) for `apply`, `cancel` and `undo`.
pub fn help_usages(commands: &mut Vec<Command>) {
    for usage in ["co", "co help", "co apply", "co cancel", "co undo"] {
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
                level_holds(level, name)
            }
            Err(_) => false,
        },
        // The console keeps every node at its level; a node no level holds needs level 4 here.
        _ => level >= default_level(name).unwrap_or(4),
    }
}

/// Check the current grant again because the query may outlive an operator change.
fn player_allowed(host: &mut dyn ServerHost, uuid: u128, name: &str) -> bool {
    let Some(player) = host.player(uuid) else {
        return false;
    };
    match player.permission_bool(host, &node(name)) {
        Ok(granted) => granted,
        Err(PermissionError::NotInitialized | PermissionError::Unregistered) => host
            .operator_level(uuid)
            .is_some_and(|level| level_holds(level, name)),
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
        // The console's command has returned by now: its answer goes to the server's console.
        Asker::Console => {
            let _ = host.messages().console_log(
                crate::causes::OWN_ID,
                mod_api::ConsoleLevel::Info,
                &text::plain(line),
            );
        }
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
        "rollback" | "rb" => &[ROLLBACK],
        "restore" | "rs" => &[RESTORE],
        // What these finish is checked against the pending operation's kind.
        "apply" | "cancel" | "undo" => &[ROLLBACK, RESTORE],
        "purge" => &[PURGE],
        "record" => &[RECORD],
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
        "rollback" | "rb" => operate(
            host,
            source,
            Op::Rollback,
            &text_argument(invocation, "params"),
        ),
        "restore" | "rs" => operate(
            host,
            source,
            Op::Restore,
            &text_argument(invocation, "params"),
        ),
        "apply" => apply(host, source),
        "cancel" => cancel(host, source),
        "undo" => undo(host, source),
        "purge" => purge(host, source, &text_argument(invocation, "params")),
        "record" => record(host, &text_argument(invocation, "params")),
        _ => send_help(host),
    }
    true
}

/// `/co record trade <giver-uuid> <giver> <receiver> <what...>`: what `/trade` settled, one line a
/// giver. The uuid is the giver's, with or without dashes.
fn record(host: &mut dyn ServerHost, params: &str) {
    let mut words = params.split_whitespace();
    let (kind, uuid, giver, receiver) = (words.next(), words.next(), words.next(), words.next());
    let what = words.collect::<Vec<_>>().join(" ");
    let parsed = uuid.and_then(|u| u128::from_str_radix(&u.replace('-', ""), 16).ok());
    match (kind, parsed, giver, receiver) {
        (Some("trade"), Some(uuid), Some(giver), Some(receiver)) if !what.is_empty() => {
            glue::traded(host, uuid, giver, receiver, &what);
        }
        _ => reply(host, &message("bad-parameter", &[("word", params)])),
    }
}

fn send_help(host: &mut dyn ServerHost) {
    let mut title_style = TextStyle::default();
    title_style.color = Some("gold".into());
    title_style.bold = Some(true);
    let _ = host
        .commands()
        .feedback(Text::literal("Block Log").with_style(title_style));
    let rows = [
        (
            "/co inspect",
            "/co inspect",
            Some("/co i"),
            true,
            "toggle block history inspector",
        ),
        (
            "/co lookup <params>",
            "/co lookup ",
            Some("/co l "),
            false,
            "search block, container, and chat logs",
        ),
        (
            "/co menu [page]",
            "/co menu",
            None,
            true,
            "open the last lookup as a chest menu",
        ),
        (
            "/co rollback <params>",
            "/co rollback ",
            Some("/co rb "),
            false,
            "undo logged changes (add #preview to preview)",
        ),
        (
            "/co restore <params>",
            "/co restore ",
            Some("/co rs "),
            false,
            "redo what a rollback undid",
        ),
        (
            "/co apply",
            "/co apply",
            None,
            false,
            "apply your active rollback preview",
        ),
        (
            "/co cancel",
            "/co cancel",
            None,
            false,
            "cancel your active rollback preview",
        ),
        (
            "/co undo",
            "/co undo",
            None,
            false,
            "revert your last rollback or restore",
        ),
        (
            "/co purge <params>",
            "/co purge ",
            None,
            false,
            "delete old rows or a player's log entries",
        ),
    ];
    for (syntax, cmd, alias, run, desc) in rows {
        let link = |label: &str, cmd: &str| {
            let mut cmd_style = TextStyle::default();
            cmd_style.color = Some("white".into());
            cmd_style.click = Some(if run {
                TextClick::RunCommand(cmd.into())
            } else {
                TextClick::SuggestCommand(cmd.into())
            });
            cmd_style.hover = Some(TextHover::Text(Box::new(Text::literal(if run {
                "Click to run"
            } else {
                "Click to pre-fill"
            }))));
            Text::literal(label).with_style(cmd_style)
        };
        let mut sep_style = TextStyle::default();
        sep_style.color = Some("dark_gray".into());
        let mut desc_style = TextStyle::default();
        desc_style.color = Some("gray".into());
        let mut line = Text::literal("  ").append(link(syntax, cmd));
        if let Some(alias) = alias {
            line = line
                .append(Text::literal(" | ").with_style(sep_style.clone()))
                .append(link(alias.trim_end(), alias));
        }
        let line = line
            .append(Text::literal(" — ").with_style(sep_style))
            .append(Text::literal(desc).with_style(desc_style));
        let _ = host.commands().feedback(line);
    }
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

/// The kinds of text a lookup without `a:` shows: all of them, the private ones (chat, commands,
/// sessions) only to those who may read them.
fn default_texts(may_read_private: bool) -> Vec<TextKind> {
    TextKind::ALL
        .into_iter()
        .filter(|k| may_read_private || !k.is_private())
        .collect()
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
            Ok(mut filter) => {
                // Without `a:`, everything: the private text (chat, commands, sessions) only for
                // those who may read it, so a lookup never fails for what it wasn't asked for.
                if !params.any_action {
                    filter.texts = default_texts(allowed(host, source, LOOKUP_CHAT));
                }
                filter
            }
            Err(line) => {
                reply(host, &line);
                return;
            }
        }
    };
    if filter.texts.iter().any(|k| k.is_private()) && !allowed(host, source, LOOKUP_CHAT) {
        reply(host, &message("lookup-chat-needs-permission", &[]));
        return;
    }
    ask(host, to, Shown::Lookup, filter, page);
}

/// Sends a lookup to the reader thread; its answer comes at a tick's end (the console's in the
/// server log). A lookup never runs on the server thread: one over the whole log can take seconds.
fn ask(host: &mut dyn ServerHost, to: Asker, shown: Shown, filter: Filter, page: u32) {
    let per_page = match shown {
        Shown::Menu(_) => MENU_ROWS,
        _ => glue::with(|s| s.config.lines_per_page).unwrap_or(7),
    };
    if !matches!(shown, Shown::Menu(_)) || matches!(to, Asker::Console) {
        glue::with(|s| s.last.insert(to, filter.clone()));
    }
    let sent = glue::with(|s| {
        s.worker()
            .map(|w| w.lookup(to, shown, filter, page, per_page))
            .is_ok()
    })
    .unwrap_or(false);
    if sent && matches!(shown, Shown::Lookup) {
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
    let (actions, texts) = if containers {
        (vec![Action::ContainerAdd, Action::ContainerRemove], vec![])
    } else {
        (
            vec![Action::Break, Action::Place, Action::Click, Action::Kill],
            vec![TextKind::Sign],
        )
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
        texts,
    };
    ask(host, Asker::Player(player), Shown::Inspect(pos), filter, 1);
}

fn error_line(error: &LookupError) -> String {
    match error {
        LookupError::UnknownUser(user) => message("unknown-user", &[("user", user)]),
        LookupError::Database(error) => message("database-error", &[("error", error)]),
        LookupError::TooMany(rows) => {
            let max = glue::with(|s| s.config.max_rollback_rows).unwrap_or(0);
            let max = if max == 0 { HARD_MAX_ROWS } else { max as u64 };
            message(
                "rollback-too-many",
                &[("rows", &rows.to_string()), ("max", &max.to_string())],
            )
        }
    }
}

fn page_lines(result: &Result<Page, LookupError>, shown: Shown) -> Vec<String> {
    let page = match result {
        Ok(page) => page,
        Err(error) => return vec![error_line(error)],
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
    let purge = match params::parse_purge(&words) {
        Ok(purge) => purge,
        Err(refused) => {
            reply(host, &message(refused.key, &[("word", &refused.word)]));
            return;
        }
    };
    let to = asker(source);
    let order = PurgeOrder {
        before: purge.age.map(|age| now() - age),
        users: purge.users,
    };
    glue::with(|s| {
        if let Ok(w) = s.worker() {
            w.purge(to, order);
        }
    });
    let shown = words.join(" ");
    reply(host, &message("purge-started", &[("time", &shown)]));
}

// ---- the chest menu ----

/// Results a menu page shows: five rows, the sixth for its buttons.
const MENU_ROWS: u32 = 45;
const PREVIOUS: i32 = 47;
const NEXT: i32 = 51;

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
    ask(host, to, Shown::Menu(None), filter, page);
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
    patch.insert(
        "minecraft:tooltip_display".into(),
        Tag::compound(vec![(
            "hidden_components",
            Tag::List(
                [
                    "minecraft:attribute_modifiers",
                    "minecraft:potion_contents",
                    "minecraft:dyed_color",
                    "minecraft:jukebox_playable",
                    "minecraft:written_book_content",
                ]
                .into_iter()
                .map(|c| Tag::String(c.into()))
                .collect(),
            ),
        )]),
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

struct PendingMenu {
    uuid: u128,
    from: Option<i32>,
    filter: Filter,
    page: Page,
}

fn can_view(host: &mut dyn ServerHost, uuid: u128, filter: &Filter) -> bool {
    player_allowed(host, uuid, LOOKUP)
        && (filter.texts.is_empty() || player_allowed(host, uuid, LOOKUP_CHAT))
}

fn current_window(uuid: u128, window: i32) -> bool {
    glue::with(|s| s.menus.get(&uuid).is_some_and(|m| m.window == window)) == Some(true)
}

fn open_menu(host: &mut dyn ServerHost, menu: PendingMenu) {
    let PendingMenu {
        uuid,
        from,
        filter,
        page,
    } = menu;
    // The viewer may have closed or replaced the menu while the query was running.
    if let Some(window) = from
        && !current_window(uuid, window)
    {
        return;
    }
    if !can_view(host, uuid, &filter) {
        return;
    }
    let previous = (page.pages > 1).then_some(if page.page == 1 {
        page.pages
    } else {
        page.page - 1
    });
    let next = (page.pages > 1).then_some(if page.page == page.pages {
        1
    } else {
        page.page + 1
    });
    let now = now();
    let Some((title, rows)) = glue::with(|s| {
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
        (title, rows)
    }) else {
        return;
    };
    let back = if page.pages > 1 {
        MENU_ROWS as usize
    } else {
        rows.len().max(1).next_multiple_of(9)
    };
    let mut items: Vec<Option<ItemStack>> = vec![None; back + 9];
    for (slot, (item, name, at)) in rows.into_iter().enumerate().take(MENU_ROWS as usize) {
        items[slot] = stack(host, &item, &name, &[at]);
    }
    items[back] = stack(
        host,
        "minecraft:arrow",
        &text::plain(&message("menu-close", &[])),
        &[],
    );
    for (slot, key, dest) in [
        (PREVIOUS, "menu-previous", previous),
        (NEXT, "menu-next", next),
    ] {
        if let Some(dest) = dest {
            let label = text::plain(&message(key, &[("page", &dest.to_string())]));
            items[slot as usize] = stack(host, "minecraft:spectral_arrow", &label, &[]);
        }
    }
    // The old page's menu closes inside this call: its state is replaced after.
    let window = host
        .open_menu(
            uuid,
            (items.len() / 9) as u8,
            Text::literal(title),
            items,
            MenuReplace::InPlace,
        )
        .ok()
        .flatten();
    if let Some(window) = window {
        glue::with(|s| {
            s.menus.insert(
                uuid,
                MenuView {
                    window,
                    back: back as i32,
                    filter,
                    previous,
                    next,
                },
            )
        });
    }
}

/// A click in a menu: a page button of ours.
pub fn menu_clicked(host: &mut dyn ServerHost, uuid: u128, window: i32, slot: i32) {
    let Some(Some((filter, page, back))) = glue::with(|s| {
        let view = s.menus.get(&uuid).filter(|m| m.window == window)?;
        let page = match slot {
            PREVIOUS => view.previous,
            NEXT => view.next,
            _ => None,
        };
        Some((view.filter.clone(), page, view.back))
    }) else {
        return;
    };
    if slot == back {
        host.close_menu(uuid);
    } else if let Some(page) = page
        && can_view(host, uuid, &filter)
    {
        ask(
            host,
            Asker::Player(uuid),
            Shown::Menu(Some(window)),
            filter,
            page,
        );
    }
}

pub fn menu_closed(uuid: u128, window: i32) {
    glue::with(|s| {
        if s.menus.get(&uuid).is_some_and(|m| m.window == window) {
            s.menus.remove(&uuid);
        }
    });
}

/// `/co menu` pages waiting for the viewer's owning region to tick (`level_tick_post`).
static PENDING_MENUS: Mutex<Vec<PendingMenu>> = Mutex::new(Vec::new());

/// Clears queued cross-region menu opens (world closed).
pub fn reset_menus() {
    PENDING_MENUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// A level's tick ended: opens queued `/co menu` pages for players local to this region.
pub fn level_ticked(host: &mut dyn ServerHost, level: LevelRef) {
    let mut ready = Vec::new();
    {
        let mut pending = PENDING_MENUS.lock().unwrap_or_else(|e| e.into_inner());
        let mut keep = Vec::new();
        for menu in pending.drain(..) {
            if let Some(player) = host.player(menu.uuid)
                && rollback::is_local_player(&*host, player)
                && player.level(&*host) == Some(level)
            {
                ready.push(menu);
            } else {
                keep.push(menu);
            }
        }
        *pending = keep;
    }
    for menu in ready {
        open_menu(host, menu);
    }
}

/// The tick's end: answers that came back.
pub fn deliver(host: &mut dyn ServerHost) {
    // Drop queued menus for players who disconnected before their region opened them.
    {
        let mut pending = PENDING_MENUS.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|menu| host.player(menu.uuid).is_some());
    }
    let answers =
        glue::with(|s| s.worker().map(|w| w.answers()).unwrap_or_default()).unwrap_or_default();
    for answer in answers {
        match answer {
            // Discard stale turns before queuing a page or reporting empty results and errors.
            Answer::Page {
                to: Asker::Player(uuid),
                shown: Shown::Menu(Some(window)),
                ..
            } if !current_window(uuid, window) => continue,
            Answer::Page {
                to: Asker::Player(uuid),
                shown: Shown::Menu(from),
                filter,
                result: Ok(page),
            } if !page.rows.is_empty() => {
                let menu = PendingMenu {
                    uuid,
                    from,
                    filter,
                    page,
                };
                if host
                    .player(uuid)
                    .is_some_and(|p| rollback::is_local_player(&*host, p))
                {
                    open_menu(host, menu);
                } else if host.player(uuid).is_some() {
                    let mut pending = PENDING_MENUS.lock().unwrap_or_else(|e| e.into_inner());
                    pending.retain(|old| old.uuid != uuid);
                    pending.push(menu);
                }
            }
            Answer::Page {
                to, shown, result, ..
            } => {
                for line in page_lines(&result, shown) {
                    tell(host, to, &line);
                }
            }
            Answer::Purged { to, result } => {
                let line = match result {
                    Ok(rows) => message("purge-done", &[("rows", &rows.to_string())]),
                    Err(LookupError::Database(error)) => {
                        message("purge-failed", &[("error", &error)])
                    }
                    Err(error) => error_line(&error),
                };
                tell(host, to, &line);
            }
            Answer::Plan {
                to,
                op,
                preview,
                confirmed,
                result,
            } => planned(host, to, op, preview, confirmed, result),
        }
    }
    glue::tick_ended();
    rollback::pump(host);
    if let Some(finished) = rollback::tick(host) {
        finish(host, finished);
    }
}

// ---- rollback and restore ----

fn op_key(op: Op, what: &str) -> String {
    match op {
        Op::Rollback => format!("rollback-{what}"),
        Op::Restore => format!("restore-{what}"),
    }
}

fn command_name(op: Op) -> &'static str {
    match op {
        Op::Rollback => "rollback",
        Op::Restore => "restore",
    }
}

/// `/co rollback` and `/co restore`: the lookup's parameters, a time required, a default
/// radius around a player who names no one, and `#preview`.
fn operate(host: &mut dyn ServerHost, source: &CommandSource, op: Op, words: &str) {
    let words: Vec<&str> = words.split_whitespace().collect();
    let params = match params::parse(&words) {
        Ok(params) => params,
        Err(refused) => {
            reply(host, &message(refused.key, &[("word", &refused.word)]));
            return;
        }
    };
    if params.time.is_none() {
        reply(
            host,
            &message("rollback-needs-time", &[("command", command_name(op))]),
        );
        return;
    }
    let (default_radius, max_radius) =
        glue::with(|s| (s.config.default_radius, s.config.max_radius)).unwrap_or((10, 100));
    let mut params = params;
    let is_player = matches!(source, CommandSource::Player { .. });
    // `r:#global` and `r:#<world>` are larger than any radius: only the console takes them
    // while `max-radius` is set.
    if radius_too_big(&params.radius, max_radius, is_player) {
        let max = max_radius.to_string();
        reply(host, &message("radius-too-big", &[("max", &max)]));
        return;
    }
    if params.radius.is_none() && params.users.is_empty() && is_player {
        params.radius = Some(Radius::Blocks(default_radius));
    }
    if params.preview && !is_player {
        reply(host, &message("preview-needs-player", &[]));
        return;
    }
    if params.items && !allowed(host, source, ITEMS) {
        reply(host, &message("items-needs-permission", &[]));
        return;
    }
    let mut filter = match filter_of(host, source, &params) {
        Ok(filter) => filter,
        Err(line) => {
            reply(host, &line);
            return;
        }
    };
    filter.actions = rollback_actions(&params, &filter.actions);
    filter.texts.clear();
    if rollback::busy() {
        reply(host, &message("rollback-busy", &[]));
        return;
    }
    plan(
        host,
        asker(source),
        op,
        params.preview,
        params.confirm,
        params.items,
        Selection::Filter(filter),
    );
}

/// Whether `radius` is more than `max_radius` allows (0 for no limit). `r:#global` and
/// `r:#<world>` are larger than any radius: only the console takes them.
fn radius_too_big(radius: &Option<Radius>, max_radius: i32, is_player: bool) -> bool {
    max_radius > 0
        && match radius {
            Some(Radius::Blocks(r)) => *r > max_radius,
            Some(Radius::Global | Radius::World(_)) => is_player,
            None => false,
        }
}

/// The actions a rollback or restore works on: the `a:` ones that can be undone; without `a:`,
/// blocks and containers (kills are undone only when asked for with `a:kill`).
fn rollback_actions(params: &Params, asked: &[Action]) -> Vec<Action> {
    let actions = if params.any_action {
        asked
    } else {
        &ROLLBACK_DEFAULT
    };
    actions
        .iter()
        .copied()
        .filter(|a| UNDOABLE.contains(a))
        .collect()
}

/// The most rows one rollback or restore takes, even with `#confirm`.
const HARD_MAX_ROWS: u64 = 1_000_000;

/// What a rollback or restore without `a:` works on.
const ROLLBACK_DEFAULT: [Action; 4] = [
    Action::Break,
    Action::Place,
    Action::ContainerAdd,
    Action::ContainerRemove,
];

fn plan(
    host: &mut dyn ServerHost,
    to: Asker,
    op: Op,
    preview: bool,
    confirmed: bool,
    with_items: bool,
    selection: Selection,
) {
    // Unconfirmed: `max-rollback-rows`. Confirmed, or without a limit: a ceiling that keeps a
    // plan's rows (held in memory, written on the server thread) within reach.
    let max = glue::with(|s| s.config.max_rollback_rows).unwrap_or(0) as u64;
    let limit = if confirmed || max == 0 {
        HARD_MAX_ROWS
    } else {
        max
    };
    rollback::set_planning(true);
    let sent = glue::with(|s| {
        s.worker()
            .map(|w| {
                w.plan(
                    to,
                    op,
                    preview,
                    confirmed,
                    with_items,
                    Some(limit),
                    selection,
                )
            })
            .is_ok()
    })
    .unwrap_or(false);
    if sent {
        reply(host, &message("rollback-searching", &[]));
    } else {
        rollback::set_planning(false);
    }
}

/// A plan came back: shown to its caller for a preview, else started.
fn planned(
    host: &mut dyn ServerHost,
    to: Asker,
    op: Op,
    preview: bool,
    confirmed: bool,
    result: Result<Plan, LookupError>,
) {
    rollback::set_planning(false);
    let plan = match result {
        Ok(plan) => plan,
        Err(error) => return tell(host, to, &error_line(&error)),
    };
    if plan.is_empty() {
        return tell(host, to, &message(&op_key(op, "none"), &[]));
    }
    // The server thread writes (or shows) every row: a large one needs `#confirm`.
    let max = glue::with(|s| s.config.max_rollback_rows).unwrap_or(0);
    if !confirmed && max > 0 && plan.ids.len() > max {
        let rows = plan.ids.len().to_string();
        return tell(
            host,
            to,
            &message(
                "rollback-too-many",
                &[("rows", &rows), ("max", &max.to_string())],
            ),
        );
    }
    if preview {
        if let Asker::Player(uuid) = to {
            // A new preview replaces the old one, whose blocks are shown as they are first.
            let _ = rollback::end_preview(uuid);
            let shown = rollback::preview(host, uuid, op, plan);
            tell(
                host,
                to,
                &message("preview-shown", &[("blocks", &shown.to_string())]),
            );
        }
        return;
    }
    begin(host, to, op, plan);
}

fn begin(host: &mut dyn ServerHost, to: Asker, op: Op, plan: Plan) {
    let withheld = plan.withheld;
    let with_items = plan.with_items;
    let counts = [
        plan.ids.len(),
        plan.blocks.len(),
        plan.items.len(),
        plan.entities.len(),
    ]
    .map(|n| n.to_string());
    if !rollback::start(to, op, plan) {
        return tell(host, to, &message("rollback-busy", &[]));
    }
    let line = message(
        &op_key(op, "started"),
        &[
            ("rows", &counts[0]),
            ("blocks", &counts[1]),
            ("items", &counts[2]),
            ("entities", &counts[3]),
        ],
    );
    tell(host, to, &line);
    if withheld > 0 {
        let count = withheld.to_string();
        tell(
            host,
            to,
            &message("rollback-withheld", &[("count", &count)]),
        );
    }
    // Items made by a rollback are copies of ones a player may still hold: the server's log
    // says who made them, for the item ledger's alerts.
    let items = if with_items {
        "WITH items (copies of items players may hold can appear)".to_owned()
    } else {
        format!("without items ({withheld} left out)")
    };
    eprintln!(
        "[blocklog] {op:?} started by {}: {} rows, {} blocks, {} item targets, {} entities, {items}",
        asker_name(host, to),
        counts[0],
        counts[1],
        counts[2],
        counts[3],
    );
}

fn asker_name(host: &dyn ServerHost, to: Asker) -> String {
    match to {
        Asker::Player(uuid) => host
            .player(uuid)
            .and_then(|p| p.name(host))
            .unwrap_or_else(|| format!("{uuid:032x}")),
        Asker::Console => "the console".into(),
    }
}

/// An operation ended: its rows are marked, its caller told, and `/co undo` can revert it.
fn finish(host: &mut dyn ServerHost, f: Finished) {
    glue::with(|s| {
        if let Ok(w) = s.worker() {
            w.mark(f.ids.clone(), f.op == Op::Rollback);
        }
    });
    let skipped = if f.stats.skipped > 0 {
        message(
            "rollback-skipped",
            &[("count", &f.stats.skipped.to_string())],
        )
    } else {
        String::new()
    };
    let seconds = format!("{:.1}", f.seconds);
    let line = message(
        &op_key(f.op, "done"),
        &[
            ("blocks", &f.stats.blocks.to_string()),
            ("items", &f.stats.items.to_string()),
            ("entities", &f.stats.entities.to_string()),
            ("seconds", &seconds),
            ("skipped", &skipped),
        ],
    );
    tell(host, f.to, &line);
    rollback::done(
        f.to,
        rollback::Done {
            op: f.op,
            ids: f.ids,
            moved: f.moved,
            with_items: f.with_items,
        },
    );
}

/// The node that runs `op`.
fn node_of(op: Op) -> &'static str {
    match op {
        Op::Rollback => ROLLBACK,
        Op::Restore => RESTORE,
    }
}

fn previewer(host: &mut dyn ServerHost, source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => {
            reply(host, &message("preview-needs-player", &[]));
            None
        }
    }
}

/// `/co apply`: the caller's preview, made real. The plan is worked out again from its rows, so
/// the ones another operation has changed since the preview aren't written twice.
fn apply(host: &mut dyn ServerHost, source: &CommandSource) {
    let Some(uuid) = previewer(host, source) else {
        return;
    };
    if rollback::busy() {
        return reply(host, &message("rollback-busy", &[]));
    }
    let Some(op) = rollback::preview_op(uuid) else {
        return reply(host, &message("preview-none", &[]));
    };
    if !allowed(host, source, node_of(op)) {
        return reply(host, &message("no-permission", &[]));
    }
    if rollback::preview_items(uuid) && !allowed(host, source, ITEMS) {
        return reply(host, &message("items-needs-permission", &[]));
    }
    if let Some((op, previewed)) = rollback::end_preview(uuid) {
        // Already past the row cap when it was previewed.
        plan(
            host,
            Asker::Player(uuid),
            op,
            false,
            true,
            previewed.with_items,
            Selection::Ids(previewed.ids),
        );
    }
}

/// `/co cancel`: the caller's preview goes, and the real blocks show again.
fn cancel(host: &mut dyn ServerHost, source: &CommandSource) {
    let Some(uuid) = previewer(host, source) else {
        return;
    };
    let key = match rollback::end_preview(uuid) {
        Some(_) => "preview-cancelled",
        None => "preview-none",
    };
    reply(host, &message(key, &[]));
}

/// `/co undo`: the caller's last rollback restored, or their last restore rolled back, with the
/// items it really moved. The entry stays until the operation ends, so a refused or empty undo
/// leaves it.
fn undo(host: &mut dyn ServerHost, source: &CommandSource) {
    let to = asker(source);
    if rollback::busy() {
        return reply(host, &message("rollback-busy", &[]));
    }
    let Some(last) = rollback::last_done(to) else {
        return reply(host, &message("undo-none", &[]));
    };
    // Whoever may run an operation may take it back.
    if !allowed(host, source, node_of(last.op)) {
        return reply(host, &message("no-permission", &[]));
    }
    if last.with_items && !allowed(host, source, ITEMS) {
        return reply(host, &message("items-needs-permission", &[]));
    }
    let items = last
        .moved
        .into_iter()
        .map(|t| ItemTarget {
            delta: -t.delta,
            ..t
        })
        .collect();
    let selection = Selection::Reverse {
        ids: last.ids,
        items,
    };
    plan(
        host,
        to,
        last.op.opposite(),
        false,
        true,
        last.with_items,
        selection,
    );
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
    fn a_lookup_without_a_shows_every_kind_of_text_its_asker_may_read() {
        assert_eq!(default_texts(true), TextKind::ALL);
        let public = default_texts(false);
        assert!(public.contains(&TextKind::Sign) && public.contains(&TextKind::Death));
        assert!(!public.contains(&TextKind::Chat) && !public.contains(&TextKind::Command));
    }

    #[test]
    fn help_links_offer_shortcuts_and_only_run_inspection_and_menu() {
        let mut host = mod_api::testing::FakeHost::new();
        send_help(&mut host);
        let clicks: Vec<_> = host
            .commands
            .feedback
            .iter()
            .flat_map(|line| &line.children)
            .filter_map(|part| part.style.click.as_ref())
            .collect();
        assert!(clicks.contains(&&TextClick::RunCommand("/co i".into())));
        for cmd in [
            "/co l ",
            "/co rb ",
            "/co rs ",
            "/co apply",
            "/co cancel",
            "/co undo",
            "/co purge ",
        ] {
            assert!(clicks.contains(&&TextClick::SuggestCommand(cmd.into())));
        }
        for click in clicks {
            if let TextClick::RunCommand(cmd) = click {
                assert!(matches!(cmd.as_str(), "/co inspect" | "/co i" | "/co menu"));
            }
        }
    }

    #[test]
    fn no_operator_level_holds_items_but_owners_keep_the_other_nodes() {
        #[derive(Default)]
        struct Declared(Vec<(String, NodeDefault)>);
        impl PermissionNodes for Declared {
            fn add(
                &mut self,
                node: PermissionNode,
                default: NodeDefault,
            ) -> Result<(), PermissionError> {
                self.0.push((node.name, default));
                Ok(())
            }
        }
        let mut declared = Declared::default();
        gather(&mut declared);
        let default = |name: &str| {
            declared
                .0
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, d)| d.clone())
        };
        // What a permission handler such as the `permissions` mod answers from.
        assert_eq!(default(ITEMS), Some(NodeDefault::Nobody));
        assert_eq!(
            default(PURGE),
            Some(NodeDefault::Level(PermissionLevel::from_level(4)))
        );
        // What decides without a permission service: an owner (level 4) is refused `#items`.
        assert!(!level_holds(4, ITEMS));
        assert!(level_holds(4, PURGE));
        assert!(level_holds(3, ROLLBACK));
    }

    #[test]
    fn a_players_global_or_world_radius_is_over_the_limit_but_the_consoles_is_not() {
        let global = Some(Radius::Global);
        assert!(radius_too_big(&global, 100, true));
        assert!(radius_too_big(&Some(Radius::World("w".into())), 100, true));
        assert!(!radius_too_big(&global, 100, false));
        assert!(!radius_too_big(&global, 0, true));
        assert!(radius_too_big(&Some(Radius::Blocks(101)), 100, false));
        assert!(!radius_too_big(&Some(Radius::Blocks(100)), 100, true));
    }

    #[test]
    fn a_rollback_without_actions_leaves_kills_alone() {
        let plain = params::parse(&["u:x", "t:1d"]).unwrap();
        let actions = rollback_actions(&plain, &Action::ALL);
        assert!(!actions.contains(&Action::Kill));
        assert!(actions.contains(&Action::Break) && actions.contains(&Action::ContainerAdd));
        let kills = params::parse(&["u:x", "t:1d", "a:kill"]).unwrap();
        assert_eq!(rollback_actions(&kills, &kills.actions), [Action::Kill]);
    }

    #[test]
    fn a_huge_radius_clamps_instead_of_wrapping() {
        let Area::Box { min, max, .. } = box_around("w".into(), [100, -100], i32::MAX) else {
            panic!("a box");
        };
        assert_eq!([min[0], min[2]], [100 - i32::MAX, i32::MIN]);
        assert_eq!([max[0], max[2]], [i32::MAX, -100 + i32::MAX]);
    }
}
