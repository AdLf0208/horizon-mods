//! Chest menus: their items, the `/reports menu` and silent container previews.

use std::sync::Arc;

use mod_api::{Compound, ItemStack, MenuReplace, ServerHost, Tag, Text};

use crate::reports::Entry;
use crate::state::{self, Actor};
use crate::{perm, store};

const PER_PAGE: usize = 45;
const PREVIOUS: usize = 2;
const NEXT: usize = 6;

#[derive(Clone)]
enum Content {
    Reports(Arc<[Entry]>),
    Peek(Arc<[Option<ItemStack>]>),
}

#[derive(Clone)]
pub struct View {
    window: i32,
    /// The first slot of the page buttons' row, past the last slot when there is one page.
    buttons: usize,
    previous: Option<usize>,
    next: Option<usize>,
    content: Content,
}

/// One `item` of this world, None for an unknown id.
pub fn stack(host: &dyn ServerHost, item: &str) -> Option<ItemStack> {
    let key = host.item_key(&mod_api::Identifier::parse(item).ok()?)?;
    ItemStack::new(key, 1)
}

/// An `item` shown with `name` and `lore` as a clean UI button (vanilla item stats hidden).
pub fn named(host: &dyn ServerHost, item: &str, name: Text, lore: &[Text]) -> Option<ItemStack> {
    let mut stack = stack(host, item)?;
    stack.set_display(host, Some(&name), lore).ok()?;
    let mut patch = Compound::new();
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

pub fn item(host: &dyn ServerHost, item: &str, name: &str) -> Option<ItemStack> {
    named(host, item, Text::literal(name), &[])
}

/// An item named by a line of `messages.toml`.
pub fn keyed(
    host: &dyn ServerHost,
    item: &str,
    key: &str,
    args: &[(&str, &str)],
) -> Option<ItemStack> {
    named(host, item, state::message(key, args), &[])
}

pub fn open(
    host: &mut dyn ServerHost,
    viewer: u128,
    rows: u8,
    title: Text,
    items: Vec<Option<ItemStack>>,
) -> Option<i32> {
    host.open_menu(viewer, rows, title, items, MenuReplace::InPlace)
        .ok()
        .flatten()
}

/// Replaces the items of the menu the player has open.
pub fn set_items(host: &mut dyn ServerHost, viewer: u128, items: Vec<Option<ItemStack>>) {
    let Some(player) = host.player(viewer) else {
        return;
    };
    let Some(window) = player
        .container_menu(host)
        .and_then(|m| m.container_id(host))
    else {
        return;
    };
    let _ = host.menu_set_items(viewer, window, items);
}

/// The inventory slot (0..9 the hotbar, 9..36 the rest) a click on `slot` of a chest menu of
/// `size` slots landed on, when it is the player's inventory below the menu.
pub fn inventory_slot(size: usize, slot: i32) -> Option<usize> {
    match usize::try_from(slot).ok()?.checked_sub(size)? {
        n @ 0..27 => Some(n + 9),
        n @ 27..36 => Some(n - 27),
        _ => None,
    }
}

fn report_item(host: &dyn ServerHost, entry: &Entry) -> Option<ItemStack> {
    let name = state::message(
        "reports-menu-name",
        &[("by", &entry.by_name), ("player", &entry.player_name)],
    );
    let mut lore = vec![
        state::message(
            "reports-menu-time",
            &[("time", &store::utc_minute(entry.time))],
        ),
        state::message("reports-menu-reason", &[("reason", &entry.reason)]),
    ];
    if !entry.at().is_empty() {
        lore.push(state::message("reports-menu-at", &[("at", entry.at())]));
    }
    named(host, "minecraft:paper", name, &lore)
}

/// Opens page `page` of the reports.
pub fn open_reports(host: &mut dyn ServerHost, viewer: u128, page: usize) {
    let Some((page, pages, rows)) = state::with(|s| s.reports.page(page, PER_PAGE)) else {
        return;
    };
    if rows.is_empty() {
        let line = state::message("reports-none", &[]);
        return state::tell(host, viewer, line);
    }
    let mut items: Vec<Option<ItemStack>> = rows.iter().map(|e| report_item(host, e)).collect();
    let size = if pages > 1 {
        PER_PAGE
    } else {
        rows.len().next_multiple_of(9)
    };
    items.resize(size, None);
    let title = Text::literal(state::plain(
        "reports-menu-title",
        &[("page", &page.to_string()), ("pages", &pages.to_string())],
    ));
    show(
        host,
        viewer,
        title,
        items,
        page,
        pages,
        Content::Reports(rows.into()),
    );
}

/// Keep the whole read-only snapshot so a double chest's last row is reachable.
pub fn open_peek(
    host: &mut dyn ServerHost,
    viewer: u128,
    snapshot: Arc<[Option<ItemStack>]>,
    page: usize,
) {
    let pages = snapshot.len().div_ceil(PER_PAGE);
    let mut items = snapshot
        .iter()
        .skip((page - 1) * PER_PAGE)
        .take(PER_PAGE)
        .cloned()
        .collect::<Vec<_>>();
    items.resize(snapshot.len().min(PER_PAGE).next_multiple_of(9), None);
    let title = Text::literal(state::plain("peek-title", &[]));
    show(
        host,
        viewer,
        title,
        items,
        page,
        pages,
        Content::Peek(snapshot),
    );
}

fn show(
    host: &mut dyn ServerHost,
    viewer: u128,
    title: Text,
    mut items: Vec<Option<ItemStack>>,
    page: usize,
    pages: usize,
    content: Content,
) {
    let buttons = items.len();
    if pages > 1 {
        items.resize(buttons + 9, None);
    }
    let previous = (pages > 1).then_some(if page == 1 { pages } else { page - 1 });
    let next = (pages > 1).then_some(if page == pages { 1 } else { page + 1 });
    for (offset, key, dest) in [
        (PREVIOUS, "menu-previous", previous),
        (NEXT, "menu-next", next),
    ] {
        if let Some(dest) = dest {
            items[buttons + offset] = keyed(
                host,
                "minecraft:spectral_arrow",
                key,
                &[("page", &dest.to_string())],
            );
        }
    }
    let rows = (items.len() / 9) as u8;
    if let Some(window) = open(host, viewer, rows, title, items) {
        state::with(|s| {
            s.menus.insert(
                viewer,
                View {
                    window,
                    buttons,
                    previous,
                    next,
                    content,
                },
            )
        });
    }
}

pub fn clicked(host: &mut dyn ServerHost, viewer: u128, window: i32, slot: i32) {
    let Ok(slot) = usize::try_from(slot) else {
        return;
    };
    let Some(Some(view)) =
        state::with(|s| s.menus.get(&viewer).filter(|m| m.window == window).cloned())
    else {
        return;
    };
    let turn = match slot.checked_sub(view.buttons) {
        Some(PREVIOUS) => view.previous,
        Some(NEXT) => view.next,
        _ => None,
    };
    match view.content {
        Content::Reports(rows) => {
            if !perm::has(host, viewer, perm::REPORTS) {
                return host.close_menu(viewer);
            }
            if let Some(page) = turn {
                open_reports(host, viewer, page);
            } else if let Some(entry) = rows.get(slot) {
                // Reports arrive newest first. Never send a different or purged report.
                if state::with(|s| s.reports.newest().any(|e| e == entry)) == Some(true) {
                    let actor = Actor::player(host, viewer);
                    crate::actions::report_row(host, &actor, entry);
                }
            }
        }
        Content::Peek(snapshot) => {
            if let Some(page) = turn {
                if state::with(|s| {
                    !s.frozen(viewer) && (s.in_mode.contains(&viewer) || s.vanished(viewer))
                }) != Some(true)
                {
                    return host.close_menu(viewer);
                }
                open_peek(host, viewer, snapshot, page);
            }
        }
    }
}

pub fn closed(viewer: u128, window: i32) {
    state::with(|s| {
        if s.menus.get(&viewer).is_some_and(|m| m.window == window) {
            s.menus.remove(&viewer);
        }
    });
}
