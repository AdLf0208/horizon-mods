//! `/punish <player>`'s chest menu: one item per template, showing its reason, the player's past
//! offences and the ladder's next step; a click applies that step, through the same checks as
//! the commands.

use mod_api::{CommandSource, Compound, ItemStack, MenuReplace, PermissionLevel, ServerHost, Tag};

use crate::command::{self, Who, message};
use crate::store::{self, MenuView};
use crate::{model, perm, text};

/// A name or lore line: not in italics, coloured by its `&` codes.
fn component(line: &str) -> Tag {
    let runs = text::runs(line);
    let color = runs.first().and_then(|(c, _)| *c).unwrap_or("white");
    Tag::compound([
        ("text", Tag::String(text::plain(line).as_str().into())),
        ("italic", Tag::Byte(0)),
        ("color", Tag::String(color.into())),
    ])
}

fn stack(host: &dyn ServerHost, item: &str, name: &str, lore: &[String]) -> Option<ItemStack> {
    let key = mod_api::Identifier::parse(item)
        .ok()
        .and_then(|id| host.item_key(&id))
        .or_else(|| {
            mod_api::Identifier::parse("minecraft:paper")
                .ok()
                .and_then(|id| host.item_key(&id))
        })?;
    let mut stack = ItemStack::new(key, 1)?;
    let mut patch = Compound::new();
    patch.insert("minecraft:custom_name".into(), component(name));
    patch.insert(
        "minecraft:lore".into(),
        Tag::List(lore.iter().map(|l| component(l)).collect()),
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

const PER_PAGE: usize = 45;
const PREVIOUS: usize = 2;
const NEXT: usize = 6;

/// The first slot of the footer, including when no templates are configured.
fn footer(count: usize) -> usize {
    count.div_ceil(9).clamp(1, 5) * 9
}

fn destination(button: usize, page: usize, count: usize) -> Option<usize> {
    let pages = count.div_ceil(PER_PAGE);
    if pages <= 1 {
        return None;
    }
    match button {
        PREVIOUS => Some(if page == 0 { pages - 1 } else { page - 1 }),
        NEXT => Some((page + 1) % pages),
        _ => None,
    }
}

/// Opens the menu for `viewer` to punish `who`.
pub fn open(host: &mut dyn ServerHost, viewer: u128, who: Who) {
    open_page(host, viewer, who.uuid, who.name, 0);
}

fn open_page(host: &mut dyn ServerHost, viewer: u128, target: u128, name: String, page: usize) {
    let Some((count, page, entries)) = store::with(|s| {
        let count = s.config.templates.len();
        let page = page.min(count.saturating_sub(1) / PER_PAGE);
        let entries = s
            .config
            .templates
            .iter()
            .skip(page * PER_PAGE)
            .take(PER_PAGE)
            .map(|(key, t)| (key.clone(), t.clone(), s.data.offences(target, key)))
            .collect::<Vec<_>>();
        (count, page, entries)
    }) else {
        return;
    };
    let back = footer(count);
    let mut items = vec![None; back + 9];
    let mut shown = Vec::new();
    for (slot, (key, t, offences)) in entries.into_iter().enumerate() {
        let step = model::ladder_step(&t.ladder, offences)
            .map(command::step_text)
            .unwrap_or_default();
        let lore = [
            message("menu-reason", &[("reason", &t.reason)]),
            message("menu-offences", &[("count", &offences.to_string())]),
            message("menu-next", &[("step", &step)]),
            message("menu-click", &[]),
        ];
        items[slot] = stack(
            host,
            &t.icon,
            &message("menu-template", &[("template", &key)]),
            &lore,
        );
        shown.push(key);
    }
    items[back] = stack(host, "minecraft:arrow", &message("menu-close", &[]), &[]);
    for (button, key) in [(PREVIOUS, "menu-previous-page"), (NEXT, "menu-next-page")] {
        if let Some(dest) = destination(button, page, count) {
            let label = message(key, &[("page", &(dest + 1).to_string())]);
            items[back + button] = stack(host, "minecraft:spectral_arrow", &label, &[]);
        }
    }
    let rows = (items.len() / 9) as u8;
    let title = mod_api::Text::literal(text::plain(&message("menu-title", &[("player", &name)])));
    let window = host
        .open_menu(viewer, rows, title, items, MenuReplace::InPlace)
        .ok()
        .flatten();
    if let Some(window) = window {
        store::with(|s| {
            s.menus.insert(
                viewer,
                MenuView {
                    window,
                    target,
                    name,
                    page,
                    count,
                    shown,
                },
            )
        });
    }
}

/// A click in the menu.
pub fn clicked(host: &mut dyn ServerHost, uuid: u128, window: i32, slot: i32) {
    let Some(view) =
        store::with(|s| s.menus.get(&uuid).filter(|m| m.window == window).cloned()).flatten()
    else {
        return;
    };
    let Ok(slot) = usize::try_from(slot) else {
        return;
    };
    let back = footer(view.count);
    if slot == back {
        host.close_menu(uuid);
        return;
    }
    let turn = slot
        .checked_sub(back)
        .and_then(|button| destination(button, view.page, view.count));
    if turn.is_none() && slot >= view.shown.len() {
        return;
    }
    let Some(player) = host.player(uuid) else {
        return;
    };
    let level = host.operator_level(uuid).unwrap_or(0);
    let source = CommandSource::Player {
        player,
        permission: PermissionLevel::from_level(i32::from(level)),
    };
    command::answer_player(Some(uuid), || {
        if !perm::allowed(host, &source, perm::PUNISH) {
            host.close_menu(uuid);
            command::reply(host, &message("no-permission", &[]));
            return;
        }
        if let Some(page) = turn {
            return open_page(host, uuid, view.target, view.name, page);
        }
        let name = &view.shown[slot];
        let target = command::find(host, &view.name).unwrap_or(Who {
            uuid: view.target,
            name: view.name,
            online: None,
        });
        host.close_menu(uuid);
        if target.uuid != view.target {
            return;
        }
        if let Err(line) = command::apply_template(host, &source, target, name, false) {
            command::reply(host, &line);
        }
    });
}

pub fn closed(uuid: u128, window: i32) {
    store::with(|s| {
        if s.menus.get(&uuid).is_some_and(|m| m.window == window) {
            s.menus.remove(&uuid);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_last_page_keeps_navigation_out_of_template_slots() {
        assert_eq!(footer(0), 9);
        assert_eq!(footer(10), 18);
        assert_eq!(destination(6, 0, 45), None);
        assert_eq!(footer(91), 45);
        assert_eq!(destination(2, 0, 91), Some(2));
        assert_eq!(destination(6, 2, 91), Some(0));
        assert_eq!(destination(2, 2, 91), Some(1));
        assert_eq!(destination(1, 2, 91), None);
    }
}
