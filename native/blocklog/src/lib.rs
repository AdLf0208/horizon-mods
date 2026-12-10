//! Block Log, a native server mod: a CoreProtect-style log of who placed, broke, took and said what
//! on a dedicated server, with `/co inspect` and `/co lookup`.
//!
//! The hooks below hand the game's moments to `glue.rs`, which queues records for the database's
//! writer thread (`worker.rs`, `store.rs`); `/co` is `command.rs`. Rollback comes in a later version.
//!
//! Changes a player didn't make (explosions, fire, fluids, pistons, mobs) wait for the engine's
//! `block_changed_by` hook, which names a change's cause.

mod command;
mod config;
mod containers;
mod format;
mod glue;
mod params;
mod record;
mod store;
mod text;
mod worker;

use mod_api::{
    Flow, Hooks, HostSide, InteractionResult, LogicalSide, ServerHost, ServerTickPhase, WorldPhase,
};

use crate::record::TextKind;

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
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
        host: &mut dyn ServerHost,
        event: &mut mod_api::WorldLifecycleEvent<'_>,
    ) {
        if matches!(
            event.phase,
            WorldPhase::WorldCloseFinal | WorldPhase::WorldCloseFailed
        ) {
            glue::stop(host);
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerTickEvent<'_>) {
        if matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            glue::track_players(host);
            glue::confirm(host);
            command::deliver(host);
        }
    }

    // ---- blocks ----

    fn player_destroyed_block(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerDestroyedBlockEvent,
    ) {
        glue::destroyed(host, event.pos, event.state, event.block_entity.take());
    }

    fn entity_place(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityPlaceEvent,
    ) -> Flow {
        if !event.cancelled
            && let Some(player) = glue::placer_player(host, event.placer)
        {
            glue::placing(
                host,
                player,
                [event.pos.x, event.pos.y, event.pos.z],
                event.state,
            );
        }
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

    fn bucket_empty(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::BucketEmptyEvent<'_>,
    ) -> Flow {
        if !event.cancelled {
            glue::bucket_emptied(host, event.player, event.name, event.pos, event.fluid);
        }
        Flow::Continue
    }

    fn fill_bucket(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::FillBucketEvent<'_>,
    ) -> Flow {
        if !event.cancelled {
            glue::bucket_filled(host, event.pos);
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

    fn living_death(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::LivingDeathEvent<'_>,
    ) -> Flow {
        if !event.cancelled {
            glue::dying(host, event.entity, event.kind, event.source.causing);
        }
        Flow::Continue
    }

    fn living_death_post(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::LivingDeathPostEvent<'_>,
    ) {
        glue::died(event.entity);
    }

    fn hanging_break(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::HangingBreakEvent<'_>,
    ) -> Flow {
        if !event.cancelled
            && let Some(player) = event.player
        {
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

    fn armor_stand_manipulate(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ArmorStandManipulateEvent<'_>,
    ) -> Flow {
        if !event.cancelled {
            glue::armor_stand(host, event.player, event.name, event.stand_id, event.slot);
        }
        Flow::Continue
    }

    // ---- chat, commands, sessions ----

    fn server_chat(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ServerChatEvent<'_>,
    ) -> Flow {
        if !event.cancelled {
            glue::chat(host, event.player, event.username, event.raw_text);
        }
        Flow::Continue
    }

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

    fn player_logged_out(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedOutEvent<'_>,
    ) {
        glue::session(host, event.player, event.name, TextKind::Logout);
    }
}
