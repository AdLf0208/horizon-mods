//! What the commands (and the kit and menus) do: vanish, freeze, reports, last positions, the
//! staff log, staff chat, social spy and purge.

use mod_api::text::TextClick;
use mod_api::{ServerHost, Text};

use crate::freeze::Frozen;
use crate::lastpos;
use crate::reports::{Entry, PAGE};
use crate::state::{self, Actor, message, notify, plain, record, tell};
use crate::{observer, perm, store};

/// Hides a vanished player from those without `staff-tools.vanish.see`, or shows them.
pub fn apply_vanish(host: &mut dyn ServerHost, uuid: u128, vanished: bool) {
    let Some(player) = host.player(uuid) else {
        return;
    };
    let node = perm::node(perm::VANISH_SEE);
    player.hide_node(host, vanished.then_some(&node));
    // A vanished player doesn't hold the night up.
    player.set_sleep_ignored(host, vanished);
    if vanished {
        let entity = player.entity();
        // Extinguish active burning and refill air silently on vanish or rejoin.
        entity.clear_fire(host);
        if let Some(max) = entity.max_air_supply(host) {
            entity.set_air_supply(host, max);
        }
    } else {
        let _ = player.action_bar(host, Text::literal(""));
    }
}

pub fn save_vanish(uuid: u128, name: &str, original: Option<observer::Original>) -> bool {
    let result = state::with(|s| match &mut s.vanish {
        Ok(v) => v.set(uuid, name, original),
        Err(e) => Err(e.clone()),
    });
    match result {
        Some(Ok(())) => true,
        Some(Err(e)) => {
            eprintln!("[staff-tools] vanish: {e}");
            false
        }
        None => false,
    }
}

/// Keep the profile hidden until both the safe return and the file write succeed.
pub fn set_vanish(
    host: &mut dyn ServerHost,
    actor: &Actor,
    uuid: u128,
    name: &str,
    vanished: bool,
) -> bool {
    if state::with(|s| s.vanished(uuid)) == Some(vanished) {
        return false;
    }
    let original = if vanished {
        let Some(original) = observer::before_vanish(host, uuid) else {
            actor.answer(host, "observer-failed", &[]);
            return false;
        };
        observer::note_mode(host, uuid);
        Some(original)
    } else {
        if let Err(key) = observer::restore(host, uuid) {
            actor.answer(host, key, &[]);
            return false;
        }
        None
    };
    if !save_vanish(uuid, name, original) {
        if !vanished && let Some(player) = host.player(uuid) {
            observer::maintain(host, player);
        }
        actor.answer(host, "vanish-broken", &[]);
        return false;
    }
    state::with(|s| s.reset_observer(uuid));
    apply_vanish(host, uuid, vanished);
    if vanished && let Some(player) = host.player(uuid) {
        observer::maintain(host, player);
        observer::show_hint(host, player);
    }
    announce_vanish(host, actor, uuid, name, vanished);
    true
}

fn announce_vanish(
    host: &mut dyn ServerHost,
    actor: &Actor,
    uuid: u128,
    name: &str,
    vanished: bool,
) {
    let (own, staff, action) = if vanished {
        ("vanish-on", "vanish-staff-on", "vanish")
    } else {
        ("vanish-off", "vanish-staff-off", "unvanish")
    };
    tell(host, uuid, message(own, &[]));
    notify(host, perm::VANISH, Some(uuid), staff, &[("player", name)]);
    let _ = record(actor, action, None, "");
}

pub fn vanish_command(host: &mut dyn ServerHost, actor: &Actor, list: bool) {
    if list {
        let names = state::with(|s| s.vanish.as_ref().map(|v| v.names().join(", ")).ok()).flatten();
        return match names {
            Some(names) if names.is_empty() => actor.answer(host, "vanish-none", &[]),
            Some(names) => actor.answer(host, "vanish-list", &[("players", &names)]),
            None => actor.answer(host, "vanish-broken", &[]),
        };
    }
    let Some(uuid) = actor.uuid else {
        return actor.answer(host, "needs-player", &[]);
    };
    let vanished = state::with(|s| s.vanished(uuid)).unwrap_or(false);
    if vanished && observer::must_land(host, uuid) {
        return actor.answer(host, "land-first", &[]);
    }
    set_vanish(host, actor, uuid, &actor.name, !vanished);
}

/// A player who is vanished or in staff mode without the node for it any more (a staff member
/// who lost their role, a vanish imported from the SMP) is shown again and leaves staff mode:
/// nobody else could take it off them.
pub fn drop_lost_powers(host: &mut dyn ServerHost, uuid: u128) {
    let Some((vanished, in_mode)) = state::with(|s| (s.vanished(uuid), s.in_mode.contains(&uuid)))
    else {
        return;
    };
    if vanished || in_mode {
        observer::note_mode(host, uuid);
    }
    if in_mode && perm::denied(host, uuid, perm::MODE) {
        let actor = Actor::player(host, uuid);
        println!(
            "[staff-tools] {} lost {}: staff mode ends",
            actor.name,
            perm::MODE
        );
        observer::lower(host, uuid);
        crate::modes::leave(host, &actor, uuid, true, true);
    }
    let vanished = vanished && state::with(|s| s.vanished(uuid)) == Some(true);
    if vanished && perm::denied(host, uuid, perm::VANISH) {
        let actor = Actor::player(host, uuid);
        println!(
            "[staff-tools] {} lost {}: shown again",
            actor.name,
            perm::VANISH
        );
        state::with(|s| {
            s.reset_observer(uuid);
            if let Ok(vanish) = &mut s.vanish {
                vanish.revoke(uuid);
            }
        });
        apply_vanish(host, uuid, false);
        announce_vanish(host, &actor, uuid, &actor.name, false);
    } else if vanished {
        return;
    }
    // A return still saved is settled at once: a revoked vanish, or one owed by an older version.
    observer::lower(host, uuid);
    if observer::saved(uuid).is_some() {
        let in_mode = state::with(|s| s.in_mode.contains(&uuid)) == Some(true);
        if observer::end(host, uuid, None, true, true).is_ok() && in_mode {
            crate::modes::set_flight(host, uuid, true);
        }
        state::with(|s| {
            if !in_mode && let Ok(vanish) = &mut s.vanish {
                vanish.finish_return(uuid);
            }
        });
    }
}

/// What a frozen or staff-mode player loses at once: any open menu, and their ride.
pub fn hold(host: &mut dyn ServerHost, uuid: u128) {
    let Some(player) = host.player(uuid) else {
        return;
    };
    host.close_menu(uuid);
    if let Some(menu) = player.container_menu(host) {
        menu.close_container(host);
    }
    if player.entity().vehicle(host).is_some() {
        player.entity().stop_riding(host);
    }
    anchor(host, uuid);
}

/// Notes where a frozen player is held now (see `State::anchors`).
pub fn anchor(host: &mut dyn ServerHost, uuid: u128) {
    let Some(player) = host.player(uuid) else {
        return;
    };
    let at = player.entity().position(host);
    let dimension = player.dimension(host).map(|d| d.to_string());
    state::with(|s| {
        if let (true, Some(at), Some(dimension)) = (s.frozen(uuid), at, dimension) {
            s.anchors.insert(uuid, (dimension, at));
        }
    });
}

/// Puts frozen players a teleport moved back where they are held.
pub fn pull_back(host: &mut dyn ServerHost) {
    let due = state::with(|s| {
        let mut due = std::mem::take(&mut s.pull_back);
        due.sort_unstable();
        due.dedup();
        due.into_iter()
            .filter(|u| s.frozen(*u))
            .filter_map(|u| Some((u, s.anchors.get(&u)?.clone())))
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    for (uuid, (dimension, [x, y, z])) in due {
        let line = format!(
            "execute in {dimension} run tp {} {x} {y} {z}",
            store::uuid_string(uuid)
        );
        if !host.commands().run_command(&line) {
            eprintln!("[staff-tools] a frozen player couldn't be put back: {line}");
        }
    }
}

/// `/freeze list`: who is frozen, by the name they were frozen under.
pub fn freeze_list(host: &mut dyn ServerHost, actor: &Actor) {
    let names = state::with(|s| {
        s.freeze
            .as_ref()
            .map(|f| {
                f.all()
                    .iter()
                    .map(|(_, e)| e.name.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .ok()
    })
    .flatten();
    match names {
        Some(names) if names.is_empty() => actor.answer(host, "freeze-none", &[]),
        Some(names) => actor.answer(host, "freeze-list", &[("players", &names)]),
        None => actor.answer(host, "freeze-broken", &[]),
    }
}

pub fn set_frozen(host: &mut dyn ServerHost, actor: &Actor, uuid: u128, name: &str, freeze: bool) {
    if actor.uuid == Some(uuid) {
        return actor.answer(host, "not-self", &[]);
    }
    if !actor.may_act_on(host, uuid) {
        return actor.answer(host, "rank", &[("player", name)]);
    }
    let entry = Frozen {
        name: name.to_owned(),
        by_name: actor.name.clone(),
        at: store::now_ms(),
    };
    let changed = state::with(|s| match &mut s.freeze {
        Ok(f) if freeze => Ok(f.freeze(uuid, entry)),
        Ok(f) => Ok(f.unfreeze(uuid)),
        Err(e) => Err(e.clone()),
    });
    let changed = match changed {
        Some(Ok(Ok(changed))) => changed,
        Some(Ok(Err(e))) => return actor.answer(host, "freeze-failed", &[("error", &e)]),
        Some(Err(_)) | None => return actor.answer(host, "freeze-broken", &[]),
    };
    let player = [("player", name)];
    if !changed {
        let key = if freeze {
            "freeze-already"
        } else {
            "freeze-not"
        };
        return actor.answer(host, key, &player);
    }
    if freeze {
        hold(host, uuid);
        tell(host, uuid, message("frozen-you", &[]));
        actor.answer(host, "freeze-done", &player);
    } else {
        tell(host, uuid, message("unfrozen-you", &[]));
        actor.answer(host, "unfreeze-done", &player);
    }
    let (key, action) = if freeze {
        ("freeze-staff", "freeze")
    } else {
        ("unfreeze-staff", "unfreeze")
    };
    let args = [("staff", actor.name.as_str()), ("player", name)];
    notify(host, perm::FREEZE, actor.uuid, key, &args);
    let _ = record(actor, action, Some((uuid, name)), "");
}

/// `minecraft:overworld 12 64 -30`, empty for a player who isn't on.
fn place(host: &dyn ServerHost, uuid: u128) -> String {
    let at = host.player(uuid).and_then(|p| {
        let [x, y, z] = p.entity().position(host)?.map(|v| v.floor() as i64);
        Some(format!("{} {x} {y} {z}", p.dimension(host)?))
    });
    at.unwrap_or_default()
}

fn report_line(entry: &Entry) -> String {
    let at = if entry.at().is_empty() {
        String::new()
    } else {
        format!(" ({})", entry.at())
    };
    plain(
        "report-line",
        &[
            ("by", &entry.by_name),
            ("player", &entry.player_name),
            ("reason", &entry.reason),
            ("at", &at),
        ],
    )
}

pub fn report(host: &mut dyn ServerHost, actor: &Actor, target: u128, name: &str, reason: &str) {
    let Some(me) = actor.uuid else {
        return actor.answer(host, "needs-player", &[]);
    };
    let entry = Entry {
        time: store::now_ms(),
        by: store::uuid_string(me),
        by_name: actor.name.clone(),
        player: store::uuid_string(target),
        player_name: name.to_owned(),
        by_at: place(host, me),
        player_at: place(host, target),
        reason: String::new(),
    };
    let taken = state::with(|s| s.reports.add(&s.config.reports, me, target, entry, reason));
    let entry = match taken {
        Some(Ok(entry)) => entry,
        Some(Err(refused)) => {
            return actor.answer(host, refused.key, &[("time", &refused.wait)]);
        }
        None => return,
    };
    println!("[staff-tools] report: {}", report_line(&entry));
    actor.answer(host, "report-sent", &[("player", name)]);
    let mut staff = perm::holders(host, perm::REPORTS);
    staff.retain(|&u| u != me);
    if staff.is_empty() {
        actor.answer(host, "report-no-staff", &[]);
    }
    let alert = message("report-alert", &[("line", &report_line(&entry))]);
    for uuid in staff {
        tell(host, uuid, alert.clone());
    }
}

pub fn report_row(host: &mut dyn ServerHost, actor: &Actor, entry: &Entry) {
    actor.answer(
        host,
        "reports-row",
        &[
            ("time", &store::utc_minute(entry.time)),
            ("line", &report_line(entry)),
        ],
    );
}

pub fn reports(host: &mut dyn ServerHost, actor: &Actor, page: usize) {
    let Some((page, pages, rows)) = state::with(|s| s.reports.page(page, PAGE)) else {
        return;
    };
    if rows.is_empty() {
        return actor.answer(host, "reports-none", &[]);
    }
    actor.answer(
        host,
        "reports-header",
        &[("page", &page.to_string()), ("pages", &pages.to_string())],
    );
    for entry in rows {
        report_row(host, actor, &entry);
    }
}

fn clickable(key: &str, args: &[(&str, &str)], command: String) -> Text {
    let mut line = message(key, args);
    line.style.click = Some(TextClick::RunCommand(command));
    line
}

pub fn last_position(host: &mut dyn ServerHost, actor: &Actor, target: u128, name: &str) {
    // Where a vanished staff member stands is theirs to hide from anyone not above them.
    if state::with(|s| s.vanished(target)) == Some(true)
        && actor.uuid != Some(target)
        && !actor.may_act_on(host, target)
    {
        return actor.answer(host, "rank", &[("player", name)]);
    }
    if let Some(player) = host.player(target)
        && let (Some([x, y, z]), Some(dimension)) =
            (player.entity().position(host), player.dimension(host))
    {
        let dimension = dimension.to_string();
        let line = clickable(
            "lastpos-online",
            &[
                ("player", name),
                ("where", &lastpos::where_text(&dimension, x, y, z)),
            ],
            lastpos::teleport_command(&dimension, x, y, z),
        );
        actor.say(host, line);
    }
    let stored = state::with(|s| s.last.as_ref().map(|l| l.get(target).cloned()).ok());
    match stored.flatten() {
        None => actor.answer(host, "lastpos-broken", &[]),
        Some(None) => actor.answer(host, "lastpos-none", &[("player", name)]),
        Some(Some(p)) => {
            let line = clickable(
                "lastpos-left",
                &[
                    ("player", name),
                    ("time", &store::utc_minute(p.at)),
                    ("ago", &lastpos::ago(store::now_ms() - p.at)),
                    ("where", &lastpos::where_text(&p.dimension, p.x, p.y, p.z)),
                ],
                lastpos::teleport_command(&p.dimension, p.x, p.y, p.z),
            );
            actor.say(host, line);
        }
    }
    let _ = record(actor, "lastpos", Some((target, name)), "");
}

pub fn staff_log(host: &mut dyn ServerHost, actor: &Actor, player: Option<u128>, page: usize) {
    let Some(page) = state::with(|s| s.log.page(player, page)) else {
        return;
    };
    if page.rows.is_empty() {
        return actor.answer(host, "log-none", &[]);
    }
    actor.answer(
        host,
        "log-header",
        &[
            ("page", &page.page.to_string()),
            ("pages", &page.pages.to_string()),
        ],
    );
    for e in page.rows {
        actor.answer(
            host,
            "log-row",
            &[
                ("time", &store::utc_minute(e.time)),
                ("staff", &e.by_name),
                ("action", &e.action),
                ("target", &e.target_name),
                ("detail", &e.detail),
            ],
        );
    }
}

/// A staff chat line, to everyone who holds `staff-tools.chat` and the server log.
pub fn staff_chat(host: &mut dyn ServerHost, from: &str, text: &str) {
    notify(
        host,
        perm::CHAT,
        None,
        "chat-format",
        &[("player", from), ("message", text)],
    );
}

pub fn toggle_chat(host: &mut dyn ServerHost, actor: &Actor) {
    let Some(uuid) = actor.uuid else {
        return actor.answer(host, "needs-player", &[]);
    };
    let on = state::with(|s| {
        let key = store::uuid_string(uuid);
        let on = !s.toggles.staffchat.remove(&key);
        if on {
            s.toggles.staffchat.insert(key);
        }
        s.save_toggles();
        on
    });
    let key = if on == Some(true) {
        "chat-on"
    } else {
        "chat-off"
    };
    actor.answer(host, key, &[]);
}

pub fn toggle_spy(host: &mut dyn ServerHost, actor: &Actor) {
    let Some(uuid) = actor.uuid else {
        return actor.answer(host, "needs-player", &[]);
    };
    let on = state::with(|s| {
        let key = store::uuid_string(uuid);
        let on = !s.toggles.socialspy.remove(&key);
        if on {
            s.toggles.socialspy.insert(key);
        }
        s.save_toggles();
        on
    })
    .unwrap_or(false);
    let (key, action) = if on {
        ("spy-on", "socialspy-on")
    } else {
        ("spy-off", "socialspy-off")
    };
    actor.answer(host, key, &[]);
    let _ = record(actor, action, None, "");
}

/// The recipient and text of a private message command (`/msg`, `/tell`, `/w`).
pub fn private_message(command: &str) -> Option<(&str, &str)> {
    let (root, rest) = command.split_once(' ')?;
    let root = root.strip_prefix("minecraft:").unwrap_or(root);
    if !matches!(root, "msg" | "tell" | "w") {
        return None;
    }
    let (to, text) = rest.trim_start().split_once(' ')?;
    Some((to, text.trim_start()))
}

/// The longest proximity message, in characters: the SMP cuts `/pc` there.
const PROXIMITY_MAX: usize = 256;

/// The text of the SMP's proximity chat command (`/pc <message>`), cut as the SMP cuts it.
pub fn proximity_message(command: &str) -> Option<String> {
    let (root, text) = command.split_once(' ')?;
    let text = text.trim();
    (root == "pc" && !text.is_empty()).then(|| text.chars().take(PROXIMITY_MAX).collect())
}

/// Whether the server runs `purge` under this root: a mod's own command, with such a usage.
fn has_purge(host: &mut dyn ServerHost, root: &str) -> bool {
    host.commands().command_info(root).is_some_and(|info| {
        !info.vanilla
            && info.usages.iter().any(|usage| {
                let mut words = usage.split_whitespace();
                words.next() == Some(root) && words.next() == Some("purge")
            })
    })
}

/// `/staff purge <player>`: this mod's logs about them, then each installed mod's purge.
pub fn purge(host: &mut dyn ServerHost, actor: &Actor, target: u128, name: &str) {
    if actor.uuid != Some(target) && !actor.may_act_on(host, target) {
        return actor.answer(host, "rank", &[("player", name)]);
    }
    let outcome = state::with(|s| {
        let own_actions = actor.uuid != Some(target);
        let mut removed = 0usize;
        let mut errors = Vec::new();
        let mut run = |res: Result<usize, String>| match res {
            Ok(n) => removed += n,
            Err(e) => errors.push(e),
        };
        run(s.log.purge(target, own_actions));
        run(s.reports.purge(target));
        run(s.whispers.purge(target, name));
        if let Ok(last) = &mut s.last {
            run(last.purge(target));
        }
        run(s.deaths.purge(target));
        let mut cancelled = Vec::new();
        let mut i = 0;
        while i < s.invrestore_pending.len() {
            if s.invrestore_pending[i].target == target {
                cancelled.push(s.invrestore_pending.remove(i));
            } else {
                i += 1;
            }
        }
        (
            if errors.is_empty() {
                Ok(removed)
            } else {
                Err(errors.join("; "))
            },
            cancelled,
        )
    });
    match outcome {
        Some((result, cancelled)) => {
            crate::invrestore::notify_purged(host, cancelled);
            match result {
                Ok(count) => {
                    let args = [("count", &*count.to_string()), ("player", name)];
                    actor.answer(host, "purge-own", &args);
                }
                Err(e) => actor.answer(host, "purge-failed", &[("error", &e)]),
            }
        }
        None => return,
    }
    // After the purge, so who purged whom stays on record.
    let _ = record(actor, "purge", Some((target, name)), "");
    let commands = state::with(|s| s.config.purge.commands.clone()).unwrap_or_default();
    for command in commands {
        let line = command.replace("{player}", name);
        let root = line.split_whitespace().next().unwrap_or_default();
        if !has_purge(host, root) {
            continue;
        }
        let result = host.commands().run_command_with_output(&line);
        let key = if result.success {
            "purge-ran"
        } else {
            "purge-error"
        };
        let output = result.feedback.join(" ");
        actor.answer(host, key, &[("command", &line), ("output", &output)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_messages_are_msg_tell_and_w() {
        assert_eq!(
            private_message("msg Bob  hi there"),
            Some(("Bob", "hi there"))
        );
        assert_eq!(private_message("w Bob x"), Some(("Bob", "x")));
        assert_eq!(
            private_message("minecraft:msg Bob hi"),
            Some(("Bob", "hi")),
            "the namespaced command is a message too"
        );
        assert_eq!(private_message("tell Bob"), None);
        assert_eq!(private_message("me waves at Bob"), None);
    }

    #[test]
    fn proximity_messages_are_pc_with_a_text() {
        assert_eq!(proximity_message("pc  hello "), Some("hello".into()));
        assert_eq!(proximity_message("pc"), None);
        assert_eq!(proximity_message("pc   "), None);
        assert_eq!(proximity_message("pcx hello"), None);
        assert_eq!(
            proximity_message(&format!("pc {}", "a".repeat(300))),
            Some("a".repeat(256))
        );
    }
}
