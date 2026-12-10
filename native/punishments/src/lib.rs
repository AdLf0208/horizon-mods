//! Punishments, a native server mod: LiteBans- and AdvancedBan-style bans, temporary bans,
//! address bans, mutes, warnings and kicks for dedicated servers, each with a sequential ID, a
//! history, templates with escalating ladders (`/punish`), time caps and rank protection.
//!
//! It takes over vanilla's `kick`, `ban`, `ban-ip`, `pardon`, `pardon-ip` and `banlist`
//! (`replace_vanilla_commands`) and writes bans to vanilla's `banned-players.json` and
//! `banned-ips.json`, so the server's own login check enforces them; the mod adds the ban
//! screen (`player_login_refused`). Mutes are the mod's own. It replaces the engine's former
//! `/tempban` and mutes, and imports their data at its first start.
//!
//! `model.rs` holds the records and rules, `command.rs` the commands, `menu.rs` `/punish`'s
//! menu, `perm.rs` the nodes, caps and rank protection, `store.rs` the file, `config.rs`
//! `punishments.toml` and `messages.rs` every line.

mod command;
mod config;
mod duration;
mod menu;
mod messages;
mod model;
mod perm;
mod store;
mod text;

use mod_api::{Flow, Hooks, ServerHost, Text};

#[derive(Default)]
struct Mod;

const CONFIG: &str = "punishments/punishments.toml";
const MESSAGES: &str = "punishments/messages.toml";
/// The engine's former mutes file, beside `server.properties`.
const OLD_MUTES: &str = "chat-filter-mutes.json";

fn read_config(host: &dyn ServerHost) -> config::Config {
    let Ok(path) = mod_api::ConfigPath::new(CONFIG) else {
        return config::Config::default();
    };
    match host.config_files().read(&path) {
        Ok(bytes) => match String::from_utf8(bytes)
            .map_err(|e| e.to_string())
            .and_then(|s| config::Config::parse(&s))
        {
            Ok(c) => c,
            Err(e) => {
                log::error!("[punishments] config/{CONFIG}: {e}; using the defaults");
                config::Config::default()
            }
        },
        Err(mod_api::ConfigFileError::NotFound) => {
            // The first start: write the defaults for the owner to edit.
            if let Err(e) = host.config_files().write(&path, config::DEFAULT.as_bytes()) {
                log::error!("[punishments] couldn't write config/{CONFIG}: {e:?}");
            }
            config::Config::default()
        }
        // Any other failure may be passing: the file is there, so it is never written over.
        Err(e) => {
            log::error!("[punishments] couldn't read config/{CONFIG}: {e}; using the defaults");
            config::Config::default()
        }
    }
}

fn read_messages(host: &dyn ServerHost) -> messages::Messages {
    let Ok(path) = mod_api::ConfigPath::new(MESSAGES) else {
        return messages::Messages::default();
    };
    match host.config_files().read(&path) {
        Ok(bytes) => match String::from_utf8(bytes)
            .map_err(|e| e.to_string())
            .and_then(|s| messages::Messages::parse(&s))
        {
            Ok(m) => m,
            Err(e) => {
                log::error!("[punishments] config/{MESSAGES}: {e}; using the default lines");
                messages::Messages::default()
            }
        },
        Err(_) => messages::Messages::default(),
    }
}

/// The import of the engine's former data: the old mutes and the temporary bans still running (the
/// old `/tempban`'s; vanilla's own commands make none).
fn import(host: &mut dyn ServerHost) {
    let file = host.instance_dir().join(OLD_MUTES);
    let bans = host.bans();
    if let Some(line) = import_from(&file, &bans, duration::now()) {
        log::info!("[punishments] {line}");
    }
}

/// What reading the old mutes file found.
enum OldFile {
    /// No file: nothing to import.
    Missing,
    Read(model::OldMutes),
    /// The file is there but couldn't be read or isn't the engine's.
    Failed(String),
}

/// The import from the old mutes file `file` and the ban list `bans`; the line saying what it did.
///
/// The bans are imported once. The mutes are imported whenever the file is there, each once
/// (`Data::add_imported_mutes`), and the file is moved to `<file>.imported` only after an import
/// that read every row that may still run was saved: a file that didn't read, or a row that
/// didn't, leaves it in place, to be repaired and taken up at the next start, and a move that
/// failed is tried again then. Nothing is kept that wasn't saved.
fn import_from(file: &std::path::Path, bans: &[mod_api::BanEntry], now: i64) -> Option<String> {
    let needs_bans = store::with(|s| s.broken.is_none() && !s.data.bans_imported)?;
    if store::with(|s| s.broken.is_some()) != Some(false) {
        return None;
    }
    let old = match std::fs::read_to_string(file) {
        Ok(json) => match model::import_mutes(&json, now) {
            Ok(read) => OldFile::Read(read),
            Err(e) => OldFile::Failed(e),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => OldFile::Missing,
        Err(e) => OldFile::Failed(e.to_string()),
    };
    if matches!(old, OldFile::Missing) && !needs_bans {
        return None;
    }
    let shown = file.display();
    let (mutes, complete) = match old {
        OldFile::Missing => (Vec::new(), true),
        OldFile::Failed(e) => {
            log::error!(
                "[punishments] {shown}: {e}; no mutes imported. The file is left in place: fix it \
                 and restart, and its mutes are imported then"
            );
            (Vec::new(), false)
        }
        OldFile::Read(read) => {
            for row in &read.skipped {
                log::error!("[punishments] {shown}: {row}; not imported");
            }
            if !read.skipped.is_empty() {
                log::error!(
                    "[punishments] {shown}: {} mute(s) that may still run couldn't be read; the file \
                     is left in place: fix them and restart, and they are imported then (the others \
                     are imported now, each once)",
                    read.skipped.len()
                );
            }
            let complete = read.skipped.is_empty();
            (read.mutes, complete)
        }
    };
    let permanent = bans.iter().filter(|b| b.expires.is_none()).count();
    let bans = if needs_bans {
        model::import_bans(bans, now)
    } else {
        Vec::new()
    };
    let committed = store::with(|s| {
        s.try_commit(|data| {
            let m = data.add_imported_mutes(mutes)?;
            let b = bans.len();
            for record in bans {
                data.add(record)?;
            }
            data.bans_imported = true;
            data.mutes_imported = complete;
            Ok((m, b))
        })
    })?;
    let (m, b) = match committed {
        Ok(counts) => counts,
        Err(e) => {
            log::error!(
                "[punishments] couldn't save the import ({e}); nothing was imported, and it is tried \
                 again at the next start"
            );
            return None;
        }
    };
    if needs_bans {
        log::info!(
            "[punishments] {permanent} permanent ban(s) and every address ban of the ban lists stay \
             in force, listed and liftable, but get no record or ID; bans that already ended \
             aren't imported"
        );
    }
    if complete && file.exists() {
        archive(file);
    }
    let line = store::with(|s| {
        s.say(
            "imported",
            &[("mutes", &m.to_string()), ("bans", &b.to_string())],
        )
    });
    line.filter(|_| m + b > 0)
}

/// Moves the imported old mutes file to `<file>.imported` (`.imported-2`... when taken), so the
/// engine stops warning about it and it is read no more.
fn archive(file: &std::path::Path) {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let target = (1..1000).map(|n| {
        let suffix = if n == 1 { String::new() } else { format!("-{n}") };
        file.with_file_name(format!("{name}.imported{suffix}"))
    });
    let Some(target) = target.into_iter().find(|t| !t.exists()) else {
        log::error!("[punishments] {}: no free name to move it to", file.display());
        return;
    };
    match std::fs::rename(file, &target) {
        Ok(()) => log::info!(
            "[punishments] {} imported and moved to {}",
            file.display(),
            target.display()
        ),
        Err(e) => log::error!(
            "[punishments] {} was imported but couldn't be moved ({e}); it is tried again at the \
             next start, and imports nothing twice",
            file.display()
        ),
    }
}

/// The mute in force for `player`, as the line telling them so.
fn muted_line(player: u128) -> Option<Text> {
    let now = duration::now();
    store::with(|s| {
        let mute = s.data.mute(player, now)?;
        let left = match mute.until {
            Some(end) => duration::format(end - now),
            None => s.say("permanent", &[]),
        };
        let reason = mute
            .reason
            .as_deref()
            .map_or_else(|| s.say("default-reason", &[]), text::escape);
        Some(text::line(&s.say(
            "chat-muted",
            &[
                ("left", &left),
                ("reason", &reason),
                ("id", &mute.id.to_string()),
            ],
        )))
    })
    .flatten()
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

    fn replace_vanilla_commands(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::ReplaceVanillaCommandsEvent<'_>,
    ) {
        event
            .roots
            .extend(command::VANILLA_ROOTS.map(str::to_owned));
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

    /// Reads the files and, on a dedicated server, imports the old data the first time.
    fn server_started(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerStartedEvent) {
        let dir = host
            .instance_dir()
            .join("horizon-mod-data")
            .join("punishments");
        let mut state = store::State::open(&dir, read_config(host), read_messages(host));
        state.dedicated = event.dedicated;
        store::set(Some(state));
        if event.dedicated {
            import(host);
        }
    }

    fn server_stopping(
        &self,
        _host: &mut dyn ServerHost,
        _event: &mut mod_api::ServerStoppingEvent,
    ) {
        store::set(None);
    }

    fn player_logged_in(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        let address = host.player(event.player).and_then(|p| p.address(host));
        let seen = model::Seen {
            name: event.name.to_owned(),
            address,
            last_login: duration::now(),
        };
        // A file that didn't load is left alone: nothing is recorded or saved over it. Staff are
        // told when they join.
        if let Some((error, key)) =
            store::with(|s| s.broken.clone().map(|e| (e, s.broken_notice()))).flatten()
        {
            if perm::has(host, event.player, perm::NOTIFY)
                && let Some(player) = host.player(event.player)
            {
                let line = command::message(key, &[("error", &error)]);
                let _ = player.tell(host, text::line(&line));
            }
            return;
        }
        // Only a login that changes what the file decides is written (and one that follows a
        // change that couldn't be).
        if let Some(Err(e)) = store::with(|s| s.saw(event.player, seen)) {
            log::error!("[punishments] couldn't save: {e}");
        }
    }

    fn player_logged_out(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedOutEvent<'_>,
    ) {
        // A session replaced by a new login of the same account can log out after the new one
        // logged in: its menu is the new session's then.
        if host.player(event.player).is_none() {
            store::with(|s| s.menus.remove(&event.player));
        }
    }

    /// The ban screen: the ban's ID, reason, time left and the appeal text.
    fn player_login_refused(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoginRefusedEvent<'_>,
    ) -> Option<Text> {
        store::with(|_| ())?;
        Some(command::login_screen(event.ban))
    }

    fn server_chat(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::ServerChatEvent<'_>,
    ) -> Flow {
        match muted_line(event.player) {
            Some(line) => {
                event.replies.push(line);
                Flow::Cancel
            }
            None => Flow::Continue,
        }
    }

    /// A muted player can't use the configured chat commands (`/msg`, `/me`...).
    fn player_command(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerCommandEvent<'_>,
    ) -> Flow {
        if store::with(|s| s.config.blocks(event.command)) != Some(true) {
            return Flow::Continue;
        }
        match muted_line(event.player) {
            Some(line) => {
                event.replies.push(line);
                Flow::Cancel
            }
            None => Flow::Continue,
        }
    }

    fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut mod_api::MenuClickedEvent) {
        menu::clicked(host, event.uuid, event.window, event.slot);
    }

    fn menu_closed(&self, _host: &mut dyn ServerHost, event: &mut mod_api::MenuClosedEvent) {
        menu::closed(event.uuid, event.window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::testing::FakeHost;
    use mod_api::{
        CommandArgument, CommandArgumentValue, CommandInvocation, CommandSource, DimensionKey,
        PermissionLevel,
    };

    fn word(name: &str, value: &str) -> CommandArgument {
        CommandArgument::new(name.into(), CommandArgumentValue::String(value.into()))
    }

    /// Whether the mod lets the player chat and run `command`.
    fn lets(host: &mut FakeHost, player: u128, command: &str) -> [bool; 2] {
        let mut message = Text::literal("hi");
        let mut replies = Vec::new();
        let mut chat = mod_api::ServerChatEvent {
            player_id: 1,
            player,
            username: "Steve",
            raw_text: "hi",
            message: &mut message,
            replies: &mut replies,
            cancelled: false,
        };
        let chatted = Mod.server_chat(host, &mut chat) == Flow::Continue;
        let mut replies = Vec::new();
        let mut ran = mod_api::PlayerCommandEvent {
            player,
            name: "Steve",
            command,
            replies: &mut replies,
            cancelled: false,
        };
        [
            chatted,
            Mod.player_command(host, &mut ran) == Flow::Continue,
        ]
    }

    /// A started state over a fresh scratch folder, with the old mutes file `old` beside it.
    fn started(name: &str, old: Option<&str>) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = store::scratch(name);
        let data = dir.join("data");
        let mut state = store::State::open(&data, Default::default(), Default::default());
        state.dedicated = true;
        store::set(Some(state));
        let file = dir.join(OLD_MUTES);
        if let Some(old) = old {
            std::fs::write(&file, old).unwrap();
        }
        (data, file)
    }

    fn muted(uuid: u128, now: i64) -> bool {
        store::with(|s| s.data.mute(uuid, now).is_some()) == Some(true)
    }

    const ANN: &str = r#"{"uuid":"00000000-0000-0000-0000-000000000007","name":"Ann","until":null}"#;

    #[test]
    fn a_mutes_file_that_does_not_parse_is_imported_once_it_is_repaired() {
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (data, file) = started("import-broken", Some(r#"{"mutes":[ {"uuid": "#));
        import_from(&file, &[], 1_000);
        assert!(file.exists(), "a file that didn't import stays where it is");
        assert!(!muted(7, 1_000));
        // Repaired, and the server started again.
        std::fs::write(&file, format!(r#"{{"mutes":[{ANN}]}}"#)).unwrap();
        store::set(Some(store::State::open(&data, Default::default(), Default::default())));
        import_from(&file, &[], 1_000);
        assert!(muted(7, 1_000), "the repaired file's mute holds");
        store::set(None);
    }

    #[test]
    fn a_row_that_cannot_be_read_keeps_the_file_and_the_import_open() {
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let bad = r#"{"uuid":"not-a-uuid","name":"Bob","until":null}"#;
        let (data, file) = started("import-row", Some(&format!(r#"{{"mutes":[{ANN},{bad}]}}"#)));
        import_from(&file, &[], 1_000);
        assert!(muted(7, 1_000), "the readable row is imported");
        assert!(file.exists(), "the skipped row is still in the file");
        // Bob's row repaired: the next start imports it, and Ann only once.
        let good = r#"{"uuid":"00000000-0000-0000-0000-000000000008","name":"Bob","until":null}"#;
        std::fs::write(&file, format!(r#"{{"mutes":[{ANN},{good}]}}"#)).unwrap();
        store::set(Some(store::State::open(&data, Default::default(), Default::default())));
        import_from(&file, &[], 1_000);
        assert!(muted(8, 1_000));
        let anns = store::with(|s| s.data.records.iter().filter(|r| r.uuid == Some(7)).count());
        assert_eq!(anns, Some(1), "a retry adds no second record");
        assert!(!file.exists(), "a complete import moves the file away");
        store::set(None);
    }

    #[test]
    fn an_import_that_cannot_be_saved_changes_nothing() {
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = store::scratch("import-unsaved");
        let data = dir.join("data");
        let mut state = store::State::open(&data, Default::default(), Default::default());
        state.dedicated = true;
        store::set(Some(state));
        // Once loaded, the data folder's place is taken by a file: nothing can be saved there.
        std::fs::write(&data, "").unwrap();
        let file = dir.join(OLD_MUTES);
        std::fs::write(&file, format!(r#"{{"mutes":[{ANN}]}}"#)).unwrap();
        import_from(&file, &[], 1_000);
        assert!(!muted(7, 1_000), "nothing holds that a restart would lose");
        assert!(file.exists());
        assert_eq!(store::with(|s| s.data.records.len()), Some(0));
        store::set(None);
    }

    #[test]
    fn a_mute_or_unmute_that_cannot_be_saved_changes_nothing() {
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = store::scratch("unsaved-mute");
        let mut state = store::State::open(&dir, Default::default(), Default::default());
        state.dedicated = true;
        store::set(Some(state));
        let mut host = FakeHost::new();
        let mut login = mod_api::PlayerLoggedInEvent {
            player: 7,
            name: "Steve",
        };
        Mod.player_logged_in(&mut host, &mut login);
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        let line = |root: &str, rest: &[(&str, &str)]| {
            CommandInvocation::new(
                vec![root.into()],
                rest.iter().map(|(n, v)| word(n, v)).collect(),
                DimensionKey::OVERWORLD,
                [0.0; 3],
            )
        };
        // A mute made: then the folder can't be written any more.
        let mute = line("mute", &[("player", "Steve")]);
        assert!(command::run(&mut host, &console, &mute));
        assert_eq!(lets(&mut host, 7, "msg Alex hi"), [false, false]);
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::write(&dir, "").unwrap();
        // The unmute isn't saved, so it doesn't take effect: a restart would bring the mute back.
        assert!(command::run(&mut host, &console, &line("unmute", &[("player", "Steve")])));
        assert_eq!(lets(&mut host, 7, "msg Alex hi"), [false, false]);
        // Nor does a mute of someone else that isn't saved.
        let mut login = mod_api::PlayerLoggedInEvent {
            player: 8,
            name: "Alex",
        };
        Mod.player_logged_in(&mut host, &mut login);
        assert!(command::run(&mut host, &console, &line("mute", &[("player", "Alex")])));
        assert_eq!(lets(&mut host, 8, "msg Steve hi"), [true, true]);
        let _ = std::fs::remove_file(&dir);
        store::set(None);
    }

    #[test]
    fn the_logout_of_a_replaced_session_keeps_the_new_sessions_menu() {
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = store::scratch("menu-logout");
        store::set(Some(store::State::open(&dir, Default::default(), Default::default())));
        let menu = store::MenuView {
            window: 3,
            target: 8,
            name: "Alex".into(),
        };
        store::with(|s| s.menus.insert(7, menu));
        let mut logout = mod_api::PlayerLoggedOutEvent {
            player: 7,
            name: "Steve",
        };
        let mut host = FakeHost::new();
        host.join(7, 1);
        Mod.player_logged_out(&mut host, &mut logout);
        assert_eq!(store::with(|s| s.menus.contains_key(&7)), Some(true), "still online");
        let mut host = FakeHost::new();
        Mod.player_logged_out(&mut host, &mut logout);
        assert_eq!(store::with(|s| s.menus.contains_key(&7)), Some(false), "gone");
        store::set(None);
    }

    #[test]
    fn a_function_cannot_purge_a_running_mute() {
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = store::scratch("purge-mute");
        let mut state = store::State::open(&dir, Default::default(), Default::default());
        state.dedicated = true;
        store::set(Some(state));
        let mut host = FakeHost::new();
        let mut login = mod_api::PlayerLoggedInEvent {
            player: 7,
            name: "Steve",
        };
        Mod.player_logged_in(&mut host, &mut login);
        let line = |root: &str, rest: &[(&str, &str)]| {
            CommandInvocation::new(
                vec![root.into()],
                rest.iter().map(|(n, v)| word(n, v)).collect(),
                DimensionKey::OVERWORLD,
                [0.0; 3],
            )
        };
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        assert!(command::run(&mut host, &console, &line("mute", &[("player", "Steve")])));
        assert_eq!(lets(&mut host, 7, "msg Alex hi"), [false, false]);
        let function = CommandSource::Function {
            id: mod_api::Identifier::parse("smp:clean").unwrap(),
            permission: PermissionLevel::Owners,
        };
        let purge = CommandInvocation::new(
            vec!["punishments".into(), "purge".into()],
            vec![word("player", "Steve")],
            DimensionKey::OVERWORLD,
            [0.0; 3],
        );
        assert!(command::run(&mut host, &function, &purge));
        assert_eq!(lets(&mut host, 7, "msg Alex hi"), [false, false], "still muted");
        assert!(command::run(&mut host, &console, &purge));
        assert_eq!(lets(&mut host, 7, "msg Alex hi"), [true, true], "the console may");
        store::set(None);
    }

    #[test]
    fn the_consoles_tempmute_blocks_chat_and_private_messages_after_a_restart() {
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = store::scratch("tempmute");
        let mut state = store::State::open(&dir, Default::default(), Default::default());
        state.dedicated = true;
        store::set(Some(state));
        let mut host = FakeHost::new();
        // Steve played here before and is offline now (a fake host can't tell players anything).
        let mut login = mod_api::PlayerLoggedInEvent {
            player: 7,
            name: "Steve",
        };
        Mod.player_logged_in(&mut host, &mut login);
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        let inv = CommandInvocation::new(
            vec!["tempmute".into()],
            vec![
                word("player", "steve"),
                word("duration", "10m"),
                word("reason", "spam -s"),
            ],
            DimensionKey::OVERWORLD,
            [0.0; 3],
        );
        assert_eq!(lets(&mut host, 7, "msg Alex hi"), [true, true]);
        assert!(command::run(&mut host, &console, &inv));
        assert_eq!(lets(&mut host, 7, "msg Alex hi"), [false, false]);
        assert_eq!(
            lets(&mut host, 7, "home"),
            [false, true],
            "other commands run"
        );
        assert_eq!(
            lets(&mut host, 8, "msg Alex hi"),
            [true, true],
            "nobody else"
        );
        let mute = store::with(|s| s.data.mute(7, duration::now()).cloned())
            .flatten()
            .expect("muted");
        assert_eq!(
            (mute.name.as_str(), mute.reason.as_deref(), mute.silent),
            ("Steve", Some("spam"), true)
        );
        let left = mute.until.unwrap() - mute.created;
        assert_eq!(left, 600_000);
        // It was saved, and holds after a restart.
        store::set(Some(store::State::open(
            &dir,
            Default::default(),
            Default::default(),
        )));
        assert_eq!(lets(&mut host, 7, "tell Alex hi"), [false, false]);
        store::set(None);
    }
}
