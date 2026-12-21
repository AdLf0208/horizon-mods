//! Chest menus of a player's or a role's roles and nodes (`/perm user <p> menu`,
//! `/perm role <r> menu`). A click on a node grants or negates it, a shift-click removes it or the
//! role; each click goes through the same checks as the commands.

use mod_api::{CommandSource, Compound, ItemStack, MenuReplace, PermissionLevel, ServerHost, Tag};

use crate::command::{self, Holder};
use crate::edit::{self, said};
use crate::model::Grant;
use crate::resolve::{self, EDIT, VIEW};
use crate::store::{self, MenuView, Shown, Subject};
use crate::text;

const PER_PAGE: usize = 45;
// Keep the footer fixed while paging, including a partially filled last page.
fn footer(count: usize, pages: usize) -> usize {
    if pages > 1 {
        PER_PAGE
    } else {
        count.max(1).next_multiple_of(9)
    }
}
const PREVIOUS: i32 = 47;
const NEXT: i32 = 51;

fn destination(slot: i32, page: usize, pages: usize) -> Option<usize> {
    if pages <= 1 {
        return None;
    }
    match slot {
        PREVIOUS => Some(if page == 0 { pages - 1 } else { page - 1 }),
        NEXT => Some((page + 1) % pages),
        _ => None,
    }
}

/// One thing a menu shows.
#[derive(Clone, Debug)]
enum Entry {
    /// A role the player holds (or a role's parent), until a time.
    Role(String, Option<u64>),
    Grant(Grant),
}

fn entries(subject: &Subject) -> Vec<Entry> {
    let now = resolve::now();
    store::with(|s| match subject {
        Subject::User(uuid, _) => {
            let user = s.user(*uuid);
            let roles = user
                .roles
                .iter()
                .filter(|m| m.live(now))
                .map(|m| Entry::Role(m.role.clone(), m.expires));
            let nodes = user
                .permissions
                .iter()
                .filter(|g| g.live(now))
                .cloned()
                .map(Entry::Grant);
            roles.chain(nodes).collect()
        }
        Subject::Role(name) => s.config.roles.get(name).map_or_else(Vec::new, |role| {
            let parents = role.parents.iter().map(|p| Entry::Role(p.clone(), None));
            let nodes = role
                .permissions
                .iter()
                .filter(|g| g.live(now))
                .cloned()
                .map(Entry::Grant);
            parents.chain(nodes).collect()
        }),
    })
    .unwrap_or_default()
}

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
        .and_then(|id| host.item_key(&id))?;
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

/// The stacks of a page, the page shown (the asked one, kept inside the list) and what each slot
/// stands for.
fn items(
    host: &dyn ServerHost,
    subject: &Subject,
    page: usize,
) -> (Vec<Option<ItemStack>>, usize, usize, Vec<Shown>) {
    let all = entries(subject);
    let pages = all.len().div_ceil(PER_PAGE).max(1);
    let page = page.min(pages - 1);
    let now = resolve::now();
    let m = |key: &str, args: &[(&str, &str)]| command::message(key, args);
    let back = footer(all.len(), pages);
    let mut out: Vec<Option<ItemStack>> = vec![None; back + 9];
    if all.is_empty() {
        out[4] = stack(host, "minecraft:paper", &m("menu-empty", &[]), &[]);
    }
    let mut shown = Vec::new();
    for (slot, entry) in all.iter().skip(page * PER_PAGE).take(PER_PAGE).enumerate() {
        shown.push(match entry {
            Entry::Role(role, _) => Shown::Role(role.clone()),
            Entry::Grant(g) => Shown::Node(g.node.clone()),
        });
        let expiry = |t: &Option<u64>| {
            t.map(|t| {
                m(
                    "menu-expires",
                    &[("duration", &resolve::format_duration(t.saturating_sub(now)))],
                )
            })
        };
        out[slot] = match entry {
            Entry::Role(role, expires) => {
                let mut lore: Vec<String> = expiry(expires).into_iter().collect();
                match subject {
                    Subject::User(..) => lore.push(m("menu-remove", &[])),
                    Subject::Role(_) => lore.push(m("menu-inherited", &[])),
                }
                stack(
                    host,
                    "minecraft:name_tag",
                    &m("menu-role", &[("role", role)]),
                    &lore,
                )
            }
            Entry::Grant(g) => {
                let (item, key) = if g.value {
                    ("minecraft:lime_concrete", "menu-granted")
                } else {
                    ("minecraft:red_concrete", "menu-negated")
                };
                let mut lore: Vec<String> = expiry(&g.expires).into_iter().collect();
                lore.push(m("menu-toggle", &[]));
                lore.push(m("menu-remove", &[]));
                stack(host, item, &m(key, &[("node", &g.node)]), &lore)
            }
        };
    }
    out[back] = stack(host, "minecraft:arrow", &m("menu-close", &[]), &[]);
    for (slot, key) in [(PREVIOUS, "menu-previous"), (NEXT, "menu-next")] {
        if let Some(target) = destination(slot, page, pages) {
            let name = m(key, &[("page", &(target + 1).to_string())]);
            out[slot as usize] = stack(host, "minecraft:spectral_arrow", &name, &[]);
        }
    }
    (out, page, pages, shown)
}

fn title(subject: &Subject) -> String {
    match subject {
        Subject::User(_, name) => command::message("menu-user-title", &[("player", name)]),
        Subject::Role(role) => command::message("menu-role-title", &[("role", role)]),
    }
}

/// Opens the menu of `subject` for the player who ran the command.
pub fn open(host: &mut dyn ServerHost, source: &CommandSource, subject: Subject, page: usize) {
    let CommandSource::Player { player, .. } = source else {
        let _ = host
            .commands()
            .feedback(text::line(&command::message("needs-player", &[])));
        return;
    };
    let uuid = player.uuid();
    let (items, page, pages, shown) = items(host, &subject, page);
    let window = host
        .open_menu(
            uuid,
            (items.len() / 9) as u8,
            mod_api::Text::literal(text::plain(&title(&subject))),
            items,
            MenuReplace::InPlace,
        )
        .ok()
        .flatten();
    if let Some(window) = window {
        store::with(|s| {
            s.menus.insert(
                uuid,
                MenuView {
                    window,
                    subject,
                    page,
                    pages,
                    shown,
                },
            )
        });
    }
}

/// Shows the menu's page again after a change, in place.
fn redraw(host: &mut dyn ServerHost, source: &CommandSource, uuid: u128, view: MenuView) {
    let (items, page, pages, shown) = items(host, &view.subject, view.page);
    if items.len() != footer(view.shown.len(), view.pages) + 9 {
        return open(host, source, view.subject, page);
    }
    if host.menu_set_items(uuid, view.window, items).is_ok() {
        store::with(|s| {
            s.menus.insert(
                uuid,
                MenuView {
                    page,
                    pages,
                    shown,
                    ..view
                },
            )
        });
    }
}

/// A click in one of these menus. `mode` 1 is a shift-click.
pub fn clicked(host: &mut dyn ServerHost, uuid: u128, window: i32, slot: i32, mode: i32) {
    let Some(view) =
        store::with(|s| s.menus.get(&uuid).filter(|m| m.window == window).cloned()).flatten()
    else {
        return;
    };
    if slot == footer(view.shown.len(), view.pages) as i32 {
        host.close_menu(uuid);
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
    if let Some(page) = destination(slot, view.page, view.pages) {
        if command::allowed(host, &source, VIEW) {
            // A fresh window rejects queued clicks on the page we just left.
            open(host, &source, view.subject, page);
        } else {
            host.close_menu(uuid);
        }
        return;
    }
    let Ok(index) = usize::try_from(slot) else {
        return;
    };
    if index >= PER_PAGE {
        return;
    }
    // The click is on what the slot showed when it was drawn, found again by its name in the
    // list as it is now: an entry that is gone, or moved, never lands the click on another.
    let Some(shown) = view.shown.get(index) else {
        return;
    };
    let Some(entry) = entries(&view.subject)
        .into_iter()
        .find(|e| match (e, shown) {
            (Entry::Role(role, _), Shown::Role(name)) => role == name,
            (Entry::Grant(g), Shown::Node(name)) => &g.node == name,
            _ => false,
        })
    else {
        redraw(host, &source, uuid, view);
        return;
    };
    let shift = mode == 1;
    command::answer_player(Some(uuid), || {
        if !command::allowed(host, &source, EDIT) {
            let _ = player.tell(host, text::line(&command::message("no-permission", &[])));
            return;
        }
        // A click that turns a negated node into a grant gives it on: only what the player holds.
        if let Entry::Grant(g) = &entry
            && !shift
            && !g.value
            && !command::grant_allowed(host, &source, &g.node, true)
        {
            return;
        }
        match (&view.subject, entry) {
            (Subject::User(target, name), Entry::Role(role, _)) if shift => {
                command::change_user(host, &source, *target, name, |c, u, a, _| {
                    edit::remove_role(c, u, a, &role)
                });
            }
            (Subject::User(target, name), Entry::Grant(g)) => {
                command::change_user(host, &source, *target, name, |_, u, _, _| {
                    let target = u.name.clone();
                    flip(
                        Holder {
                            grants: &mut u.permissions,
                            meta: &mut u.meta,
                            prefix: &mut u.prefix,
                            suffix: &mut u.suffix,
                        },
                        &target,
                        &g,
                        shift,
                    )
                });
            }
            (Subject::Role(role), Entry::Grant(g)) => {
                command::change_config(host, &source, |c, a, _| {
                    edit::guard_role(c, a, role)?;
                    let r = c.roles.get_mut(role).expect("guarded");
                    flip(
                        Holder {
                            grants: &mut r.permissions,
                            meta: &mut r.meta,
                            prefix: &mut r.prefix,
                            suffix: &mut r.suffix,
                        },
                        role,
                        &g,
                        shift,
                    )
                });
            }
            _ => {}
        }
    });
    redraw(host, &source, uuid, view);
}

/// A click on a node: grant or negate it (keeping its expiry), or remove it.
fn flip(h: Holder<'_>, target: &str, g: &Grant, remove: bool) -> edit::Edit {
    if remove {
        return edit::unset_node(h.grants, target, &g.node);
    }
    let Some(entry) = h.grants.iter_mut().find(|x| x.node == g.node) else {
        return Err(said("not-set", &[("target", target), ("node", &g.node)]));
    };
    entry.value = !entry.value;
    let value = entry.value.to_string();
    Ok(said(
        "set",
        &[
            ("target", target),
            ("node", &g.node),
            ("value", &value),
            ("until", ""),
        ],
    ))
}

pub fn closed(uuid: u128, window: i32) {
    store::with(|s| {
        if s.menus.get(&uuid).is_some_and(|m| m.window == window) {
            s.menus.remove(&uuid);
        }
    });
}
