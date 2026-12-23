//! Run dump_bazaar_menus_snapshot with SMP_MENU_DUMP_PATH set to export the rendered chests.
use super::*;
use crate::{smp_orderbook::Orders, smp_store::uuid_string};
use mod_api::__private::game::{BackendMutRefOf, BackendRefOf};
use mod_api::prelude::*;
use mod_api::testing::FakeHost;
use mod_api::{
    Backend, BackendMut, BackendMutRef, BackendRef, Commands, EntityRef, Hooks, Host, Identifier,
    ItemKey, LivingRef, MenuReplace, Messages, PlayerDataRefusal, PlayerRef, Players, ServerHost,
    StackWriteError, Tag, TransactionSeal,
};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const DUCKY: u128 = 1;
const MOTCH: u128 = 2;
const DIAMOND: &str = "minecraft:diamond";

fn book(solo: bool) -> Orders {
    let mut orders = json!({"last_id": 12, "asks": {}, "bids": {}});
    let mut add = |id: u64, owner, buy, item: &str, qty: u32, price: i64| {
        let mut order = json!({
            "id": id, "item": smp_market::item_id(item), "owner": uuid_string(owner),
            "owner_name": if owner == DUCKY { "Ducky" } else { "Motch" },
            "unit_price": price, "remaining_qty": qty, "total_qty": qty,
            "expires_ms": i64::MAX,
        });
        if buy {
            order["escrow_coins"] = (price * i64::from(qty)).into();
        }
        orders[if buy { "bids" } else { "asks" }][id.to_string()] = order;
    };
    add(1, DUCKY, true, "diamond", 10, 180);
    add(2, DUCKY, false, "cobblestone", 64, 5);
    for id in 3..=9 {
        add(id, MOTCH, false, "netherrack", 50, 1);
    }
    add(10, MOTCH, false, "diamond", 20, 195);
    add(11, MOTCH, true, "diamond", 10, 185);
    add(12, MOTCH, true, "smoker", 5, 45);
    if solo {
        add(13, DUCKY, true, "iron_ingot", 10, 12);
        orders["last_id"] = 13.into();
    }
    orders["mail"][uuid_string(DUCKY)] = json!([{"item": DIAMOND, "qty": 16}]);
    Orders::load(Some(&orders)).unwrap()
}

fn audit_path() -> PathBuf {
    std::env::temp_dir().join(format!("smp-menu-{}-audit.jsonl", std::process::id()))
}
fn fixture() -> Smp {
    let mut accounts = smp_economy::Accounts::default();
    for (uuid, name) in [(DUCKY, "Ducky"), (MOTCH, "Motch")] {
        accounts.accounts.insert(
            uuid_string(uuid),
            smp_economy::Account {
                name: name.into(),
                balance: 50_000,
            },
        );
    }
    let mut economy = Economy::for_menu_test(accounts, audit_path());
    economy.orders = book(false);
    let mut config = smp_market::Config::default();
    config.orders.enabled = true;
    for (item, buy, sell) in [("smoker", 52, 20), ("netherrack", 1, 0)] {
        config
            .items
            .insert(smp_market::item_id(item), smp_market::Price { buy, sell });
    }
    let mut auction = smp_auction::AuctionHouse::open(&economy, Default::default());
    let now = crate::now_ms();
    for (id, seller, item, count, price, timed) in [
        (1, MOTCH, "diamond", 8, 1200, false),
        (2, MOTCH, "iron_ingot", 16, 300, true),
        (3, DUCKY, "emerald", 4, 480, false),
    ] {
        auction.data.listings.push(smp_auction::Listing {
            id,
            seller: uuid_string(seller),
            seller_name: if seller == DUCKY { "Ducky" } else { "Motch" }.into(),
            item: smp_market::item_id(item),
            count,
            stack: None,
            price,
            auction: timed,
            bid: None,
            created: now,
            ends: now + 7_230_000,
        });
    }
    auction.data.next_id = 4;
    auction.data.mail.insert(
        uuid_string(DUCKY),
        vec![smp_auction::Parcel {
            item: "minecraft:gold_ingot".into(),
            count: 12,
            stack: None,
            why: "Auction won".into(),
        }],
    );
    Smp {
        dir: smp_store::DIR.into(),
        economy: Ok(economy),
        market: Market::new(config, &[]),
        shop_config: Default::default(),
        auction: Some(auction),
        report: None,
        shop: Default::default(),
        guide_menus: Default::default(),
        navigation: Default::default(),
        market_menus: Default::default(),
        rtp_menus: Default::default(),
        claim_menus: Default::default(),
        loaders: Default::default(),
        order_menus: Default::default(),
        quotes: Default::default(),
        market_web: 0,
        best_offers: None,
        web: Default::default(),
        trades: Default::default(),
        games: Games::new(Default::default()),
        lottery: Default::default(),
        casino: Default::default(),
        places: Err("unused".into()),
        claims: Err("unused".into()),
        board: Err("unused".into()),
        presence: Err("unused".into()),
        nicks: Err("unused".into()),
        teams: Err("unused".into()),
        name_rules: Default::default(),
        team_trust_on: false,
        nicks_shown: Default::default(),
        shows: Default::default(),
        switches: Default::default(),
        nicks_checked: false,
        host_recipes_loaded: 0,
        sell_boxes: Default::default(),
        region: Default::default(),
    }
}

/// Takes the command tree refresh a feature switch asks for.
#[derive(Default)]
struct QuietCommands;
impl Commands for QuietCommands {
    fn refresh_commands(&mut self) {}
}

// FakeHost supplies registry keys, players and transactions. Add the numbered inventory,
// health and chest operations required by the server's real command and click handlers.
#[derive(Default)]
struct MenuHost {
    quiet: QuietCommands,
    inner: FakeHost,
    window: i32,
    chest: Option<Chest>,
    chat: Vec<Text>,
    maps: Vec<Vec<u8>>,
    admin: bool,
    creative: bool,
}

#[derive(Clone, PartialEq)]
struct Chest {
    title: String,
    rows: u8,
    items: Vec<Option<ItemStack>>,
}

impl Host for MenuHost {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(BackendRef::of(self))
    }
}
impl ServerHost for MenuHost {
    fn backend_mut(&mut self) -> Option<BackendMutRef<'_>> {
        Some(BackendMutRef::of(self))
    }
}
impl ItemsHost for MenuHost {
    fn item_key(&self, id: &Identifier) -> Option<ItemKey> {
        Some(
            self.inner
                .item_key(id)
                .unwrap_or_else(|| panic!("unregistered icon: {id}")),
        )
    }
    fn max_stack_size(&self, item: ItemKey) -> Option<u32> {
        self.inner.max_stack_size(item)
    }
}
impl PlayersHost for MenuHost {
    fn player(&self, uuid: u128) -> Option<PlayerRef> {
        self.inner.player(uuid)
    }
}
impl LivingHost for MenuHost {
    fn living(&self, entity: EntityRef) -> Option<LivingRef> {
        self.inner.living(entity)
    }
}
mod_api::impl_host_areas!(MenuHost, except(items, players, living, entities));
impl mod_api::prelude::EntitiesHost for MenuHost {
    // No world is loaded here: a running loader reads as still starting.
    fn level(&self, _: &str) -> Option<mod_api::LevelRef> {
        None
    }
}

impl Backend for MenuHost {}
impl PlayersClientBackend for MenuHost {}
impl LivingClientBackend for MenuHost {}
impl EntitiesBackend for MenuHost {
    fn entity_position(&self, _: EntityRef) -> Option<[f64; 3]> {
        Some([0.0; 3])
    }
    fn entity_rotation(&self, _: EntityRef) -> Option<[f32; 2]> {
        Some([0.0; 2])
    }
}
impl PlayersBackend for MenuHost {
    // This menu-only host exercises the private fallback without a loaded level.
    fn player_level(&self, _: PlayerRef) -> Option<mod_api::LevelRef> {
        None
    }
    fn player_hidden(&self, _: PlayerRef) -> Option<Option<u8>> {
        Some(None)
    }
    fn player_container_menu(&self, player: PlayerRef) -> Option<mod_api::MenuRef> {
        self.chest.as_ref()?;
        Some(mod_api::__private::game::menu_ref(
            player,
            self.window,
            self.window as u64,
        ))
    }
    fn player_dimension(&self, _: PlayerRef) -> Option<Identifier> {
        Identifier::parse("minecraft:overworld").ok()
    }
    fn player_game_mode(&self, _: PlayerRef) -> Option<mod_api::GameMode> {
        Some(if self.creative {
            mod_api::GameMode::Creative
        } else {
            mod_api::GameMode::Survival
        })
    }
    fn player_name(&self, player: PlayerRef) -> Option<String> {
        self.inner.player_name(player)
    }
    fn player_selected_slot(&self, player: PlayerRef) -> Option<usize> {
        self.inner.player_selected_slot(player)
    }
    fn player_inventory_slots(&self, player: PlayerRef) -> Option<Vec<(u32, ItemStack)>> {
        let slots = &self.inner.players.get(player.uuid())?.slots;
        Some(slots.iter().map(|(&i, s)| (i as u32, s.clone())).collect())
    }
}
impl LivingBackend for MenuHost {
    fn living_health(&self, _: LivingRef) -> Option<f32> {
        Some(20.0)
    }
}
impl KeysBackend for MenuHost {
    fn item_key_id(&self, key: ItemKey) -> String {
        self.inner.item_key_id(key)
    }
}
impl MenusClientBackend for MenuHost {}
impl MenusBackend for MenuHost {
    fn menu_container_id(&self, _: mod_api::MenuRef) -> Option<i32> {
        Some(self.window)
    }
}
mod_api::impl_backend_areas!(MenuHost, except(entities, players, living, keys, menus));

impl BackendMut for MenuHost {}
impl PlayersBackendMut for MenuHost {
    fn player_disconnect(
        &mut self,
        player: PlayerRef,
        reason: Text,
    ) -> Result<bool, mod_api::TextFormError> {
        if self.inner.players.server_players() != [player] {
            return Ok(false);
        }
        self.inner.players = Default::default();
        self.chat.push(reason);
        Ok(true)
    }

    fn player_send_map(&mut self, _: PlayerRef, _: i32, colors: &[u8]) -> bool {
        self.maps.push(colors.to_vec());
        true
    }
    fn player_action_bar(
        &mut self,
        player: PlayerRef,
        text: Text,
    ) -> Result<bool, mod_api::TextFormError> {
        self.inner.player_action_bar(player, text)
    }
    fn player_tell(
        &mut self,
        player: PlayerRef,
        text: Text,
    ) -> Result<bool, mod_api::TextFormError> {
        if player.uuid() == DUCKY {
            self.chat.push(text);
        }
        Ok(true)
    }
    fn player_set_inventory_slot(
        &mut self,
        player: PlayerRef,
        slot: u32,
        stack: Option<ItemStack>,
    ) -> Result<(), PlayerDataRefusal> {
        let slots = &mut self.inner.players.get_mut(player.uuid()).unwrap().slots;
        if let Some(stack) = stack {
            slots.insert(slot as i32, stack);
        } else {
            slots.remove(&(slot as i32));
        }
        Ok(())
    }
}
mod_api::impl_backend_mut_areas!(MenuHost, except(players));

impl ModStateServerHost for MenuHost {
    fn transaction_open(&mut self) -> TransactionSeal {
        self.inner.transaction_open()
    }
    fn transaction_close(&mut self, seal: &TransactionSeal, commit: bool) {
        self.inner.transaction_close(seal, commit)
    }
    fn transaction_lifecycle(&self) -> mod_api::TransactionLifecycle {
        self.inner.transaction_lifecycle()
    }
    fn transaction_current(&self) -> Option<mod_api::Transaction> {
        self.inner.transaction_current()
    }
    fn transaction_depth(&self, tx: &mod_api::Transaction) -> Option<u32> {
        self.inner.transaction_depth(tx)
    }
}
impl PlayersServerHost for MenuHost {
    fn operator_level(&self, _: u128) -> Option<u8> {
        Some(0)
    }

    fn permission_query(
        &mut self,
        _: &mod_api::PermissionNode,
        _: u128,
        _: &[mod_api::PermissionContext],
    ) -> Result<mod_api::PermissionValue, mod_api::PermissionError> {
        Ok(mod_api::PermissionValue::Boolean(self.admin))
    }
}
impl ConfigServerHost for MenuHost {
    fn world_dir(&self) -> Option<PathBuf> {
        Some(PathBuf::new())
    }
}
impl ServicesServerHost for MenuHost {
    fn commands(&mut self) -> &mut dyn Commands {
        &mut self.quiet
    }
    fn messages(&self) -> &dyn Messages {
        &self.inner.messages
    }
    fn players(&self) -> &dyn Players {
        &self.inner.players
    }
}
impl MenusServerHost for MenuHost {
    fn menu_set_items(
        &mut self,
        uuid: u128,
        window: i32,
        items: Vec<Option<ItemStack>>,
    ) -> Result<(), mod_api::MenuItemsRefusal> {
        assert_eq!((uuid, window), (DUCKY, self.window));
        self.chest.as_mut().unwrap().items = items;
        Ok(())
    }
    fn open_menu(
        &mut self,
        uuid: u128,
        rows: u8,
        title: Text,
        items: Vec<Option<ItemStack>>,
        _: MenuReplace,
    ) -> Result<Option<i32>, StackWriteError> {
        assert_eq!(uuid, DUCKY);
        self.window += 1;
        self.chest = Some(Chest {
            title: title.plain(),
            rows,
            items,
        });
        Ok(Some(self.window))
    }
    fn close_menu(&mut self, uuid: u128) {
        assert_eq!(uuid, DUCKY);
        self.chest = None;
    }
}
mod_api::impl_server_host_areas!(
    MenuHost,
    except(services, config, menus, mod_state, players)
);

impl MenuHost {
    fn new(smp: &Smp) -> Self {
        let mut host = Self::default();
        let mut ids = smp
            .market
            .config
            .items
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        for on in [false, true] {
            ids.extend(
                smp_claim_settings::layout(&|_| on)
                    .into_iter()
                    .map(|cell| cell.item.to_owned()),
            );
        }
        ids.extend((0..40).map(|i| format!("minecraft:test_ingot_{i:02}")));
        for cat in &smp.shop_config.categories {
            ids.insert(cat.icon.clone());
            ids.extend(cat.items.iter().cloned());
        }
        for icon in [
            "lime_concrete",
            "red_concrete",
            "gray_concrete",
            "nether_star",
            "writable_book",
            "hopper",
            "paper",
            "name_tag",
            "map",
            "filled_map",
            "gold_ingot",
            "chest",
            "ender_chest",
            "arrow",
            "barrier",
            "compass",
            "bundle",
            "book",
            "bookshelf",
            "emerald",
            "player_head",
            "oak_sign",
            "orange_stained_glass_pane",
            "gray_stained_glass_pane",
            "black_stained_glass_pane",
            "cyan_stained_glass_pane",
            "spyglass",
            "bell",
            "clock",
            "comparator",
            "bedrock",
            "lodestone",
            "end_crystal",
            "lime_stained_glass",
            "gray_stained_glass",
            "redstone_block",
            "crafting_table",
            "gold_nugget",
            "lime_banner",
            "red_banner",
            "gray_banner",
            "written_book",
            "spectral_arrow",
            "tnt",
            "lime_stained_glass_pane",
            "yellow_stained_glass_pane",
            "zombie_head",
            "redstone_torch",
            "shears",
            "torch",
            "lever",
            "lime_dye",
            "gray_dye",
            "gold_ingot",
            "lantern",
            "iron_ingot",
        ] {
            ids.insert(smp_market::item_id(icon));
        }
        host.inner
            .registries
            .resolve_items(ids.iter().map(|id| Identifier::parse(id).unwrap()))
            .unwrap();
        host.inner.join(DUCKY, 1).name = "Ducky".into();
        host.inner.players.acting = Some(DUCKY);
        for (slot, item, count) in [(0, DIAMOND, 51), (1, "minecraft:netherrack", 64)] {
            host.give(slot, item, count);
        }
        host
    }

    fn give(&mut self, slot: i32, item: &str, count: u32) {
        let stack = Game::new(self).stack_of(item, count).unwrap();
        self.inner
            .players
            .get_mut(DUCKY)
            .unwrap()
            .slots
            .insert(slot, stack);
    }

    fn command(&mut self, command: &str) {
        let previous = self.window;
        self.run(command);
        assert!(
            self.window > previous,
            "/{command} did not open a window: {:?}",
            self.chat.last()
        );
    }
    fn run(&mut self, command: &str) {
        let mut game = Game::new(self);
        game.acting = Some(DUCKY);
        let player = game.player_info(DUCKY).unwrap();
        let mut ran = false;
        perform(&mut game, &player, Grants::NONE, command, &mut ran);
        assert!(ran, "/{command} did not open a window");
    }

    fn click(&mut self, slot: usize) {
        assert!(self.current().items[slot].is_some(), "empty slot {slot}");
        let window = self.window;
        menu_clicked(&mut Game::new(self), DUCKY, window, slot as i32, 0, 0);
    }

    fn dismiss(&mut self) {
        let window = self.window;
        menu_closed(&mut Game::new(self), DUCKY, window);
        self.chest = None;
    }

    fn right(&mut self, slot: usize) {
        let window = self.window;
        menu_clicked(&mut Game::new(self), DUCKY, window, slot as i32, 1, 0);
    }
    fn chat_message(&mut self, text: &str) -> mod_api::Flow {
        let mut message = Text::literal(text);
        let mut replies = Vec::new();
        let mut event = mod_api::ServerChatEvent {
            cancelled: false,
            player_id: 1,
            player: DUCKY,
            username: "Ducky",
            raw_text: text,
            message: &mut message,
            replies: &mut replies,
        };
        let flow = crate::Mod.server_chat(self, &mut event);
        assert!(replies.is_empty());
        assert_eq!(message.plain(), text);
        flow
    }
    fn cancel_prompt(&mut self) {
        let cancel = self
            .chat
            .last()
            .unwrap()
            .children
            .iter()
            .find_map(|span| match &span.style.click {
                Some(mod_api::text::TextClick::RunCommand(cmd)) if span.plain() == "[Cancel]" => {
                    Some(cmd.clone())
                }
                _ => None,
            })
            .unwrap();
        self.run(cancel.trim_start_matches('/'));
    }
    fn reply(&mut self, answer: &str) {
        assert!(matches!(self.chat_message(answer), mod_api::Flow::Cancel));
        with_smp(|s| trading::drain(&mut Game::new(self), s, None));
    }
    fn sample(&mut self, event: &str) -> Value {
        let lines =
            self.chat
                .drain(..)
                .map(|text| {
                    let parts = if text.children.is_empty() {
                        std::slice::from_ref(&text)
                    } else {
                        &text.children
                    };
                    let runs = parts.iter().map(|span| {
                json!({
                    "text": span.plain(),
                    "color": span.style.color,
                    "bold": span.style.bold.unwrap_or(false),
                    "click": span.style.click.as_ref().map(|click| format!("{click:?}")),
                })
            }).collect::<Vec<_>>();
                    json!({"text": text.plain(), "runs": runs})
                })
                .collect::<Vec<_>>();
        assert!(!lines.is_empty(), "no feedback for {event}");
        json!({"event":event,"lines":lines})
    }
    fn inventory(&mut self, item: &str) -> u32 {
        let mut game = Game::new(self);
        game.acting = Some(DUCKY);
        game.native_count_items(item)
    }
    fn reset(&mut self) {
        let smp = fixture();
        *self = Self::new(&smp);
        with_smp(|state| *state = smp);
    }
    fn reject_variants(&mut self, slot: usize) {
        let window = self.window;
        let wallet = balance();
        let inventory = self.inner.players.get(DUCKY).unwrap().slots.clone();
        let before = self.current().clone();
        for (button, mode) in [
            (1, 0),
            (2, 0),
            (0, 1),
            (1, 1),
            (3, 2),
            (0, 3),
            (1, 4),
            (1, 5),
            (0, 6),
        ] {
            if matches!(slot, 26 | 31 | 53) && (button, mode) == (1, 0) {
                continue; // Advertised chart or mailbox action.
            }
            menu_clicked(
                &mut Game::new(self),
                DUCKY,
                window,
                slot as i32,
                button,
                mode,
            );
            assert_eq!(
                self.window, window,
                "slot {slot}, mode {mode}, button {button}"
            );
            assert!(self.current() == &before);
            assert_eq!(balance(), wallet);
            assert_eq!(self.inner.players.get(DUCKY).unwrap().slots, inventory);
        }
    }
    fn stale(&mut self, window: i32, slot: i32) {
        assert_ne!(self.window, window);
        let before = self.current().clone();
        let wallet = balance();
        let current = self.window;
        menu_clicked(&mut Game::new(self), DUCKY, window, slot, 0, 0);
        menu_closed(&mut Game::new(self), DUCKY, window);
        assert!(self.current() == &before && self.window == current && balance() == wallet);
    }
    fn lore(&self, slot: usize) -> Vec<String> {
        let patch = self.current().items[slot]
            .as_ref()
            .unwrap()
            .components()
            .unwrap()
            .as_nbt();
        extract_lore(patch.get(&"minecraft:lore".into()))
            .0
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    }
    fn name(&self, slot: usize) -> String {
        let patch = self.current().items[slot]
            .as_ref()
            .unwrap()
            .components()
            .unwrap()
            .as_nbt();
        extract_name_and_color(&patch[&"minecraft:custom_name".into()])
            .0
            .0
    }
    fn cycle(&mut self, slot: usize, last: &str) -> Value {
        let previous = self.current().clone();
        self.right(slot);
        let stack = self.current().items[slot].as_ref().unwrap();
        let patch = stack.components().unwrap().as_nbt();
        let lines = extract_lore(patch.get(&"minecraft:lore".into())).0;
        assert!(
            lines.contains(&(format!("▶ {last}"), "aqua".into())),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .all(|(line, _)| line.starts_with("▶ ") || line.starts_with("  "))
        );
        self.click(slot);
        check(
            &format!(
                "{} · {} #{} · wrap via {last}",
                previous.title,
                self.name(slot),
                slot
            ),
            self.current() == &previous,
            "Right-click wraps to the last option and left-click restores the first",
        )
    }
    fn custom_order(&mut self, buy: bool, qty: u32, price: i64) {
        self.command("market diamond");
        self.click(if buy { 29 } else { 33 });
        self.click(31);
        self.reply(&qty.to_string());
        self.click(31);
        self.reply(&price.to_string());
        assert!(
            self.current()
                .title
                .split("  ")
                .next()
                .unwrap()
                .ends_with("Confirm")
        );
    }
    fn current(&self) -> &Chest {
        self.chest.as_ref().expect("expected an open chest")
    }

    fn product_count(&self) -> usize {
        (0..35)
            .map(|index| index / 7 * 9 + index % 7)
            .filter(|slot| self.current().items[*slot].is_some())
            .count()
    }

    fn click_item(&mut self, item: &str) {
        // Find items only in the product grid, even when a control uses the same icon.
        let is_browse = self.current().rows == 6;
        let slot = self
            .current()
            .items
            .iter()
            .enumerate()
            .find(|(slot, s)| {
                (!is_browse || *slot < 45 && slot % 9 < 7)
                    && s.as_ref().is_some_and(|s| s.item().id(self) == item)
            })
            .map(|(slot, _)| slot)
            .unwrap_or_else(|| panic!("{item} not found in {}", self.current().title));
        self.click(slot);
    }

    fn item_round_trip(&mut self, name: &str, item: &str) -> Value {
        let parent = self.current().clone();
        self.click_item(item);
        assert_eq!(
            self.current().title,
            smp_style::money_title(
                &format!("Market · {}", smp_market::title_name(item)),
                balance()
            )
        );
        self.click(36);
        let returned = self.current() == &parent;
        assert!(returned, "{name}: {}", self.current().title);
        let detail = with_smp(|smp| match smp.market_menus.views.get(&DUCKY) {
            Some((_, page)) => format!("Returned to Market {page:?}"),
            None => format!("Returned to {}", self.current().title),
        });
        json!({"name": name, "passed": returned, "detail": detail})
    }
}

// A renderer line has one color. Keep all runs on mixed-color lines as debug metadata.
type Run = (String, String);

fn runs(tag: &Tag, inherited: &str, out: &mut Vec<Run>) {
    match tag {
        Tag::String(s) => out.push((s.to_string_lossy(), inherited.into())),
        Tag::List(children) => {
            for child in children {
                runs(child, inherited, out);
            }
        }
        Tag::Compound(_) => {
            let color = match tag.get("color") {
                Some(Tag::String(s)) => s.to_string_lossy(),
                _ => inherited.to_owned(),
            };
            for key in ["text", "extra"] {
                if let Some(child) = tag.get(key) {
                    runs(child, &color, out);
                }
            }
        }
        _ => panic!("unexpected text component {tag:?}"),
    }
}

fn extract_name_and_color(tag: &Tag) -> (Run, Vec<Run>) {
    let mut parts = vec![];
    runs(tag, "white", &mut parts);
    let text = parts.iter().map(|(s, _)| s.as_str()).collect();
    let color = parts
        .iter()
        .find(|(s, _)| !s.is_empty())
        .or(parts.first())
        .map_or_else(|| "white".into(), |(_, c)| c.clone());
    ((text, color), parts)
}

fn extract_lore(tag: Option<&Tag>) -> (Vec<Run>, Vec<Vec<Run>>) {
    match tag {
        Some(Tag::List(lines)) => lines.iter().map(extract_name_and_color).unzip(),
        None => Default::default(),
        other => panic!("unexpected lore {other:?}"),
    }
}

impl MenuHost {
    fn screen(&self, id: &str, label: &str) -> Value {
        let chest = self.current();
        assert_eq!(chest.items.len(), usize::from(chest.rows) * 9);
        let mut slots = Vec::new();
        for (slot, stack) in chest.items.iter().enumerate() {
            let Some(stack) = stack else { continue };
            let patch = stack.components().unwrap().as_nbt();
            let ((name, color), name_runs) =
                extract_name_and_color(&patch[&"minecraft:custom_name".into()]);
            let (lore, lore_runs) = extract_lore(patch.get(&"minecraft:lore".into()));
            let mut cell = json!({
                "slot": slot, "item": stack.item().id(self), "count": stack.count(),
                "name": name, "color": color, "lore": lore,
            });
            if name_runs.len() > 1 {
                cell["name_runs"] = json!(name_runs);
            }
            if lore_runs.iter().any(|line| line.len() > 1) {
                cell["lore_runs"] = json!(lore_runs);
            }
            slots.push(cell);
        }
        assert!(
            slots
                .iter()
                .any(|s| !s["name"].as_str().unwrap().trim().is_empty()),
            "{id}"
        );
        json!({"id": id, "label": label, "title": chest.title, "rows": chest.rows, "slots": slots})
    }
}

fn with_smp<T>(f: impl FnOnce(&mut Smp) -> T) -> T {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.as_mut().unwrap())
}

// The command, click and chat entry points all use the current world's state.
struct RestoreState {
    previous: Option<Smp>,
    busy: bool,
}
impl Drop for RestoreState {
    fn drop(&mut self) {
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = self.previous.take();
        BUSY.store(self.busy, Ordering::Release);
        let _ = std::fs::remove_file(audit_path());
    }
}

fn balance() -> i64 {
    with_smp(|s| s.economy.as_ref().unwrap().balance(DUCKY))
}
fn auction_page() -> smp_auction::Page {
    with_smp(|s| s.auction.as_ref().unwrap().views[&DUCKY].1.clone())
}
fn auction_mutate(id: u64, change: impl FnOnce(&mut smp_auction::Listing)) {
    with_smp(|s| {
        change(
            s.auction
                .as_mut()
                .unwrap()
                .data
                .listings
                .iter_mut()
                .find(|l| l.id == id)
                .unwrap(),
        )
    });
}
fn change_orders(change: impl FnOnce(&mut Value)) {
    with_smp(|s| {
        let e = s.economy.as_mut().unwrap();
        let mut data = serde_json::to_value(&e.orders).unwrap();
        change(&mut data);
        e.orders = Orders::load(Some(&data)).unwrap();
    });
}

fn check(name: &str, passed: bool, detail: &str) -> Value {
    assert!(passed, "{name}: {detail}");
    json!({"name": name, "passed": passed, "detail": detail})
}

#[test]
fn afk_kicks_only_the_sampled_session_and_allows_staff_to_rejoin() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::now_ms();
    let dir = std::env::temp_dir().join(format!("smp-afk-{}-{now}", std::process::id()));
    let uuid = 12345;
    let mut smp = fixture();
    smp.claims = Claims::open(&dir, Default::default());
    let mut host = MenuHost::default();
    host.inner.join(uuid, 9);
    let mut pr = Presence::open(&dir, Default::default(), [uuid]).unwrap();
    pr.config.afk_announce = true;
    let player = smp_presence::Seen {
        uuid,
        name: "Alex".into(),
        pose: [0.0; 5],
        interacted: false,
        used: false,
    };
    pr.tick(std::slice::from_ref(&player), "d", now - 3_000_000, &[]);
    pr.tick(std::slice::from_ref(&player), "d", now - 1_200_000, &[]);
    pr.disconnect_afk(uuid, now - 1_200_000, |_| true);
    assert!(pr.login_denial(uuid, now - 1_200_000).is_none());
    pr.left(uuid);
    pr.tick(std::slice::from_ref(&player), "d", now - 1_200_000, &[]);
    pr.tick(&[player], "d", now - 300_000, &[]);
    smp.presence = Ok(pr);
    let mut out = Vec::new();
    let players = Game::new(&mut host).native_server_players();
    afk::escalate(
        &mut Game::new(&mut host),
        &mut smp,
        &players,
        now - 300_000,
        &mut out,
    );
    assert!(matches!(
        &out[..], [Out::Tell(id, line)] if *id == uuid && line.contains("/chunkloader")
    ));
    for (entity, staff) in [(8, false), (9, true), (9, false)] {
        host.admin = false;
        afk::escalate(&mut Game::new(&mut host), &mut smp, &players, now, &mut out);
        host.inner.players.get_mut(uuid).unwrap().entity = entity;
        host.admin = staff;
        afk::disconnect_local(&mut Game::new(&mut host), &mut smp, None, now);
        assert_eq!(host.player(uuid).is_none(), entity == 9 && !staff);
    }
    assert!(matches!(
        &host.chat[0].content,
        mod_api::text::TextContent::Literal(line) if line.contains("5m") && line.contains("/chunkloader")
    ));
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    for staff in [false, true] {
        host.admin = staff;
        let mut reason = None;
        let mut event = mod_api::PlayerLoginEvent {
            player: uuid,
            name: "NewName",
            reason: &mut reason,
            cancelled: false,
        };
        let result = crate::Mod.player_login(&mut host, &mut event);
        assert_eq!(matches!(result, mod_api::Flow::Cancel), !staff);
        if staff {
            assert!(reason.is_none());
        } else {
            assert!(matches!(
                reason.unwrap().content,
                mod_api::text::TextContent::Literal(line) if line.contains("/chunkloader")
            ));
        }
    }
    host.admin = false;
    with_smp(|s| s.claims = Err("unavailable".into()));
    assert!(
        !afk::login_denial(&mut host, uuid)
            .unwrap()
            .contains("/chunkloader")
    );
    assert!(smp_store::flush_dir(&dir).is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sell_all_button_shows_curve_integrated_count_and_payout() {
    let mut smp = fixture();
    smp.market.config.orders.enabled = false;
    smp.market.config.dynamic.enabled = true;
    smp.market.config.dynamic.min_factor = 0.05;
    let mut host = MenuHost::new(&smp);
    let button = |host: &mut MenuHost, id: &str| {
        let mut game = Game::new(host);
        game.acting = Some(DUCKY);
        let cell = smp_market_menu::Cell::SellAll(id.to_owned());
        let (stack, action) = orders::market_button(&mut game, &smp, DUCKY, &cell);
        let patch = stack.components().unwrap().as_nbt();
        let ((name, _), _) = extract_name_and_color(&patch[&"minecraft:custom_name".into()]);
        let (lore, _) = extract_lore(patch.get(&"minecraft:lore".into()));
        (name, lore, action.is_some())
    };
    host.inner.players.get_mut(DUCKY).unwrap().slots.clear();
    let (name, lore, active) = button(&mut host, DIAMOND);
    assert_eq!(name, "Sell All");
    assert!(!active && lore[0].0.contains("inventory"));
    host.give(0, DIAMOND, 64);
    let (name, lore, active) = button(&mut host, DIAMOND);
    assert!(active);
    assert_eq!(name, "Sell All (64 Diamonds)");
    assert_eq!(lore[0].0, "8,763c · 136.92c each");
    host.give(0, "minecraft:melon_slice", 1);
    let (name, lore, active) = button(&mut host, "minecraft:melon_slice");
    assert_eq!(name, "Sell All");
    assert!(!active && !lore.is_empty());
}

fn check_populated_auction(host: &mut MenuHost, screens: &mut Vec<Value>, checks: &mut Vec<Value>) {
    host.reset();
    let game = Game::new(host);
    let mut original = game.with_lore(
        game.named_stack(DIAMOND, 7, "Lucky Diamonds", "aqua"),
        &[("Found in the deep dark".into(), "gray")],
    );
    let mut enchants = mod_api::Compound::new();
    enchants.insert("minecraft:fortune".into(), Tag::Int(3));
    let mut patch = mod_api::Compound::new();
    patch.insert("minecraft:enchantments".into(), Tag::Compound(enchants));
    original.apply_components(&patch).unwrap();
    let encoded = encode_stack(&game, &original).unwrap();
    with_smp(|s| {
        let data = &mut s.auction.as_mut().unwrap().data;
        let base = data.listings[2].clone();
        data.listings.clear();
        for id in 1..=15 {
            let mut l = base.clone();
            l.id = id;
            l.item = smp_market::item_id(["emerald", "iron_ingot", "gold_ingot"][id as usize % 3]);
            l.count = id as u32;
            if id == 14 {
                l.item = DIAMOND.into();
                l.count = 7;
                l.stack = Some(encoded.clone());
            }
            l.price = i64::from(l.count) * (100 + id as i64);
            data.listings.push(l);
        }
        data.next_id = 16;
    });
    host.command("ah");
    screens.push(host.screen(
        "48_ah_populated_page",
        "Auction House · 15 listings · Lucky Diamonds at #32",
    ));
    for view in ["Auction House", "My Trades"] {
        if view == "My Trades" {
            host.click(17);
        }
        let slot = (0..45)
            .find(|&slot| {
                host.current().items[slot].as_ref().is_some_and(|s| {
                    s.item().id(host) == DIAMOND && host.name(slot) == "Lucky Diamonds"
                })
            })
            .unwrap();
        let browse = host.current().items[slot].as_ref().unwrap();
        assert_eq!(browse.item().id(host), DIAMOND);
        assert_eq!(browse.count(), 7);
        assert_eq!(host.name(slot), "Lucky Diamonds");
        assert_eq!(
            browse.components().unwrap().as_nbt()[&"minecraft:enchantments".into()],
            patch[&"minecraft:enchantments".into()]
        );
        let lore = host.lore(slot);
        assert!(lore.iter().all(|line| !line.contains("Left-click")));
        assert_eq!(
            lore[0],
            if view == "Auction House" {
                "Listed for 798c · 114c each"
            } else {
                "Buy Now #14 · 798 coins"
            }
        );
        assert_eq!(lore.last().unwrap(), "Found in the deep dark");
        host.click(slot);
        if view == "Auction House" {
            screens.push(host.screen(
                "54_ah_populated_confirm",
                "Listing #14 · Lucky Diamonds from slot 32",
            ));
        }
        checks.push(check(
            &format!("{view} · listing #14"),
            host.current().items[4].as_ref() == Some(&original)
                && host.name(22) == "Withdraw Listing #14"
                && host.lore(22)[0] == "7 × Diamond · 114c each",
            "Named 7-stack, Fortune III and native lore intact · exact stack at #4 · terms on withdrawal",
        ));
        host.click(18);
    }

    change_orders(|book| book["mail"] = json!({}));
    // Only one empty slot. A plain delivery takes it before a named stack can fit.
    for slot in 0..35 {
        host.give(slot, "minecraft:netherrack", 64);
    }
    with_smp(|s| {
        let parcels = s
            .auction
            .as_mut()
            .unwrap()
            .data
            .mail
            .get_mut(&uuid_string(DUCKY))
            .unwrap();
        parcels.push(smp_auction::Parcel {
            item: DIAMOND.into(),
            count: 7,
            stack: Some(encoded),
            why: "Auction won".into(),
        });
    });
    host.command("ah");
    assert!(host.lore(26).contains(&"Fits now · 12 of 19".into()));
    host.click(26);
    assert!(host.lore(26).contains(&"Free inventory space first".into()));
    host.inner.players.get_mut(DUCKY).unwrap().slots.remove(&35);
    host.right(26);
    host.click(26);
    checks.push(check(
        "Whole and plain parcels share the last slot",
        host.inner.players.get(DUCKY).unwrap().slots.get(&35) == Some(&original)
            && with_smp(|s| s.auction.as_ref().unwrap().mail_of(DUCKY).is_empty()),
        "12 of 19 fit first · the 7 named Diamonds stayed together until space was available",
    ));
}

fn check_mailboxes(
    host: &mut MenuHost,
    screens: &mut Vec<Value>,
    checks: &mut Vec<Value>,
    chat: &mut Vec<Value>,
) {
    for command in ["market", "orders", "ah"] {
        host.reset();
        host.command(command);
        let before = host.current().clone();
        host.right(26);
        assert!(host.lore(26).contains(&"Right-click to go back".into()));
        host.right(26);
        checks.push(check(
            &format!("/{command} · right-click chest twice"),
            host.current() == &before,
            "Return to the exact previous screen without claiming",
        ));
        let before_claim = host.inventory(DIAMOND);
        host.reject_variants(26);
        host.click(26);
        assert_eq!(host.inventory(DIAMOND), before_claim + 16);
        assert_eq!(host.inventory("minecraft:gold_ingot"), 12);
        assert_eq!(host.name(26), "Mailbox · Empty");
        assert_eq!(
            host.lore(26),
            ["Left-click to claim", "Right-click to view mailbox"]
        );
        host.right(26);
        assert_eq!(host.name(21), "Mailbox is empty");
        host.click(45);
        let window = host.window;
        if command == "ah" {
            with_smp(|s| {
                s.auction.as_mut().unwrap().data.mail.insert(
                    uuid_string(DUCKY),
                    vec![smp_auction::Parcel {
                        item: DIAMOND.into(),
                        count: 1,
                        stack: None,
                        why: "Auction won".into(),
                    }],
                );
            });
        } else {
            change_orders(|book| {
                book["mail"][uuid_string(DUCKY)] = json!([{"item": DIAMOND, "qty": 1}])
            });
        }
        let count = host.inventory(DIAMOND);
        menu_clicked(&mut Game::new(host), DUCKY, window, 26, 0, 0);
        assert_eq!(host.window, window);
        assert_eq!(host.inventory(DIAMOND), count);
        host.command(command);
        host.click(26);
        checks.push(check(
            &format!("/{command} · disabled claim and click variants"),
            host.inventory(DIAMOND) == count + 1,
            "An arrival after an empty preview requires a fresh view to claim",
        ));
    }
    host.reset();
    change_orders(|book| book["mail"] = json!({}));
    for slot in 0..36 {
        host.give(slot, "minecraft:netherrack", 64);
    }
    host.command("ah");
    assert!(host.lore(26).contains(&"Free inventory space first".into()));
    host.click_item(DIAMOND);
    assert!(
        host.lore(22)
            .contains(&"Make room for the whole listing.".into())
    );
    screens.push(host.screen("55_ah_buy_full", "Review purchase · inventory full"));
    host.click(22);
    checks.push(check(
        "Buy now · inventory full",
        balance() == 50_000 && host.inventory(DIAMOND) == 0,
        "Disabled purchase explains the space required and leaves coins untouched",
    ));
    host.chat.clear();
    host.click(18);
    host.right(26);
    host.reject_variants(0);
    host.click(0);
    chat.push(host.sample("full auction claim"));
    host.give(0, "minecraft:gold_ingot", 60);
    host.command("ah");
    assert!(host.lore(26).contains(&"Fits now · 4 of 12".into()));
    host.right(26);
    screens.push(host.screen("52_ah_partial_capacity", "Auction Mail · room for 4 of 12"));
    host.click(26);
    chat.push(host.sample("partial auction claim"));
    assert_eq!(host.inventory("minecraft:gold_ingot"), 64);
    screens.push(host.screen(
        "47_ah_partial_mail",
        "Auctions · 8 Gold Ingots left to collect",
    ));
    with_smp(|s| {
        let parcel = &mut s
            .auction
            .as_mut()
            .unwrap()
            .data
            .mail
            .get_mut(&uuid_string(DUCKY))
            .unwrap()[0];
        assert_eq!(parcel.count, 8);
        parcel.item = DIAMOND.into();
    });
    host.give(0, DIAMOND, 56);
    host.click(0);
    assert_eq!(host.inventory(DIAMOND), 56);
    host.click(0);
    checks.push(check(
        "Auction Mail · full, partial and changed parcel",
        host.inventory(DIAMOND) == 64,
        "An updated parcel in the same slot requires renewed consent",
    ));
    host.reset();
    change_orders(|book| book["mail"] = json!({}));
    with_smp(|s| {
        let a = s.auction.as_mut().unwrap();
        let parcels = a.data.mail.get_mut(&uuid_string(DUCKY)).unwrap();
        parcels.resize(36, parcels[0].clone());
        for id in 4..=39 {
            let mut listing = a.data.listings[2].clone();
            listing.id = id;
            a.data.listings.push(listing);
        }
    });
    host.command("ah");
    host.click(17);
    host.click(49);
    let mine = host.current().clone();
    assert!(mine.title.starts_with("My Trades · 2/2"));
    host.click(0);
    host.click(18);
    assert!(host.current() == &mine);
    host.right(26);
    host.click(49);
    assert!(host.current().title.starts_with("Trade Mailbox · 2/2"));
    host.click(0);
    assert!(host.current().title.starts_with("Trade Mailbox  "));
    host.click(45);
    checks.push(check(
        "My Trades page 2 → Review and Mail page 2 → Back",
        host.current().title == mine.title
            && (0..35)
                .map(smp_market_menu::product_slot)
                .all(|slot| host.current().items[slot] == mine.items[slot])
            && host.inventory("minecraft:gold_ingot") == 12,
        "Claiming the final parcel clamps Mail only",
    ));
}

fn check_search_commands(host: &mut MenuHost) {
    for (root, home, query, item) in [
        ("market", "market", "iron ingot", "minecraft:iron_ingot"),
        (
            "shop",
            "market",
            "missing | iron ingot",
            "minecraft:iron_ingot",
        ),
        ("orders", "orders", "nether rack", "minecraft:netherrack"),
        (
            "order",
            "orders",
            "missing or nether rack",
            "minecraft:netherrack",
        ),
        ("ah", "ah", "missing | iron motch", "minecraft:iron_ingot"),
    ] {
        host.reset();
        host.run(&format!("{root} help"));
        assert!(
            host.chat
                .iter()
                .flat_map(|line| &line.children)
                .any(|span| {
                    matches!(&span.style.click, Some(mod_api::text::TextClick::SuggestCommand(cmd))
                if cmd == &format!("/{home} search "))
                }),
            "{root} help"
        );
        host.command(home);
        let original = host.current().clone();
        host.command(&format!("{root} search {query}"));
        assert_eq!(host.name(44), format!("Search · {query}"));
        let results = host.current().clone();
        if home == "orders" {
            assert!(host.current().title.starts_with("Search"));
        }
        assert!(
            results
                .items
                .iter()
                .enumerate()
                .filter(|(slot, _)| *slot < 45 && slot % 9 < 7)
                .any(|(_, s)| s.as_ref().is_some_and(|s| s.item().id(host) == item)),
            "{root}"
        );
        assert!(
            !results
                .items
                .iter()
                .enumerate()
                .filter(|(slot, _)| *slot < 45 && slot % 9 < 7)
                .any(|(_, s)| s.as_ref().is_some_and(|s| s.item().id(host) == DIAMOND)),
            "{root}"
        );
        // A search opened by command has no Back button.
        assert_eq!(host.name(45), " ");
        host.dismiss();

        host.run(&format!("{root} search"));
        assert!(host.chest.is_none());
        host.reply(query);
        assert!(host.current() == &results, "{root} private reply");
        host.right(44);
        assert!(host.current() == &original, "{root} clear");
        host.run(&format!("{root} search"));
        host.cancel_prompt();
        assert!(host.current() == &original, "{root} cancel");

        host.command(&format!("{root} search missing item"));
        host.click(21);
        assert_eq!(host.name(44), "Search", "{root} reset");
    }
    host.reset();
    host.command("orders search diamond | iron ingot");
    assert_eq!(host.product_count(), 1);
    assert_eq!(host.name(0), "Diamond");
    host.right(44);
    assert!(host.current().title.starts_with("Player Trades"));
    for root in ["order", "orders", "market", "shop", "ah"] {
        for command in ["mine", "mail"] {
            host.command(if root == "ah" { "ah" } else { "market" });
            let original = host.current().clone();
            if command == "mine" {
                host.click(17);
            } else {
                host.right(26);
            }
            let target = host.current().clone();
            host.click(45);
            assert!(host.current() == &original);
            host.dismiss();
            host.command(&format!("{root} {command}"));
            assert_eq!(host.current().title, target.title);
            assert_eq!(host.current().items[..45], target.items[..45]);
            assert_eq!(host.name(45), " ");
        }
    }
    host.reset();
}

fn check_catalog_navigation(host: &mut MenuHost) {
    host.reset();
    host.command("market");
    assert_eq!(host.name(52), "Categories");
    let home = host.current().clone();
    host.click(52);
    let picker = host.current().clone();
    assert_eq!(host.name(52), "All Items");
    for slot in [8, 17, 26, 44] {
        assert_eq!(picker.items[slot], home.items[slot]);
    }
    host.click(17);
    assert_eq!(host.name(45), "Back to Categories");
    host.click(45);
    assert!(host.current() == &picker);
    host.click(52);
    assert_eq!(host.current().items[..45], home.items[..45]);
    assert_eq!(host.name(45), "Back to Categories");
    host.click(45);
    assert!(host.current() == &picker);
    host.click(45);
    assert!(host.current() == &home, "picker Back");

    host.click(44);
    host.reply("diamond");
    let results = host.current().clone();
    host.click(52);
    assert_eq!(host.name(44), "Search");
    assert_eq!(host.name(52), "All Items");
    host.click(45);
    assert!(host.current() == &results, "picker Back restores the query");
    host.click(45);
    assert!(host.current() == &home);

    host.click(52);
    let mining = (0..45)
        .find(|&slot| host.current().items[slot].is_some() && host.name(slot) == "Mining")
        .unwrap();
    host.click(mining);
    host.click(45);
    assert!(host.current() == &picker, "category Back to picker");
    host.click(45);
    assert!(host.current() == &home, "picker Back to home");

    host.click(52);
    let farming = (0..45)
        .find(|&slot| host.current().items[slot].is_some() && host.name(slot) == "Farming")
        .unwrap();
    host.click(farming);
    assert!(host.current().title.starts_with("Farming"));
    host.dismiss();
    host.command("shop");
    assert!(
        host.current() == &home,
        "a fresh command starts on All Items"
    );
    assert_eq!(host.name(45), " ");
    host.dismiss();
    host.command("orders");
    assert!(host.current().title.starts_with("Player Trades"));
    assert_eq!(host.name(45), " ");
    host.command("market diamond");
    assert_eq!(host.name(36), " ");
    host.reset();
}

fn check_public_book(host: &mut MenuHost) {
    host.reset();
    host.command("orders");
    host.click_item(DIAMOND);
    let item = host.current().clone();
    assert_eq!(host.name(40), "Order Book");
    host.click(40);
    assert_eq!(host.product_count(), 3);
    assert_eq!(host.name(0), "Buying · 185c each");
    assert_eq!(host.name(1), "Buying · 180c each");
    assert_eq!(host.name(2), "Selling · 195c each");
    assert_eq!(host.lore(2), ["20 × Diamond"]);
    let view = host.current().clone();
    host.click(2);
    assert!(host.current() == &view);
    host.right(26);
    host.click(45);
    assert!(host.current() == &view);
    host.click(45);
    assert!(host.current() == &item);

    host.creative = true;
    host.command("market diamond");
    let creative_item = host.current().clone();
    host.click(40);
    assert_eq!(host.name(0), "Buying · 185c each");
    assert_eq!(host.name(2), "Selling · 195c each");
    host.click(45);
    assert!(host.current() == &creative_item);
    host.creative = false;

    change_orders(|book| {
        book["asks"] = json!({});
        book["bids"] = json!({});
    });
    host.command("market diamond");
    assert_eq!(host.name(40), "Order Book");
    assert_eq!(host.lore(40), ["No active player orders"]);
    let window = host.window;
    host.click(40);
    assert_eq!(host.window, window);

    change_orders(|book| {
        for id in 1..=41 {
            let buy = id <= 20 || id == 41;
            // Keep the pagination fixture's distinct asks above NPC buyback.
            let price = if buy { id.min(20) } else { id + 150 };
            let mut row = json!({
                "owner": uuid_string(if id == 41 { DUCKY } else { MOTCH }),
                "owner_name": "Private",
                "item": DIAMOND, "id": id, "unit_price": price,
                "remaining_qty": 2, "total_qty": 2, "expires_ms": i64::MAX,
            });
            if buy {
                row["escrow_coins"] = (price * 2).into();
            }
            book[if buy { "bids" } else { "asks" }][id.to_string()] = row;
        }
        book["last_id"] = 41.into();
    });
    host.command("market diamond");
    host.click(40);
    assert_eq!(host.product_count(), 35);
    assert_eq!(host.name(0), "Buying · 20c each");
    assert_eq!(host.lore(0), ["4 × Diamond"]);
    assert_eq!(host.name(21), "Buying · 1–3c each");
    assert_eq!(host.lore(21), ["6 × Diamond"]);
    assert_eq!(host.name(22), "Selling · 171c each");
    assert_eq!(host.name(42), "Selling · 187–190c each");
    assert_eq!(host.lore(42), ["8 × Diamond"]);
    for slot in [48, 49] {
        assert!(host.name(slot).trim().is_empty());
    }
    let total: u32 = (0..35)
        .map(smp_market_menu::product_slot)
        .map(|slot| host.current().items[slot].as_ref().unwrap().count())
        .sum();
    assert_eq!(total, 82);
    change_orders(|book| book["bids"] = json!({}));
    host.click(45);
    host.click(40);
    assert_eq!(host.product_count(), 20);
    assert_eq!(host.name(0), "Selling · 171c each");
    assert_eq!(host.name(23), "Selling · 190c each");
    host.reset();
}

fn check_auction_controls(host: &mut MenuHost) {
    const IRON: &str = "minecraft:iron_ingot";
    host.reset();
    host.command("ah");
    host.right(52);
    let filtered = auction_page();
    host.click_item(IRON);
    assert_eq!(host.name(24), "Custom Bid");
    host.click(24);
    host.reply("299");
    host.cancel_prompt();
    assert_eq!(host.name(22), "Bid 300 coins");
    host.click(24);
    host.reply("420");
    assert_eq!(host.name(22), "Bid 420 coins");
    assert_eq!(balance(), 50_000);
    host.click(24);
    host.cancel_prompt();
    assert_eq!(host.name(22), "Bid 420 coins");
    host.reject_variants(22);
    let window = host.window;
    host.click(22);
    host.stale(window, 22);
    assert_eq!(balance(), 49_580);
    assert_eq!(auction_page(), filtered);
    host.right(17);
    assert!(host.current().title.starts_with("My Bids"));
    host.click(45);
    assert_eq!(auction_page(), filtered);
    host.command("orders mine");
    host.right(52);
    assert!(host.current().title.starts_with("My Bids"));
    assert!(host.lore(0)[0].contains("420 coins held"));
    host.click(0);
    host.click(24);
    host.reply("600");
    assert!(
        host.lore(22)
            .contains(&"Additional hold · 180 coins".to_owned())
    );
    host.click(22);
    assert_eq!(balance(), 49_400);
    assert!(host.current().title.starts_with("My Bids"));

    host.reset();
    host.command("ah");
    host.click_item(IRON);
    host.click(24);
    host.reply("900");
    auction_mutate(2, |l| {
        l.bid = Some(smp_auction::Bid {
            uuid: uuid_string(3),
            name: "Bobby".into(),
            amount: 400,
        })
    });
    host.click(22);
    assert_eq!(host.name(22), "Bid 420 coins");
    assert_eq!(balance(), 50_000);
    host.click(24);
    auction_mutate(2, |l| l.bid.as_mut().unwrap().amount = 500);
    host.reply("1,000");
    assert_eq!(host.name(22), "Bid 525 coins");
    assert_eq!(balance(), 50_000);

    host.reset();
    with_smp(|s| s.auction.as_mut().unwrap().config.sale_tax_percent = 3);
    host.command("ah search iron");
    let original = auction_page();
    host.click(8);
    assert_eq!(host.current().rows, 1);
    let window = host.window;
    menu_clicked(&mut Game::new(host), DUCKY, window, 37, 0, 0);
    assert!(host.current().title.starts_with("Choose Sale Type"));
    host.click(20);
    host.cancel_prompt();
    assert!(host.current().title.starts_with("Choose Sale Type"));
    host.click(20);
    host.reply("1,000");
    assert_eq!(host.name(31), "Start Auction");
    assert_eq!(host.name(35), "Discard Listing");
    for hours in [24, 48, 2, 6, 12, 24] {
        assert_eq!(host.name(24), format!("Duration · {hours}h"));
        assert_eq!(host.current().items[24].as_ref().unwrap().count(), hours);
        assert!(host.lore(31)[0].ends_with(&format!("· {hours}h")));
        host.click(24);
    }
    for _ in 0..3 {
        host.right(24);
    }
    assert!(host.lore(31).iter().any(|s| s.contains("970 coins")));
    assert_eq!(host.name(24), "Duration · 6h");
    host.click(20);
    host.cancel_prompt();
    assert!(host.name(20).contains("1,000 coins"));
    host.give(1, IRON, 2);
    host.click(31);
    assert_eq!(host.inventory(IRON), 2);
    host.click(35);
    assert_eq!(auction_page(), original);
    let window = host.window;
    menu_clicked(&mut Game::new(host), DUCKY, window, 82, 0, 0);
    host.click(20);
    host.reply("100");
    let window = host.window;
    host.click(31);
    host.stale(window, 31);
    assert_eq!(host.inventory(IRON), 0);
    assert_eq!(host.inventory(DIAMOND), 51);
    assert_eq!(auction_page(), original);
    host.click(8);
    let window = host.window;
    menu_clicked(&mut Game::new(host), DUCKY, window, 36, 0, 0);
    assert_eq!(host.name(24), "Sell Offer");
    host.click(24);
    host.reply("20,001");
    assert!(host.current().title.starts_with("Sell Offer"));
    assert_eq!(host.name(22), "Edit minimum · 393c each");
    assert_eq!(host.name(35), "Discard Offer");
    host.click(27);
    assert!(host.current().title.starts_with("Choose Sale Type"));
    host.click(24);
    host.reply("20,001");
    host.click(35);
    assert_eq!(host.inventory(DIAMOND), 51);
    assert_eq!(auction_page(), original);
    host.click(8);
    let window = host.window;
    menu_clicked(&mut Game::new(host), DUCKY, window, 36, 0, 0);
    host.click(24);
    host.reply("20,001");
    host.click(31);
    assert!(host.current().title.starts_with("My Sell Offers"));
    assert!(host.lore(0).contains(&"393c each".into()));
    host.click(45);
    assert_eq!(auction_page(), original);
    host.reset();
}

#[test]
fn restricting_homes_prunes_offline_visitors_and_checks_the_last_source_of_trust() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = audit_path().with_extension("claim-homes");
    let owner = uuid_string(DUCKY);
    let guest = uuid_string(MOTCH);
    let outsider = uuid_string(3);
    let at = Place {
        dimension: smp_places::OVERWORLD.into(),
        x: -0.5,
        y: 70.0,
        z: 0.0,
    };
    let other = Place {
        dimension: "minecraft:the_nether".into(),
        ..at.clone()
    };
    let free = Place {
        x: 0.5,
        ..at.clone()
    };
    smp_store::save_json(
        &dir.join("claims.json"),
        &json!({
            "chunks":{"minecraft:overworld -1 0":owner},
            "trust":{&owner:[guest]}
        }),
    )
    .unwrap();
    smp_store::save_json(
        &dir.join("places.json"),
        &json!({"homes":{
            &owner:{"mine":at}, &guest:{"base":at}, &outsider:{"old":at,"safe":other,"free":free}
        }}),
    )
    .unwrap();
    smp_store::save_json(
        &dir.join("teams.json"),
        &json!({
            "trust_team":[owner],
            "teams":{"reds":{"name":"Reds","owner":owner,"members":[owner,guest],
            "homes":{"farm":{"by":guest,"place":at},"old":{"by":outsider,"place":at}}}}
        }),
    )
    .unwrap();
    let mut smp = fixture();
    smp.claims = Claims::open(&dir, Default::default());
    smp.teams = Teams::open(&dir, Default::default());
    smp.places = Places::open(&dir, Default::default());
    teams::sync_trust(&mut smp);
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    host.command("claim settings");
    assert!(host.name(25).contains("Set homes"));
    host.click(25);
    host.dismiss();
    with_smp(|s| assert_eq!(s.places.as_ref().unwrap().homes_of(3).len(), 2));
    host.run("claim");
    with_smp(|s| {
        let p = s.places.as_ref().unwrap();
        assert_eq!(p.homes_of(3), vec![("safe".into(), other)]);
        assert_eq!(p.homes_of(DUCKY).len(), 1);
        assert_eq!(p.homes_of(MOTCH).len(), 1);
        assert_eq!(
            s.teams.as_ref().unwrap().homes_of("reds").unwrap().2.len(),
            1
        );
    });
    host.run("untrust Motch");
    with_smp(|s| assert_eq!(s.places.as_ref().unwrap().homes_of(MOTCH).len(), 1));
    host.run("claim trust-team false");
    with_smp(|s| {
        s.places.as_mut().unwrap().save(0).unwrap();
        s.teams.as_mut().unwrap().save().unwrap();
    });
    let places = Places::open(&dir, Default::default()).unwrap();
    let teams = Teams::open(&dir, Default::default()).unwrap();
    assert!(places.homes_of(MOTCH).is_empty());
    assert!(teams.homes_of("reds").unwrap().2.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn restricted_claim_refuses_both_home_commands_and_cancels_warmups() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = audit_path().with_extension("home-trips");
    smp_store::save_json(
        &dir.join("claims.json"),
        &json!({
            "chunks":{"minecraft:overworld 0 0":uuid_string(MOTCH)}
        }),
    )
    .unwrap();
    let mut smp = fixture();
    smp.claims = Claims::open(&dir, Default::default());
    smp.teams = Teams::open(&dir, Default::default());
    smp.places = Places::open(&dir, Default::default());
    teams::sync_trust(&mut smp);
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    host.run("team create Reds");
    host.run("sethome");
    host.run("team sethome base");
    host.run("team home base");
    with_smp(|s| {
        assert_eq!(s.places.as_ref().unwrap().homes_of(DUCKY).len(), 1);
        assert_eq!(s.places.as_ref().unwrap().pending.len(), 1);
        assert!(!s.claims.as_mut().unwrap().flip(MOTCH, Toggle::Homes));
        reconcile_homes(s);
    });
    for line in ["sethome", "sethome farm", "team sethome base"] {
        host.run(line);
        assert!(
            host.chat
                .last()
                .unwrap()
                .plain()
                .contains("trusted players")
        );
    }
    with_smp(|s| {
        let p = s.places.as_mut().unwrap();
        assert!(p.homes_of(DUCKY).is_empty());
        assert!(
            s.teams
                .as_ref()
                .unwrap()
                .homes_of("reds")
                .unwrap()
                .2
                .is_empty()
        );
        let teams = s.teams.as_ref().unwrap();
        let claims = s.claims.as_ref().unwrap();
        p.check_home_trips(
            |who, at| claims.allows_home(who, at),
            |who, serial, name, at| teams.still_team_home(who, serial, name, at),
            &mut Vec::new(),
        );
        assert!(p.pending.is_empty());
        // With claims switched off their rules no longer apply.
        let op = Player {
            uuid: MOTCH,
            name: "Motch".into(),
            may: crate::smp_perm::Grants::at_level(3),
        };
        s.switches.command(&op, 0, "smp off claims");
    });
    host.run("sethome farm");
    with_smp(|s| {
        assert_eq!(s.places.as_ref().unwrap().homes_of(DUCKY).len(), 1);
    });
    // A home set while claims were off doesn't outlive their return.
    let switch = |host: &mut MenuHost, line: &str| {
        let mut game = Game::new(host);
        game.acting = Some(DUCKY);
        let player = game.player_info(DUCKY).unwrap();
        let may = crate::smp_perm::Grants::at_level(3);
        perform(&mut game, &player, may, line, &mut false);
    };
    switch(&mut host, "smp on claims");
    switch(&mut host, "smp off claims");
    host.run("team sethome base");
    with_smp(|s| {
        assert_eq!(
            s.teams.as_ref().unwrap().homes_of("reds").unwrap().2.len(),
            1
        )
    });
    switch(&mut host, "smp on claims");
    with_smp(|s| {
        let homes = s.teams.as_ref().unwrap().homes_of("reds").unwrap().2;
        assert!(homes.is_empty());
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_home_goes_only_once_the_change_that_bans_it_is_saved() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = audit_path().with_extension("home-order");
    let chunks = json!({"chunks":{"minecraft:overworld 0 0":uuid_string(MOTCH)}});
    smp_store::write_json(&dir.join("claims.json"), &chunks).unwrap();
    let mut smp = fixture();
    smp.claims = Claims::open(&dir, Default::default());
    smp.teams = Teams::open(&dir, Default::default());
    smp.places = Places::open(&dir, Default::default());
    let edge = Place {
        dimension: "minecraft:overworld".into(),
        // `tp` rounds this onto the claim.
        x: -0.0004,
        y: 64.0,
        z: 4.0,
    };
    let claims = smp.claims.as_mut().unwrap();
    assert!(claims.allows_home(DUCKY, &edge));
    assert!(!claims.flip(MOTCH, Toggle::Homes));
    assert!(!claims.allows_home(DUCKY, &edge));
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    with_smp(|s| {
        let claims = s.claims.as_mut().unwrap();
        claims.flip(MOTCH, Toggle::Homes);
    });
    host.run("sethome");
    let homes = || with_smp(|s| s.places.as_ref().unwrap().homes_of(DUCKY).len());
    assert_eq!(homes(), 1);
    // Nothing can be written over a directory.
    std::fs::remove_file(dir.join("claims.json")).unwrap();
    std::fs::create_dir(dir.join("claims.json")).unwrap();
    with_smp(|s| {
        s.claims.as_mut().unwrap().flip(MOTCH, Toggle::Homes);
        reconcile_homes(s);
    });
    assert_eq!(homes(), 1);
    std::fs::remove_dir(dir.join("claims.json")).unwrap();
    with_smp(reconcile_homes);
    assert_eq!(homes(), 0);
    with_smp(|s| {
        let p = s.places.as_mut().unwrap();
        let told = p.take_notices(DUCKY);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("home \"home\" was removed"), "{told:?}");
        assert!(p.take_notices(DUCKY).is_empty());
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claims_hold_while_another_region_uses_the_smp() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    const OW: &str = "minecraft:overworld";
    let dir = audit_path().with_extension("busy-claims");
    let chunks = json!({"chunks":{"minecraft:overworld 0 0":uuid_string(DUCKY)}});
    smp_store::save_json(&dir.join("claims.json"), &chunks).unwrap();
    let mut smp = fixture();
    smp.claims = Claims::open(&dir, Default::default());
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    let mut frame_kept = |pos| {
        let mut kept = false;
        crate::claims_glue::hanging_break(&mut Game::new(&mut host), None, pos, &mut kept);
        kept
    };
    // Held as a region ticking the SMP holds it.
    let busy = STATE.lock().unwrap_or_else(|e| e.into_inner());
    assert!(!world_allows(OW, [20, 64, 4], &[[4, 64, 4]], None));
    crate::claims_glue::blast(OW, [4.5, 64.0, 8.5]);
    // The server's tick goes on, and another region has a blast of its own.
    TICKS.fetch_add(1, Ordering::Relaxed);
    std::thread::spawn(|| crate::claims_glue::blast(OW, [-3.0, 64.0, 4.0]))
        .join()
        .unwrap();
    assert!(frame_kept([4, 65, 4]));
    assert!(!frame_kept([20, 65, 8]), "free land");
    drop(busy);
    // A change is seen from the moment its holder lets go.
    with_smp(|s| s.claims = Claims::open(&dir.join("none"), Default::default()));
    assert!(world_allows(OW, [20, 64, 4], &[[4, 64, 4]], None));
    assert!(!frame_kept([4, 65, 4]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_a_left_click_lists_the_sell_offers() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut smp = fixture();
    smp.market.config.orders.enabled = true;
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    host.give(0, DIAMOND, 16);
    host.run("sell");
    let window = host.window;
    // The first hotbar slot, under the box.
    menu_clicked(&mut Game::new(&mut host), DUCKY, window, 81, 0, 0);
    let listed = || {
        with_smp(|s| {
            let e = s.economy.as_ref().unwrap();
            e.orders.entries(e.now).count()
        })
    };
    let before = listed();
    let slot = sell::LIST_OFFERS as i32;
    for (button, mode) in [(1, 0), (0, 1)] {
        menu_clicked(&mut Game::new(&mut host), DUCKY, window, slot, button, mode);
        assert_eq!(listed(), before, "button {button}, mode {mode}");
    }
    menu_clicked(&mut Game::new(&mut host), DUCKY, window, slot, 0, 0);
    assert_eq!(listed(), before + 1);
}

#[test]
fn a_saved_high_demand_sort_stays_readable_by_older_builds() {
    let dir = audit_path().with_extension("demand-prefs");
    std::fs::create_dir_all(&dir).unwrap();
    let mut menus = smp_market_menu::Menus::default();
    menus.change_profile(DUCKY).sort = smp_market_menu::Sort::Demand;
    trading::save_menus(&dir, &mut menus);
    assert!(smp_store::flush_dir(&dir).is_empty());
    let file = std::fs::read(dir.join("trading_preferences.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&file).unwrap();
    assert_eq!(saved[DUCKY.to_string()]["sort"], "Popular");
    assert_eq!(
        trading::load_menus(&dir).profiles[&DUCKY].sort,
        smp_market_menu::Sort::Demand
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn special_category_and_removable_loader_favorite_survive_market_reload() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut smp = fixture();
    smp.claims = Claims::open(&audit_path().with_extension("claims"), Default::default());
    smp.shop_config.categories = (0..18)
        .map(|i| smp_shop::Category {
            name: format!("Group {i}"),
            icon: DIAMOND.into(),
            items: smp.market.config.items.keys().cloned().collect(),
        })
        .collect();
    let dir = audit_path().with_extension("loader-prefs");
    let old = serde_json::json!({ DUCKY.to_string(): {
        "favorites": [DIAMOND],
        "filter": "Selling",
        "market_category": "Special"
    } });
    smp_store::save_json(&dir.join("trading_preferences.json"), &old).unwrap();
    smp.market_menus = trading::load_menus(&dir);
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    host.command("market");
    assert!(host.current().title.starts_with("Market"));
    host.click(53);
    for _ in 0..3 {
        host.click(11);
    }
    host.click(27);
    assert!(host.current().title.starts_with("Players Selling"));
    host.click(52);
    assert_eq!(host.name(20), "Group 5");
    assert_eq!(host.name(21), "Special");
    assert_eq!(host.name(22), "Group 12");
    host.click(21);
    assert_eq!(host.name(0), "Chunk Loader ★");
    assert_eq!(host.name(53), " ");
    host.click(45);
    host.click(45);
    assert!(host.current().title.starts_with("Players Selling"));
    host.click(52);
    host.click(21);
    assert!(host.lore(0).contains(&"Right-click to unfavorite".into()));
    host.click(0);
    host.click(18);
    assert!(host.current().title.starts_with("Special"));
    host.dismiss();
    host.command("market");
    assert!(host.current().title.starts_with("Market"));
    assert_eq!(host.name(45), " ");
    host.click(8);
    let loader = (0..2).find(|&i| host.name(i) == "Chunk Loader ★").unwrap();
    host.right(loader);
    with_smp(|s| {
        trading::save_menus(&dir, &mut s.market_menus);
        s.market_menus = trading::load_menus(&dir);
    });
    std::fs::remove_dir_all(dir).unwrap();
    host.command("market");
    assert!(host.current().title.starts_with("Market"));
    host.click(52);
    host.click(21);
    assert!(host.current().title.starts_with("Special"));
    assert_eq!(host.name(0), "Chunk Loader");
    assert!(host.lore(0).contains(&"Right-click to favorite".into()));
    host.click(8);
    assert_eq!(host.name(0), "Diamond ★");
    assert!(host.current().items[1].is_none());
}

#[test]
fn loader_checkout_delivers_a_distinct_resellable_stack_once() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut smp = fixture();
    smp.claims = Claims::open(&audit_path().with_extension("claims"), Default::default());
    smp.places =
        smp_places::Places::open(&audit_path().with_extension("places"), Default::default());
    let mut host = MenuHost::new(&smp);
    let block = "minecraft:lodestone";
    let _ = loaders::ITEM.set(host.item_key(&Identifier::parse(block).unwrap()).unwrap());
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    host.give(0, block, 1);
    with_smp(|s| {
        let places = s.places.as_mut().unwrap();
        for i in 0..36_000 {
            places.played(DUCKY, i * 1000, i == 35_999);
        }
    });
    host.command("chunkloader");
    assert!(
        host.lore(13)
            .iter()
            .any(|line| line.contains("1s of non-AFK"))
    );
    let locked_balance = balance();
    host.click(13);
    assert_eq!(balance(), locked_balance);
    with_smp(|s| s.places.as_mut().unwrap().played(DUCKY, 36_000_000, false));
    host.command("chunkloader");
    assert_eq!(host.name(13), "Buy · 500 coins");
    assert!(
        host.lore(13)
            .iter()
            .any(|line| line.contains("3×3: 250 coins/hour · 12h max"))
    );
    assert!(
        host.lore(13)
            .iter()
            .any(|line| line.contains("1×1: 100 coins/hour · 30h max"))
    );
    // Mode can change with an actionable offer already on screen.
    host.creative = true;
    host.click(13);
    assert_eq!(balance(), locked_balance);
    host.command("market");
    host.click(8);
    let favorites = host.current().clone();
    host.click(0);
    let messages = host.chat.len();
    host.click(18);
    assert!(host.chest.as_ref() == Some(&favorites));
    host.click(0);
    assert!(!host.lore(13).iter().any(|line| line.contains("Survival")));
    host.click(13);
    assert_eq!(balance(), locked_balance);
    host.click(18);
    host.command("chunkloader");
    host.dismiss();
    assert_eq!(host.chat.len(), messages);
    host.creative = false;
    host.command("market search chunk loader");
    assert_eq!(host.name(0), "Chunk Loader ★");
    host.click(0);
    let offer = host.window;
    let before = balance();
    host.click(13);
    assert_eq!(balance(), before - 500);
    host.command("market search chunk loader");
    host.stale(offer, 13);
    let mut game = Game::new(&mut host);
    game.acting = Some(DUCKY);
    let slots = game.native_player_stacks(DUCKY).unwrap();
    assert_eq!(game.native_count_items(block), 1);
    let item = slots.iter().flatten().find(|s| loaders::marked(s)).unwrap();
    assert_eq!(item.count(), 1);
    assert!(!listing::offer_eligible(&game, item));
    assert_eq!(unsellable(&game, item), None);
    let listed = whole_of(&game, item).unwrap();
    assert_eq!(listed.item, "smp:chunk_loader");
    assert!(loaders::marked(&decode_stack(&game, &listed.data).unwrap()));
}

#[test]
fn dump_bazaar_menus_snapshot() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let smp = fixture();
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    check_catalog_navigation(&mut host);
    check_search_commands(&mut host);
    check_public_book(&mut host);
    check_auction_controls(&mut host);
    for command in ["market", "ah"] {
        host.command(command);
        assert_eq!(host.name(45), " ");
        host.dismiss();
    }
    for (qty, count, active_quotes) in [
        (1, "1 Diamond", 2),
        (16, "16 Diamonds", 3),
        (64, "64 Diamonds", 4),
    ] {
        host.reset();
        host.give(0, DIAMOND, qty);
        host.command("market diamond");
        host.click(15);
        assert_eq!(host.name(16), format!("Sell All ({count})"));
        assert!(!host.lore(16).is_empty());
        assert_eq!(with_smp(|s| s.quotes[&DUCKY].len()), active_quotes);
        assert_eq!(host.name(31), "Custom Quantity");
        host.click(16);
        assert_eq!(host.inventory(DIAMOND), 0);
        // After selling all, every preset stays visible and disabled with a reason.
        for slot in [10, 12, 14, 16, 31] {
            assert_eq!(host.lore(slot), ["None in inventory"]);
        }
    }
    host.reset();
    host.give(0, DIAMOND, 64);
    change_orders(|book| book["bids"] = json!({}));
    // Replay the 70-coin stack offer against the playtest diamond curve.
    with_smp(|s| {
        s.market.config.dynamic.spread_percent = 15.0;
        s.market.config.dynamic.depth.insert(DIAMOND.into(), 16.0);
        s.market
            .book
            .items
            .entry(DIAMOND.into())
            .or_default()
            .factor = 1.0064419763272408;
    });
    host.command("ah sell 70");
    assert_eq!(host.name(24), "Edit minimum · 2c each");
    assert_eq!(
        host.lore(24),
        ["Entered · 70 coins for 64", "Rounded up · 128 coins for 64"]
    );
    assert_eq!(host.name(31), "Sell 64 Diamonds Now");
    assert_eq!(
        host.lore(31),
        [
            "Your minimum · 2c each",
            "Market · 167.7c each (avg.)",
            "You receive · 10,733 coins",
        ]
    );
    host.click(31);
    assert_eq!(balance(), 60_733);
    assert_eq!(host.inventory(DIAMOND), 0);
    assert!(host.chest.is_none());
    host.reset();
    host.give(0, DIAMOND, 64);
    host.command("ah sell 1000 1");
    assert_eq!(host.name(31), "Confirm Sell Offer");
    assert_eq!(
        host.lore(31),
        [
            "1 × Diamond @ 1,000c",
            "Fee · −30 coins",
            "If sold · 970 coins",
            "Market · Manage in My Trades"
        ]
    );
    host.click(27);
    with_smp(|s| s.market.config.orders.tax_percent = 0);
    host.command("ah sell 20001 64");
    assert_eq!(
        host.lore(31),
        [
            "64 × Diamond @ 313c",
            "If sold · 20,032 coins",
            "Market · Manage in My Trades"
        ]
    );
    host.click(27);
    with_smp(|s| s.market.config.orders.tax_percent = 3);
    host.command("ah sell 20001 64");
    assert_eq!(host.name(27), " ");
    assert!(
        host.lore(31).iter().any(|line| line.contains("313c")),
        "{:?}",
        host.lore(31)
    );
    assert_eq!(host.inventory(DIAMOND), 64);
    host.click(27);
    assert_eq!(host.inventory(DIAMOND), 64);
    host.command("ah sell 20001 64");
    host.click(31);
    assert_eq!(host.inventory(DIAMOND), 0);
    with_smp(|s| {
        assert_eq!(s.auction.as_ref().unwrap().data.listings.len(), 3);
        let e = s.economy.as_ref().unwrap();
        assert!(e.orders.entries(e.now).any(|(buy, o)| !buy
            && o.owner == uuid_string(DUCKY)
            && o.item == DIAMOND
            && o.remaining_qty == 64
            && o.unit_price == 313));
    });
    host.command("ah");
    host.click(17);
    assert!(host.current().title.starts_with("My Trades"));
    host.click_item(DIAMOND);
    assert_eq!(host.name(0), "Buy Order #1 · Diamond");
    assert_eq!(host.name(1), "Sell Offer #13 · Diamond");
    assert!(host.lore(1).contains(&"313c each".into()));
    host.reset();
    let mut screens = vec![];
    let mut checks = vec![];
    host.command("market");
    host.click(8);
    assert_eq!(host.name(21), "No favorites yet");
    host.click(21);
    host.click_item(DIAMOND);
    host.right(13);
    assert!(host.lore(13).contains(&"Right-click to unfavorite".into()));
    host.click(36);
    host.click(53);
    host.click(15);
    let market_filter = host.lore(11);
    host.click(11);
    let market_sort = host.lore(15);
    assert_ne!(host.lore(11), market_filter);
    host.click(27);
    host.command("orders");
    let public = host.current().clone();
    host.click(17);
    host.right(53);
    let private = host.current().clone();
    host.right(52);
    assert!(host.current().title.starts_with("My Bids"));
    host.command("ah");
    host.click(53);
    let auction = host.current().clone();
    host.click(52);
    assert!(host.lore(52).contains(&"▶ Buy Now".into()));
    with_smp(|s| {
        let dir = audit_path().with_extension("prefs");
        trading::save_menus(&dir, &mut s.market_menus);
        s.market_menus = trading::load_menus(&dir);
        assert!(s.market_menus.favorites(MOTCH).next().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    });
    host.command("ah");
    assert!(host.current() == &auction);
    host.command("orders");
    assert!(host.current() == &public);
    host.click(17);
    assert!(host.current() == &private);
    host.command("market");
    host.click(53);
    assert_eq!(host.lore(15), market_sort);
    assert_eq!(host.lore(11), market_filter);
    host.click(27);
    host.click(8);
    let favorites = host.current().clone();
    host.click_item(DIAMOND);
    host.click(36);
    assert!(host.current() == &favorites);
    host.right(0);
    checks.push(check(
        "Favorites and preferences survive a reload",
        host.name(21) == "No favorites yet",
        "Saved sorting, fresh filters and favorite removal",
    ));
    host.reset();
    host.command("market");
    screens.push(host.screen("01_market_main", "/market"));
    host.click(52);
    let mining_slot = (0..45)
        .find(|&slot| host.current().items[slot].is_some() && host.name(slot) == "Mining")
        .unwrap();
    host.click(mining_slot);
    screens.push(host.screen("02_market_category", "Market · Mining"));
    let mining = host.current().clone();
    checks.push(host.item_round_trip("Mining → Diamond → Back", DIAMOND));
    assert!(host.current() == &mining);
    host.click(44);
    assert!(host.chest.is_none());
    host.reply("ingot");
    screens.push(host.screen("03_market_search", "Market · Search for ingot"));

    let search = host.item_round_trip("Search → Iron Ingot → Back", "minecraft:iron_ingot");
    assert_eq!(search["passed"], true, "{search}");
    checks.push(search);

    host.command("market diamond");
    screens.push(host.screen(
        "04_bazaar_diamond_mixed",
        "/market diamond (51 in bag, mixed player + market)",
    ));
    let diamond = host.current().clone();
    assert_eq!(host.name(4), "Auctions · 1");
    host.click(4);
    assert_eq!(
        host.current().title,
        smp_style::money_title("Auctions · Diamond", balance())
    );
    let listings = host.current().clone();
    host.click(17);
    host.click(45);
    assert!(host.current() == &listings);
    host.click(45);
    checks.push(check(
        "Market item → Auctions → My Trades → Return → Back",
        host.current() == &diamond,
        "Item-specific auction list and original Diamond page restored",
    ));
    host.command("market smoker");
    screens.push(host.screen(
        "05_bazaar_smoker_zero_inv",
        "/market smoker (empty inventory, player bid)",
    ));

    // Only the edge-case snapshots override the normal book and prices.
    let original = with_smp(|smp| {
        let mut solo = smp.market.config.clone();
        solo.items.get_mut("minecraft:iron_ingot").unwrap().sell = 0;
        solo.items
            .insert("minecraft:bedrock".into(), Default::default());
        smp.economy.as_mut().unwrap().orders = book(true);
        std::mem::replace(&mut smp.market, Market::new(solo, &[]))
    });
    host.give(2, "minecraft:iron_ingot", 16);
    host.command("market iron_ingot");
    screens.push(host.screen(
        "06_bazaar_self_order_only",
        "Iron Ingot · Only Ducky bids, no Market demand",
    ));
    host.command("market bedrock");
    screens.push(host.screen(
        "07_bazaar_npc_zero",
        "Bedrock · No market prices or player orders",
    ));
    host.inner.players.get_mut(DUCKY).unwrap().slots.remove(&2);
    with_smp(|smp| {
        smp.market = original;
        smp.economy.as_mut().unwrap().orders = book(false);
    });

    host.reset();
    host.command("market");
    let home = host.current().clone();
    assert_eq!(host.name(44), "Search");
    assert_eq!(host.name(8), "Favorites");
    assert_eq!(host.name(53), "Filter & Sort");
    host.click(53);
    assert_eq!(host.name(11), "Filter");
    assert_eq!(host.name(15), "Sort");
    host.right(11);
    assert!(host.lore(11).contains(&"▶ Owned".into()));
    host.click(27);
    assert_eq!(host.product_count(), 2);
    checks.push(host.item_round_trip("Owned → Netherrack → Back", "minecraft:netherrack"));
    host.click(53);
    host.click(11);
    host.click(27);
    assert!(host.current() == &home);
    host.click(53);
    host.click(11);
    assert!(host.lore(11).contains(&"▶ Player Trades".into()));
    assert_eq!(
        host.lore(11),
        [
            "  All Items",
            "▶ Player Trades",
            "  Players Buying",
            "  Players Selling",
            "  Owned"
        ]
    );
    host.click(27);
    let player_trades = host.current().clone();
    host.command("orders");
    assert!(host.current() == &player_trades);
    assert_eq!(
        host.current().title,
        smp_style::money_title("Player Trades", balance())
    );
    assert_eq!(host.product_count(), 4);
    screens.push(host.screen(
        "08_orders_all_stacked",
        "/orders · Player Trades (7 Netherrack offers)",
    ));
    let netherrack: Vec<_> = screens.last().unwrap()["slots"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["item"] == "minecraft:netherrack")
        .collect();
    assert_eq!(netherrack.len(), 1);
    assert_eq!(netherrack[0]["count"], 1);
    let slot = netherrack[0]["slot"].as_u64().unwrap() as usize;
    assert!(host.lore(slot).contains(&"Players selling 1c".into()));
    checks.push(host.item_round_trip("Player Trades → Diamond → Back", DIAMOND));
    host.click(53);
    host.click(11);
    assert!(host.lore(11).contains(&"▶ Players Buying".into()));
    host.click(27);
    assert_eq!(host.product_count(), 2);
    let buying = host.screen("10_orders_buy_tab", "/orders · Players Buying");
    checks.push(host.item_round_trip("Players Buying → Smoker → Back", "minecraft:smoker"));
    host.click(53);
    host.click(11);
    assert!(host.lore(11).contains(&"▶ Players Selling".into()));
    host.click(27);
    assert_eq!(host.product_count(), 3);
    screens.push(host.screen("09_orders_sell_tab", "/orders · Players Selling"));
    screens.push(buying);
    checks.push(host.item_round_trip(
        "Players Selling → Netherrack → Back",
        "minecraft:netherrack",
    ));
    let public = host.current().clone();
    host.click(17);
    screens.push(host.screen("11_orders_mine", "/orders · My Trades"));
    let all_trades = host.current().clone();
    assert_eq!(host.name(45), "Back to Players Selling · page 1");
    assert_eq!(host.product_count(), 3);
    assert!(host.name(1).starts_with("Sell Offer #2"));
    assert!(host.name(2).starts_with("Buy Order #1"));
    for (side, item) in [("Buy Orders", "Diamond"), ("Sell Offers", "Cobblestone")] {
        host.click(52);
        checks.push(check(
            &format!("My Trades → {side}"),
            host.current().title.starts_with(&format!("My {side}"))
                && host.product_count() == 1
                && host.name(0).contains(item),
            "Only the selected trade type is visible",
        ));
    }
    host.right(52);
    let focused = host.current().clone();
    host.click(44);
    host.reply("diamond");
    assert_eq!(host.name(44), "Search · diamond");
    assert_eq!(host.name(45), "Back to My Buy Orders");
    host.click(45);
    assert!(host.current() == &focused);
    host.click(44);
    host.reply("diamond");
    host.click(45);
    host.right(52);
    assert!(host.current() == &all_trades);
    host.click(45);
    assert!(host.current() == &public);
    host.right(26);
    screens.push(host.screen(
        "12_orders_mail",
        "/orders · Claim Items (16 Diamonds and 12 Gold Ingots at #53)",
    ));

    for (slot, side, ids) in [
        (
            29,
            "Buy Order",
            [
                "13_create_buy_qty",
                "14_create_buy_price",
                "15_create_buy_confirm",
            ],
        ),
        (
            33,
            "Sell Offer",
            [
                "16_create_sell_qty",
                "17_create_sell_price",
                "18_create_sell_confirm",
            ],
        ),
    ] {
        host.command("market diamond");
        let mut parents = Vec::new();
        for ((click, step), id) in [(slot, "Quantity"), (10, "Unit price"), (20, "Confirm")]
            .into_iter()
            .zip(ids)
        {
            parents.push(host.current().clone());
            host.click(click);
            assert_eq!(
                host.current().title,
                smp_style::money_title(&format!("{side} · {step}"), balance())
            );
            assert_eq!(host.current().rows, 4);
            if step == "Quantity" {
                assert!(host.name(35).trim().is_empty());
                if slot == 29 {
                    for (pos, count) in [(10, 16), (12, 64), (14, 256), (16, 1024)] {
                        let icon = host.current().items[pos].as_ref().unwrap();
                        assert_eq!(icon.item().id(&host), "minecraft:paper");
                        assert_eq!(icon.count(), count);
                    }
                }
            }
            screens.push(host.screen(id, &format!("Create {side} · {step}")));
        }
        assert_eq!(
            host.name(35),
            if slot == 29 {
                "Discard Order"
            } else {
                "Discard Offer"
            }
        );
        host.click(35);
        assert!(host.current() == &parents[0]);
        for click in [slot, 10, 20] {
            host.click(click);
        }
        for expected in parents.iter().rev() {
            let from = host.current().title.clone();
            host.click(27);
            checks.push(check(
                &format!("{from} → Back"),
                host.current() == expected,
                &host.current().title,
            ));
        }
    }

    host.command("orders");
    host.click(17);
    let mine = host.current().clone();
    host.click_item("minecraft:cobblestone");
    screens.push(host.screen("19_my_order_detail", "My Trades · Review before cancelling"));
    host.click(18);
    checks.push(check(
        "My Trades → Detail → Back",
        host.current() == &mine,
        "Exact private list",
    ));
    host.right(26);
    screens.push(host.screen("20_orders_mailbox", "Orders · Mailbox"));
    host.click(45);
    checks.push(check(
        "Orders Mailbox → Back",
        host.current() == &mine,
        "Exact private list",
    ));

    host.command("ah");
    screens.push(host.screen("21_ah_list", "/ah · Auction House"));
    let ah = host.current().clone();
    host.click_item(DIAMOND);
    assert_eq!(host.name(22), "Buy for 1,200 coins");
    assert_eq!(host.current().rows, 3);
    assert_eq!(host.lore(22)[0], "8 × Diamond · 150c each");
    assert!(host.lore(22)[1].starts_with("Motch · "));
    assert!(host.name(26).trim().is_empty());
    screens.push(host.screen("22_ah_confirm", "Auction House · Review purchase"));
    host.click(18);
    checks.push(check(
        "Auction review → Back",
        host.current() == &ah,
        "Original auction listings",
    ));
    host.click_item(DIAMOND);
    host.click(18);
    assert!(host.current() == &ah);
    host.click(17);
    screens.push(host.screen("23_ah_mine", "Auction House · My Trades"));
    assert_eq!(host.name(45), "Back to Auction House");
    host.click(45);
    host.right(26);
    screens.push(host.screen("24_ah_mail", "Auction House · Mailbox"));
    host.click(45);
    checks.push(check(
        "Auction Mailbox → Back",
        host.current() == &ah,
        "Original auction listings",
    ));

    let mut chat = vec![];
    host.chat.clear();
    host.command("orders");
    host.reject_variants(26);
    host.click(26);
    let waiting = with_smp(|s| s.economy.as_ref().unwrap().orders.waiting(DUCKY));
    let diamonds = host.inventory(DIAMOND);
    checks.push(check(
        "Claim Mail",
        waiting == 0 && diamonds == 67,
        &format!("{diamonds} diamonds in inventory, {waiting} waiting"),
    ));
    chat.push(host.sample("mail claim"));
    host.command("orders mail");
    screens.push(host.screen("45_orders_mail_empty", "Orders · empty mailbox"));
    host.run("order claim");
    chat.push(host.sample("empty claim"));
    host.run("order help");
    chat.push(host.sample("order help"));

    host.reset();
    host.command("market");
    host.click(52);
    let mining_slot = (0..45)
        .find(|&slot| host.current().items[slot].is_some() && host.name(slot) == "Mining")
        .unwrap();
    host.click(mining_slot);
    host.click(53);
    checks.push(host.cycle(11, "Owned"));
    checks.push(host.cycle(15, "Z–A"));
    host.click(27);
    let category = host.current().clone();
    host.click(44);
    host.reply("diamond");
    let results = host.current().clone();
    host.click(17);
    let mine = host.current().clone();
    host.click_item(DIAMOND);
    host.click(18);
    assert!(host.current() == &mine);
    host.click(45);
    assert!(host.current() == &results);
    host.right(44);
    checks.push(check(
        "Mining → Search → My Trades → Diamond → Back → Return → Clear",
        host.current() == &category,
        "Mining and its exact preferences restored",
    ));
    host.command("orders");
    host.click(17);
    checks.push(host.cycle(52, "My Bids"));
    checks.push(host.cycle(53, "Z–A"));
    host.click(45);
    host.click(53);
    checks.push(host.cycle(11, "All Items"));
    checks.push(host.cycle(15, "Z–A"));
    host.click(27);
    for (side, item) in [
        ("Player Trades", DIAMOND),
        ("Players Buying", DIAMOND),
        ("Players Selling", "minecraft:netherrack"),
    ] {
        let parent = host.current().clone();
        assert!(parent.title.starts_with(side));
        host.click_item(item);
        let item_screen = host.current().clone();
        host.click(29);
        host.click(10);
        let prices = host.current().clone();
        let compact = host.lore(4);
        assert_eq!(compact.len(), 3);
        if side == "Players Selling" {
            assert!(compact.contains(&"Lowest offer · 1c".into()));
        } else {
            assert!(compact.contains(&"Top bid · 185c".into()));
            assert!(compact.contains(&"Lowest offer · 195c".into()));
        }
        host.click(4);
        if side == "Players Selling" {
            let book = host.screen(
                "25_netherrack_book",
                "Netherrack · 7 offers at the same price",
            );
            let lore = host.lore(4);
            assert!(lore.contains(&"Players  350 × 1c".into()));
            assert!(!lore.iter().any(|line| line.contains("fee")));
            screens.push(book);
        } else {
            let lore = host.lore(4);
            assert!(lore.contains(&"Buy Orders".into()));
            assert!(!lore.iter().any(|line| line.contains("fee")));
            assert!(lore.contains(&"Players  10 × 185c".into()));
        }
        host.click(4);
        assert!(host.current() == &prices);
        host.click(31);
        host.reply("185");
        for _ in 0..3 {
            host.click(27);
        }
        assert!(host.current() == &item_screen);
        host.click(36);
        checks.push(check(
            &format!("{side} → item → draft → Back through all steps"),
            host.current() == &parent,
            &parent.title,
        ));
        host.click(53);
        host.click(11);
        host.click(27);
    }
    host.click(53);
    assert!(host.lore(11).contains(&"▶ Owned".into()));
    host.click(11);
    assert!(host.lore(11).contains(&"▶ All Items".into()));
    host.click(27);
    host.command("ah");
    checks.push(host.cycle(52, "Auctions"));
    checks.push(host.cycle(53, "Random"));
    host.command("market smoker");
    host.reject_variants(31);
    assert_eq!(host.name(15), "Sell Instantly");
    assert_eq!(host.lore(15), ["None in inventory"]);
    host.click(15);
    checks.push(check(
        "Smoker · Price Chart gestures",
        host.maps.is_empty()
            && host.name(31) == "Price Chart"
            && host.lore(13).contains(&"Sell 42c".into()),
        "Shift, drag, middle, double and disabled Sell All issue no maps · 45c limit, 43c gross, 42c net",
    ));
    host.click(31);
    assert_eq!(host.maps.len(), 1);
    host.right(31);
    assert_eq!(host.maps.len(), 2);
    screens.push(host.screen("26_smoker_7d", "Smoker · after getting both maps at #31"));
    let header = |pic: &[u8]| pic[1280..1920].to_vec();
    let expected = smp_market_chart::render("", "", &[], smp_market::Price { buy: 44, sell: 42 });
    for pic in &host.maps {
        assert_eq!(header(pic), header(&expected));
    }
    checks.push(check(
        "One Price Chart · two direct ranges",
        host.maps[0]
            == smp_market_chart::render(
                "Smoker",
                "24H",
                &[],
                smp_market::Price { buy: 44, sell: 42 },
            )
            && host.maps[1]
                == smp_market_chart::render(
                    "Smoker",
                    "7D",
                    &[],
                    smp_market::Price { buy: 44, sell: 42 },
                ),
        "Left-click #31 gave one 24H map · right-click gave one 7D map · B:44 S:44",
    ));
    let mut charts = vec![
        json!({"id":"smoker_24h","pixels":host.maps[0]}),
        json!({"id":"smoker_7d","pixels":host.maps[1]}),
    ];
    for slot in 0..36 {
        host.give(slot, "minecraft:netherrack", 64);
    }
    host.chat.clear();
    host.click(31);
    host.right(31);
    checks.push(check(
        "No room for either chart",
        host.maps.len() == 2
            && host.chat.len() == 2
            && host
                .chat
                .iter()
                .all(|line| line.plain().contains("No room")),
        "Both ranges report full inventory without issuing another map",
    ));
    host.reset();
    with_smp(|s| s.market.config.orders.enabled = false);
    host.command("market");
    host.click(53);
    checks.push(host.cycle(11, "Owned"));
    checks.push(host.cycle(15, "Z–A"));
    checks.push(check(
        "Orders disabled",
        host.name(15) == "Sort" && host.lore(11).len() == 2,
        "Player orders skipped in reverse and forward",
    ));
    host.command("market diamond");
    host.click(11);
    assert_eq!(host.name(10), "Buy 1 Diamond");
    assert_eq!(host.lore(10), ["241c"]);
    host.click(10);
    checks.push(check(
        "Market-only settlement",
        balance() == 49_759 && host.inventory(DIAMOND) == 52,
        "Resting 195c offers ignored while Orders is disabled",
    ));
    host.reset();
    host.command("market diamond");
    host.click(11);
    host.reject_variants(16);
    let window = host.window;
    host.click(25);
    assert_eq!(host.window, window);
    assert!(with_smp(|s| !s.quotes[&DUCKY].contains_key(&25)));
    assert_eq!(host.name(16), "Buy 64 Diamonds");
    assert_eq!(host.lore(16)[0], "15,712c · 245.5c each");
    host.click(16);
    host.stale(window, 16);
    chat.push(host.sample("instant buy"));
    checks.push(check(
        "Buy 64 · mixed settlement",
        balance() == 34_288 && host.inventory(DIAMOND) == 115,
        "−15,712 coins · +64 Diamonds · old window ignored",
    ));
    host.reset();
    host.command("market diamond");
    host.click(15);
    host.reject_variants(16);
    assert_eq!(host.name(16), "Sell All (51 Diamonds)");
    assert_eq!(host.lore(16)[0], "7,726c · 151.49c each");
    host.click(16);
    chat.push(host.sample("instant sell"));
    checks.push(check(
        "Sell All · mixed settlement",
        balance() == 57_726 && host.inventory(DIAMOND) == 0,
        "+7,726 coins · −51 Diamonds",
    ));
    host.click(27);
    host.click(29);
    host.click(10);
    assert_eq!(host.name(22), "Bid 1c more · 181c");
    screens.push(host.screen(
        "50_create_buy_price_own_best",
        "Buy Order · own 180c bid after Sell All",
    ));
    checks.push(check(
        "Own-only bid · match and improve",
        host.lore(20) == ["Your Buy Order", "No other players"]
            && host.lore(22) == ["Your Buy Order · 180c", "No other players"],
        "Both controls disclose that the best remaining bid belongs to the viewer without echoing 180c on Match",
    ));
    host.click(22);
    host.reject_variants(31);
    let window = host.window;
    host.click(31);
    host.stale(window, 31);
    chat.push(host.sample("order placed"));
    host.command("orders mine");
    let verified = host.screen(
        "27_after_sale_my_orders",
        "My Trades · after selling 51 and placing 16 at 181c",
    );
    let grouped = host.current().clone();
    let group = (0..3)
        .find(|&slot| host.name(slot) == "2 Buy Orders · Diamond")
        .unwrap();
    assert_eq!(host.current().items[group].as_ref().unwrap().count(), 2);
    host.click(group);
    assert_eq!(
        host.current().items[0].as_ref().unwrap().item().id(&host),
        "minecraft:lime_banner"
    );
    assert_eq!(
        host.current().title,
        smp_style::money_title("Buy Orders · Diamond", balance())
    );
    checks.push(check(
        "Post-sale best buy + 1 → Confirm → My Trades → Diamond",
        host.name(0).contains("Buy Order #13") && balance() == 54_830,
        "Held 2,896 coins at the new best price",
    ));
    host.click(45);
    assert!(host.current() == &grouped);
    screens.push(verified);
    host.reset();
    change_orders(|book| {
        book["bids"]["11"]["unit_price"] = 175.into();
        book["bids"]["11"]["escrow_coins"] = 1750.into();
        let mut ask = book["asks"]["10"].clone();
        ask["owner"] = uuid_string(DUCKY).into();
        ask["id"] = 13.into();
        ask["unit_price"] = 190.into();
        book["asks"]["13"] = ask;
        book["last_id"] = 13.into();
    });
    host.command("orders mine");
    host.click_item(DIAMOND);
    let mixed = host.current().clone();
    for (slot, icon, name) in [
        (0, "minecraft:lime_banner", "Buy Order #1"),
        (1, "minecraft:red_banner", "Sell Offer #13"),
    ] {
        assert_eq!(
            host.current().items[slot]
                .as_ref()
                .unwrap()
                .item()
                .id(&host),
            icon
        );
        assert!(host.name(slot).starts_with(name));
        host.click(slot);
        assert!(host.name(4).starts_with(name));
        host.click(18);
        assert!(host.current() == &mixed);
    }
    for (side, own, other) in [(29, 180, 175), (33, 190, 195)] {
        host.command("market diamond");
        host.click(side);
        host.click(10);
        checks.push(check(
            &format!("Own best {own}c · next player {other}c"),
            {
                let label = if side == 29 {
                    "Your Buy Order"
                } else {
                    "Your Sell Offer"
                };
                let others = format!("Other players · {other}c");
                host.lore(20) == [label, &others]
                    && host.lore(22) == [format!("{label} · {own}c"), others]
            },
            "Match and improve identify both prices without echoing the match price",
        ));
    }
    host.reset();
    host.custom_order(true, 16, 195);
    screens.push(host.screen(
        "28_buy_immediate",
        "16 Diamonds at 195 · immediate purchase",
    ));
    change_orders(|book| book["asks"]["10"]["unit_price"] = 196.into());
    host.chat.clear();
    host.click(31);
    assert_eq!(balance(), 50_000);
    assert!(
        host.current()
            .title
            .split("  ")
            .next()
            .unwrap()
            .ends_with("Confirm")
    );
    chat.push(host.sample("changed quote"));
    let changed = host.screen("29_changed_quote", "Price changed · refreshed draft");
    assert!(host.lore(31).contains(&"16 × Diamond @ 195c".into()));
    assert!(host.lore(31).contains(&"Hold · 3,120 coins".into()));
    screens.push(changed);
    checks.push(check(
        "Changed quote requires renewed consent",
        balance() == 50_000,
        "Draft kept and no funds reserved",
    ));
    host.click(24);
    host.click(31);
    host.reply("196");
    host.click(20);
    host.click(12);
    assert!(
        host.current()
            .title
            .split("  ")
            .next()
            .unwrap()
            .ends_with("Confirm")
    );
    assert!(host.name(24).contains("196c"));
    screens.push(host.screen("30_buy_partial", "20 fill now · 44 to list"));
    host.chat.clear();
    host.click(31);
    chat.push(host.sample("partial buy order"));
    checks.push(check(
        "Partial buy · immediate and resting",
        balance() == 37_456
            && with_smp(|s| {
                let e = s.economy.as_ref().unwrap();
                e.orders.waiting(DUCKY) == 36 && e.orders.get(13).unwrap().1.remaining_qty == 44
            }),
        "20 delivered · 44 held at 196c",
    ));
    host.reset();
    host.custom_order(false, 16, 175);
    screens.push(host.screen("31_sell_partial", "Sell Offer · 10 fill now, 6 to list"));
    host.custom_order(true, 1024, 185);
    screens.push(host.screen(
        "32_insufficient_balance",
        "Insufficient funds · editable order",
    ));
    let window = host.window;
    host.click(31);
    assert_eq!(window, host.window);
    host.custom_order(true, 1, 1);
    screens.push(host.screen("33_single_coin", "One Diamond at 1 coin"));
    host.click(31);
    assert_eq!(balance(), 49_999);
    host.reset();
    host.run("order buy diamond 1 1");
    assert_eq!(balance(), 49_999);
    chat.push(host.sample("one-coin order"));
    host.reset();
    host.command("orders");
    host.click(17);
    host.click_item(DIAMOND);
    screens.push(host.screen("34_cancel_refund", "Review a Buy Order refund"));
    host.reject_variants(24);
    assert_eq!(balance(), 50_000);
    let generation = host.window;
    host.click(24);
    host.stale(generation, 24);
    chat.push(host.sample("order cancel"));
    checks.push(check(
        "My Trades · explicit cancellation",
        balance() == 51_800 && host.current().title.starts_with("My Trades"),
        "1,800 refunded exactly once",
    ));
    host.click_item("minecraft:cobblestone");
    change_orders(|data| data["asks"]["2"]["remaining_qty"] = 50.into());
    host.click(24);
    assert_eq!(host.inventory("minecraft:cobblestone"), 0);
    assert!(host.lore(24).contains(&"Return 50 × Cobblestone".into()));
    host.click(24);
    checks.push(check(
        "Partially filled cancellation refreshed",
        host.inventory("minecraft:cobblestone") == 50,
        "50 returned to inventory · 16 unrelated Diamonds still in mail",
    ));
    chat.push(host.sample("offer cancel after partial fill"));
    host.reset();
    host.command("ah");
    let list_window = host.window;
    host.click_item("minecraft:iron_ingot");
    host.stale(list_window, 20);
    host.stale(list_window, 22);
    host.stale(list_window, 25);
    host.reject_variants(22);
    screens.push(host.screen("35_ah_bid", "Auction · Review 300 coins"));
    let held_hint = "Held until outbid or settled.";
    checks.push(check(
        "First bid · hold policy",
        host.name(22) == "Bid 300 coins" && host.lore(22).last().unwrap() == held_hint,
        "300 coins shown once in the title",
    ));
    let old_review = host.window;
    auction_mutate(2, |l| {
        l.bid = Some(smp_auction::Bid {
            uuid: uuid_string(3),
            name: "Bobby".into(),
            amount: 400,
        })
    });
    host.click(22);
    host.stale(old_review, 22);
    screens.push(host.screen(
        "36_ah_bid_changed",
        "Auction · Competing bid, review the new minimum",
    ));
    checks.push(check(
        "Competing bid and stale windows",
        balance() == 50_000
            && host.name(22) == "Bid 420 coins"
            && host.lore(22).last().unwrap() == held_hint,
        "300 became 420 · nothing reserved until a fresh click",
    ));
    chat.push(host.sample("competing bid"));
    host.click(22);
    checks.push(check(
        "Bid at refreshed price",
        balance() == 49_580 && auction_page() == smp_auction::Page::home(),
        "420 reserved, list restored",
    ));
    chat.push(host.sample("auction bid"));
    host.click_item("minecraft:iron_ingot");
    screens.push(host.screen("51_ah_raise_bid", "Auction · raising your own 420 coin bid"));
    assert_eq!(host.name(22), "Bid 441 coins");
    assert_eq!(
        &host.lore(22)[2..],
        ["Already held · 420 coins", "Additional hold · 21 coins"]
    );
    host.click(22);
    checks.push(check(
        "Own bid · incremental hold",
        balance() == 49_559,
        "441 in title · 21 more coins shown and debited",
    ));
    host.click_item(DIAMOND);
    host.reject_variants(22);
    auction_mutate(1, |l| l.ends = 1);
    host.click(22);
    screens.push(host.screen("37_ah_expired", "Auction · Expired while reviewing"));
    checks.push(check(
        "Expired listing",
        balance() == 49_559 && host.name(22) == "Listing ended",
        "No purchase, Back available",
    ));
    host.reset();
    host.admin = true;
    host.command("ah");
    let list_window = host.window;
    host.click_item(DIAMOND);
    host.stale(list_window, 25);
    let review = host.window;
    host.click(25);
    host.stale(review, 22);
    host.reject_variants(22);
    screens.push(host.screen("38_ah_staff_review", "Auction · Staff cancellation review"));
    assert!(with_smp(|s| s
        .auction
        .as_ref()
        .unwrap()
        .listing(1)
        .is_some()));
    host.click(22);
    checks.push(check(
        "Staff cancellation requires fresh review",
        with_smp(|s| s.auction.as_ref().unwrap().listing(1).is_none()) && balance() == 50_000,
        "Stale staff and confirmation clicks ignored",
    ));
    host.reset();
    host.command("ah");
    host.click(17);
    let before = host.current().clone();
    host.click(0);
    screens.push(host.screen("39_ah_withdraw", "My Trades · Withdrawal review"));
    host.click(18);
    assert!(host.current() == &before);
    host.click(0);
    host.reject_variants(22);
    host.click(22);
    checks.push(check(
        "Withdraw only the selected listing",
        host.inventory("minecraft:emerald") == 4 && host.inventory("minecraft:gold_ingot") == 0,
        "12 gold ingots remain in Auction Mail",
    ));
    chat.push(host.sample("auction withdrawal"));
    host.click(26);
    chat.push(host.sample("auction claim"));
    assert_eq!(host.inventory("minecraft:gold_ingot"), 12);
    host.reset();
    with_smp(|s| {
        let a = s.auction.as_mut().unwrap();
        for id in 4..=38 {
            let mut l = a.data.listings[0].clone();
            l.id = id;
            l.price += id as i64;
            a.data.listings.push(l);
        }
    });
    host.command("ah");
    host.right(53);
    let unsearched = auction_page();
    host.click(44);
    host.reply("diamond");
    host.click(49);
    let filtered = auction_page();
    host.click(49);
    assert_eq!(auction_page().index(), 0);
    host.click(48);
    assert_eq!(auction_page(), filtered);
    assert!(matches!(
        filtered,
        smp_auction::Page::List(
            smp_auction::Filter::Search { .. },
            smp_auction::Sort::Random(_),
            1
        )
    ));
    screens.push(host.screen("40_ah_random_page_2", "Auctions · diamond · random page 2"));
    for (slot, name) in [(0, "Review"), (17, "Mine"), (26, "Mail")] {
        if slot == 26 {
            host.right(slot);
        } else {
            host.click(slot);
        }
        host.click(if slot == 0 { 18 } else { 45 });
        checks.push(check(
            &format!("Auction filtered page 2 → {name} → Back"),
            auction_page() == filtered,
            "Search, random seed and page restored",
        ));
    }
    host.click(17);
    assert_eq!(host.name(45), "Back to Auctions · diamond");
    host.click(45);
    assert_eq!(auction_page(), filtered);
    host.right(44);
    assert_eq!(auction_page(), unsearched);
    host.reset();
    with_smp(|s| {
        let mining = &mut s.shop_config.categories[1];
        for i in 0..35 {
            let item = format!("minecraft:test_ingot_{i:02}");
            mining.items.push(item.clone());
            s.market
                .config
                .items
                .insert(item, smp_market::Price { buy: 100, sell: 25 });
        }
        host = MenuHost::new(s);
    });
    host.command("market");
    host.click(52);
    let mining_slot = (0..45)
        .find(|&slot| host.current().items[slot].is_some() && host.name(slot) == "Mining")
        .unwrap();
    host.click(mining_slot);
    host.click(53);
    host.click(15);
    host.click(27);
    host.click(49);
    let category2 = host.current().clone();
    assert!(category2.title.split("  ").next().unwrap().ends_with("2/2"));
    host.click(0);
    host.click(36);
    assert!(host.current() == &category2);
    host.click(44);
    host.reply("ingot");
    host.click(49);
    assert!(
        host.current()
            .title
            .split("  ")
            .next()
            .unwrap()
            .ends_with("2/2")
    );
    let search = host.current().clone();
    host.click(0);
    host.click(36);
    assert!(host.current() == &search);
    host.click(45);
    checks.push(check(
        "Category page 2 → Search → Item → Back ×2",
        host.current() == &category2,
        "Sorted Mining page 2 restored",
    ));
    let ids = with_smp(|s| {
        s.market
            .config
            .items
            .keys()
            .take(37)
            .cloned()
            .collect::<Vec<_>>()
    });
    change_orders(|book| {
        let mut row = book["asks"]["10"].clone();
        book["asks"] = json!({});
        book["bids"] = json!({});
        book["last_id"] = 37.into();
        for (i, id) in ids.iter().enumerate() {
            row["item"] = id.clone().into();
            row["id"] = (i + 1).into();
            row["owner"] = uuid_string(DUCKY).into();
            book["asks"][(i + 1).to_string()] = row.clone();
        }
    });
    host.command("orders");
    let first = host.current().clone();
    assert_eq!(
        first.title,
        smp_style::money_title("Player Trades · 1/2", balance())
    );
    assert_eq!(host.product_count(), 35);
    assert_eq!(host.name(48), "Previous page · 2");
    host.click(48);
    assert_eq!(host.name(49), "Next page · 1");
    host.click(49);
    assert!(host.current() == &first);
    host.click(49);
    assert_eq!(host.product_count(), 2);
    host.click(48);
    assert!(host.current() == &first);
    host.click(53);
    host.click(11);
    host.click(11);
    host.click(27);
    host.click(49);
    let orders2 = host.current().clone();
    assert_eq!(
        orders2.title,
        smp_style::money_title("Players Selling · 2/2", balance())
    );
    host.click(0);
    host.click(36);
    assert!(host.current() == &orders2);
    host.click(17);
    let all_trades = host.current().clone();
    assert_eq!(
        all_trades.title,
        smp_style::money_title("My Trades · 1/2", balance())
    );
    assert_eq!(host.product_count(), 35);
    assert_eq!(host.name(48), "Previous page · 2");
    host.click(48);
    assert_eq!(host.product_count(), 3);
    assert_eq!(host.name(49), "Next page · 1");
    host.click(49);
    assert!(host.current() == &all_trades);
    host.click(52);
    host.click(52);
    host.click(49);
    let mine2 = host.current().clone();
    assert_eq!(
        mine2.title,
        smp_style::money_title("My Sell Offers · 2/2", balance())
    );
    host.click(0);
    host.click(18);
    assert!(host.current() == &mine2);
    host.right(52);
    host.right(52);
    assert!(host.current() == &all_trades);
    host.click(45);
    assert!(host.current() == &orders2);
    host.click(0);
    change_orders(|book| {
        for id in 36..=37 {
            book["asks"]
                .as_object_mut()
                .unwrap()
                .remove(&id.to_string());
        }
    });
    host.click(36);
    checks.push(check(
        "Public and private page 2 → Back · disappearing final row",
        host.current().title == smp_style::money_title("Players Selling", balance())
            && host.product_count() == 35,
        "Exact parent until the second page empties, then clamp",
    ));
    host.reset();
    host.command("market diamond");
    host.click(33);
    let quantity = host.current().clone();
    host.click(31);
    host.reply("52");
    assert!(host.chest.is_none());
    host.cancel_prompt();
    checks.push(check(
        "Sell Offer · invalid custom quantity",
        host.current() == &quantity,
        "Only 51 Diamonds eligible · quantity step preserved",
    ));
    host.reset();
    for (command, prompt, kind) in [
        ("market", 44, "Market search"),
        ("orders", 44, "Orders search"),
        ("ah", 44, "Auction search"),
        ("market diamond", 31, "Quantity"),
        ("market diamond", 31, "Price"),
    ] {
        host.command(command);
        if prompt == 31 {
            host.click(29);
            if kind == "Price" {
                host.click(10);
            }
        }
        let parent = host.current().clone();
        host.click(prompt);
        let old = host.window;
        menu_closed(&mut Game::new(&mut host), DUCKY, old);
        host.reply("cancel");
        assert!(crate::smp_chat::take().is_empty());
        assert!(host.current() == &parent);
        host.click(prompt);
        host.cancel_prompt();
        assert!(host.current() == &parent);
        host.click(prompt);
        host.reply(if prompt == 31 { "-2" } else { "§a" });
        assert!(host.chest.is_none());
        host.cancel_prompt();
        assert!(host.current() == &parent);
        host.click(prompt);
        with_smp(|s| s.navigation.prompts.get_mut(&DUCKY).unwrap().expires = 0);
        host.reply("9");
        assert!(host.chest.is_none());
        assert!(with_smp(|s| !s.navigation.prompts.contains_key(&DUCKY)));
        for replacement in ["orders", "ah", "market"] {
            host.command(command);
            if prompt == 31 {
                host.click(29);
                if kind == "Price" {
                    host.click(10);
                }
            }
            host.click(prompt);
            host.command(replacement);
            host.dismiss();
            assert!(with_smp(|s| !s.navigation.prompts.contains_key(&DUCKY)));
        }
        host.command(command);
        if prompt == 31 {
            host.click(29);
            if kind == "Price" {
                host.click(10);
            }
        }
        host.click(prompt);
        host.reply(if prompt == 31 { "16" } else { "diamond" });
        if prompt == 31 {
            assert!(host.current().title.split("  ").next().unwrap().ends_with(
                if kind == "Price" {
                    "Confirm"
                } else {
                    "Unit price"
                }
            ));
        } else {
            assert!(host.name(44).contains("diamond"));
            host.right(44);
            assert!(host.current() == &parent);
        }
        host.dismiss();
        checks.push(check(
            &format!("{kind} · prompt lifecycle"),
            with_smp(|s| !s.navigation.prompts.contains_key(&DUCKY)),
            "Private cancel, [Cancel], retry, expiry, replacement and close restore safely",
        ));
    }
    host.reset();
    with_smp(|s| s.teams = Teams::open(&audit_path().with_extension("teams"), Default::default()));
    host.run("team create Ducks");
    host.run("tc");
    host.command("market");
    let market = host.current().clone();
    host.click(44);
    host.reply("team rally");
    assert!(host.name(44).contains("team rally"));
    with_smp(|s| teams::tick(&mut Game::new(&mut host), s, false, crate::now_ms()));
    assert!(!host.chat.iter().any(|line| line.plain().contains("[Team]")));
    assert!(crate::smp_chat::take().is_empty());
    host.click(45);
    checks.push(check(
        "Private prompt takes priority over team chat",
        host.current() == &market,
        "Search stays private and Back returns to Market",
    ));
    for command in ["market", "orders", "ah"] {
        host.reset();
        host.command(command);
        host.click(44);
        host.reply("no such listing");
        let empty = 21;
        assert!(host.name(empty).starts_with("No matching"));
        assert!(!host.lore(empty).is_empty());
        screens.push(host.screen(&format!("empty_{command}"), "One-click reset"));
        host.click(empty);
        checks.push(check(
            &format!("/{command} · one-click reset"),
            host.name(44) == "Search" && host.current().items[0].is_some(),
            "Clear the query and show results",
        ));
    }
    host.reset();
    host.command("orders");
    host.click(44);
    player_left(DUCKY);
    with_smp(|s| clear_trading_sessions(&mut Game::new(&mut host), s, crate::now_ms()));
    checks.push(check(
        "Disconnect clears input",
        with_smp(|s| !s.navigation.prompts.contains_key(&DUCKY)),
        "No reply survives disconnect",
    ));
    host.reset();
    host.command("market");
    host.click(44);
    let first = with_smp(|s| s.navigation.prompts[&DUCKY].token);
    host.command("market");
    host.click(44);
    host.run(&format!("market input {first} diamond"));
    assert!(host.chest.is_none());
    host.reply("iron");
    host.click(44);
    host.reply("diamond");
    host.right(44);
    checks.push(check(
        "Single-use search and query replacement",
        host.name(44) == "Search" && host.current().title.starts_with("Market"),
        "Stale reply rejected and clear restores original scope",
    ));
    host.reset();
    for i in 0..36 {
        host.give(i, "minecraft:netherrack", 64);
    }
    host.command("orders");
    screens.push(host.screen(
        "46_orders_inventory_full",
        "Orders · full inventory before claiming",
    ));
    assert_eq!(host.name(26), "Mailbox · 28 waiting");
    assert!(host.lore(26).contains(&"Free inventory space first".into()));
    assert!(
        host.lore(26)
            .contains(&"Right-click to view mailbox".into())
    );
    host.click(26);
    chat.push(host.sample("full order claim"));
    assert_eq!(host.inventory(DIAMOND), 0);
    host.give(0, DIAMOND, 56);
    host.command("orders");
    assert!(host.lore(26).contains(&"Fits now · 8 of 28".into()));
    screens.push(host.screen("53_orders_partial_capacity", "Orders · room for 8 of 28"));
    host.click(26);
    chat.push(host.sample("partial order claim"));
    host.right(26);
    screens.push(host.screen(
        "41_partial_mail",
        "Orders · 8 Diamonds remain after a partial claim",
    ));
    assert_eq!(host.inventory(DIAMOND), 64);
    host.click(45);
    host.click(17);
    host.click_item("minecraft:cobblestone");
    host.click(24);
    chat.push(host.sample("overflow cancel"));
    checks.push(check(
        "Full, partial and overflow · order custody",
        with_smp(|s| s.economy.as_ref().unwrap().orders.waiting(DUCKY) == 72),
        "8 unclaimed Diamonds + 64 returned Cobblestone",
    ));
    host.reset();
    host.command("market diamond");
    host.click(31);
    let diamond_header = smp_market_chart::render(
        "",
        "",
        &[],
        smp_market::Price {
            buy: 195,
            sell: 180,
        },
    );
    assert_eq!(header(&host.maps[0]), header(&diamond_header));
    charts.push(json!({"id":"diamond_24h","pixels":host.maps[0]}));
    host.click(11);
    host.click(16);
    host.click(27);
    screens.push(host.screen("49_bazaar_diamond_after_fill", "Diamond · after buying 64"));
    assert_eq!(
        host.maps.len(),
        2,
        "carried 24H map refreshed after purchase"
    );
    host.right(31);
    assert_eq!(header(&host.maps[1]), header(&host.maps[2]));
    charts.push(json!({"id":"diamond_after_fill_7d","pixels":host.maps[2]}));
    checks.push(check(
        "Chart after fill",
        host.lore(13)
            .starts_with(&["Buy 300c".into(), "Sell 198c".into()])
            && header(&host.maps[1])
                == header(&smp_market_chart::render(
                    "",
                    "",
                    &[],
                    smp_market::Price {
                        buy: 300,
                        sell: 198,
                    },
                )),
        "Menu and 7D map agree at B:300 S:198 after taking 64",
    ));
    host.reset();
    let now = crate::now_ms();
    for (i, price) in [195, 190, 200, 202, 196, 209, 205].into_iter().enumerate() {
        change_orders(|book| book["asks"]["10"]["unit_price"] = price.into());
        with_smp(|s| {
            s.market.tick_with_orders(
                now - (6 - i as i64) * smp_market_prices::MINUTE_MS,
                s.economy.as_ref().ok(),
            );
        });
    }
    host.command("market diamond");
    host.click(31);
    let samples = with_smp(|s| {
        s.market
            .history(DIAMOND, smp_market_prices::Span::Minute)
            .len()
    });
    checks.push(check(
        "Diamond · sampled 24H history",
        samples == 6
            && host.maps[0][20 * 128..].contains(&smp_market_chart::UP)
            && host.maps[0][20 * 128..].contains(&smp_market_chart::DOWN),
        "Six completed minute samples plus the current quote",
    ));
    charts.push(json!({"id":"diamond_history_24h","pixels":host.maps[0],"samples":samples}));
    host.reset();
    with_smp(|s| {
        s.market.config.items.get_mut(DIAMOND).unwrap().buy = 0;
        s.market.config.guard.daily_items.insert(DIAMOND.into(), 0);
    });
    change_orders(|book| {
        book["asks"]["10"]["owner"] = uuid_string(DUCKY).into();
        book["bids"].as_object_mut().unwrap().remove("11");
    });
    host.command("market diamond");
    host.click(11);
    let own = host.screen(
        "42_self_ask_daily_limit",
        "Self-only offer · daily Market sale limit",
    );
    assert!(
        own.to_string()
            .contains("You can’t fill your own Sell Offer")
    );
    screens.push(own);
    host.click(27);
    host.click(15);
    assert!(
        host.screen("sell_limit", "Sell limit")
            .to_string()
            .contains("Sell limit reached")
    );
    host.click(27);
    host.click(31);
    charts.push(json!({"id":"self_only_24h","pixels":host.maps[0]}));
    change_orders(|book| book["asks"]["10"]["owner"] = uuid_string(MOTCH).into());
    host.command("market diamond");
    host.click(11);
    screens.push(host.screen(
        "43_partial_supply",
        "Only 20 Diamonds available · fixed presets stay exact",
    ));
    let window = host.window;
    host.click(16);
    assert_eq!(window, host.window);
    host.command("market");
    host.click(53);
    host.click(11);
    host.click(11);
    host.click(11);
    assert!(host.lore(11).contains(&"▶ Players Selling".into()));
    host.click(15);
    host.click(15);
    host.click(15);
    host.click(27);
    assert!(
        host.current()
            .items
            .iter()
            .flatten()
            .any(|s| s.item().id(&host) == DIAMOND)
    );
    let before = host.current().clone();
    let at = before
        .items
        .iter()
        .enumerate()
        .find(|(slot, v)| {
            *slot < 45 && slot % 9 < 7 && v.as_ref().is_some_and(|s| s.item().id(&host) == DIAMOND)
        })
        .map(|(slot, _)| slot)
        .unwrap();
    change_orders(|book| book["asks"]["10"]["expires_ms"] = 1.into());
    host.click(at);
    host.click(11);
    checks.push(check(
        "Players Selling filter and immutable row identity",
        host.current().title == smp_style::money_title("Buy Instantly", balance())
            && host.name(10) == "Buy 1"
            && host.lore(10) == ["None for sale"],
        "Drawn Diamond still opens after its last offer expires",
    ));
    host.reset();
    change_orders(|book| {
        book["asks"].as_object_mut().unwrap().remove("10");
        for i in 0..7 {
            let id = 13 + i;
            book["asks"][id.to_string()] = json!({"id":id,"owner":uuid_string(MOTCH),"item":DIAMOND,"remaining_qty":2,"total_qty":2,"unit_price":190+i,"expires_ms":i64::MAX});
        }
        book["last_id"] = 19.into();
    });
    host.command("market diamond");
    host.click(29);
    host.click(10);
    host.click(4);
    let deep = host.screen(
        "44_seven_levels",
        "Seven distinct price levels · exact mixed quote",
    );
    screens.push(deep);
    assert!(host.lore(4).contains(&"3 more price levels".into()));
    host.command("market diamond");
    host.click(11);
    assert_eq!(host.name(13), "Buy 16 Diamonds");
    let quoted = host.lore(13)[0].clone();
    host.click(13);
    checks.push(check(
        "Seven player levels plus Market",
        host.inventory(DIAMOND) == 67
            && quoted.starts_with(&format!("{}c · ", Economy::number(50_000 - balance()))),
        "All player subtotals and Market matched settlement",
    ));
    host.reset();
    host.command("market diamond");
    host.click(11);
    let old = host.window;
    change_orders(|book| book["asks"]["10"]["unit_price"] = 210.into());
    with_smp(|s| refresh_market_items(&mut Game::new(&mut host), s, DUCKY, crate::now_ms()));
    host.stale(old, 10);
    checks.push(check(
        "Minute refresh rotates changed quotes",
        balance() == 50_000 && host.name(10) == "Buy 1 Diamond" && host.lore(10) == ["210c"],
        "No old click authorized the new price",
    ));
    host.reset();
    host.command("ah");
    host.click_item(DIAMOND);
    host.reject_variants(22);
    host.click(22);
    chat.push(host.sample("auction purchase"));
    checks.push(check(
        "Auction purchase",
        balance() == 48_800 && host.inventory(DIAMOND) == 59,
        "1,200 paid for 8 Diamonds",
    ));
    host.run("ah help");
    chat.push(host.sample("auction help"));
    host.run("market help");
    chat.push(host.sample("market help"));
    host.command("market");
    host.click(44);
    chat.push(host.sample("private search prompt"));
    check_populated_auction(&mut host, &mut screens, &mut checks);
    check_mailboxes(&mut host, &mut screens, &mut checks, &mut chat);
    for (event, item, money) in [
        ("auction purchase", "8 × Diamond", Some("1,200 coins")),
        ("auction bid", "16 × Iron Ingot", Some("420 coins")),
        ("auction withdrawal", "4 × Emerald", None),
        ("auction claim", "12 × Gold Ingot", None),
    ] {
        let sample = chat.iter().find(|sample| sample["event"] == event).unwrap();
        let runs: Vec<_> = sample["lines"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|line| line["runs"].as_array().unwrap())
            .collect();
        checks.push(check(
            &format!("{event} · receipt"),
            runs.iter()
                .any(|r| r["text"] == item && r["bold"] == true && r["color"] == "white")
                && money.is_none_or(|amount| {
                    runs.iter()
                        .any(|r| r["text"] == amount && r["color"] == "red")
                }),
            item,
        ));
    }
    let recovery_links = [
        ("full auction claim", "/ah claim"),
        ("partial auction claim", "/ah claim"),
        ("full order claim", "/order claim"),
        ("partial order claim", "/order claim"),
        ("partial buy order", "/order claim"),
        ("overflow cancel", "/order claim"),
    ];
    let valid_links = recovery_links.iter().all(|&(event, command)| {
        let sample = chat.iter().find(|sample| sample["event"] == event).unwrap();
        let recovery = sample["lines"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|line| line["runs"].as_array().unwrap())
            .find(|span| span["text"] == "[Claim]")
            .unwrap();
        recovery["click"] == format!("RunCommand({command:?})")
            && recovery["bold"] == true
            && recovery["color"] == "green"
    });
    checks.push(check(
        "Claim recovery buttons",
        valid_links,
        "All six recovery links target the store that holds the items",
    ));
    let mut selectors = 0;
    for screen in &screens {
        let slots = screen["slots"].as_array().unwrap();
        let title = screen["title"].as_str().unwrap();
        for cell in slots {
            let name = cell["name"].as_str().unwrap();
            if name == "Search" || name.starts_with("Search · ") {
                assert_eq!(cell["slot"], 44);
                assert_eq!(cell["item"], "minecraft:spyglass");
            }
            if name == "Categories" {
                assert_eq!(cell["slot"], 52);
                assert_eq!(cell["item"], "minecraft:bookshelf");
            }
            let icon = match name {
                "Type" => "bell",
                "Filter" | "Side" => "hopper",
                "Sort" => "comparator",
                _ => continue,
            };
            if name == "Type" {
                assert_eq!(cell["slot"], 52);
            } else if name == "Sort" && screen["rows"] == 6 {
                assert_eq!(cell["slot"], 53);
            }
            selectors += 1;
            assert_eq!(cell["item"], format!("minecraft:{icon}"));
            assert_eq!(cell["color"], "white");
            let options = cell["lore"].as_array().unwrap();
            assert!(options.len() >= 2);
            let mut active = 0;
            for option in options {
                let text = option[0].as_str().unwrap();
                if text.starts_with("▶ ") {
                    active += 1;
                    assert_eq!(option[1], "aqua");
                } else {
                    assert!(text.starts_with("  "));
                    assert_eq!(option[1], "gray");
                }
            }
            assert_eq!(active, 1);
        }
        if title.starts_with("Auction House") || title.starts_with("AH ·") {
            assert!(slots.iter().any(|c| c["slot"] == 8
                && c["name"] == "Create Listing"
                && c["item"] == "minecraft:writable_book"));
        }
        let back = match screen["rows"].as_u64().unwrap() {
            3 => 18,
            4 => 27,
            5 => 36,
            6 => 45,
            rows => panic!("unexpected row count {rows}"),
        };
        // A root screen keeps a blank pane there; a Back control is an arrow.
        if let Some(cell) = slots.iter().find(|c| c["slot"] == back)
            && cell["name"].as_str().is_some_and(|n| n.trim() != "")
            && cell["item"] == "minecraft:arrow"
        {
            assert!(
                cell["name"].as_str().unwrap().starts_with("Back to "),
                "{}",
                screen["id"]
            );
        }
    }
    checks.push(check(
        "Shared selectors",
        selectors > 0,
        &format!("{selectors} selector icons and active option colors"),
    ));
    checks.push(check(
        "Shared Back controls",
        screens.len() >= 24,
        "A Back arrow at the start of a footer names where it returns",
    ));
    checks.push(check(
        "Styled feedback",
        chat.iter().all(|sample| {
            sample["lines"].as_array().unwrap().iter().all(|l| {
                l["runs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|run| run["color"].is_string())
            })
        }),
        "Captured player messages and click actions",
    ));

    let dump =
        json!({"screens":screens,"navigation_checks":checks,"chat_samples":chat,"charts":charts});
    if let Ok(path) = std::env::var("SMP_MENU_DUMP_PATH") {
        std::fs::write(path, serde_json::to_vec_pretty(&dump).unwrap()).unwrap();
    }
}

#[test]
fn instant_market_ux_consistency_and_custom_confirm_price_lock() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut smp = fixture();
    // Configure a sub-1c sell item (clay_ball: base buy 1c, sell 0.58c via factor/depth or base 1 with spread).
    smp.market.config.items.insert(
        "minecraft:clay_ball".into(),
        crate::smp_market::Price { buy: 1, sell: 1 },
    );
    smp.market.config.dynamic.spread_percent = 45.0;
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };

    // 1. Item page Sell Instantly greys out with concise reason when held == 0.
    host.inner.players.get_mut(DUCKY).unwrap().slots.clear();
    host.command("market clay_ball");
    let item_window = host.window;
    assert_eq!(host.name(15), "Sell Instantly");
    assert_eq!(
        host.current().items[15].as_ref().unwrap().item().id(&host),
        "minecraft:gray_concrete"
    );
    assert_eq!(host.lore(15), ["None in inventory"]);
    host.click(15);
    assert_eq!(
        host.window, item_window,
        "disabled Sell Instantly must not open"
    );

    // 2. Item page Sell Instantly greys out with 2-line reason when 1 item pays < 1c.
    host.give(0, "minecraft:clay_ball", 1);
    host.command("market clay_ball");
    let one_window = host.window;
    assert_eq!(
        host.current().items[15].as_ref().unwrap().item().id(&host),
        "minecraft:gray_concrete"
    );
    assert_eq!(host.lore(15), ["0.54c each", "Need at least 2 to sell"]);
    host.click(15);
    assert_eq!(host.window, one_window);

    // 3. With 12 Clay Balls, Sell Instantly is red with total payout and opens a consistent 4-row menu.
    host.give(0, "minecraft:clay_ball", 12);
    host.command("market clay_ball");
    assert_eq!(
        host.current().items[15].as_ref().unwrap().item().id(&host),
        "minecraft:red_concrete"
    );
    assert!(
        host.lore(15)[0].starts_with("Sell ") && host.lore(15)[0].ends_with('c'),
        "{:?}",
        host.lore(15)
    );
    host.click(15);
    assert!(host.current().title.starts_with("Sell Instantly"));
    // All 4 presets are visible on row 2 (10, 12, 14, 16) + Custom Quantity sign at 31.
    assert_eq!(host.name(10), "Sell 1");
    assert_eq!(host.lore(10), ["0.54c each", "Need at least 2 to sell"]);
    assert_eq!(host.name(12), "Sell 16");
    assert_eq!(host.lore(12), ["Only 12 in inventory"]);
    assert_eq!(host.name(14), "Sell 64");
    assert_eq!(host.lore(14), ["Only 12 in inventory"]);
    assert!(
        host.name(16).starts_with("Sell 11 of 12 ") || host.name(16).starts_with("Sell All (12 "),
        "{}",
        host.name(16)
    );
    assert_eq!(host.name(31), "Custom Quantity");
    assert_eq!(host.lore(31), ["12 available"]);

    // 4. Custom Sell Instantly refuses 0c qty (1) cleanly without taking items, then confirms 6.
    host.chat.clear();
    host.click(31);
    host.reply("1");
    assert!(
        host.chat
            .iter()
            .any(|l| l.plain().contains("0.54c each") && l.plain().contains("Need at least 2")),
        "{:?}",
        host.chat
    );
    assert_eq!(host.inventory("minecraft:clay_ball"), 12);
    host.chat.clear();
    host.reply("6");
    assert!(
        host.current().title.starts_with("Confirm Sell"),
        "{}",
        host.current().title
    );
    assert!(host.name(13).starts_with("Sell 6 "));
    assert_eq!(host.name(31), "Change Quantity");
    assert_eq!(host.lore(31), ["Current · 6"]);
    // A clay ball pays 0.54c: six pay 3c, and all twelve together 6c.
    let before = balance();
    host.click(13);
    assert_eq!(host.inventory("minecraft:clay_ball"), 6);
    assert_eq!(balance() - before, 3);
    // Selling the remaining 6 never earns more in total than selling 12 together.
    host.click(13);
    assert_eq!(host.inventory("minecraft:clay_ball"), 0);
    assert_eq!(balance() - before, 6);

    // 5. Custom Buy Instantly opens price-locked Confirm and prints a clear chat error on price change.
    host.reset();
    host.command("market diamond");
    host.click(11);
    assert!(host.current().title.starts_with("Buy Instantly"));
    assert_eq!(host.name(31), "Custom Quantity");
    host.click(31);
    host.reply("5");
    assert!(
        host.current().title.starts_with("Confirm Buy"),
        "{}",
        host.current().title
    );
    assert_eq!(host.name(13), "Buy 5 Diamonds");
    let before_buy = balance();
    // Simulate another player raising the lowest Sell Offer price before Confirm is clicked.
    change_orders(|book| book["asks"]["10"]["unit_price"] = 199.into());
    host.chat.clear();
    host.click(13);
    assert_eq!(balance(), before_buy, "must not execute at worse price");
    assert!(
        host.chat
            .last()
            .is_some_and(|l| l.plain().contains("Price changed. Review the new quote.")),
        "{:?}",
        host.chat
    );
    // Clicking Confirm again now executes cleanly at the refreshed quote.
    host.click(13);
    assert_eq!(balance(), before_buy - 5 * 199);

    // 6. Buy Order · Quantity and Sell Offer · Quantity share the exact row-2 + row-4 layout.
    host.reset();
    host.give(0, DIAMOND, 20);
    host.command("market diamond");
    host.click(29);
    assert_eq!(host.name(10), "16 items");
    assert_eq!(host.name(12), "64 items");
    assert_eq!(host.name(14), "256 items");
    assert_eq!(host.name(16), "1,024 items");
    assert_eq!(host.name(31), "Custom Quantity");
    host.click(27);
    host.click(33);
    assert_eq!(host.name(10), "16 items");
    assert_eq!(host.name(12), "64 items");
    assert_eq!(
        host.current().items[12].as_ref().unwrap().item().id(&host),
        "minecraft:gray_concrete"
    );
    assert_eq!(host.name(14), "256 items");
    assert_eq!(host.name(16), "All (20)");
    assert_eq!(host.name(31), "Custom Quantity");
}

#[test]
fn clicking_an_inventory_item_in_market_opens_its_page_or_reports_in_chat() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut smp = fixture();
    smp.claims = Claims::open(&audit_path().with_extension("claims"), Default::default());
    smp.places =
        smp_places::Places::open(&audit_path().with_extension("places"), Default::default());
    let mut host = MenuHost::new(&smp);
    let _ = loaders::ITEM.set(
        host.item_key(&Identifier::parse("minecraft:lodestone").unwrap())
            .unwrap(),
    );
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };

    host.inner.players.get_mut(DUCKY).unwrap().slots.clear();
    host.give(0, DIAMOND, 5);
    host.give(1, "minecraft:lodestone", 1);
    with_smp(|s| {
        let places = s.places.as_mut().unwrap();
        for i in 0..36_000 {
            places.played(DUCKY, i * 1000, i == 35_999);
        }
        places.played(DUCKY, 36_000_000, false);
    });
    host.command("chunkloader");
    host.click(13);
    let loader_inv_slot = host
        .inner
        .players
        .get(DUCKY)
        .unwrap()
        .slots
        .iter()
        .find_map(|(&idx, stack)| loaders::marked(stack).then_some(idx as usize))
        .expect("chunk loader should be delivered to inventory");
    assert!(
        loader_inv_slot < 9,
        "expected hotbar slot, got {loader_inv_slot}"
    );
    host.chat.clear();

    host.command("market");
    let root_window = host.window;
    let rows = usize::from(host.current().rows);
    let hotbar_slot = |idx: usize| (rows * 9 + 27 + idx) as i32;

    // Right-click, shift-click, and empty-slot clicks do nothing.
    menu_clicked(
        &mut Game::new(&mut host),
        DUCKY,
        root_window,
        hotbar_slot(0),
        1,
        0,
    );
    menu_clicked(
        &mut Game::new(&mut host),
        DUCKY,
        root_window,
        hotbar_slot(0),
        0,
        1,
    );
    menu_clicked(
        &mut Game::new(&mut host),
        DUCKY,
        root_window,
        hotbar_slot(5),
        0,
        0,
    );
    assert_eq!(host.window, root_window);
    assert!(host.chat.is_empty());

    // Clicking an untraded item reports in chat without closing the Market window.
    menu_clicked(
        &mut Game::new(&mut host),
        DUCKY,
        root_window,
        hotbar_slot(1),
        0,
        0,
    );
    assert_eq!(host.window, root_window);
    assert!(host.chest.is_some());
    assert!(
        host.chat
            .last()
            .is_some_and(|line| line.plain().contains("The Market doesn't trade Lodestone.")),
        "{:?}",
        host.chat
    );
    host.chat.clear();

    // Clicking a traded item jumps to its Market page, preserves the stack, and Back returns.
    menu_clicked(
        &mut Game::new(&mut host),
        DUCKY,
        root_window,
        hotbar_slot(0),
        0,
        0,
    );
    assert!(
        host.current().title.starts_with("Market · Diamond"),
        "{}",
        host.current().title
    );
    assert_eq!(host.inventory(DIAMOND), 5);
    let item_window = host.window;
    // Clicking the same item again while already on its page is a no-op.
    let item_hotbar_0 = (usize::from(host.current().rows) * 9 + 27) as i32;
    menu_clicked(
        &mut Game::new(&mut host),
        DUCKY,
        item_window,
        item_hotbar_0,
        0,
        0,
    );
    assert_eq!(host.window, item_window);

    // Back returns to the Market list.
    host.click(36);
    assert!(
        host.current().title.starts_with("Market"),
        "{}",
        host.current().title
    );
    assert!(!host.current().title.starts_with("Market · Diamond"));

    // Clicking a marked Chunk Loader opens the Chunk Loader offer page and Back returns.
    let list_window = host.window;
    let loader_slot = (usize::from(host.current().rows) * 9 + 27 + loader_inv_slot) as i32;
    menu_clicked(
        &mut Game::new(&mut host),
        DUCKY,
        list_window,
        loader_slot,
        0,
        0,
    );
    assert!(
        host.current().title.starts_with("Chunk Loader"),
        "{}",
        host.current().title
    );
    host.click(18);
    assert!(
        host.current().title.starts_with("Market"),
        "{}",
        host.current().title
    );
}

#[test]
fn order_mail_stays_claimable_while_orders_are_closed() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut smp = fixture();
    smp.claims = Claims::open(
        &audit_path().with_extension("closed-claims"),
        Default::default(),
    );
    smp.market.config.orders.enabled = false;
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    let closed = |host: &MenuHost| {
        host.chat
            .iter()
            .any(|line| line.plain().contains("Orders are closed."))
    };
    host.run("order claim");
    assert!(!closed(&host));
    host.run("order buy diamond 1 1");
    assert!(closed(&host));
}

#[test]
fn a_rejected_sign_update_is_not_activity() {
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut host = MenuHost::default();
    let who = 0x51_6e;
    let id = Identifier::parse("minecraft:sign_update").unwrap();
    let packet = mod_api::ClientPacket::new(id, None);
    let mut body = b"not a sign we showed".to_vec();
    let mut event = mod_api::ServerboundPacketBodyEvent {
        player: who,
        packet: &packet,
        body: &mut body,
        cancelled: false,
    };
    let flow = crate::Mod.serverbound_packet_body(&mut host, &mut event);
    assert!(!matches!(flow, mod_api::Flow::Cancel));
    assert!(!interacted(who));
}

#[test]
fn a_loader_on_its_last_partial_second_keeps_its_controls() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = audit_path().with_extension("last-second");
    smp_store::save_json(
        &dir.join("claims.json"),
        &json!({
            "chunks":{"minecraft:overworld 0 0":uuid_string(DUCKY)}
        }),
    )
    .unwrap();
    let mut smp = fixture();
    smp.claims = Claims::open(&dir, Default::default());
    // Ten hours played: one slot.
    smp_store::save_json(
        &dir.join("places.json"),
        &json!({"played": {uuid_string(DUCKY): 36_000}}),
    )
    .unwrap();
    smp.places = Places::open(&dir, Default::default());
    smp.loaders.add_last_partial_second(DUCKY);
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    host.command("chunkloader");
    assert_eq!(host.name(11), "Pause loader");
    assert!(host.name(15).starts_with("Withdraw"), "{}", host.name(15));
    // It holds the only slot itself, so it can be topped up.
    assert_ne!(host.name(13), "Loader limit reached");
    host.click(11);
    assert_eq!(host.name(11), "Start loader");
    // While paused it holds none. A second one takes the slot, and gives it back when paused.
    with_smp(|s| s.loaders.add_last_partial_second(DUCKY));
    host.click(11);
    let open = |host: &mut MenuHost, loader: usize| {
        host.command("chunkloader");
        host.click(18 + loader);
    };
    open(&mut host, 0);
    assert_eq!(host.name(11), "Loader limit reached");
    assert_ne!(host.name(13), "Loader limit reached");
    open(&mut host, 1);
    host.click(11);
    open(&mut host, 0);
    host.click(11);
    assert_eq!(host.name(11), "Pause loader");
    with_smp(|s| s.loaders.forget(2));
    host.command("chunkloader");
    // The size switch turns for the payer.
    assert_eq!(host.name(21), "Area: 3×3 chunks");
    assert!(
        host.lore(21)
            .iter()
            .any(|l| l.contains("1×1 · 100 coins/hour"))
    );
    host.click(21);
    assert_eq!(host.name(21), "Area: 1×1 chunk");
    assert!(host.name(13).starts_with("+2h · 200"), "{}", host.name(13));
    // Someone claims the corner of the 3×3 area: it stays at 1×1.
    smp_store::save_json(
        &dir.join("claims.json"),
        &json!({
            "chunks":{"minecraft:overworld 0 0":uuid_string(DUCKY),
                      "minecraft:overworld 1 1":uuid_string(7)}
        }),
    )
    .unwrap();
    with_smp(|s| s.claims = Claims::open(&dir, Default::default()));
    host.click(21);
    host.command("chunkloader");
    assert_eq!(host.name(21), "Area: 1×1 chunk");
    assert!(
        host.lore(21)
            .iter()
            .any(|l| l.contains("a claim you can't use"))
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_trusted_player_may_run_a_loader_and_a_refund_goes_to_whoever_paid() {
    use mod_api::__private::{ModPhase, PhaseOwner};
    mod_api::__private::initialize().unwrap();
    let _phase = PhaseOwner::scope(ModPhase::World);
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = audit_path().with_extension("team-loader");
    let claims = |trusted: bool| {
        let trust = if trusted {
            json!({uuid_string(MOTCH): [uuid_string(DUCKY)]})
        } else {
            json!({})
        };
        smp_store::save_json(
            &dir.join("claims.json"),
            &json!({"chunks":{"minecraft:overworld 0 0":uuid_string(MOTCH)}, "trust": trust}),
        )
        .unwrap();
        Claims::open(&dir, Default::default())
    };
    let mut smp = fixture();
    smp.claims = claims(false);
    // Ten hours played: one slot.
    smp_store::save_json(
        &dir.join("places.json"),
        &json!({"played": {uuid_string(MOTCH): 36_000}}),
    )
    .unwrap();
    smp.places = Places::open(&dir, Default::default());
    smp.loaders = loaders::Loaders::open(Default::default(), smp.economy.as_mut().ok());
    smp.loaders.add_last_partial_second(MOTCH);
    let mut host = MenuHost::new(&smp);
    let _restore = RestoreState {
        previous: STATE.lock().unwrap_or_else(|e| e.into_inner()).replace(smp),
        busy: BUSY.load(Ordering::Acquire),
    };
    let open =
        |host: &mut MenuHost| with_smp(|s| loaders::panel(&mut Game::new(host), s, DUCKY, 1));
    let refused = open(&mut host).unwrap_err();
    assert!(
        refused.contains("Motch") && refused.contains("/trust"),
        "{refused}"
    );
    with_smp(|s| s.claims = claims(true));
    open(&mut host).unwrap();
    // Two hours at 250 an hour, from the pocket of whoever clicks.
    assert!(host.name(13).starts_with("+2h · 500"), "{}", host.name(13));
    let balances = || {
        with_smp(|s| {
            let e = s.economy.as_ref().unwrap();
            (e.balance(DUCKY), e.balance(MOTCH))
        })
    };
    assert_eq!(balances(), (50_000, 50_000));
    host.click(13);
    assert_eq!(balances(), (49_500, 50_000));
    host.click(21);
    host.click(11);
    assert_eq!(host.name(21), "Area: 1×1 chunk");
    assert_eq!(host.name(11), "Start loader");
    // A menu left open is worth nothing once the trust is gone.
    with_smp(|s| s.claims = claims(false));
    host.click(13);
    assert_eq!(balances(), (49_500, 50_000));
    // Trusted again, they send back what is left: here only they paid for it.
    with_smp(|s| s.claims = claims(true));
    open(&mut host).unwrap();
    assert_eq!(host.name(15), "Withdraw · 500 coins");
    host.click(15);
    assert_eq!(balances(), (50_000, 50_000));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_loader_placed_but_not_registered_comes_back_when_mined() {
    let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut smp = fixture();
    // The default state has no saved price to restore.
    smp.loaders = loaders::Loaders::open(Default::default(), None);
    let sites = loaders::SITE_RESETS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Whatever refuses it here passed the check made before the placement.
    smp.loaders.config.enabled = false;
    let (dimension, pos) = ("minecraft:overworld", [71_000, 70, 71_000]);
    assert!(!loaders::returns_device(dimension, pos));
    assert!(loaders::register(&mut smp, Some(DUCKY), dimension.into(), pos).is_err());
    assert!(loaders::returns_device(dimension, pos));
    // A restart must not turn the block into an ordinary lodestone.
    let e = smp.economy.as_mut().unwrap();
    smp.loaders.save(e);
    // Opening takes the lock too.
    drop(sites);
    let restarted = loaders::Loaders::open(Default::default(), Some(e));
    assert!(restarted.remembers(dimension, pos));
}
