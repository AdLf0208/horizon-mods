//! Permissions, a native server mod: a LuckPerms-style permission handler for the engine's
//! permission nodes. Server owners select it with `permission-handler=permissions`; it then
//! answers every node query (`permission_handler_query`), online or offline, from roles with
//! weights and inheritance, tracks, wildcards, negations, temporary grants and values.
//!
//! A Boolean node is granted when a role or the player's own nodes grant it OR the player's
//! operator level meets the node's default level: roles never take away what operators have.
//! `resolve.rs` holds those rules, `edit.rs` the changes and rank protection, `store.rs` the
//! files, `command.rs` `/perm`, `menu.rs` the chest menus and `affix.rs` prefixes and suffixes.

mod affix;
mod command;
mod edit;
mod menu;
mod messages;
mod model;
mod resolve;
mod store;
mod text;

use mod_api::{
    Flow, Hooks, LoopContext, PermissionError, PermissionNode, PermissionValue,
    PermissionValueType, ServerHost, ServerTickPhase,
};

#[derive(Default)]
struct Mod;

/// How often temporary grants are checked, in ticks.
const EXPIRY_TICKS: u64 = 20;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_command_argument("filter", command::NameArgument::Tree);
        r.register_command_argument("role", command::NameArgument::Role);
        r.register_command_argument("track", command::NameArgument::Track);
        r.register_command_argument("role_ref", command::NameArgument::RoleRef);
        r.register_command_argument("track_ref", command::NameArgument::TrackRef);
        r.register_command_argument("node", command::NodeArgument);
        r.register_command_argument("set_spec", command::SetSpecArgument);
        r.register_command_argument("settemp_spec", command::SetTempSpecArgument);
    }

    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        command::gather(event.nodes);
    }

    /// Before the server starts: read the files, and offer the handler.
    fn permission_gather_handler(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PermissionGatherHandlerEvent<'_>,
    ) {
        // The SDK's data files are `horizon-mod-data/permissions/` of the game folder, where this
        // mod has always kept its files.
        store::load_from_host(host.data_files(), command::read_messages(host));
        event.handlers.push(command::HANDLER.to_owned());
    }

    fn permission_handler_query(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PermissionHandlerQueryEvent<'_>,
    ) -> Option<Result<PermissionValue, PermissionError>> {
        if event.handler != command::HANDLER {
            return None;
        }
        let op_level = host.operator_level(event.uuid).unwrap_or(0);
        Some(store::answer(
            event.uuid,
            event.node,
            event.default,
            op_level,
            resolve::now(),
        ))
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

    /// The mod runs on dedicated servers only: there it writes the default roles the first time,
    /// and says when it isn't the selected handler.
    fn server_started(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerStartedEvent) {
        store::with(|s| s.dedicated = event.dedicated);
        if !event.dedicated {
            return;
        }
        store::with(|s| s.write_defaults_if_missing());
        // Asking a node of ours reaches this mod's handler only when it is the selected one.
        let weight = PermissionNode::new(resolve::WEIGHT, PermissionValueType::Integer);
        let _ = host.permission_query(&weight, 0, &[]);
        if store::with(|s| s.asked) != Some(true) {
            eprintln!(
                "[permissions] not the selected permission handler: set permission-handler={} in server.properties for roles to apply",
                command::HANDLER
            );
        }
    }

    /// Temporary roles and nodes end on time; the players they touch are told at once.
    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        let due = store::with(|s| {
            s.ticks += 1;
            (s.dedicated && s.ticks % EXPIRY_TICKS == 0).then(|| s.expire(resolve::now()))
        })
        .flatten();
        match due {
            Some((_, true)) => command::refresh(host, None),
            Some((users, false)) => {
                for uuid in users {
                    command::refresh(host, Some(uuid));
                }
            }
            None => {}
        }
    }

    fn player_logged_in(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        let (uuid, name) = (event.player, event.name);
        // Keep the name a file was saved under up to date, for `/perm user <name>` offline.
        store::with(|s| {
            let user = s.user(uuid);
            if !user.is_empty() && user.name != name {
                user.name = name.to_owned();
                let _ = s.save_user(uuid);
            }
        });
        affix::update(uuid, name);
    }

    fn player_logged_out(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedOutEvent<'_>,
    ) {
        // A session replaced by a new login of the same account can log out after the new one
        // logged in: the player is still online then, and keeps what is known of them, their
        // open menu included.
        if host.player(event.player).is_none() {
            store::with(|s| {
                s.menus.remove(&event.player);
                s.forget_user(event.player);
            });
            affix::forget(event.player);
        }
    }

    fn player_name_format(
        &self,
        _context: &dyn LoopContext,
        event: &mut mod_api::PlayerNameFormatEvent<'_>,
    ) {
        let mod_api::text::TextContent::Literal(name) = &event.username.content else {
            return;
        };
        if let Some(uuid) = affix::uuid_of(name)
            && let Some(dressed) = affix::dress(uuid, event.displayname)
        {
            *event.displayname = dressed;
        }
    }

    fn player_tab_list_name_format(
        &self,
        _context: &dyn LoopContext,
        event: &mut mod_api::PlayerTabListNameFormatEvent<'_>,
    ) {
        affix::ensure(event.player, event.name);
        let base = event
            .display_name
            .clone()
            .unwrap_or_else(|| mod_api::Text::literal(event.name));
        if let Some(dressed) = affix::dress(event.player, &base) {
            *event.display_name = Some(dressed);
        }
    }

    fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut mod_api::MenuClickedEvent) {
        menu::clicked(host, event.uuid, event.window, event.slot, event.mode);
    }

    fn menu_closed(&self, _host: &mut dyn ServerHost, event: &mut mod_api::MenuClosedEvent) {
        menu::closed(event.uuid, event.window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logout_of_a_replaced_session_keeps_the_online_player() {
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("permissions-menu-{}", std::process::id()));
        store::load(Box::new(store::FsDisk(dir.clone())), Default::default());
        let uuid = 0x5eed_0002_u128;
        let menu = store::MenuView {
            window: 3,
            subject: store::Subject::Role("mod".into()),
            page: 0,
            pages: 1,
            shown: Vec::new(),
        };
        store::with(|s| s.menus.insert(uuid, menu));
        affix::update(uuid, "Twice");
        let mut logout = mod_api::PlayerLoggedOutEvent {
            player: uuid,
            name: "Twice",
        };
        let mut host = mod_api::testing::FakeHost::new();
        host.join(uuid, 1);
        Mod.player_logged_out(&mut host, &mut logout);
        assert!(affix::known(uuid), "the new session is online");
        assert_eq!(store::with(|s| s.menus.contains_key(&uuid)), Some(true));
        let mut host = mod_api::testing::FakeHost::new();
        Mod.player_logged_out(&mut host, &mut logout);
        assert!(!affix::known(uuid), "the last session left");
        assert_eq!(store::with(|s| s.menus.contains_key(&uuid)), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
