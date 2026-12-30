//! The SMP, a native server mod: its rules (`rules/`, plain Rust with their own tests), the glue that reads and
//! changes the game through the mod API's `ServerHost` (`host.rs`, `glue.rs` and the `*_glue.rs` files), and the
//! hooks below, which hand the game's moments to that glue.

// A method that only calls itself aborts the whole server (a stack overflow is no panic).
#![deny(unconditional_recursion)]

pub mod host;
mod util;
pub(crate) use mod_api::profiling as spans;
pub(crate) use util::now_ms;
mod border_glue;
mod casino_glue;
mod claims_glue;
mod command_line;
mod glue;
mod loader_labels;
pub mod nbt_codec;
mod perm_glue;
mod ping_glue;
mod recipes_glue;
mod smp_chat;
pub mod text;
mod trade_escrow;

use host::Game;
use mod_api::{
    Dispensed, Flow, Hooks, HostSide, InteractionResult, Registrar, RegistrationContext,
    ServerHost, ServerTickPhase, WorldPhase,
};

#[derive(Default)]
struct Mod;

fn acting_player_interacted(host: &dyn ServerHost) {
    if let Some(player) = host.players().acting_player() {
        glue::interaction(player.uuid());
    }
}

fn cancel(canceled: bool) -> Flow {
    if canceled {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    /// `/rtp` holds the chunks it looks at under a ticket of its own.
    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        let lodestone = r.block_key("minecraft:lodestone");
        r.block_part(lodestone, glue::loaders::Lodestone);
        let item = r.item_key("minecraft:lodestone");
        let _ = glue::loaders::ITEM.set(item);
        r.item_part(item, glue::loaders::LoaderItem);
        let _ = glue::loaders::TICKETS.set(r.register_ticket_controller_with_footprint(
            glue::loaders::CONTROLLER,
            false,
            mod_api::TicketFootprint::Compact3x3,
        ));
        let _ = glue::loaders::SMALL_TICKETS.set(r.register_ticket_controller_with_footprint(
            glue::loaders::SMALL_CONTROLLER,
            false,
            mod_api::TicketFootprint::Compact1x1,
        ));
        let _ = host::TICKETS.set(r.register_ticket_controller("smp:rtp", false));
    }

    fn dispenser_acts(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::DispenserActsEvent<'_>,
    ) -> Option<Dispensed> {
        let mut answer = None;
        claims_glue::dispense(
            &Game::new(host),
            event.dimension,
            event.pos,
            event.facing.normal(),
            event.stack,
            &mut answer,
        );
        answer
    }

    /// The SMP's permission nodes (`smp.*`).
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        perm_glue::declare(event.nodes);
    }

    /// The SMP's commands in every player's command tree.
    fn register_commands(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        command_line::registered(event.commands);
        // A command that does nothing here isn't offered by the chat box.
        let off = glue::disabled_words(host);
        event.commands.retain(|c| {
            if c.usage == "order claim" {
                return true;
            }
            !command_line::is_one_of(&c.usage, &off)
                && !(off.contains(&"team") && c.usage.starts_with("claim trust-team "))
                && !(off.contains(&"orders")
                    && matches!(
                        c.usage.as_str(),
                        "market mine" | "market mail" | "shop mine" | "shop mail"
                    ))
        });
    }

    /// The commands a permission node decides.
    fn register_node_commands(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        command_line::registered_nodes(event.commands);
        let off = glue::disabled_words(host);
        event
            .commands
            .retain(|c| !command_line::is_one_of(&c.command.usage, &off));
    }

    /// `/team` is the SMP's, in place of vanilla's scoreboard teams (a server rejects a mod usage whose root
    /// is a vanilla command nobody claimed). `/teammsg` and `/tm` go with it: they message a vanilla
    /// scoreboard team, which nobody is in, and `/tc` is the SMP's replacement. Left to vanilla while
    /// `/smp off teams` is on.
    fn replace_vanilla_commands(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ReplaceVanillaCommandsEvent<'_>,
    ) {
        if !glue::disabled_words(host).contains(&"team") {
            event
                .roots
                .extend(["team", "teammsg", "tm"].map(str::to_owned));
        }
    }

    /// A command a player typed, the SMP's own when it is one.
    fn registered_player_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RegisteredPlayerCommandEvent<'_>,
    ) -> Flow {
        let (line, uuid) = (event.raw, event.player.uuid());
        let mut holds = |may| perm_glue::has(host, uuid, may);
        if !command_line::player_can_dispatch(line, event.permission, &mut holds) {
            return Flow::Continue;
        }
        let may = perm_glue::grants(host, uuid);
        let mut game = Game::new(host);
        game.acting = Some(uuid);
        let Some(me) = game.player_info(uuid) else {
            return Flow::Continue;
        };
        let mut ran = false;
        ping_glue::perform(&mut game, &me, line, &mut ran);
        if !ran {
            glue::perform(&mut game, &me, may, line, &mut ran);
        }
        cancel(ran)
    }

    /// Console, RCON, command block and function invocations of SMP commands.
    /// Players run through `registered_player_command`, so `CommandSource::Player` is left alone.
    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> Flow {
        if matches!(event.source, mod_api::CommandSource::Player { .. }) {
            return Flow::Continue;
        }
        let mut game = Game::new(host);
        let mut ran = false;
        glue::perform_console(&mut game, event.source, event.command, &mut ran);
        cancel(ran)
    }

    /// A command a player typed: a /msg pings its recipient.
    fn player_command(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerCommandEvent<'_>,
    ) -> Flow {
        ping_glue::command_heard(event.player, event.command);
        Flow::Continue
    }

    /// A player's chat line: queued for the SMP's pings, read at the tick's end. After the punishments mod and
    /// chat-guard, so a muted player's line or a refused one never reaches their team or pings anyone.
    #[listener(priority = -200)]
    fn server_chat(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::ServerChatEvent<'_>,
    ) -> Flow {
        glue::interaction(event.player);
        // Private trading replies take precedence over team chat and pings.
        if glue::private_chat_heard(event.player, event.raw_text, event.replies) {
            return Flow::Cancel;
        }
        smp_chat::heard(event.player, event.raw_text);
        Flow::Continue
    }

    /// The end of each server tick: the SMP's accounts and files.
    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        let mut game = Game::new(host);
        {
            let _span = spans::guard("smp_glue");
            glue::tick(&mut game);
        }
        {
            let _span = spans::guard("smp_ping");
            ping_glue::tick(&mut game);
        }
    }

    /// After a level's tick: in the Overworld, `/rtp` reads locally-owned chunks; in every
    /// dimension, queued region-local work (trades, borders, market/casino menus, sell returns)
    /// runs for players held by this region.
    fn level_tick_post(&self, host: HostSide, event: &mut mod_api::LevelTickPostEvent) {
        let HostSide::Server(host) = host else { return };
        let overworld = host.level(smp_places::OVERWORLD) == Some(event.level);
        glue::level_ticked(&mut Game::new(host), event.level, overworld);
    }

    /// The world opened and is ready for ticks: open the SMP eagerly and make
    /// sure the market's recipe guards ran against the host's live recipes.
    fn server_started(&self, host: &mut dyn ServerHost, _event: &mut mod_api::ServerStartedEvent) {
        glue::server_started(&mut Game::new(host));
    }

    /// Server data tables loaded or reloaded (`/reload`): re-run the market's
    /// recipe guards against the updated recipe table.
    fn tags_updated(&self, host: HostSide, event: &mut mod_api::TagsUpdatedEvent) {
        let HostSide::Server(host) = host else {
            return;
        };
        if matches!(event.cause, mod_api::TagsUpdateCause::ServerDataLoad { .. }) {
            glue::recipes_reloaded(&*host);
        }
    }

    /// The world closing: the SMP writes its files and lets its state go.
    fn world_lifecycle(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::WorldLifecycleEvent<'_>,
    ) {
        if matches!(
            event.phase,
            WorldPhase::WorldCloseFinal | WorldPhase::WorldCloseFailed
        ) {
            glue::closed();
        }
    }

    fn serverbound_packet_body(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ServerboundPacketBodyEvent<'_>,
    ) -> Flow {
        if event.packet.id.path() != "sign_update" {
            return Flow::Continue;
        }
        cancel(glue::sign_reply(&Game::new(host), event.player, event.body))
    }

    fn container_click(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::ContainerClickEvent<'_>,
    ) -> Flow {
        glue::interaction(event.player);
        Flow::Continue
    }

    /// A click in a menu a mod opened: the SMP's, when it is one.
    fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut mod_api::MenuClickedEvent) {
        glue::interaction(event.uuid);
        let (uuid, window, slot, button, mode) = (
            event.uuid,
            event.window,
            event.slot,
            event.button,
            event.mode,
        );
        glue::menu_clicked(&mut Game::new(host), uuid, window, slot, button, mode);
    }

    /// A menu a mod opened closed: a trade's ends, nothing moved.
    fn menu_closed(&self, host: &mut dyn ServerHost, event: &mut mod_api::MenuClosedEvent) {
        glue::menu_closed(&mut Game::new(host), event.uuid, event.window);
    }

    fn block_drops(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockDropsEvent<'_>,
    ) -> Flow {
        glue::loaders::drops(level, event);
        Flow::Continue
    }

    /// A player breaks a block: kept out of the land others claimed.
    fn break_block(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::BreakBlockEvent<'_>,
    ) -> Flow {
        let mut canceled = event.cancelled;
        glue::guard(
            &mut Game::new(host),
            event.pos,
            glue::Need::Break,
            &mut canceled,
        );
        // Only what is let through counts as activity.
        if !canceled {
            acting_player_interacted(host);
        }
        cancel(canceled && !event.cancelled)
    }

    /// A player right clicks a block: kept out of the land others claimed.
    fn right_click_block(
        &self,
        host: HostSide,
        event: &mut mod_api::RightClickBlockEvent<'_>,
    ) -> Flow {
        let HostSide::Server(host) = host else {
            return Flow::Continue;
        };
        let mut canceled = event.cancelled;
        claims_glue::right_click(
            &mut Game::new(host),
            event.click.stack,
            event.click.pos,
            &mut canceled,
        );
        if !canceled {
            glue::used(event.click.player);
        }
        if !canceled
            && event.click.hand == mod_api::Hand::Main
            && event.click.stack.is_none()
            && glue::loaders::interact(&mut Game::new(host), event.click.player, event.click.pos)
        {
            *event.cancellation_result = InteractionResult::Success;
            return Flow::Cancel;
        }
        cancel(canceled && !event.cancelled)
    }

    /// A player fills or empties a bucket: kept out of the land others claimed.
    fn fill_bucket(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::FillBucketEvent<'_>,
    ) -> Flow {
        let mut canceled = event.cancelled;
        glue::guard(
            &mut Game::new(host),
            event.pos,
            glue::Need::Toggles(&[smp_claim_settings::Toggle::Buckets]),
            &mut canceled,
        );
        if !canceled {
            acting_player_interacted(host);
        }
        cancel(canceled && !event.cancelled)
    }

    /// A player hits an entity: a claim's frames, armor stands and animals are kept from players its owner
    /// doesn't trust.
    fn attack_entity(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::AttackEntityEvent<'_>,
    ) -> Flow {
        let mut canceled = event.cancelled;
        glue::attack(
            &mut Game::new(host),
            event.dimension,
            event.kind,
            event.entity,
            event.pos,
            &mut canceled,
        );
        if !canceled {
            acting_player_interacted(host);
        }
        cancel(canceled && !event.cancelled)
    }

    /// A player uses an item on a block: nothing placed against another's claim from outside it.
    fn use_item_on_block(
        &self,
        host: HostSide,
        event: &mut mod_api::UseItemOnBlockEvent<'_>,
    ) -> Flow {
        let HostSide::Server(host) = host else {
            return Flow::Continue;
        };
        let Some(stack) = event.click.stack else {
            return Flow::Continue;
        };
        let mut claimed = event.cancelled;
        claims_glue::use_item_on(
            &mut Game::new(host),
            stack,
            event.click.pos,
            event.click.hit.face,
            &mut claimed,
        );
        cancel(claimed && !event.cancelled)
    }

    /// A block is about to be placed (a player's BlockItem, a lily pad on
    /// water, a mob's carried block): nothing is written in land its
    /// placer may not build on. This hook also sees placements whose
    /// click arrived as a bare item use, which no block hook is told of.
    fn entity_place(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityPlaceEvent,
    ) -> Flow {
        let mut positions = vec![[event.pos.x, event.pos.y, event.pos.z]];
        if let mod_api::Placement::Multi(blocks) = &event.placement {
            positions.extend(blocks.iter().map(|b| [b.pos.x, b.pos.y, b.pos.z]));
        }
        let mut game = Game::new(host);
        let mut claimed = event.cancelled;
        claims_glue::entity_place(
            &mut game,
            event.placer,
            &positions,
            event.state,
            &mut claimed,
        );
        if !claimed && glue::loaders::refuse_placement(&mut game, event) {
            return Flow::Cancel;
        }
        cancel(claimed && !event.cancelled)
    }

    /// A player uses an item without aiming at a block: a boat or a spawn
    /// egg placed by its own aim is remembered for this tick, so what it
    /// brings in can be refused in a claim its placer may not build on
    /// (`entity_join_level`).
    fn right_click_item(
        &self,
        host: HostSide,
        event: &mut mod_api::RightClickItemEvent<'_>,
    ) -> Flow {
        let HostSide::Server(host) = host else {
            return Flow::Continue;
        };
        glue::used(event.click.player);
        let game = Game::new(host);
        let id = game.item_id(event.click.stack);
        claims_glue::aim_clicked(
            &glue::dimension_id(event.click.dimension),
            event.click.player,
            event.click.pos,
            id.as_str(),
        );
        Flow::Continue
    }

    /// Farmland is about to be trampled to dirt: never in a claimed chunk,
    /// whoever falls on it (the hook names no dimension, so any
    /// dimension's claim at those coordinates keeps it).
    fn farmland_trample(
        &self,
        _context: &dyn mod_api::LoopContext,
        event: &mut mod_api::FarmlandTrampleEvent,
    ) -> Flow {
        let mut cancel_it = event.cancelled;
        claims_glue::trample(event.pos, &mut cancel_it);
        cancel(cancel_it && !event.cancelled)
    }

    /// A player uses an entity: a claim's animals, frames and stands keep to its members.
    fn entity_interact(
        &self,
        host: HostSide,
        event: &mut mod_api::EntityInteractEvent<'_>,
    ) -> Option<InteractionResult> {
        let HostSide::Server(host) = host else {
            return None;
        };
        let mut claimed = false;
        claims_glue::interact_entity(
            &mut Game::new(host),
            event.entity,
            event.kind,
            event.stack,
            &mut claimed,
        );
        if !claimed && let Some(player) = host.players().acting_player() {
            glue::used(player.uuid());
        }
        claimed.then_some(InteractionResult::Fail)
    }

    /// Fire is about to be set: lava outside a claim lights nothing in it.
    fn block_ignite(
        &self,
        _level: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockIgniteEvent<'_>,
    ) -> Flow {
        let dimension = glue::dimension_id(event.dimension);
        let mut cancel_it = event.cancelled;
        claims_glue::ignite(
            &dimension,
            [event.pos.x, event.pos.y, event.pos.z],
            event.cause,
            &mut cancel_it,
        );
        cancel(cancel_it && !event.cancelled)
    }

    /// A fluid flows or fire spreads into a block: kept out of the land others claimed.
    fn block_spread(
        &self,
        _level: &dyn mod_api::LevelHost,
        event: &mut mod_api::BlockSpreadEvent<'_>,
    ) -> Flow {
        let dimension = glue::dimension_id(event.dimension);
        let (from, to) = (
            [event.from.x, event.from.y, event.from.z],
            [event.to.x, event.to.y, event.to.z],
        );
        let via = match event.kind {
            "fluid" => Some(smp_claim_settings::Toggle::Fluids),
            "fire" => Some(smp_claim_settings::Toggle::Fire),
            _ => None,
        };
        cancel(!glue::world_allows(&dimension, from, &[to], via))
    }

    /// A piston pushes, pulls or destroys blocks: kept out of the land others claimed.
    fn piston_pre(
        &self,
        _level: &dyn mod_api::LevelHost,
        event: &mut mod_api::PistonPreEvent<'_>,
    ) -> Flow {
        let dimension = glue::dimension_id(event.dimension);
        let d = event.direction;
        let step = |p: &mod_api::BlockPos| [p.x + d[0], p.y + d[1], p.z + d[2]];
        // The Pistons toggle only lets blocks in: where a block lands, not where it leaves or what is destroyed.
        let kept: Vec<[i32; 3]> = event
            .push
            .iter()
            .map(|p| [p.x, p.y, p.z])
            .chain(event.destroy.iter().map(|p| [p.x, p.y, p.z]))
            .collect();
        let landing: Vec<[i32; 3]> = event.push.iter().map(step).collect();
        let piston = [event.piston.x, event.piston.y, event.piston.z];
        cancel(
            glue::loaders::blocks_piston(&dimension, &kept)
                || !glue::world_allows(&dimension, piston, &kept, None)
                || !glue::world_allows(
                    &dimension,
                    piston,
                    &landing,
                    Some(smp_claim_settings::Toggle::Pistons),
                ),
        )
    }

    /// By default only the owner's TNT can break claimed blocks. Entity protection applies to every blast.
    fn explosion_detonate(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ExplosionDetonateEvent<'_>,
    ) {
        let game = Game::new(host);
        glue::explosion(event.dimension, event.tnt_owner, event.blocks);
        claims_glue::blast(event.dimension, event.center);
        claims_glue::spare(&game, event.dimension, event.entities);
    }

    /// A mob is about to break or take a block: claimed land is spared
    /// (withers, endermen, ravagers, zombies on doors, silverfish, ender dragon).
    fn living_destroy_block(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::LivingDestroyBlockEvent<'_>,
    ) -> Flow {
        let mut cancel_it = event.cancelled;
        claims_glue::living_destroy(host.dimension(), event.pos, &mut cancel_it);
        cancel(cancel_it && !event.cancelled)
    }

    /// A mob asks whether it may grief the world: hostile griefers (withers,
    /// ghasts, blazes, creepers, endermen, ravagers, silverfish, breezes, ender
    /// dragons) are denied near claimed land while farm mobs keep vanilla rules.
    fn entity_mob_griefing(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::EntityMobGriefingEvent,
    ) {
        claims_glue::mob_griefing(host, event.entity, &mut event.can_grief);
    }

    /// An entity joins the level: where a projectile left from, and a boat
    /// aimed into land its placer may not build on never joins it.
    fn entity_join_level(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityJoinLevelEvent<'_>,
    ) -> Flow {
        claims_glue::joined(event.entity, event.kind, event.pos, event.loaded_from_disk);
        if !event.cancelled
            && (claims_glue::boat_join(
                host,
                event.dimension,
                event.kind,
                event.pos,
                event.loaded_from_disk,
            ) || claims_glue::egg_join(
                host,
                event.dimension,
                event.kind,
                event.pos,
                event.loaded_from_disk,
            ))
        {
            return Flow::Cancel;
        }
        Flow::Continue
    }

    /// The SMP hears projectiles' impacts (claims).
    fn hears_projectile_impacts(
        &self,
        _host: &dyn mod_api::Host,
        event: &mut mod_api::HearsProjectileImpactsEvent,
    ) {
        event.hears |= glue::claims_live();
    }

    /// A projectile hits something: in another's claim, only a member's shot acts.
    fn projectile_impact(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::ProjectileImpactEvent<'_>,
    ) -> Flow {
        let mut canceled = event.cancelled;
        claims_glue::impact(
            &mut Game::new(host),
            event.dimension,
            event.projectile,
            event.owner,
            event.entity,
            event.entity_kind,
            event.block,
            event.at,
            &mut canceled,
        );
        cancel(canceled && !event.cancelled)
    }

    /// A painting or frame is about to break: not in another's claim by a player or a blast.
    fn hanging_break(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::HangingBreakEvent<'_>,
    ) -> Flow {
        let mut canceled = event.cancelled;
        claims_glue::hanging_break(&mut Game::new(host), event.player, event.pos, &mut canceled);
        cancel(canceled && !event.cancelled)
    }

    fn player_login(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoginEvent<'_>,
    ) -> Flow {
        if !event.cancelled
            && let Some(reason) = glue::afk::login_denial(host, event.player)
        {
            *event.reason = Some(mod_api::Text::literal(reason));
            return Flow::Cancel;
        }
        if !event.cancelled {
            glue::teams::joining(event.player, event.name);
        }
        Flow::Continue
    }

    /// A player's name in chat, join and leave lines: their team's prefix before it. Ahead of the permissions mod,
    /// whose role prefix then goes before the team's.
    #[listener(priority = 100)]
    fn player_name_format(
        &self,
        _context: &dyn mod_api::LoopContext,
        event: &mut mod_api::PlayerNameFormatEvent<'_>,
    ) {
        if let mod_api::text::TextContent::Literal(name) = &event.username.content
            && let Some(shown) = glue::teams::tagged_name(name, event.displayname)
        {
            *event.displayname = shown;
        }
    }

    /// The same in the Tab list.
    #[listener(priority = 100)]
    fn player_tab_list_name_format(
        &self,
        _context: &dyn mod_api::LoopContext,
        event: &mut mod_api::PlayerTabListNameFormatEvent<'_>,
    ) {
        let shown = match event.display_name.as_ref() {
            Some(name) => glue::teams::tagged(event.player, name),
            None => glue::teams::tagged(event.player, &mod_api::Text::literal(event.name)),
        };
        if shown.is_some() {
            *event.display_name = shown;
        }
    }

    /// A player joined: a newcomer or a player with no spawn point starts at a random spot.
    fn player_logged_in(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        glue::spawn_news(event.player, "join");
    }

    /// A player who joined is about to be placed: a newcomer is placed at a random spot, not at the world spawn.
    fn player_spawn_location(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerSpawnLocationEvent<'_>,
    ) {
        glue::place_join(
            &mut Game::new(host),
            event.player,
            event.level,
            event.position,
        );
    }

    /// A newcomer the join hook placed, whose chunk is not checked yet (or whose spoiled spot is being
    /// replaced): the tree that spoiled it must not suffocate them meanwhile.
    fn entity_invulnerability_check(
        &self,
        _level: mod_api::LevelSide,
        event: &mut mod_api::EntityInvulnerabilityCheckEvent<'_>,
    ) {
        glue::settling_hurt(event);
    }

    /// A player left: an open `/sell` menu of theirs is settled.
    fn player_logged_out(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedOutEvent<'_>,
    ) {
        glue::player_left(event.player);
        // A session a new login replaced can log out after it: the player is still on.
        if host.player(event.player).is_none() {
            glue::teams::gone(event.player);
        }
    }

    /// A player died: `/back` goes where they died, even when they respawn before the SMP's next look.
    fn player_died(&self, host: &mut dyn ServerHost, event: &mut mod_api::PlayerDiedEvent<'_>) {
        glue::player_died(&Game::new(host), event.player);
    }

    /// A player respawned: a newcomer or a player with no spawn point starts at a random spot.
    fn player_respawned(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerRespawnedEvent<'_>,
    ) {
        glue::spawn_news(event.player, "respawn");
        border_glue::respawned(event.player);
    }

    /// A spawn point is set (a bed, an anchor, a command) or reset: a player with one never starts at a random
    /// spot.
    fn player_set_spawn(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerSetSpawnEvent<'_>,
    ) -> Flow {
        let kind = if event.pos.is_none() {
            "death_reset"
        } else {
            "set"
        };
        glue::spawn_news(event.player, kind);
        Flow::Continue
    }
}

#[path = "rules/smp_admin.rs"]
pub mod smp_admin;
#[path = "rules/smp_auction.rs"]
pub mod smp_auction;
#[path = "rules/smp_board.rs"]
pub mod smp_board;
#[path = "rules/smp_casino.rs"]
pub mod smp_casino;
#[path = "rules/smp_casino_blackjack.rs"]
pub mod smp_casino_blackjack;
#[path = "rules/smp_casino_crash.rs"]
pub mod smp_casino_crash;
#[path = "rules/smp_casino_roulette.rs"]
pub mod smp_casino_roulette;
#[path = "rules/smp_casino_slots.rs"]
pub mod smp_casino_slots;
#[path = "rules/smp_claim_settings.rs"]
pub mod smp_claim_settings;
#[path = "rules/smp_claims.rs"]
pub mod smp_claims;
#[path = "rules/smp_economy.rs"]
pub mod smp_economy;
#[path = "rules/smp_games.rs"]
pub mod smp_games;
#[path = "rules/smp_guide.rs"]
pub mod smp_guide;
#[path = "rules/smp_ledger.rs"]
pub mod smp_ledger;
#[path = "rules/smp_lottery.rs"]
pub mod smp_lottery;
#[path = "rules/smp_market.rs"]
pub mod smp_market;
#[path = "rules/smp_market_chart.rs"]
pub mod smp_market_chart;
#[path = "rules/smp_market_menu.rs"]
pub mod smp_market_menu;
#[path = "rules/smp_market_prices.rs"]
pub mod smp_market_prices;
#[path = "rules/smp_nick.rs"]
pub mod smp_nick;
#[path = "rules/smp_orderbook.rs"]
pub mod smp_orderbook;
#[path = "rules/smp_perm.rs"]
pub mod smp_perm;
#[path = "rules/smp_ping.rs"]
pub mod smp_ping;
#[path = "rules/smp_places.rs"]
pub mod smp_places;
#[path = "rules/smp_presence.rs"]
pub mod smp_presence;
#[path = "rules/smp_proximity.rs"]
pub mod smp_proximity;
#[path = "rules/smp_recipes.rs"]
pub mod smp_recipes;
#[path = "rules/smp_report.rs"]
pub mod smp_report;
#[path = "rules/smp_shop.rs"]
pub mod smp_shop;
#[path = "rules/smp_store.rs"]
pub mod smp_store;
#[path = "rules/smp_style.rs"]
pub mod smp_style;
#[path = "rules/smp_switch.rs"]
pub mod smp_switch;
#[path = "rules/smp_teams.rs"]
pub mod smp_teams;
#[path = "rules/smp_trade.rs"]
pub mod smp_trade;
