//! Block Log, a native server mod: a CoreProtect-style log of who placed, broke, took and said what
//! on a dedicated server, with `/co inspect`, `/co lookup`, `/co rollback` and `/co restore`.
//!
//! The hooks below hand the game's moments to `glue.rs`, which queues records for the database's
//! writer thread (`worker.rs`, `store.rs`); `/co` is `command.rs`, and a rollback's writes are
//! `rollback.rs`. Block changes come from the engine's `block_changed_by`, which names each one's
//! cause: a player, or `#creeper`, `#fire`, `#water`... (`causes.rs`).
//!
//! The listeners of cancellable moments run last (`priority = i32::MIN`): the log hears only what
//! every other mod let through, with their rewrites.

mod causes;
mod command;
mod config;
mod containers;
mod format;
mod glue;
mod items;
mod params;
mod record;
mod rollback;
mod store;
mod text;
mod worker;

use std::time::Duration;

use mod_api::{
    Flow, Hooks, HostSide, InteractionResult, LevelHost, LogicalSide, Registrar,
    RegistrationContext, ServerHost, ServerTickPhase, WorldPhase,
};

use crate::record::{Action, TextKind};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    /// Rollbacks load the chunks they write under a ticket of their own.
    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        let _ = rollback::TICKETS.set(r.register_ticket_controller("blocklog:rollback", false));
    }

    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        command::gather(event.nodes);
    }

    fn register_commands(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        command::help_usages(event.commands);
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
        if command::run(host, event.source, event.command) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    /// The log runs on dedicated servers only.
    fn server_started(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerStartedEvent) {
        if event.dedicated {
            glue::start(host);
        }
    }

    fn world_lifecycle(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::WorldLifecycleEvent<'_>,
    ) {
        if matches!(
            event.phase,
            WorldPhase::WorldCloseFinal | WorldPhase::WorldCloseFailed
        ) {
            glue::stop();
            rollback::reset();
            command::reset_menus();
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerTickEvent<'_>) {
        if matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            command::deliver(host);
        }
    }

    /// A rollback writes a world's blocks after its level's tick; previews and `/co menu` open
    /// for players local to this region.
    fn level_tick_post(&self, host: HostSide, event: &mut mod_api::LevelTickPostEvent) {
        let HostSide::Server(host) = host else { return };
        let budget = glue::with(|s| s.config.tick_budget_us).unwrap_or(5000);
        rollback::level_ticked(host, event.level, Duration::from_micros(budget));
        rollback::pump_level(host, event.level);
        command::level_ticked(host, event.level);
    }

    // ---- blocks ----

    /// Every block change, with its cause: players', explosions', fire's, fluids', pistons',
    /// mobs', the world's own, commands' and other mods'.
    fn block_changed_by(
        &self,
        level: &dyn LevelHost,
        event: &mut mod_api::BlockChangedByEvent<'_>,
    ) {
        glue::block_changed(
            level,
            event.dimension.key().id(),
            [event.pos.x, event.pos.y, event.pos.z],
            event.old,
            event.new,
            event.cause,
            event.old_block_entity.take(),
        );
    }

    /// A sign's text, as the other mods left it.
    #[listener(priority = i32::MIN)]
    fn sign_changed(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::SignChangedEvent<'_>,
    ) -> Flow {
        glue::sign(
            event.player,
            event.name,
            event.dimension,
            event.pos,
            event.front,
            event.lines,
        );
        Flow::Continue
    }

    /// An inspector's break is a look, not a break.
    fn break_block(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::BreakBlockEvent<'_>,
    ) -> Flow {
        match host.players().acting_player() {
            Some(p) if command::inspecting(host, p.uuid()) => Flow::Cancel,
            _ => Flow::Continue,
        }
    }

    /// An inspector's left click shows the block's history.
    fn left_click_block(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::LeftClickBlockEvent,
    ) -> Flow {
        let Some(player) = host.players().acting_player() else {
            return Flow::Continue;
        };
        if !command::inspecting(host, player.uuid()) {
            return Flow::Continue;
        }
        let dimension = host.dimension();
        command::inspect_at(host, player.uuid(), dimension, event.pos, false);
        Flow::Cancel
    }

    /// An inspector's right click shows a container's history, or the history of the block in
    /// front of the face clicked; anyone else's click on a door, a lever... is logged.
    fn right_click_block(
        &self,
        host: HostSide,
        event: &mut mod_api::RightClickBlockEvent<'_>,
    ) -> Flow {
        let HostSide::Server(host) = host else {
            return Flow::Continue;
        };
        let click = event.click;
        if click.side != LogicalSide::Server || click.hand != mod_api::Hand::Main {
            return Flow::Continue;
        }
        let dimension = host.dimension();
        if command::inspecting(host, click.player) {
            let container = host
                .level(dimension)
                .and_then(|level| level.capability(host, &mod_api::STORAGE, click.pos, None))
                .is_some();
            let pos = if container {
                click.pos
            } else {
                let n = click.hit.face;
                [
                    click.pos[0] + n[0],
                    click.pos[1] + n[1],
                    click.pos[2] + n[2],
                ]
            };
            command::inspect_at(host, click.player, dimension, pos, container);
            *event.cancellation_result = InteractionResult::Fail;
            return Flow::Cancel;
        }
        if !event.cancelled {
            glue::clicked(host, click.player, dimension, click.pos);
        }
        Flow::Continue
    }

    // ---- containers ----

    fn player_container_open(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerContainerOpenEvent<'_>,
    ) {
        glue::container_opened(host, event.player, event.dimension, event.pos);
    }

    fn player_container_close(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerContainerCloseEvent<'_>,
    ) {
        glue::container_closed(host, event.player, event.name);
    }

    fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut mod_api::MenuClickedEvent) {
        command::menu_clicked(host, event.uuid, event.window, event.slot);
    }

    fn menu_closed(&self, _host: &mut dyn ServerHost, event: &mut mod_api::MenuClosedEvent) {
        command::menu_closed(event.uuid, event.window);
    }

    // ---- entities ----

    #[listener(priority = i32::MIN)]
    fn living_death(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::LivingDeathEvent<'_>,
    ) -> Flow {
        glue::dying(host, event.entity, event.kind, event.source.causing);
        Flow::Continue
    }

    fn living_death_post(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::LivingDeathPostEvent<'_>,
    ) {
        glue::died(event.entity);
    }

    #[listener(priority = i32::MIN)]
    fn hanging_break(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::HangingBreakEvent<'_>,
    ) -> Flow {
        if let Some(player) = event.player {
            glue::hanging_broken(host, player, event.dimension, event.kind, event.pos);
        }
        Flow::Continue
    }

    fn player_item_frame_change(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerItemFrameChangeEvent<'_>,
    ) {
        glue::frame_changed(
            host,
            event.player,
            event.name,
            event.entity_id,
            event.action,
            event.item,
        );
    }

    /// What moved between a player's hand and an armor stand, once it has.
    fn armor_stand_manipulated(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ArmorStandManipulatedEvent<'_>,
    ) {
        glue::armor_stand(
            host,
            event.player,
            event.stand_id,
            event.placed,
            event.taken,
        );
    }

    // ---- items, fire, other storage, deaths, movement ----

    /// An item a player dropped, once every other mod let it go.
    #[listener(priority = i32::MIN)]
    fn item_toss(&self, host: &mut dyn ServerHost, event: &mut mod_api::ItemTossEvent) -> Flow {
        if let Some(stack) = event.item.stack(&*host) {
            glue::item_moved(
                host,
                event.player,
                &stack,
                i64::from(stack.count()),
                Action::Drop,
            );
        }
        Flow::Continue
    }

    /// A whole stack a player picked up.
    fn item_picked_up_post(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ItemPickedUpPostEvent<'_>,
    ) {
        let left = event.remaining.as_ref().map_or(0, |s| i64::from(s.count()));
        let count = i64::from(event.original.count()) - left;
        glue::item_moved(host, event.player, event.original, count, Action::Pickup);
    }

    /// Part of a stack a player picked up.
    fn item_picked_up_partial(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ItemPickedUpPartialEvent<'_>,
    ) {
        let left = event.remaining.as_ref().map_or(0, |s| i64::from(s.count()));
        let count = i64::from(event.original.count()) - left;
        glue::item_moved(host, event.player, event.original, count, Action::Pickup);
    }

    /// Fire a player placed (flint and steel, a fire charge).
    #[listener(priority = i32::MIN)]
    fn block_ignite(
        &self,
        _level: &dyn LevelHost,
        event: &mut mod_api::BlockIgniteEvent<'_>,
    ) -> Flow {
        if let Some(player) = event.player {
            let pos = [event.pos.x, event.pos.y, event.pos.z];
            glue::ignited(player, event.dimension.key().id(), pos, "minecraft:fire");
        }
        Flow::Continue
    }

    /// TNT a player lit.
    #[listener(priority = i32::MIN)]
    fn tnt_primed(&self, host: &mut dyn ServerHost, event: &mut mod_api::TntPrimedEvent) -> Flow {
        if let Some(player) = event.player
            && let Some(world) = host.player(player).and_then(|p| p.dimension(host))
        {
            glue::ignited(player, &world.to_string(), event.pos, "minecraft:tnt");
        }
        Flow::Continue
    }

    fn ender_chest_opened(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EnderChestOpenedEvent,
    ) {
        if let Some(world) = host.player(event.player).and_then(|p| p.dimension(host)) {
            let world = world.to_string();
            glue::storage_used(
                host,
                event.player,
                &world,
                event.pos,
                Action::Click,
                "minecraft:ender_chest",
            );
        }
    }

    fn player_insert_lectern_book(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerInsertLecternBookEvent<'_>,
    ) {
        glue::lectern(
            host,
            event.player,
            event.pos,
            event.book,
            Action::ContainerAdd,
        );
    }

    fn player_take_lectern_book(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerTakeLecternBookEvent<'_>,
    ) {
        glue::lectern(
            host,
            event.player,
            event.pos,
            event.book,
            Action::ContainerRemove,
        );
    }

    fn player_flower_pot_manipulate(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerFlowerPotManipulateEvent<'_>,
    ) {
        if event.plant.is_empty() {
            return;
        }
        if let Some(world) = host.player(event.player).and_then(|p| p.dimension(host)) {
            let world = world.to_string();
            glue::storage_used(
                host,
                event.player,
                &world,
                event.pos,
                Action::ContainerAdd,
                event.plant,
            );
        }
    }

    fn player_died(&self, host: &mut dyn ServerHost, event: &mut mod_api::PlayerDiedEvent<'_>) {
        glue::player_died(host, event.player, event.cause);
    }

    fn player_teleport_cause(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerTeleportCauseEvent<'_>,
    ) {
        glue::teleported(host, event.player, event.from, event.to, event.cause);
    }

    fn player_respawned(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerRespawnedEvent<'_>,
    ) {
        glue::respawned(host, event.player);
    }

    // ---- chat, commands, sessions ----

    #[listener(priority = i32::MIN)]
    fn server_chat(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ServerChatEvent<'_>,
    ) -> Flow {
        glue::chat(host, event.player, event.username, event.raw_text);
        Flow::Continue
    }

    #[listener(priority = i32::MIN)]
    fn player_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerCommandEvent<'_>,
    ) -> Flow {
        glue::command(host, event.player, event.name, event.command);
        Flow::Continue
    }

    fn player_logged_in(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        glue::session(host, event.player, event.name, TextKind::Login);
    }

    /// A logout, told while the player is still in the world, where they stand.
    fn player_leaving(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLeavingEvent<'_>,
    ) {
        glue::session(host, event.player, event.name, TextKind::Logout);
        rollback::forget(event.player);
    }

    fn player_logged_out(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedOutEvent<'_>,
    ) {
        glue::left(event.player);
    }
}
