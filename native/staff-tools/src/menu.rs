//! Chest menus: their items, and the `/reports menu`.

use mod_api::{Compound, ItemStack, MenuReplace, ServerHost, Tag, Text};

use crate::reports::Entry;
use crate::state::{self, Actor};
use crate::{perm, store};

/// Reports a menu page: five rows, the sixth for the buttons.
const PER_PAGE: usize = 45;
const PREVIOUS: usize = 45;
const CLOSE: usize = 49;
const NEXT: usize = 53;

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
    items.resize(54, None);
    if page > 1 {
        items[PREVIOUS] = keyed(host, "minecraft:arrow", "menu-previous", &[]);
    }
    items[CLOSE] = keyed(host, "minecraft:barrier", "menu-close", &[]);
    if page < pages {
        items[NEXT] = keyed(host, "minecraft:arrow", "menu-next", &[]);
    }
    let title = Text::literal(state::plain(
        "reports-menu-title",
        &[("page", &page.to_string()), ("pages", &pages.to_string())],
    ));
    // The menu this replaces closes first, and forgets its window.
    state::with(|s| s.report_menus.remove(&viewer));
    if let Some(window) = open(host, viewer, 6, title, items) {
        state::with(|s| s.report_menus.insert(viewer, (window, page)));
    }
}

/// A click in the reports menu: the buttons, or a report written out in chat.
pub fn clicked(host: &mut dyn ServerHost, viewer: u128, window: i32, slot: i32) {
    let Some(Some((open_window, page))) = state::with(|s| s.report_menus.get(&viewer).copied())
    else {
        return;
    };
    if open_window != window {
        return;
    }
    if !perm::has(host, viewer, perm::REPORTS) {
        return host.close_menu(viewer);
    }
    let Ok(slot) = usize::try_from(slot) else {
        return;
    };
    let pages = state::with(|s| s.reports.page(page, PER_PAGE).1).unwrap_or(0);
    match slot {
        PREVIOUS if page > 1 => open_reports(host, viewer, page - 1),
        NEXT if page < pages => open_reports(host, viewer, page + 1),
        CLOSE => host.close_menu(viewer),
        s if s < PER_PAGE => {
            let entry = state::with(|state| state.reports.page(page, PER_PAGE).2.get(s).cloned());
            if let Some(Some(entry)) = entry {
                let actor = Actor::player(host, viewer);
                crate::actions::report_row(host, &actor, &entry);
            }
        }
        _ => {}
    }
}

pub fn closed(viewer: u128, window: i32) {
    state::with(|s| {
        if s.report_menus.get(&viewer).is_some_and(|m| m.0 == window) {
            s.report_menus.remove(&viewer);
        }
    });
}
