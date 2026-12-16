//! Staff Tools, a native server mod for dedicated servers: vanish, invsee and endersee, reports,
//! last positions (ported from the SMP), freeze, staff chat, social spy, staff mode, one
//! `staff.log` and `/staff purge`.
//!
//! The hooks below hand the game's moments to the features: `command.rs` the commands,
//! `actions.rs` what they do, `invsee*.rs` the inventory menus, `modes.rs` and `staffmode.rs`
//! staff mode, `freeze.rs` the freeze's rules. A frozen player and a staff member in staff mode
//! can't touch the world: those hooks are the block "hands off" below.

// A method that only calls itself aborts the whole server (a stack overflow is no panic).
#![deny(unconditional_recursion)]

mod actions;
mod command;
mod config;
mod deaths;
mod freeze;
mod invrestore;
mod invsee;
mod invsee_glue;
mod lastpos;
mod log;
mod menu;
mod messages;
mod migrate;
mod modes;
mod nbt_codec;
mod perm;
mod reports;
mod staffmode;
mod state;
mod store;
mod text;
mod vanish;

use mod_api::{
    Flow, Hand, Hooks, HostSide, InteractionResult, LevelSide, ServerHost, ServerTickPhase,
    TriState,
};

use crate::lastpos::LastPosition;
use crate::state::{Actor, Queued, State, message, tell};

#[derive(Default)]
struct Mod;

const PLAYER: &str = "minecraft:player";

fn cancel(canceled: bool) -> Flow {
    if canceled {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

/// Frozen, or in staff mode: their hands are off the world.
fn held(uuid: u128) -> bool {
    state::with(|s| s.frozen(uuid) || s.in_mode.contains(&uuid)) == Some(true)
}

fn acting(host: &dyn ServerHost) -> Option<u128> {
    host.players().acting_player().map(|p| p.uuid())
}

fn acting_held(host: &dyn ServerHost) -> Flow {
    cancel(acting(host).is_some_and(held))
}

fn read_config(host: &dyn ServerHost, name: &str) -> Option<String> {
    let path = mod_api::ConfigPath::new(&format!("staff_tools/{name}")).ok()?;
    let bytes = host.config_files().read(&path).ok()?;
    String::from_utf8(bytes)
        .map_err(|e| eprintln!("[staff-tools] config/staff_tools/{name}: {e}"))
        .ok()
}

fn load(host: &dyn ServerHost) -> State {
    fn parsed<T: Default>(name: &str, result: Result<T, String>) -> T {
        result.unwrap_or_else(|e| {
            eprintln!("[staff-tools] config/staff_tools/{name}: {e}; using the defaults");
            T::default()
        })
    }
    let config = read_config(host, "staff_tools.toml").map_or_else(Default::default, |text| {
        parsed(
            "staff_tools.toml",
            toml::from_str(&text).map_err(|e| e.to_string()),
        )
    });
    let messages = read_config(host, "messages.toml").map_or_else(Default::default, |text| {
        parsed("messages.toml", messages::Messages::parse(&text))
    });
    let dir = host
        .instance_dir()
        .join("horizon-mod-data")
        .join("staff_tools");
    State::open(&dir, host.world_dir().as_deref(), config, messages)
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        perm::declare(event.nodes);
    }

    fn register_node_commands(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        command::usages(event.commands);
    }

    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> Flow {
        cancel(command::run(host, event.source, event.command))
    }

    /// The mod runs on dedicated servers only.
    fn server_started(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerStartedEvent) {
        state::set(event.dedicated.then(|| load(host)));
    }

    fn world_lifecycle(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::WorldLifecycleEvent<'_>,
    ) {
        if matches!(
            event.phase,
            mod_api::WorldPhase::WorldCloseFinal | mod_api::WorldPhase::WorldCloseFailed
        ) {
            state::set(None);
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        let Some((second, lines, back, restores)) = state::with(|s| {
            s.ticks += 1;
            (
                s.ticks % 20 == 0,
                std::mem::take(&mut s.outbox),
                std::mem::take(&mut s.restock_due),
                s.restores.iter().copied().collect::<Vec<_>>(),
            )
        }) else {
            return;
        };
        for q in lines {
            let theirs = q
                .skip
                .is_some_and(|name| name.eq_ignore_ascii_case(&state::name_of(host, q.to)));
            if !theirs && q.node.is_none_or(|node| perm::has(host, q.to, node)) {
                tell(host, q.to, q.line);
            }
        }
        for uuid in back {
            if state::with(|s| s.in_mode.contains(&uuid)) == Some(true) {
                modes::restock(host, uuid);
            }
        }
        command::open_menus(host);
        actions::pull_back(host);
        invsee_glue::tick(host, second);
        if !second {
            return;
        }
        invrestore::expire_pending(host);
        for uuid in restores {
            modes::restore(host, uuid);
        }
        // The reminders on the action bar, which fades after three seconds.
        let online: Vec<u128> = host
            .players()
            .server_players()
            .iter()
            .map(|p| p.uuid())
            .collect();
        for uuid in online {
            actions::drop_lost_powers(host, uuid);
            let key = state::with(|s| {
                if s.frozen(uuid) {
                    Some("frozen-bar")
                } else {
                    s.vanished(uuid).then_some("vanish-subtitle")
                }
            })
            .flatten();
            if let (Some(key), Some(player)) = (key, host.player(uuid)) {
                let _ = player.action_bar(host, message(key, &[]));
            }
        }
    }

    fn player_logged_in(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        let (uuid, name) = (event.player, event.name);
        let Some(player) = host.player(uuid) else {
            return;
        };
        let entity = player.entity().id() as i32;
        let Some((vanished, frozen)) = state::with(|s| {
            s.entities.insert(entity, uuid);
            (s.vanished(uuid), s.frozen(uuid))
        }) else {
            return;
        };
        if vanished {
            actions::apply_vanish(host, uuid, true);
        }
        actions::drop_lost_powers(host, uuid);
        modes::restore(host, uuid);
        if frozen {
            actions::hold(host, uuid);
            tell(host, uuid, message("frozen-you", &[]));
            state::notify(
                host,
                perm::FREEZE,
                Some(uuid),
                "frozen-joined",
                &[("player", name)],
            );
        }
        let day = state::with(|s| s.reports.last_day(store::now_ms())).unwrap_or(0);
        if day > 0 && perm::has(host, uuid, perm::REPORTS) {
            let line = message("reports-day", &[("count", &day.to_string())]);
            tell(host, uuid, line);
        }
    }

    /// Before they are gone: where they stood, and staff mode ends so their own inventory is
    /// the one saved.
    fn player_leaving(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLeavingEvent<'_>,
    ) {
        let (uuid, name) = (event.player, event.name);
        invsee_glue::left(host, uuid);
        if state::with(|s| s.in_mode.contains(&uuid)) == Some(true) {
            let actor = Actor::player(host, uuid);
            modes::leave(host, &actor, uuid, false);
        }
        let position = host.player(uuid).and_then(|p| {
            let [x, y, z] = p.entity().position(host)?;
            Some(LastPosition {
                name: name.to_owned(),
                dimension: p.dimension(host)?.to_string(),
                x,
                y,
                z,
                at: store::now_ms(),
            })
        });
        let frozen = state::with(|s| {
            if let (Ok(last), Some(position)) = (&mut s.last, position)
                && let Err(e) = last.left(uuid, position)
            {
                eprintln!("[staff-tools] {e}");
            }
            s.frozen(uuid)
        });
        if frozen == Some(true) {
            let args = [("player", name)];
            state::notify(host, perm::FREEZE, Some(uuid), "frozen-left", &args);
        }
    }

    fn player_logged_out(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedOutEvent<'_>,
    ) {
        let uuid = event.player;
        state::with(|s| {
            s.entities.retain(|_, u| *u != uuid);
            s.in_mode.remove(&uuid);
            s.restores.remove(&uuid);
            s.kit_used.remove(&uuid);
            s.report_menus.remove(&uuid);
            s.anchors.remove(&uuid);
        });
    }

    fn level_tick_post(&self, host: HostSide, _event: &mut mod_api::LevelTickPostEvent) {
        if let HostSide::Server(host) = host {
            invrestore::tick_region(host);
        }
    }

    fn player_died(&self, host: &mut dyn ServerHost, event: &mut mod_api::PlayerDiedEvent<'_>) {
        invrestore::capture_death(host, event.player, event.cause);
    }

    fn player_respawned(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerRespawnedEvent<'_>,
    ) {
        let uuid = event.player;
        if state::with(|s| s.in_mode.contains(&uuid)) == Some(true) {
            modes::restock(host, uuid);
            modes::set_flight(host, uuid, true);
        }
        // A frozen player who died is held where they respawned.
        actions::anchor(host, uuid);
        if let Some(player) = host.player(uuid) {
            let entity = player.entity().id() as i32;
            state::with(|s| {
                s.entities.retain(|_, u| *u != uuid);
                s.entities.insert(entity, uuid);
            });
        }
    }

    /// A frozen player's commands, and social spy. Early, so no mod acts on a command a freeze
    /// refuses; social spy therefore shows what was typed, even if a later mod refuses it.
    #[listener(priority = 1000)]
    fn player_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerCommandEvent<'_>,
    ) -> Flow {
        let (uuid, name, line) = (event.player, event.name, event.command);
        // A private message to a vanished player is answered as if nobody had that name.
        let anyone_vanished =
            state::with(|s| s.vanish.as_ref().is_ok_and(|v| !v.is_empty())) == Some(true);
        if anyone_vanished
            && let Some((to, _)) = actions::private_message(line)
            && let Some(target) = host.players().player_by_name(to).map(|p| p.uuid())
            && target != uuid
            && state::with(|s| s.vanished(target)) == Some(true)
            && !perm::has(host, uuid, perm::VANISH_SEE)
        {
            let none = mod_api::Text::translate("argument.entity.notfound.player", Vec::new());
            event.replies.push(none);
            return Flow::Cancel;
        }
        let refused = state::with(|s| {
            if s.frozen(uuid) && !freeze::command_allowed(line, &s.config.freeze.allowed_commands) {
                return Some(s.messages.text("frozen-command", &[]));
            }
            if let Some((to, text)) = actions::private_message(line) {
                let spy = s.messages.text(
                    "spy-format",
                    &[("from", name), ("to", to), ("message", text)],
                );
                // Not to who sent it. Sent at the tick's end: nobody can be told here.
                let spies: Vec<u128> = s
                    .toggles
                    .socialspy
                    .iter()
                    .filter_map(|k| store::parse_uuid(k))
                    .filter(|&u| u != uuid && s.entities.values().any(|&on| on == u))
                    .collect();
                let recipient = to.to_owned();
                s.outbox.extend(spies.into_iter().map(|u| Queued {
                    to: u,
                    node: Some(perm::SOCIALSPY),
                    skip: Some(recipient.clone()),
                    line: spy.clone(),
                }));
            }
            None
        })
        .flatten();
        match refused {
            Some(line) => {
                event.replies.push(line);
                Flow::Cancel
            }
            None => Flow::Continue,
        }
    }

    /// A vanished player's chat line reaches only the staff who see them. Everyone else gets it
    /// as an unsigned line: a client that doesn't know the sender rejects a signed one as a
    /// chat validation error.
    fn chat_recipient(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ChatRecipientEvent<'_>,
    ) -> Flow {
        let (sender, recipient) = (event.sender, event.recipient);
        if sender == recipient || state::with(|s| s.vanished(sender)) != Some(true) {
            return Flow::Continue;
        }
        if perm::has(host, recipient, perm::VANISH_SEE) {
            return Flow::Continue;
        }
        let line = mod_api::Text::literal(format!("<{}> {}", event.sender_name, event.message));
        state::with(|s| {
            s.outbox.push(Queued {
                to: recipient,
                node: None,
                skip: None,
                line,
            });
        });
        Flow::Cancel
    }

    /// The server list doesn't count or name vanished players.
    fn server_list_ping(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ServerListPingEvent<'_>,
    ) -> Flow {
        let online: Vec<u128> = host
            .players()
            .server_players()
            .iter()
            .map(|p| p.uuid())
            .collect();
        let hidden: Vec<u128> =
            state::with(|s| online.into_iter().filter(|u| s.vanished(*u)).collect())
                .unwrap_or_default();
        if !hidden.is_empty() {
            let count = i32::try_from(hidden.len()).unwrap_or(i32::MAX);
            event.online = event.online.saturating_sub(count).max(0);
            event.sample.retain(|(_, u)| !hidden.contains(u));
        }
        Flow::Continue
    }

    /// Staff chat left on: the line goes to the staff and nowhere else. Early, before chat
    /// filters and relays hear it.
    #[listener(priority = 1000)]
    fn server_chat(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ServerChatEvent<'_>,
    ) -> Flow {
        let uuid = event.player;
        let on = state::with(|s| s.toggles.staffchat.contains(&store::uuid_string(uuid)));
        if on != Some(true) {
            return Flow::Continue;
        }
        // A line meant for the staff never turns public because the permission went.
        if !perm::has(host, uuid, perm::CHAT) {
            state::with(|s| {
                s.toggles.staffchat.remove(&store::uuid_string(uuid));
                s.save_toggles();
            });
            event.replies.push(message("chat-lost", &[]));
            return Flow::Cancel;
        }
        let line = message(
            "chat-format",
            &[("player", event.username), ("message", event.raw_text)],
        );
        println!(
            "[staff-tools] {}",
            state::plain(
                "chat-format",
                &[("player", event.username), ("message", event.raw_text)]
            )
        );
        let staff = perm::holders(host, perm::CHAT);
        state::with(|s| {
            s.outbox.extend(staff.into_iter().map(|u| Queued {
                to: u,
                node: Some(perm::CHAT),
                skip: None,
                line: line.clone(),
            }));
        });
        Flow::Cancel
    }

    // ---- hands off ----

    /// A frozen player stays where they are.
    fn player_move(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerMoveEvent,
    ) -> Flow {
        cancel(
            freeze::blocks_move(event.from, event.to)
                && state::with(|s| s.frozen(event.player)) == Some(true),
        )
    }

    /// A teleport that isn't a staff command (an ender pearl thrown before the freeze, a portal
    /// or gateway they stood in, a spectator's jump) doesn't free a frozen player: they are put
    /// back. A staff member's `/tp` moves where they are held.
    fn player_teleport_cause(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerTeleportCauseEvent<'_>,
    ) {
        let uuid = event.player;
        state::with(|s| {
            if !s.frozen(uuid) {
                return;
            }
            if event.cause == "command" {
                s.anchors
                    .insert(uuid, (event.dimension.to_owned(), event.to));
            } else {
                s.pull_back.push(uuid);
            }
        });
    }

    fn player_teleport_end_gateway(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerTeleportEndGatewayEvent<'_>,
    ) -> Flow {
        cancel(state::with(|s| s.frozen(event.player)) == Some(true))
    }

    /// Chorus fruit eaten while frozen.
    fn item_consumption_teleport(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::ItemConsumptionTeleportEvent<'_>,
    ) -> Flow {
        cancel(acting(host).is_some_and(|u| state::with(|s| s.frozen(u)) == Some(true)))
    }

    fn player_toggle_flight(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerToggleFlightEvent<'_>,
    ) -> Flow {
        cancel(state::with(|s| s.frozen(event.player)) == Some(true))
    }

    fn break_block(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::BreakBlockEvent<'_>,
    ) -> Flow {
        acting_held(host)
    }

    fn left_click_block(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::LeftClickBlockEvent,
    ) -> Flow {
        acting_held(host)
    }

    fn right_click_block(
        &self,
        host: HostSide,
        event: &mut mod_api::RightClickBlockEvent<'_>,
    ) -> Flow {
        let HostSide::Server(host) = host else {
            return Flow::Continue;
        };
        let uuid = event.click.player;
        let Some((frozen, in_mode, vanished)) =
            state::with(|s| (s.frozen(uuid), s.in_mode.contains(&uuid), s.vanished(uuid)))
        else {
            return Flow::Continue;
        };
        if !(frozen || in_mode || vanished) {
            return Flow::Continue;
        }
        if in_mode && let Some(tool) = event.click.stack.and_then(modes::tool_of) {
            modes::use_tool(host, uuid, tool, None);
            *event.cancellation_result = InteractionResult::Fail;
            return Flow::Cancel;
        }
        // A frozen player's hands are off the world. Staff in staff mode or vanish look into
        // a container without opening it: its lid and sound would tell everyone.
        let looks =
            !frozen && modes::peek(host, uuid, event.click.pos, event.click.hand == Hand::Main);
        if frozen || looks {
            *event.cancellation_result = InteractionResult::Fail;
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn use_item_on_block(
        &self,
        host: HostSide,
        event: &mut mod_api::UseItemOnBlockEvent<'_>,
    ) -> Flow {
        if !matches!(host, HostSide::Server(_)) || !held(event.click.player) {
            return Flow::Continue;
        }
        *event.cancellation_result = InteractionResult::Fail;
        Flow::Cancel
    }

    fn right_click_item(
        &self,
        host: HostSide,
        event: &mut mod_api::RightClickItemEvent<'_>,
    ) -> Flow {
        let HostSide::Server(host) = host else {
            return Flow::Continue;
        };
        let uuid = event.click.player;
        if !held(uuid) {
            return Flow::Continue;
        }
        if state::with(|s| s.in_mode.contains(&uuid)) == Some(true)
            && let Some(tool) = modes::tool_of(event.click.stack)
        {
            modes::use_tool(host, uuid, tool, None);
        }
        *event.cancellation_result = InteractionResult::Fail;
        Flow::Cancel
    }

    fn entity_interact(
        &self,
        host: HostSide,
        event: &mut mod_api::EntityInteractEvent<'_>,
    ) -> Option<InteractionResult> {
        let HostSide::Server(host) = host else {
            return None;
        };
        let uuid = acting(host).filter(|&u| held(u))?;
        if state::with(|s| s.in_mode.contains(&uuid)) == Some(true)
            && event.hand == Hand::Main
            && let Some(tool) = event.stack.and_then(modes::tool_of)
        {
            let target = (event.kind == PLAYER)
                .then(|| {
                    host.players()
                        .server_players()
                        .iter()
                        .find(|p| p.entity().id() as i32 == event.entity)
                        .map(|p| p.uuid())
                })
                .flatten();
            modes::use_tool(host, uuid, tool, target);
        }
        Some(InteractionResult::Fail)
    }

    /// A click on a point of an entity (an armor stand's slots). A player is left to
    /// `entity_interact`, which knows the hand.
    fn entity_interact_specific(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityInteractSpecificEvent<'_>,
    ) -> Flow {
        cancel(event.kind != PLAYER && acting(host).is_some_and(held))
    }

    fn attack_entity(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::AttackEntityEvent<'_>,
    ) -> Flow {
        acting_held(host)
    }

    fn armor_stand_manipulate(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::ArmorStandManipulateEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn bucket_empty(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::BucketEmptyEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn fill_bucket(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::FillBucketEvent<'_>,
    ) -> Flow {
        acting_held(host)
    }

    fn player_edit_book(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerEditBookEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    /// Nothing moves in their inventory or a container's. A mod's menu (`/invsee`) isn't asked.
    fn container_click(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::ContainerClickEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn creative_slot(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::CreativeSlotEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn player_swap_hands(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerSwapHandsEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn player_pick_item(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerPickItemEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn inventory_block_start(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::InventoryBlockStartEvent<'_>,
    ) -> Flow {
        cancel(held(event.player))
    }

    fn item_picked_up(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::ItemPickedUpEvent<'_>,
    ) {
        if held(event.player) {
            *event.can_pickup = TriState::False;
        }
    }

    /// A staff kit item never lands in the world: its toss is cancelled (which destroys the
    /// tossed stack) and the kit is filled up again at the tick's end. Any other toss goes
    /// through, a frozen player's too: handing a cancelled toss back would copy a stack another
    /// mod drops through the API, which gets it back itself when the toss is refused.
    fn item_toss(&self, host: &mut dyn ServerHost, event: &mut mod_api::ItemTossEvent) -> Flow {
        let uuid = event.player;
        let kit = event
            .item
            .stack(host)
            .is_some_and(|stack| modes::tool_of(&stack).is_some());
        if !kit {
            return Flow::Continue;
        }
        state::with(|s| s.restock_due.insert(uuid));
        Flow::Cancel
    }

    /// A staff member's kit doesn't drop when they die.
    fn living_drops(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::LivingDropsEvent<'_>,
    ) -> Flow {
        if let Some(uuid) = event.player
            && state::with(|s| s.in_mode.contains(&uuid)) == Some(true)
        {
            event.drops.retain(|d| modes::tool_of(&d.stack).is_none());
            modes::died(uuid);
        }
        Flow::Continue
    }

    /// Frozen players and staff in staff mode take no damage; `/kill` and the void still do.
    fn entity_invulnerability_check(
        &self,
        _level: LevelSide,
        event: &mut mod_api::EntityInvulnerabilityCheckEvent<'_>,
    ) {
        if matches!(
            event.source.damage_type,
            "minecraft:generic_kill" | "minecraft:out_of_world"
        ) {
            return;
        }
        let protected = state::with(|s| {
            s.entities.get(&event.entity).is_some_and(|&u| {
                s.in_mode.contains(&u) || (s.config.freeze.invulnerable && s.frozen(u))
            })
        });
        if protected == Some(true) {
            event.invulnerable = true;
        }
    }

    fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut mod_api::MenuClickedEvent) {
        if !invsee_glue::clicked(host, event.uuid, event.window, event.slot, event.mode) {
            menu::clicked(host, event.uuid, event.window, event.slot);
        }
    }

    fn menu_closed(&self, host: &mut dyn ServerHost, event: &mut mod_api::MenuClosedEvent) {
        if !invsee_glue::closed(host, event.uuid, event.window) {
            menu::closed(event.uuid, event.window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::freeze::Frozen;
    use mod_api::testing::FakeHost;

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        state::test_serial()
    }

    fn start(dir: &std::path::Path) {
        state::set(Some(State::open(
            dir,
            None,
            Default::default(),
            Default::default(),
        )));
    }

    /// Whether the mod lets the player walk, run `command` and click in their inventory.
    fn lets(host: &mut FakeHost, player: u128, command: &str) -> [bool; 3] {
        let mut moved = mod_api::PlayerMoveEvent {
            player,
            from: [0.0, 64.0, 0.0],
            from_rotation: [0.0; 2],
            to: [0.5, 64.0, 0.0],
            to_rotation: [0.0; 2],
            cancelled: false,
        };
        let mut replies = Vec::new();
        let mut ran = mod_api::PlayerCommandEvent {
            player,
            name: "Steve",
            command,
            replies: &mut replies,
            cancelled: false,
        };
        let mut clicked = mod_api::ContainerClickEvent {
            player,
            window: 0,
            slot: 36,
            button: 0,
            mode: 0,
            carried: None,
            clicked: None,
            cancelled: false,
        };
        [
            Mod.player_move(host, &mut moved) == Flow::Continue,
            Mod.player_command(host, &mut ran) == Flow::Continue,
            Mod.container_click(host, &mut clicked) == Flow::Continue,
        ]
    }

    #[test]
    fn a_freeze_holds_over_a_restart_until_unfreeze() {
        let _serial = serial();
        let dir = store::scratch("freeze");
        let mut host = FakeHost::new();
        start(&dir);
        state::with(|s| {
            let entry = Frozen {
                name: "Steve".into(),
                ..Frozen::default()
            };
            s.freeze.as_mut().unwrap().freeze(2, entry).unwrap()
        });
        // The server restarts.
        start(&dir);
        assert_eq!(lets(&mut host, 2, "home"), [false; 3]);
        assert_eq!(lets(&mut host, 2, "msg Alex why?"), [false, true, false]);
        assert_eq!(lets(&mut host, 3, "home"), [true; 3], "nobody else");
        state::with(|s| s.freeze.as_mut().unwrap().unfreeze(2).unwrap());
        start(&dir);
        assert_eq!(lets(&mut host, 2, "home"), [true; 3]);
        state::set(None);
    }

    #[test]
    fn a_teleport_that_is_not_a_staff_command_puts_a_frozen_player_back() {
        let _serial = serial();
        let dir = store::scratch("freeze-teleport");
        let mut host = FakeHost::new();
        start(&dir);
        state::with(|s| {
            let entry = Frozen {
                name: "Steve".into(),
                ..Frozen::default()
            };
            s.freeze.as_mut().unwrap().freeze(2, entry).unwrap();
            s.anchors
                .insert(2, ("minecraft:overworld".into(), [1.0, 64.0, 2.0]));
        });
        let mut teleported = |cause: &str, dimension: &str, to: [f64; 3]| {
            let mut event = mod_api::PlayerTeleportCauseEvent {
                player: 2,
                name: "Steve",
                from: [1.0, 64.0, 2.0],
                to,
                dimension,
                cause,
            };
            Mod.player_teleport_cause(&mut host, &mut event);
        };
        // An ender pearl thrown before the freeze lands.
        teleported("ender_pearl", "minecraft:overworld", [40.0, 70.0, 9.0]);
        // A staff member's /tp moves where they are held.
        teleported("command", "minecraft:the_nether", [5.0, 80.0, 6.0]);
        // A nether portal they stood in.
        teleported("nether_portal", "minecraft:overworld", [40.0, 70.0, 5.0]);
        actions::pull_back(&mut host);
        let back =
            "execute in minecraft:the_nether run tp 00000000-0000-0000-0000-000000000002 5 80 6";
        assert_eq!(host.commands.ran, [back]);
        // Nobody else is held.
        let mut event = mod_api::PlayerTeleportCauseEvent {
            player: 3,
            name: "Alex",
            from: [0.0; 3],
            to: [9.0; 3],
            dimension: "minecraft:overworld",
            cause: "ender_pearl",
        };
        Mod.player_teleport_cause(&mut host, &mut event);
        assert_eq!(state::with(|s| s.pull_back.len()), Some(0));
        state::set(None);
    }
}
