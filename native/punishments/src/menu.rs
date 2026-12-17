//! `/punish <player>`'s chest menu: one item per template, showing its reason, the player's past
//! offences and the ladder's next step; a click applies that step, through the same checks as
//! the commands.

use mod_api::{CommandSource, Compound, ItemStack, MenuReplace, PermissionLevel, ServerHost, Tag};

use crate::command::{self, Who, message};
use crate::config::Template;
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

/// The templates in menu order, with the player's offences under each.
fn templates(target: u128) -> Vec<(String, Template, usize)> {
    store::with(|s| {
        s.config
            .templates
            .iter()
            .map(|(name, t)| (name.clone(), t.clone(), s.data.offences(target, name)))
            .collect()
    })
    .unwrap_or_default()
}

/// Rows: enough for the templates (at most five rows of them) and one for the close button.
fn rows(count: usize) -> u8 {
    (count.div_ceil(9).clamp(1, 5) + 1) as u8
}

fn items(host: &dyn ServerHost, target: u128) -> (Vec<Option<ItemStack>>, u8) {
    let all = templates(target);
    let rows = rows(all.len());
    let mut out: Vec<Option<ItemStack>> = vec![None; usize::from(rows) * 9];
    for (slot, (name, t, offences)) in all.iter().take(45).enumerate() {
        let step = model::ladder_step(&t.ladder, *offences)
            .map(command::step_text)
            .unwrap_or_default();
        let lore = [
            message("menu-reason", &[("reason", &t.reason)]),
            message("menu-offences", &[("count", &offences.to_string())]),
            message("menu-next", &[("step", &step)]),
            message("menu-click", &[]),
        ];
        out[slot] = stack(
            host,
            &t.icon,
            &message("menu-template", &[("template", name)]),
            &lore,
        );
    }
    let close = usize::from(rows) * 9 - 5;
    out[close] = stack(host, "minecraft:barrier", &message("menu-close", &[]), &[]);
    (out, rows)
}

/// Opens the menu for `viewer` to punish `who`.
pub fn open(host: &mut dyn ServerHost, viewer: u128, who: Who) {
    let (items, rows) = items(host, who.uuid);
    let title = text::line(&message("menu-title", &[("player", &who.name)]));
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
                    target: who.uuid,
                    name: who.name,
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
    let all = templates(view.target);
    let close = i32::from(rows(all.len())) * 9 - 5;
    if slot == close {
        host.close_menu(uuid);
        return;
    }
    let Some((name, _, _)) = usize::try_from(slot).ok().and_then(|i| all.get(i)) else {
        return;
    };
    let Some(player) = host.player(uuid) else {
        return;
    };
    let level = host.operator_level(uuid).unwrap_or(0);
    let source = CommandSource::Player {
        player,
        permission: PermissionLevel::from_level(i32::from(level)),
    };
    let target = command::find(host, &view.name).unwrap_or(Who {
        uuid: view.target,
        name: view.name.clone(),
        online: None,
    });
    host.close_menu(uuid);
    command::answer_player(Some(uuid), || {
        if !perm::allowed(host, &source, perm::PUNISH) {
            command::reply(host, &message("no-permission", &[]));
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
