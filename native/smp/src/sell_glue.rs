//! `/sell`: a 6-row chest menu to put items in, with a bottom toolbar showing a live payout preview and a
//! back arrow. A click (or shift-click) on a stack of the player's inventory moves it into the menu
//! (`0..45`), a click on one in the menu gives it back, and clicking Back (`45`) cancels the sale and returns
//! every item without selling. When the menu closes normally, the plain items the market buys are sold
//! immediately (`Market::sell_box`) and everything else goes back to the inventory. What doesn't fit is thrown
//! at the player's feet; what can't reach them at all (they left, the world closed) waits in their auction-house
//! mail (`/ah claim`). Each stack is encoded as it goes in, so that mail never needs the game. `/sell` takes no
//! arguments: `/sell all` and the like do nothing.

use super::{Provenance, Smp, decode_stack, tell, whole_of};
use crate::{
    host::{Game, native_menu_inventory_slot, plain},
    smp_auction::Whole,
    smp_economy::{Economy, Out, Player},
    smp_market::{self, Bag, Counts},
    smp_market_prices::SellTime,
    smp_orderbook::{NewOrder, QuickOfferQuote, Sale, Submission},
    smp_switch::Part,
};
use mod_api::{ItemStack, Text};

/// A 6-row chest: 5 rows (45 slots) for items, plus a 9-slot bottom toolbar matching `/market`, `/shop`, and `/ah`.
pub(super) const ROWS: u8 = 6;
pub(super) const SIZE: usize = ROWS as usize * 9;
pub(super) const ITEM_SLOTS: usize = 45;
pub(super) const PREVIEW: usize = 49;
pub(super) const LIST_OFFERS: usize = 51;
pub(super) const CANCEL: usize = ITEM_SLOTS;
const MAX_PREVIEW_LINES: usize = 6;
/// How long after the offered prices change a click on the list button does nothing.
const OFFERS_SETTLE_MS: i64 = 1_000;
const MAX_WARNING_LINES: usize = 3;
/// The mail's note on items the menu couldn't give back.
const WHY: &str = "sell menu";

/// One player's open `/sell` menu and the stacks in it, each with its encoding.
pub(super) struct SellBox {
    pub(super) window: i32,
    slots: Vec<Option<(ItemStack, Whole)>>,
    delivery: Option<(u64, super::orders::Location)>,
    quoted: Option<Sale>,
    /// The sell offers the list button shows: a click lists these or nothing.
    offers: Option<OfferPlan>,
    /// An offered price or quantity changed by itself since the player was last asked to check.
    offers_changed: bool,
    /// When a click was refused for that: a double click must not get through.
    refused_at: Option<i64>,
    /// Whether the player moved items since `offers` was made.
    edited: bool,
}

/// Host operations used by `/sell`, implemented by `Game` in production and a lightweight fake in unit tests.
pub(super) trait SellHost {
    fn open_menu(
        &mut self,
        uuid: u128,
        rows: u8,
        title: Text,
        items: Vec<Option<ItemStack>>,
    ) -> Option<i32>;
    fn set_menu_items(&mut self, uuid: u128, items: Vec<Option<ItemStack>>);
    fn close_menu(&mut self, uuid: u128);
    fn player_stacks(&self, uuid: u128) -> Option<Vec<Option<ItemStack>>>;
    fn set_slot(&mut self, uuid: u128, slot: usize, stack: Option<ItemStack>)
    -> Result<(), String>;
    fn give_stack(&mut self, uuid: u128, stack: ItemStack) -> Option<ItemStack>;
    fn drop_stack(&mut self, uuid: u128, stack: ItemStack) -> Option<ItemStack>;
    fn item_id(&self, stack: &ItemStack) -> String;
    fn max_stack_size(&self, id: &str) -> Option<u32>;
    fn stack_of(&self, id: &str, count: u32) -> Option<ItemStack>;
    fn encode_whole(&self, stack: &ItemStack) -> Option<Whole>;
    fn decode_whole(&self, data: &str) -> Option<ItemStack>;
    fn player_summary(&self, uuid: u128) -> Option<(String, i32)>;
    fn tell_out(&mut self, uuid: u128, out: Vec<Out>);
    fn button(&self, item: &str, name: &str, color: &str) -> ItemStack;
    fn with_lore(&self, stack: ItemStack, lines: &[(String, &str)]) -> ItemStack;
    fn is_local_player(&self, _uuid: u128) -> bool {
        true
    }
}

impl SellHost for Game<'_> {
    fn open_menu(
        &mut self,
        uuid: u128,
        rows: u8,
        title: Text,
        items: Vec<Option<ItemStack>>,
    ) -> Option<i32> {
        self.native_open_menu(uuid, rows, title, items)
    }
    fn set_menu_items(&mut self, uuid: u128, items: Vec<Option<ItemStack>>) {
        self.native_set_menu_items(uuid, items);
    }
    fn close_menu(&mut self, uuid: u128) {
        self.native_close_menu(uuid);
    }
    fn player_stacks(&self, uuid: u128) -> Option<Vec<Option<ItemStack>>> {
        self.native_player_stacks(uuid)
    }
    fn set_slot(
        &mut self,
        uuid: u128,
        slot: usize,
        stack: Option<ItemStack>,
    ) -> Result<(), String> {
        Game::set_slot(self, uuid, slot, stack)
    }
    fn give_stack(&mut self, uuid: u128, stack: ItemStack) -> Option<ItemStack> {
        self.native_give_stack(uuid, stack)
    }
    fn drop_stack(&mut self, uuid: u128, stack: ItemStack) -> Option<ItemStack> {
        self.native_drop_stack(uuid, stack)
    }
    fn is_local_player(&self, uuid: u128) -> bool {
        Game::is_local_player(self, uuid)
    }
    fn item_id(&self, stack: &ItemStack) -> String {
        Game::item_id(self, stack)
    }
    fn max_stack_size(&self, id: &str) -> Option<u32> {
        Game::max_stack_size(self, id)
    }
    fn stack_of(&self, id: &str, count: u32) -> Option<ItemStack> {
        Game::stack_of(self, id, count)
    }
    fn encode_whole(&self, stack: &ItemStack) -> Option<Whole> {
        whole_of(self, stack)
    }
    fn decode_whole(&self, data: &str) -> Option<ItemStack> {
        decode_stack(self, data)
    }
    fn player_summary(&self, uuid: u128) -> Option<(String, i32)> {
        self.player_info(uuid).map(|p| (p.name, p.game_mode))
    }
    fn tell_out(&mut self, uuid: u128, out: Vec<Out>) {
        tell(self, uuid, out);
    }
    fn button(&self, item: &str, name: &str, color: &str) -> ItemStack {
        Game::button(self, item, name, color)
    }
    fn with_lore(&self, stack: ItemStack, lines: &[(String, &str)]) -> ItemStack {
        Game::with_lore(self, stack, lines)
    }
}

/// Counts of plain items currently placed in `slots`, plus whether `slots` holds any stack at all.
fn box_counts(game: &impl SellHost, slots: &[Option<(ItemStack, Whole)>]) -> (Counts, bool) {
    let mut counts = Counts::default();
    let mut has_items = false;
    for (stack, _) in slots.iter().flatten() {
        has_items = true;
        if plain(stack) {
            *counts.0.entry(game.item_id(stack)).or_default() += stack.count();
        }
    }
    (counts, has_items)
}

/// Title, colour, and lore lines for the `/sell` menu's live payout preview icon.
fn preview_button(
    smp: &Smp,
    uuid: u128,
    counts: &Counts,
    has_items: bool,
) -> (String, &'static str, Vec<(String, &'static str)>) {
    if !has_items {
        return (
            "Close to sell".into(),
            "green",
            vec![("Click inventory items to add them".into(), "gray")],
        );
    }
    let economy = smp.economy.as_ref().ok();
    let money = |n: i64| economy.map_or_else(|| n.to_string(), |e| e.money(n));
    let now = economy.map_or(0, |e| e.now);
    let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
    let preview = smp.market.preview_box_for(counts, uuid, now, played);
    if preview.total <= 0 {
        return (
            format!("Close to sell: {}", money(0)),
            "gray",
            vec![("Items will be returned".into(), "gray")],
        );
    }
    let mut sorted = preview.lines;
    sorted.sort_by(|a, b| b.pay.cmp(&a.pay).then_with(|| a.id.cmp(&b.id)));
    let mut lore: Vec<(String, &'static str)> = Vec::new();
    for line in sorted.iter().take(MAX_PREVIEW_LINES) {
        let label = smp_market::title_name(&line.id);
        let text = if line.sold < line.total {
            format!(
                "{}× {label} → {} ({} kept)",
                line.sold,
                money(line.pay),
                line.total - line.sold
            )
        } else {
            format!("{}× {label} → {}", line.sold, money(line.pay))
        };
        lore.push((text, "gray"));
    }
    if sorted.len() > MAX_PREVIEW_LINES {
        lore.push((
            format!("... and {} more", sorted.len() - MAX_PREVIEW_LINES),
            "gray",
        ));
    }
    for line in sorted
        .iter()
        .filter(|l| l.low_price)
        .take(MAX_WARNING_LINES)
    {
        let eff = line.pay as f64 / f64::from(line.sold);
        let each = economy.map_or_else(|| format!("{eff:.2}"), |e| smp_market::each_money(e, eff));
        lore.push((
            format!(
                "⚠ Low market price on {} ({each}/ea)",
                smp_market::item_name(&line.id)
            ),
            "yellow",
        ));
    }
    (
        format!("Close to sell: {}", money(preview.total)),
        "green",
        lore,
    )
}

#[derive(Clone)]
struct OfferPlan {
    entries: Vec<QuickOfferQuote>,
    total_offer: i64,
    total_instant: i64,
    total_gain: i64,
    skipped_types: usize,
    free_slots: usize,
    worst_time: Option<SellTime>,
}

/// What listing `plan` would post: each offer's item, quantity and price.
fn offered(plan: Option<&OfferPlan>) -> Vec<(&str, u32, i64)> {
    plan.map_or_else(Vec::new, |p| {
        p.entries
            .iter()
            .map(|q| (q.item.as_str(), q.qty, q.unit_price))
            .collect()
    })
}

fn offer_plan(
    game: &impl SellHost,
    smp: &Smp,
    uuid: u128,
    counts: &Counts,
    instant_sale: Option<&Sale>,
) -> Option<OfferPlan> {
    if !smp.market.config.orders.enabled {
        return None;
    }
    let e = smp.economy.as_ref().ok()?;
    let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
    let active = e.orders.active_count(uuid, e.now);
    let free_slots = smp
        .market
        .config
        .orders
        .max_orders_per_player
        .saturating_sub(active);
    let total_types = counts.0.values().filter(|&&q| q > 0).count();
    let mut entries = Vec::new();
    if free_slots > 0 {
        for (item, qty) in counts.carried() {
            if game.max_stack_size(&item).is_none_or(|max| max <= 1) {
                continue;
            }
            let instant_override = instant_sale
                .and_then(|s| s.lines.iter().find(|l| l.item == item))
                .map(|l| l.total);
            let Some(q) =
                smp.market
                    .quick_offer_quote(e, uuid, &item, qty, played, instant_override)
            else {
                continue;
            };
            // Only offers the market would take: one crossing the player's own buy order, say,
            // would be refused after others were already listed.
            let mut bag = Counts::default();
            bag.0.insert(item, qty);
            let mut sell_bag = SellBag {
                counts: &mut bag,
                game,
            };
            let order = NewOrder {
                buy: false,
                item: q.item.clone(),
                qty,
                price: q.unit_price,
            };
            if smp
                .market
                .order_preview(e, uuid, &mut sell_bag, &order, None, played)
                .is_ok()
            {
                entries.push(q);
            }
        }
        entries.sort_by(|a, b| b.gain.cmp(&a.gain).then_with(|| a.item.cmp(&b.item)));
        entries.truncate(free_slots);
    }
    let total_offer: i64 = entries.iter().map(|q| q.offer_total).sum();
    let total_instant: i64 = entries.iter().map(|q| q.instant_total).sum();
    let total_gain: i64 = entries.iter().map(|q| q.gain).sum();
    let skipped_types = total_types.saturating_sub(entries.len());
    let worst_time = entries.iter().map(|q| q.est_time).max_by_key(|t| t.rank());
    Some(OfferPlan {
        entries,
        total_offer,
        total_instant,
        total_gain,
        skipped_types,
        free_slots,
        worst_time,
    })
}

/// Full 54-slot menu view: 45 item slots + 9-slot bottom toolbar (filler, live preview, cancel).
fn render(
    game: &impl SellHost,
    smp: &Smp,
    uuid: u128,
    slots: &[Option<(ItemStack, Whole)>],
    delivery: Option<&(u64, super::orders::Location)>,
) -> (Vec<Option<ItemStack>>, Option<Sale>, Option<OfferPlan>) {
    let mut view: Vec<Option<ItemStack>> = slots
        .iter()
        .take(ITEM_SLOTS)
        .map(|s| s.as_ref().map(|(stack, _)| stack.clone()))
        .collect();
    view.resize(SIZE, None);
    for cell in &mut view[ITEM_SLOTS..SIZE] {
        *cell = Some(game.button(crate::smp_style::icons::FILLER, " ", "gray"));
    }
    let (counts, has_items) = box_counts(game, slots);
    let order_id = delivery.map(|d| d.0);
    let quote = if smp.market.config.orders.enabled {
        let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
        smp.economy
            .as_ref()
            .ok()
            .map(|e| smp.market.sale_quote(e, uuid, &counts, played, order_id))
    } else {
        None
    };
    let (title, color, mut lore) =
        if let (Some(sale), Ok(e), true) = (&quote, &smp.economy, has_items) {
            let mut lines = Vec::new();
            let money = |n: i64| e.money(n);
            for q in sale.lines.iter().take(MAX_PREVIEW_LINES) {
                let kept = q.requested_qty.saturating_sub(q.qty);
                lines.push((
                    format!(
                        "{} × {}{}: {}",
                        q.qty,
                        smp_market::title_name(&q.item),
                        if kept > 0 {
                            format!(" ({} kept)", kept)
                        } else {
                            String::new()
                        },
                        money(q.total)
                    ),
                    "white",
                ));
            }
            if sale.lines.len() > MAX_PREVIEW_LINES {
                lines.push((
                    format!("... and {} more", sale.lines.len() - MAX_PREVIEW_LINES),
                    "gray",
                ));
            }
            (format!("Sell for {}", money(sale.total)), "green", lines)
        } else {
            preview_button(smp, uuid, &counts, has_items)
        };
    if let Some(id) = order_id
        && let Ok(e) = &smp.economy
        && let Some((_, order)) = e.orders.get(id)
    {
        let label = smp_market::title_name(&order.item);
        lore.insert(
            0,
            (
                format!(
                    "{} × {label} @ {}",
                    order.remaining_qty,
                    e.money(smp.market.maker_price(
                        &smp.market.book,
                        &order.item,
                        true,
                        order.unit_price
                    ))
                ),
                "aqua",
            ),
        );
        lore.push(("Other items return to you".into(), "gray"));
    }
    if let Some(sale) = &quote {
        let player_qty: u32 = sale
            .lines
            .iter()
            .flat_map(|q| &q.players)
            .map(|fill| fill.qty)
            .sum();
        if player_qty > 0 {
            lore.push((format!("Players · {player_qty} items"), "gray"));
        }
    }
    let preview = game.button("minecraft:emerald", &title, color);
    view[PREVIEW] = Some(if lore.is_empty() {
        preview
    } else {
        game.with_lore(preview, &lore)
    });
    let mut offers = None;
    if smp.market.config.orders.enabled && delivery.is_none() {
        let button = if !has_items {
            game.with_lore(
                game.button("minecraft:gray_banner", "List as Sell Offers", "gray"),
                &[("Add items to list for more coins".into(), "gray")],
            )
        } else if let (Some(plan), Ok(e)) = (
            offer_plan(game, smp, uuid, &counts, quote.as_ref()),
            &smp.economy,
        ) {
            offers = Some(plan.clone());
            if plan.entries.is_empty() {
                let reason = if plan.free_slots == 0 {
                    ("Order limit reached · manage in /orders".into(), "yellow")
                } else {
                    ("Instant sell is already the best price".into(), "gray")
                };
                game.with_lore(
                    game.button("minecraft:gray_banner", "List as Sell Offers", "gray"),
                    &[reason],
                )
            } else {
                let mut offer_lore = Vec::new();
                let summary = if plan.total_instant > 0 {
                    let pct = plan.total_gain.saturating_mul(100) / plan.total_instant;
                    format!(
                        "Est. {} (+{} · +{pct}%)",
                        e.money(plan.total_offer),
                        e.money(plan.total_gain)
                    )
                } else {
                    format!("Est. {}", e.money(plan.total_offer))
                };
                offer_lore.push((summary, "green"));
                for q in &plan.entries {
                    offer_lore.push((
                        format!(
                            "{} × {} @ {}c ({})",
                            q.qty,
                            smp_market::title_name(&q.item),
                            Economy::number(q.unit_price),
                            q.est_time.short()
                        ),
                        "white",
                    ));
                }
                if let Some(time) = plan.worst_time {
                    offer_lore.push((format!("Est. sell time · {}", time.label()), time.color()));
                }
                if plan.skipped_types > 0 {
                    let plural = if plan.skipped_types == 1 { "" } else { "s" };
                    offer_lore.push((
                        format!(
                            "{} other item{plural} will return to you",
                            plan.skipped_types
                        ),
                        "gray",
                    ));
                }
                let exp = smp.market.config.orders.expire_hours;
                let dur = if exp >= 24 && exp.is_multiple_of(24) {
                    format!("{}d", exp / 24)
                } else {
                    format!("{exp}h")
                };
                offer_lore.push((format!("Left-click: list offers ({dur})"), "aqua"));
                game.with_lore(
                    game.button("minecraft:red_banner", "List as Sell Offers", "gold"),
                    &offer_lore,
                )
            }
        } else {
            game.button("minecraft:gray_banner", "List as Sell Offers", "gray")
        };
        view[LIST_OFFERS] = Some(button);
    }
    view[CANCEL] = Some(match delivery {
        Some((_, from)) => {
            let label = format!("Back to {}", from.label());
            let back = game.button(crate::smp_style::icons::NAV, &label, "white");
            game.with_lore(back, &[("Cancel · Return all items".into(), "red")])
        }
        None => game.with_lore(
            game.button(
                crate::smp_style::icons::CLOSE,
                "Cancel (return all items)",
                "red",
            ),
            &[("Closes the menu without selling".into(), "gray")],
        ),
    });
    (view, quote, offers)
}

/// Renders the live payout preview for `uuid`'s open `/sell` menu, if still open.
pub(super) fn render_open(
    game: &impl SellHost,
    smp: &mut Smp,
    uuid: u128,
) -> Option<Vec<Option<ItemStack>>> {
    if !game.is_local_player(uuid) {
        return None;
    }
    let b = smp.sell_boxes.get(&uuid)?;
    let (mut items, quote, offers) = render(game, smp, uuid, &b.slots, b.delivery.as_ref());
    // A background refresh cannot waive the payout the player has seen.
    if b.quoted
        .as_ref()
        .is_some_and(|old| quote.as_ref().is_none_or(|new| !new.honors(old)))
    {
        items[PREVIEW] = Some(game.button(
            "minecraft:barrier",
            "Price changed. Reopen /sell for a new quote.",
            "red",
        ));
    } else {
        smp.sell_boxes.get_mut(&uuid)?.quoted = quote;
    }
    let b = smp.sell_boxes.get_mut(&uuid)?;
    let edited = std::mem::take(&mut b.edited);
    // The player's own change to the box is no surprise: what moved before it
    // was noted by the look taken then.
    if !edited
        && b.offers
            .as_ref()
            .is_some_and(|old| offered(Some(old)) != offered(offers.as_ref()))
    {
        b.offers_changed = true;
    }
    b.offers = offers;
    Some(items)
}

/// Whether `window` is `uuid`'s open `/sell` menu.
pub(super) fn owns(smp: &Smp, uuid: u128, window: i32) -> bool {
    smp.sell_boxes
        .get(&uuid)
        .is_some_and(|b| b.window == window)
}

/// `/sell`: opens the empty menu. `trades` is false in creative and spectator mode.
pub(super) fn open(
    game: &mut impl SellHost,
    smp: &mut Smp,
    me: &Player,
    trades: bool,
    line: &str,
) -> Vec<Out> {
    if line.split_whitespace().count() > 1 {
        return Vec::new();
    }
    open_box(game, smp, me, trades, None)
}

#[cfg(test)]
pub(super) fn deliver(
    game: &mut impl SellHost,
    smp: &mut Smp,
    me: &Player,
    id: u64,
    from: super::orders::Location,
) -> Vec<Out> {
    open_box(game, smp, me, true, Some((id, from)))
}

/// Remove custody before replacing the window. Its close callback must
/// never settle a delivery after Back has returned the items.
pub(super) fn back(
    game: &mut impl SellHost,
    smp: &mut Smp,
    uuid: u128,
    slot: i32,
) -> Option<super::orders::Location> {
    if slot != CANCEL as i32 || !game.is_local_player(uuid) {
        return None;
    }
    let (_, from) = smp.sell_boxes.get_mut(&uuid)?.delivery.take()?;
    let b = smp.sell_boxes.remove(&uuid)?;
    cancel(game, smp, uuid, b);
    Some(from)
}

fn open_box(
    game: &mut impl SellHost,
    smp: &mut Smp,
    me: &Player,
    trades: bool,
    delivery: Option<(u64, super::orders::Location)>,
) -> Vec<Out> {
    if !smp.market.config.enabled {
        return vec![Out::Error("The market is closed.".into())];
    }
    if smp.economy.is_err() {
        return vec![Out::Error(
            "The economy is off: its file can't be read (see the server log).".into(),
        )];
    }
    if !trades {
        return vec![Out::Error(
            "The market trades only with players in survival or adventure mode.".into(),
        )];
    }
    if smp.in_trade(me.uuid) {
        return vec![Out::Error("Finish or cancel your trade first.".into())];
    }
    // A menu still open is settled first, as its closing would: the new one replaces it before that closing is heard.
    if let Some(old) = smp.sell_boxes.remove(&me.uuid) {
        finish(game, smp, me.uuid, old);
    }
    let slots = vec![None; ITEM_SLOTS];
    let id = delivery.as_ref().map(|d| d.0);
    let (initial, quoted, offers) = render(game, smp, me.uuid, &slots, delivery.as_ref());
    let title = id.map_or_else(|| "Sell".into(), |id| format!("Deliver to order #{id}"));
    let balance = smp.economy.as_ref().unwrap().balance(me.uuid);
    let title = crate::smp_style::money_title(&title, balance);
    let window = game.open_menu(me.uuid, ROWS, Text::literal(title), initial);
    match window {
        Some(window) => {
            smp.sell_boxes.insert(
                me.uuid,
                SellBox {
                    window,
                    slots,
                    delivery,
                    quoted,
                    offers,
                    offers_changed: false,
                    refused_at: None,
                    edited: false,
                },
            );
            Vec::new()
        }
        None => vec![Out::Error("The sell menu couldn't open.".into())],
    }
}

/// A click in `uuid`'s `/sell` menu: a stack of the inventory goes in, one of the menu comes back out,
/// or Back returns everything without selling.
pub(super) fn clicked(game: &mut impl SellHost, smp: &mut Smp, uuid: u128, slot: i32) {
    if !smp.sell_boxes.contains_key(&uuid) {
        return;
    }
    if slot == CANCEL as i32 {
        // Remove the box before closing so the resulting `closed` hook does not sell or double-return.
        if let Some(b) = smp.sell_boxes.remove(&uuid) {
            cancel(game, smp, uuid, b);
        }
        game.close_menu(uuid);
        return;
    }
    // Before the transfer check: a player on the way out gets the box back, so
    // the menu's closing can't sell it.
    if slot == LIST_OFFERS as i32
        && smp.market.config.orders.enabled
        && smp
            .sell_boxes
            .get(&uuid)
            .is_some_and(|b| b.delivery.is_none())
    {
        // On the way out nothing is listed, whatever the prices are by now.
        if !game.is_local_player(uuid) {
            if let Some(b) = smp.sell_boxes.remove(&uuid) {
                cancel(game, smp, uuid, b);
            }
            game.close_menu(uuid);
            return;
        }
        list_as_offers(game, smp, uuid);
        return;
    }
    if !game.is_local_player(uuid) {
        return;
    }
    if slot == PREVIEW as i32 && smp.market.config.orders.enabled {
        closed(game, smp, uuid);
        game.close_menu(uuid);
        return;
    }
    // Note what changed by itself while the box is still as it was shown:
    // afterwards it can't be told apart from what this click changes.
    if let Some(items) = render_open(game, smp, uuid) {
        game.set_menu_items(uuid, items);
    }
    let mut out = Vec::new();
    let mut moved = false;
    match native_menu_inventory_slot(SIZE, slot) {
        Some(i) => {
            let Some(stack) = game
                .player_stacks(uuid)
                .and_then(|s| s.get(i).cloned().flatten())
            else {
                return;
            };
            if smp.market.config.orders.enabled
                && (!plain(&stack)
                    || game
                        .max_stack_size(&game.item_id(&stack))
                        .is_none_or(|max| max <= 1))
            {
                game.tell_out(
                    uuid,
                    vec![Out::Error(
                        "Only plain stackable items. Use /ah for unique items.".into(),
                    )],
                );
                return;
            }
            let whole = game
                .encode_whole(&stack)
                .filter(|w| game.decode_whole(&w.data).as_ref() == Some(&stack));
            let Some(b) = smp.sell_boxes.get_mut(&uuid) else {
                return;
            };
            match (b.slots.iter().position(Option::is_none), whole) {
                // As the auction house: a stack the anti-dupe ledger holds isn't sold for coins.
                _ if stack.held_in_quarantine() => out.push(Out::Error(
                    "That stack is quarantined and can't be sold.".into(),
                )),
                (None, _) => out.push(Out::Error("The sell menu is full.".into())),
                (_, None) => out.push(Out::Error(
                    "That stack can't go in the sell menu: its data wouldn't come back the same."
                        .into(),
                )),
                (Some(free), Some(whole)) => match game.set_slot(uuid, i, None) {
                    Ok(()) => {
                        b.slots[free] = Some((stack, whole));
                        moved = true;
                    }
                    Err(e) => out.push(Out::Error(format!("Nothing moved: {e}."))),
                },
            }
        }
        None => {
            let Ok(m) = usize::try_from(slot) else {
                return;
            };
            if m >= ITEM_SLOTS {
                // Clicking toolbar filler or the live preview icon is a no-op.
                return;
            }
            let Some(b) = smp.sell_boxes.get_mut(&uuid) else {
                return;
            };
            if let Some(cell) = b.slots.get_mut(m)
                && let Some((stack, whole)) = cell.take()
            {
                let count = stack.count();
                *cell = game
                    .give_stack(uuid, stack)
                    .and_then(|rest| Some((rest_whole(game, whole, &rest, count)?, rest)))
                    .map(|(w, rest)| (rest, w));
                if cell.as_ref().is_some_and(|(rest, _)| rest.count() == count) {
                    out.push(Out::Error("Your inventory is full.".into()));
                } else {
                    moved = true;
                }
            }
        }
    }
    if moved && let Some(b) = smp.sell_boxes.get_mut(&uuid) {
        b.quoted = None;
        b.edited = true;
    }
    if let Some(items) = render_open(game, smp, uuid) {
        game.set_menu_items(uuid, items);
    }
    game.tell_out(uuid, out);
}

struct SellBag<'a, H> {
    counts: &'a mut Counts,
    game: &'a H,
}

impl<H: SellHost> Bag for SellBag<'_, H> {
    fn stackable(&self, item: &str) -> bool {
        self.game.max_stack_size(item).is_some_and(|max| max > 1)
    }
    fn held(&self) -> Option<(String, u32, bool)> {
        self.counts.held()
    }
    fn carried(&self) -> Vec<(String, u32)> {
        self.counts.carried()
    }
    fn count(&mut self, item: &str) -> u32 {
        self.counts.count(item)
    }
    fn take(&mut self, item: &str, count: u32) -> u32 {
        self.counts.take(item, count)
    }
    fn room(&mut self, item: &str) -> u32 {
        self.counts.room(item)
    }
    fn give(&mut self, item: &str, count: u32) -> u32 {
        self.counts.give(item, count)
    }
}

/// Lists eligible items in `uuid`'s `/sell` box as competitive Sell Offers,
/// returning any ineligible or skipped items cleanly to the player.
fn list_as_offers(game: &mut impl SellHost, smp: &mut Smp, uuid: u128) {
    let Some(b) = smp.sell_boxes.get(&uuid) else {
        return;
    };
    let (_, has_items) = box_counts(game, &b.slots);
    if !has_items {
        game.tell_out(
            uuid,
            vec![Out::Error("Add items to the sell box first.".into())],
        );
        return;
    }
    // Another player's offer may have moved the prices since they were shown.
    let Some(items) = render_open(game, smp, uuid) else {
        return;
    };
    let now = smp
        .economy
        .as_ref()
        .map_or_else(|_| crate::now_ms(), |e| e.now);
    let Some(b) = smp.sell_boxes.get_mut(&uuid) else {
        return;
    };
    // The click may have been aimed at the offer before it changed.
    let changed = std::mem::take(&mut b.offers_changed);
    if changed {
        b.refused_at = Some(now);
    }
    if changed
        || b.refused_at
            .is_some_and(|at| (0..OFFERS_SETTLE_MS).contains(&now.saturating_sub(at)))
    {
        game.set_menu_items(uuid, items);
        game.tell_out(
            uuid,
            vec![Out::Error(
                "Offer prices changed. Check the new ones and click again.".into(),
            )],
        );
        return;
    }
    let Some(plan) = smp.sell_boxes.get(&uuid).and_then(|b| b.offers.clone()) else {
        return;
    };
    if plan.entries.is_empty() {
        let msg = if plan.free_slots == 0 {
            "Order limit reached. Cancel an order in /orders first."
        } else {
            "Instant sell is already the best price for these items."
        };
        game.tell_out(uuid, vec![Out::Error(msg.into())]);
        return;
    }
    // Remove custody before closing so the close callback cannot instant-sell.
    let Some(b) = smp.sell_boxes.remove(&uuid) else {
        return;
    };
    let stacks: Vec<(ItemStack, Whole)> = b.slots.into_iter().flatten().collect();
    let player = game.player_summary(uuid);
    let can_trade = player
        .as_ref()
        .is_some_and(|(_, mode)| matches!(mode, 0 | 2))
        && smp.market.config.enabled
        && smp.market.config.orders.enabled
        && smp.switches.on(Part::Market)
        && smp.economy.is_ok()
        && !smp.in_trade(uuid)
        && game.is_local_player(uuid);
    let mut bag = Counts::default();
    let mut back = Vec::new();
    for (stack, whole) in stacks {
        if can_trade && plain(&stack) && !stack.held_in_quarantine() {
            *bag.0.entry(game.item_id(&stack)).or_default() += stack.count();
        } else {
            back.push((stack, whole));
        }
    }
    let mut out = Vec::new();
    if let (Some((name, _)), Ok(economy)) = (&player, &mut smp.economy)
        && !bag.0.is_empty()
    {
        let me = Player {
            uuid,
            name: name.clone(),
            may: crate::smp_perm::Grants::NONE,
        };
        let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
        if economy.now == 0 {
            economy.now = crate::now_ms();
        }
        economy.seen(uuid, name);
        for entry in plan.entries {
            let have = bag.count(&entry.item);
            if have == 0 {
                continue;
            }
            let qty = entry.qty.min(have);
            let order = NewOrder {
                buy: false,
                item: entry.item.clone(),
                qty,
                price: entry.unit_price,
            };
            let mut sell_bag = SellBag {
                counts: &mut bag,
                game,
            };
            match smp
                .market
                .order_preview(economy, uuid, &mut sell_bag, &order, None, played)
                .and_then(|(_, q)| {
                    smp.market.submit_order(
                        economy,
                        &me,
                        &mut sell_bag,
                        order,
                        Submission::Menu {
                            original: None,
                            quoted: &q,
                        },
                        played,
                    )
                }) {
                Ok(lines) => out.extend(lines),
                Err(err) => out.push(Out::Error(format!(
                    "{}: {err}",
                    smp_market::title_name(&entry.item)
                ))),
            }
        }
    }
    for (id, mut left) in bag.carried() {
        let max = game.max_stack_size(&id).unwrap_or(64).max(1);
        while left > 0 {
            let n = left.min(max);
            left -= n;
            match game
                .stack_of(&id, n)
                .and_then(|s| Some((game.encode_whole(&s)?, s)))
            {
                Some((whole, stack)) => back.push((stack, whole)),
                None => {
                    if let Ok(e) = &mut smp.economy {
                        e.mail_plain(uuid, &id, n);
                    }
                }
            }
        }
    }
    if player.is_some() && !game.is_local_player(uuid) && !back.is_empty() {
        let wholes: Vec<Whole> = back.into_iter().map(|(_, w)| w).collect();
        smp.queue_sell_return(uuid, wholes);
        game.tell_out(uuid, out);
        game.close_menu(uuid);
        return;
    }
    give_back(game, smp, uuid, back, &mut out);
    if player.is_some() {
        game.tell_out(uuid, out);
    }
    game.close_menu(uuid);
}

/// Returns every item in `b` to `uuid` without selling or touching the market.
fn cancel(game: &mut impl SellHost, smp: &mut Smp, uuid: u128, b: SellBox) {
    let back: Vec<(ItemStack, Whole)> = b.slots.into_iter().flatten().collect();
    let mut out = Vec::new();
    let player = game.player_summary(uuid);
    if back.is_empty() {
        out.push(Out::Reply("Sell cancelled.".into()));
    } else if player.is_some() && !game.is_local_player(uuid) {
        let wholes: Vec<Whole> = back.into_iter().map(|(_, w)| w).collect();
        smp.queue_sell_return(uuid, wholes);
    } else {
        give_back(game, smp, uuid, back, &mut out);
    }
    if player.is_some() {
        game.tell_out(uuid, out);
    }
}

pub(super) fn disconnected(game: &mut impl SellHost, smp: &mut Smp, uuid: u128) {
    if smp.market.config.orders.enabled {
        if let Some(b) = smp.sell_boxes.remove(&uuid) {
            for (_, whole) in b.slots.into_iter().flatten() {
                mail(smp, uuid, whole);
            }
        }
    } else {
        closed(game, smp, uuid);
    }
}

/// `uuid`'s `/sell` menu closed: sold, and the rest given back.
pub(super) fn closed(game: &mut impl SellHost, smp: &mut Smp, uuid: u128) {
    if let Some(b) = smp.sell_boxes.remove(&uuid) {
        finish(game, smp, uuid, b);
    }
}

/// Sells what the market buys of `b`'s items, when the player is here to be paid, then gives the rest back.
fn finish(game: &mut impl SellHost, smp: &mut Smp, uuid: u128, b: SellBox) {
    let stacks: Vec<(ItemStack, Whole)> = b.slots.into_iter().flatten().collect();
    if stacks.is_empty() {
        return;
    }
    let player = game.player_summary(uuid);
    let sells = player
        .as_ref()
        .is_some_and(|(_, mode)| matches!(mode, 0 | 2))
        && smp.market.config.enabled
        && smp.switches.on(Part::Market)
        && smp.economy.is_ok();
    let mut counts = Counts::default();
    let mut back = Vec::new();
    for (stack, whole) in stacks {
        if sells && plain(&stack) && !stack.held_in_quarantine() {
            *counts.0.entry(game.item_id(&stack)).or_default() += stack.count();
        } else {
            back.push((stack, whole));
        }
    }
    let mut out = Vec::new();
    if player.is_some() && !sells {
        out.push(Out::Error(
            "Nothing was sold: the market isn't trading with you now.".into(),
        ));
    }
    if let (Some((name, _)), Ok(economy)) = (&player, &mut smp.economy)
        && !counts.0.is_empty()
    {
        let me = Player {
            uuid,
            name: name.clone(),
            may: crate::smp_perm::Grants::NONE,
        };
        // The guard's playtime rule counts as for the menus' sales.
        let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
        let now = economy.now;
        out = if let Some(quoted) = b.quoted {
            economy.now = crate::now_ms();
            economy.seen(uuid, name);
            let sale = smp.market.sale_quote(
                economy,
                uuid,
                &counts,
                played,
                b.delivery.as_ref().map(|d| d.0),
            );
            smp.market
                .exchange_sell(economy, &me, &mut counts, sale, Some(&quoted))
        } else {
            smp.market.sell_box(economy, &me, &mut counts, now, played)
        };
    }
    // The plain items not sold, as stacks again.
    for (id, mut left) in counts.carried() {
        let max = game.max_stack_size(&id).unwrap_or(64).max(1);
        while left > 0 {
            let n = left.min(max);
            left -= n;
            match game
                .stack_of(&id, n)
                .and_then(|s| Some((game.encode_whole(&s)?, s)))
            {
                Some((whole, stack)) => back.push((stack, whole)),
                None if smp.market.config.orders.enabled => {
                    if let Ok(e) = &mut smp.economy {
                        e.mail_plain(uuid, &id, n);
                    }
                }
                None => log::error!("[smp] the sell menu lost {n} {id}: it can't be made again"),
            }
        }
    }
    // If the player is online in another region, route item returns to their owning region so
    // they get direct hand/drop delivery (with automatic mail fallback if they leave or fill up).
    if player.is_some() && !game.is_local_player(uuid) && !back.is_empty() {
        let wholes: Vec<Whole> = back.into_iter().map(|(_, w)| w).collect();
        smp.queue_sell_return(uuid, wholes);
        game.tell_out(uuid, out);
        return;
    }
    give_back(game, smp, uuid, back, &mut out);
    if player.is_some() {
        game.tell_out(uuid, out);
    }
}

/// Gives `back` to `uuid`'s inventory, dropping overflow at their feet and mailing what can't reach them.
fn give_back(
    game: &mut impl SellHost,
    smp: &mut Smp,
    uuid: u128,
    back: Vec<(ItemStack, Whole)>,
    out: &mut Vec<Out>,
) {
    let (mut given, mut thrown, mut mailed) = (0u32, 0u32, 0u32);
    for (stack, whole) in back {
        let count = stack.count();
        let Some(rest) = game.give_stack(uuid, stack) else {
            given += count;
            continue;
        };
        given += count - rest.count();
        if smp.market.config.orders.enabled
            && let Ok(e) = &mut smp.economy
        {
            e.mail_plain(uuid, &whole.item, rest.count());
            mailed += rest.count();
            continue;
        }
        let Some(whole) = rest_whole(game, whole, &rest, count) else {
            continue;
        };
        let left = rest.count();
        let Some(rest) = game.drop_stack(uuid, rest) else {
            thrown += left;
            continue;
        };
        let Some(whole) = rest_whole(game, whole, &rest, left) else {
            continue;
        };
        mailed += rest.count();
        mail(smp, uuid, whole);
    }
    if given > 0 {
        out.push(Out::Reply(format!("{given} items given back.")));
    }
    if thrown > 0 {
        out.push(Out::Error(format!(
            "{thrown} items didn't fit in your inventory: they were dropped at your feet."
        )));
    }
    if mailed > 0 {
        let command = if smp.market.config.orders.enabled {
            "/order claim"
        } else {
            "/ah claim"
        };
        out.push(Out::Reply(format!("{mailed} items returned to {command}.")));
    }
}

/// Delivers queued cross-region `/sell` returns locally in `uuid`'s owning region.
pub(super) fn deliver_queued(
    game: &mut Game<'_>,
    uuid: u128,
    wholes: Vec<Whole>,
    orders: bool,
) -> (Vec<Whole>, Vec<Out>) {
    let mut to_mail = Vec::new();
    let mut out = Vec::new();
    let (mut given, mut thrown, mut mailed) = (0u32, 0u32, 0u32);
    for whole in wholes {
        let Some(stack) = decode_stack(game, &whole.data) else {
            mailed += whole.count;
            to_mail.push(whole);
            continue;
        };
        let count = stack.count();
        let Some(rest) = game.native_give_stack(uuid, stack) else {
            given += count;
            continue;
        };
        given += count - rest.count();
        if orders {
            mailed += rest.count();
            to_mail.push(Whole {
                item: whole.item,
                count: rest.count(),
                data: String::new(),
            });
            continue;
        }
        let Some(whole) = rest_whole(game, whole, &rest, count) else {
            continue;
        };
        let left = rest.count();
        let Some(rest) = game.native_drop_stack(uuid, rest) else {
            thrown += left;
            continue;
        };
        let Some(whole) = rest_whole(game, whole, &rest, left) else {
            continue;
        };
        mailed += rest.count();
        to_mail.push(whole);
    }
    if given > 0 {
        out.push(Out::Reply(format!("{given} items given back.")));
    }
    if thrown > 0 {
        out.push(Out::Error(format!(
            "{thrown} items didn't fit in your inventory: they were dropped at your feet."
        )));
    }
    if mailed > 0 {
        let command = if orders { "/order claim" } else { "/ah claim" };
        out.push(Out::Error(format!(
            "{mailed} items couldn't be given back: they wait in your mail ({command})."
        )));
    }
    (to_mail, out)
}

/// Mails queued `/sell` returns when a player disconnected or the world closed.
pub(super) fn mail_wholes(smp: &mut Smp, uuid: u128, wholes: Vec<Whole>) {
    for w in wholes {
        mail(smp, uuid, w);
    }
}

/// The whole of `rest`, what is left of a stack of `was` items after part of it was given: the old whole itself when
/// nothing left it, else `rebuilt` (the encoding of `rest`: `Whole.data` holds the count, so lowering `count` alone
/// would let the mail return the full stack). `None` when it can't be rebuilt: those items are logged as lost.
fn rest_whole_from(old: Whole, rest_count: u32, was: u32, rebuilt: Option<Whole>) -> Option<Whole> {
    if rest_count == was {
        return Some(old);
    }
    if rebuilt.is_none() {
        log::error!(
            "[smp] the sell menu lost {rest_count} {}: what was left can't be encoded",
            old.item
        );
    }
    rebuilt
}

fn rest_whole(game: &impl SellHost, old: Whole, rest: &ItemStack, was: u32) -> Option<Whole> {
    let rebuilt = (rest.count() != was)
        .then(|| game.encode_whole(rest))
        .flatten();
    rest_whole_from(old, rest.count(), was, rebuilt)
}

/// A stack to `uuid`'s auction-house mail; logged as lost when there is no auction house to keep it.
fn mail(smp: &mut Smp, uuid: u128, whole: Whole) {
    // With orders enabled the box admits only plain stackable items.
    if smp.market.config.orders.enabled
        && let Ok(e) = &mut smp.economy
    {
        e.mail_plain(uuid, &whole.item, whole.count);
        return;
    }
    match &mut smp.auction {
        Some(a) => a.mail_whole(uuid, whole, WHY),
        None => log::error!(
            "[smp] the sell menu lost {} {} of {}: no auction house to mail them to",
            whole.count,
            whole.item,
            crate::smp_store::uuid_string(uuid)
        ),
    }
}

/// The world closes with menus still open: their items go to their players' mail, before the economy is written.
pub(super) fn mail_open(smp: &mut Smp) {
    for (uuid, b) in std::mem::take(&mut smp.sell_boxes) {
        for (_, whole) in b.slots.into_iter().flatten() {
            mail(smp, uuid, whole);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(count: u32, data: &str) -> Whole {
        Whole {
            item: "minecraft:stone".into(),
            count,
            data: data.into(),
        }
    }

    #[test]
    fn a_partial_give_keeps_the_rebuilt_data_not_the_full_stack() {
        let kept = rest_whole_from(whole(64, "full"), 34, 64, Some(whole(34, "thirty-four")));
        let kept = kept.unwrap();
        assert_eq!((kept.count, kept.data.as_str()), (34, "thirty-four"));
    }

    #[test]
    fn nothing_given_keeps_the_whole_as_it_was() {
        let kept = rest_whole_from(whole(64, "full"), 64, 64, None).unwrap();
        assert_eq!((kept.count, kept.data.as_str()), (64, "full"));
    }

    #[test]
    fn a_rest_that_cannot_be_encoded_is_not_kept_with_the_full_data() {
        assert!(rest_whole_from(whole(64, "full"), 34, 64, None).is_none());
    }

    mod flow_tests {
        use super::*;
        use mod_api::prelude::ItemsHost;
        use mod_api::testing::FakeHost;
        use mod_api::{Compound, Identifier, Tag};
        use std::collections::{BTreeMap, HashSet};

        struct FakeSellHost {
            inner: FakeHost,
            next_window: i32,
            open_windows: BTreeMap<u128, (i32, Vec<Option<ItemStack>>)>,
            inv: BTreeMap<u128, Vec<Option<ItemStack>>>,
            tells: Vec<(u128, Vec<Out>)>,
            remote: HashSet<u128>,
        }

        impl FakeSellHost {
            fn new(uuid: u128) -> Self {
                let mut inner = FakeHost::new();
                inner
                    .registries
                    .resolve_items(
                        [
                            "minecraft:stone",
                            "minecraft:diamond",
                            "minecraft:emerald",
                            "minecraft:ender_pearl",
                            "minecraft:iron_ingot",
                            "minecraft:gold_ingot",
                            "minecraft:copper_ingot",
                            "minecraft:coal",
                            "minecraft:redstone",
                            "minecraft:lapis_lazuli",
                            "minecraft:quartz",
                            "minecraft:amethyst_shard",
                            "minecraft:flint",
                            "minecraft:clay_ball",
                            "minecraft:red_banner",
                            "minecraft:gray_banner",
                            "minecraft:arrow",
                            "minecraft:barrier",
                            "minecraft:gray_stained_glass_pane",
                        ]
                        .into_iter()
                        .map(|id| Identifier::parse(id).unwrap()),
                    )
                    .unwrap();
                let mut inv = BTreeMap::new();
                inv.insert(uuid, vec![None; 41]);
                Self {
                    inner,
                    next_window: 1,
                    open_windows: BTreeMap::new(),
                    inv,
                    tells: Vec::new(),
                    remote: HashSet::new(),
                }
            }

            fn give_slot(&mut self, uuid: u128, slot: usize, id: &str, count: u32) {
                let stack = self.stack_of(id, count).unwrap();
                self.inv.get_mut(&uuid).unwrap()[slot] = Some(stack);
            }

            fn count_item(&self, uuid: u128, id: &str) -> u32 {
                self.inv
                    .get(&uuid)
                    .map(|slots| {
                        slots
                            .iter()
                            .flatten()
                            .filter(|s| self.item_id(s) == id)
                            .map(|s| s.count())
                            .sum()
                    })
                    .unwrap_or(0)
            }
        }

        impl SellHost for FakeSellHost {
            fn open_menu(
                &mut self,
                uuid: u128,
                _rows: u8,
                _title: Text,
                items: Vec<Option<ItemStack>>,
            ) -> Option<i32> {
                let w = self.next_window;
                self.next_window += 1;
                self.open_windows.insert(uuid, (w, items));
                Some(w)
            }
            fn set_menu_items(&mut self, uuid: u128, items: Vec<Option<ItemStack>>) {
                if let Some(entry) = self.open_windows.get_mut(&uuid) {
                    entry.1 = items;
                }
            }
            fn close_menu(&mut self, uuid: u128) {
                self.open_windows.remove(&uuid);
            }
            fn player_stacks(&self, uuid: u128) -> Option<Vec<Option<ItemStack>>> {
                self.inv.get(&uuid).cloned()
            }
            fn set_slot(
                &mut self,
                uuid: u128,
                slot: usize,
                stack: Option<ItemStack>,
            ) -> Result<(), String> {
                let slots = self.inv.get_mut(&uuid).ok_or("not online")?;
                slots[slot] = stack;
                Ok(())
            }
            fn give_stack(&mut self, uuid: u128, stack: ItemStack) -> Option<ItemStack> {
                let slots = self.inv.get_mut(&uuid)?;
                if let Some(empty) = slots.iter_mut().take(36).find(|s| s.is_none()) {
                    *empty = Some(stack);
                    None
                } else {
                    Some(stack)
                }
            }
            fn drop_stack(&mut self, _uuid: u128, _stack: ItemStack) -> Option<ItemStack> {
                None
            }
            fn item_id(&self, stack: &ItemStack) -> String {
                stack.item().id(&self.inner)
            }
            fn max_stack_size(&self, id: &str) -> Option<u32> {
                let key = self.inner.item_key(&Identifier::parse(id).ok()?)?;
                self.inner.max_stack_size(key)
            }
            fn stack_of(&self, id: &str, count: u32) -> Option<ItemStack> {
                let key = self.inner.item_key(&Identifier::parse(id).ok()?)?;
                ItemStack::new(key, count)
            }
            fn encode_whole(&self, stack: &ItemStack) -> Option<Whole> {
                let id = self.item_id(stack);
                Some(Whole {
                    item: id.clone(),
                    count: stack.count(),
                    data: format!("{id}|{}", stack.count()),
                })
            }
            fn decode_whole(&self, data: &str) -> Option<ItemStack> {
                let (id, count) = data.split_once('|')?;
                self.stack_of(id, count.parse().ok()?)
            }
            fn player_summary(&self, uuid: u128) -> Option<(String, i32)> {
                self.inv.contains_key(&uuid).then(|| ("Alex".into(), 0))
            }
            fn is_local_player(&self, uuid: u128) -> bool {
                !self.remote.contains(&uuid)
            }
            fn tell_out(&mut self, uuid: u128, out: Vec<Out>) {
                if !out.is_empty() {
                    self.tells.push((uuid, out));
                }
            }
            fn button(&self, item: &str, name: &str, color: &str) -> ItemStack {
                let mut s = self
                    .stack_of(item, 1)
                    .or_else(|| self.stack_of("minecraft:stone", 1))
                    .unwrap();
                let mut patch = Compound::new();
                patch.insert(
                    "minecraft:custom_name".into(),
                    Tag::String(format!("{color}:{name}").as_str().into()),
                );
                let _ = s.apply_components(&patch);
                s
            }
            fn with_lore(&self, mut stack: ItemStack, lines: &[(String, &str)]) -> ItemStack {
                let mut patch = Compound::new();
                patch.insert(
                    "minecraft:lore".into(),
                    Tag::List(
                        lines
                            .iter()
                            .map(|(t, c)| Tag::String(format!("{c}:{t}").as_str().into()))
                            .collect(),
                    ),
                );
                let _ = stack.apply_components(&patch);
                stack
            }
        }

        fn test_smp(name: &str, uuid: u128) -> (Smp, std::path::PathBuf) {
            let dir =
                std::env::temp_dir().join(format!("smp-sell-glue-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut economy = crate::smp_economy::Economy::open(&dir, Default::default()).unwrap();
            economy.seen(uuid, "Alex");
            let market = smp_market::Market::new(smp_market::Config::default(), &[]);
            let smp = Smp {
                dir: dir.clone(),
                economy: Ok(economy),
                auction: None,
                report: None,
                market,
                shop_config: Default::default(),
                shop: Default::default(),
                navigation: Default::default(),
                market_menus: Default::default(),
                rtp_menus: Default::default(),
                claim_menus: Default::default(),
                loaders: Default::default(),
                guide_menus: Default::default(),
                order_menus: Default::default(),
                quotes: Default::default(),
                market_web: 0,
                best_offers: None,
                web: Default::default(),
                trades: Default::default(),
                games: crate::smp_games::Games::new(Default::default()),
                lottery: Default::default(),
                casino: crate::smp_casino::Casino::open(&dir, Default::default(), false).0,
                places: Err("unused in sell tests".into()),
                claims: Err("unused in sell tests".into()),
                board: Err("unused in sell tests".into()),
                presence: Err("unused in sell tests".into()),
                nicks: Err("unused in sell tests".into()),
                teams: Err("unused in sell tests".into()),
                name_rules: Default::default(),
                team_trust_on: false,
                nicks_shown: Default::default(),
                shows: Default::default(),
                switches: crate::smp_switch::Switches::open(&dir).0,
                nicks_checked: false,
                host_recipes_loaded: 0,
                sell_boxes: Default::default(),
                region: Default::default(),
            };
            (smp, dir)
        }

        fn alex() -> (u128, Player) {
            let uuid = 42u128;
            let me = Player {
                uuid,
                name: "Alex".into(),
                may: crate::smp_perm::Grants::NONE,
            };
            (uuid, me)
        }

        #[test]
        fn quick_offers_wait_for_a_trade_or_a_transfer_to_finish() {
            for case in ["trade", "transfer", "transfer-nothing-to-list"] {
                let (uuid, me) = alex();
                let mut host = FakeSellHost::new(uuid);
                let (mut smp, dir) = test_smp(&format!("offers-{case}"), uuid);
                smp.market.config.orders.enabled = true;
                smp.market.config.orders.tax_percent = 0;
                smp.market.config.dynamic.spread_percent = 35.0;
                smp.economy.as_mut().unwrap().now = 10_000;
                host.give_slot(uuid, 0, "minecraft:diamond", 16);
                assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
                clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);
                if case == "trade" {
                    let side = |uuid, name: &str| crate::trade_escrow::EscrowSide {
                        uuid,
                        name: name.into(),
                        offer: Vec::new(),
                        offer_wholes: Vec::new(),
                        money: 0,
                    };
                    smp.region
                        .trade_escrows
                        .push(crate::trade_escrow::TradeEscrow::new(
                            1,
                            side(uuid, "Alex"),
                            side(uuid + 1, "Sam"),
                        ));
                } else {
                    host.remote.insert(uuid);
                    if case == "transfer-nothing-to-list" {
                        smp.market.config.orders.max_orders_per_player = 0;
                    }
                }
                clicked(&mut host, &mut smp, uuid, LIST_OFFERS as i32);
                closed(&mut host, &mut smp, uuid);
                let economy = smp.economy.as_ref().unwrap();
                assert_eq!(economy.orders.active_count(uuid, economy.now), 0, "{case}");
                let back = if case == "trade" {
                    host.count_item(uuid, "minecraft:diamond")
                } else {
                    smp.region.sell_returns[&uuid].iter().map(|w| w.count).sum()
                };
                assert_eq!(back, 16, "{case}");
                std::fs::remove_dir_all(dir).ok();
            }
        }

        #[test]
        fn npc_only_preview_shows_only_the_item_and_payout() {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            let (mut smp, dir) = test_smp("npc-preview", uuid);
            smp.market.config.orders.enabled = true;
            host.give_slot(uuid, 0, "minecraft:diamond", 1);
            assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
            clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);
            let slots = &host.open_windows[&uuid].1;
            let patch = slots[PREVIEW]
                .as_ref()
                .unwrap()
                .components()
                .unwrap()
                .as_nbt();
            assert_eq!(
                patch.get(&"minecraft:custom_name".into()),
                Some(&Tag::String("green:Sell for 159 coins".into()))
            );
            assert_eq!(
                patch.get(&"minecraft:lore".into()),
                Some(&Tag::List(vec![Tag::String(
                    "white:1 × Diamond: 159 coins".into()
                )]))
            );
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn delivery_back_returns_every_item_before_the_old_window_closes() {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            let (mut smp, dir) = test_smp("delivery-back", uuid);
            smp.market.config.orders.enabled = true;
            host.give_slot(uuid, 0, "minecraft:diamond", 4);
            let from = crate::glue::orders::Location::Detail(1);
            assert!(deliver(&mut host, &mut smp, &me, 1, from).is_empty());
            clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);
            assert_eq!(host.count_item(uuid, "minecraft:diamond"), 0);
            let arrow = host.open_windows[&uuid].1[45].as_ref().unwrap();
            assert_eq!(
                arrow
                    .components()
                    .unwrap()
                    .as_nbt()
                    .get(&"minecraft:custom_name".into()),
                Some(&Tag::String("white:Back to Order #1".into()))
            );
            assert!(matches!(
                back(&mut host, &mut smp, uuid, 45),
                Some(crate::glue::orders::Location::Detail(1))
            ));
            closed(&mut host, &mut smp, uuid);
            assert_eq!(host.count_item(uuid, "minecraft:diamond"), 4);
            assert_eq!(smp.economy.as_ref().unwrap().balance(uuid), 0);
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn a_delivery_shows_the_price_that_is_paid() {
            let (mut host, mut smp, me, dir) = diamonds_on_offer("delivery-price");
            closed(&mut host, &mut smp, me.uuid);
            let buyer = Player {
                uuid: 7,
                name: "Sam".into(),
                may: crate::smp_perm::Grants::NONE,
            };
            let funds = crate::smp_economy::Config {
                starting_balance: 10_000,
                ..Default::default()
            };
            let mut economy =
                crate::smp_economy::Economy::open(&dir.join("funded"), funds).unwrap();
            economy.seen(me.uuid, &me.name);
            economy.now = 10_000;
            smp.economy = Ok(economy);
            place(&host, &mut smp, &buyer, true, 1, 220);
            smp.market.config.items.insert(
                "minecraft:diamond".into(),
                smp_market::Price { buy: 180, sell: 50 },
            );
            let paid = smp
                .market
                .maker_price(&smp.market.book, "minecraft:diamond", true, 220);
            assert!(paid < 220, "{paid}");
            let from = crate::glue::orders::Location::Detail(1);
            assert!(deliver(&mut host, &mut smp, &me, 1, from).is_empty());
            let lore = button_lore(&host, me.uuid, PREVIEW);
            let e = smp.economy.as_ref().unwrap();
            let price = format!("@ {}", e.money(paid));
            assert!(lore.iter().any(|l| l.ends_with(&price)), "{lore:?}");
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn exchange_close_refreshes_seller_identity_and_time_before_settlement() {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            let (mut smp, dir) = test_smp("exchange-close", uuid);
            smp.market.config.orders.enabled = true;
            smp.economy.as_mut().unwrap().remove_account_for_test(uuid);
            host.give_slot(uuid, 0, "minecraft:diamond", 1);
            assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
            clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);
            let before = crate::now_ms();
            closed(&mut host, &mut smp, uuid);
            let e = smp.economy.as_ref().unwrap();
            assert!(e.now >= before);
            assert_eq!(e.name_of(uuid), Some("Alex"));
            assert_eq!(e.balance(uuid), 159);
            assert_eq!(host.count_item(uuid, "minecraft:diamond"), 0);
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn cancel_button_returns_all_items_without_selling_or_mutating_market() {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            host.give_slot(uuid, 0, "minecraft:diamond", 16);
            let (mut smp, dir) = test_smp("cancel", uuid);
            let book_before = smp.market.book.clone();

            assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
            // Hotbar slot 0 maps to chest click slot `SIZE + 27` (81).
            clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);
            // Clicking toolbar filler or preview icon does nothing.
            clicked(&mut host, &mut smp, uuid, 53);
            clicked(&mut host, &mut smp, uuid, PREVIEW as i32);

            assert_eq!(host.count_item(uuid, "minecraft:diamond"), 0);
            let (_, shown) = host.open_windows.get(&uuid).expect("menu still open");
            assert_eq!(shown.len(), SIZE);
            assert!(shown[0].is_some(), "diamonds moved into slot 0");
            assert_eq!(
                host.item_id(shown[PREVIEW].as_ref().unwrap()),
                "minecraft:emerald"
            );
            let arrow = shown[45].as_ref().unwrap();
            assert_eq!(host.item_id(arrow), "minecraft:barrier");
            let patch = arrow.components().unwrap().as_nbt();
            assert_eq!(
                patch.get(&"minecraft:custom_name".into()),
                Some(&Tag::String("red:Cancel (return all items)".into()))
            );
            assert_eq!(
                patch.get(&"minecraft:lore".into()),
                Some(&Tag::List(vec![Tag::String(
                    "gray:Closes the menu without selling".into()
                )]))
            );

            assert!(back(&mut host, &mut smp, uuid, 45).is_none());
            clicked(&mut host, &mut smp, uuid, 45);
            // Host closing the window fires `closed`; must be a no-op after cancel.
            closed(&mut host, &mut smp, uuid);

            assert!(!host.open_windows.contains_key(&uuid));
            assert!(!smp.sell_boxes.contains_key(&uuid));
            assert_eq!(
                host.count_item(uuid, "minecraft:diamond"),
                16,
                "all 16 diamonds returned to inventory"
            );
            assert_eq!(
                smp.economy.as_ref().unwrap().balance(uuid),
                0,
                "cancel must not pay coins"
            );
            assert_eq!(
                smp.market.book, book_before,
                "cancel must not mutate market prices"
            );
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn normal_close_sells_immediately_in_one_step() {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            host.give_slot(uuid, 0, "minecraft:diamond", 16);
            let (mut smp, dir) = test_smp("close-sell", uuid);

            let mut expected_counts = Counts::default();
            expected_counts.0.insert("minecraft:diamond".into(), 16);
            let expected_pay = smp.market.preview_box(&expected_counts).total;
            assert!(expected_pay > 0);

            assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
            clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);
            closed(&mut host, &mut smp, uuid);

            assert!(!smp.sell_boxes.contains_key(&uuid));
            assert_eq!(
                host.count_item(uuid, "minecraft:diamond"),
                0,
                "all 16 diamonds sold on close"
            );
            assert_eq!(
                smp.economy.as_ref().unwrap().balance(uuid),
                expected_pay,
                "normal close must pay exact previewed amount in 1 step"
            );
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn cancel_button_queues_sell_return_for_non_local_player() {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            host.give_slot(uuid, 0, "minecraft:diamond", 16);
            let (mut smp, dir) = test_smp("cancel-remote", uuid);
            let book_before = smp.market.book.clone();

            assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
            clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);
            assert_eq!(host.count_item(uuid, "minecraft:diamond"), 0);

            // Simulate the player now belonging to another region thread when cancelling.
            host.remote.insert(uuid);
            clicked(&mut host, &mut smp, uuid, CANCEL as i32);
            closed(&mut host, &mut smp, uuid);

            assert!(!smp.sell_boxes.contains_key(&uuid));
            assert_eq!(
                host.count_item(uuid, "minecraft:diamond"),
                0,
                "non-local cancel must not mutate remote player's inventory directly"
            );
            let queued = smp
                .region
                .sell_returns
                .get(&uuid)
                .expect("non-local cancel must queue sell_returns for owning region");
            assert_eq!(queued.len(), 1);
            assert_eq!(queued[0].item, "minecraft:diamond");
            assert_eq!(queued[0].count, 16);
            assert_eq!(smp.economy.as_ref().unwrap().balance(uuid), 0);
            assert_eq!(smp.market.book, book_before);
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn a_price_drop_and_empty_click_cannot_replace_the_accepted_quote() {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            let (mut smp, dir) = test_smp("stale-preview", uuid);
            smp.market.config.orders.enabled = true;
            host.give_slot(uuid, 0, "minecraft:diamond", 1);
            assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
            clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);
            smp.market.config.items.insert(
                "minecraft:diamond".into(),
                smp_market::Price { buy: 10, sell: 10 },
            );
            let view = render_open(&host, &mut smp, uuid).unwrap();
            assert_eq!(
                host.item_id(view[PREVIEW].as_ref().unwrap()),
                "minecraft:barrier"
            );
            clicked(&mut host, &mut smp, uuid, 1);
            closed(&mut host, &mut smp, uuid);
            assert_eq!(host.count_item(uuid, "minecraft:diamond"), 1);
            assert_eq!(smp.economy.as_ref().unwrap().balance(uuid), 0);
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn render_open_returns_preview_while_open_and_none_after_close() {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            host.give_slot(uuid, 0, "minecraft:diamond", 16);
            let (mut smp, dir) = test_smp("render-open", uuid);

            assert!(render_open(&host, &mut smp, uuid).is_none());
            assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
            clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);

            let items = render_open(&host, &mut smp, uuid).expect("open /sell box renders");
            assert_eq!(items.len(), SIZE);
            assert!(items[0].is_some());
            assert_eq!(
                host.item_id(items[PREVIEW].as_ref().unwrap()),
                "minecraft:emerald"
            );

            closed(&mut host, &mut smp, uuid);
            assert!(render_open(&host, &mut smp, uuid).is_none());
            std::fs::remove_dir_all(dir).ok();
        }

        /// An open box of 16 diamonds showing its sell offer, at `economy.now` 10 000.
        fn diamonds_on_offer(name: &str) -> (FakeSellHost, Smp, Player, std::path::PathBuf) {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            host.give_slot(uuid, 0, "minecraft:diamond", 16);
            let (mut smp, dir) = test_smp(name, uuid);
            smp.market.config.orders.enabled = true;
            smp.market.config.orders.tax_percent = 0;
            smp.market.config.dynamic.spread_percent = 35.0;
            smp.economy.as_mut().unwrap().now = 10_000;
            assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
            clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);
            (host, smp, me, dir)
        }

        fn place(
            host: &FakeSellHost,
            smp: &mut Smp,
            who: &Player,
            buy: bool,
            qty: u32,
            price: i64,
        ) {
            let economy = smp.economy.as_mut().unwrap();
            economy.seen(who.uuid, &who.name);
            let mut counts = Counts::default();
            counts.0.insert("minecraft:diamond".into(), qty);
            let mut bag = SellBag {
                counts: &mut counts,
                game: host,
            };
            let order = NewOrder {
                buy,
                item: "minecraft:diamond".into(),
                qty,
                price,
            };
            let (_, quote) = smp
                .market
                .order_preview(economy, who.uuid, &mut bag, &order, None, 0)
                .unwrap();
            let quoted = Submission::Menu {
                original: None,
                quoted: &quote,
            };
            smp.market
                .submit_order(economy, who, &mut bag, order, quoted, 0)
                .unwrap();
        }

        /// Another player lists cheaper, taking the offer down to `price - 1`.
        fn undercut(host: &FakeSellHost, smp: &mut Smp, price: i64) {
            let other = Player {
                uuid: 7,
                name: "Sam".into(),
                may: crate::smp_perm::Grants::NONE,
            };
            place(host, smp, &other, false, 4, price);
        }

        fn shown_price(smp: &Smp, uuid: u128) -> i64 {
            smp.sell_boxes[&uuid].offers.as_ref().unwrap().entries[0].unit_price
        }

        fn asks(smp: &Smp, uuid: u128) -> Vec<(String, u32, i64)> {
            let e = smp.economy.as_ref().unwrap();
            let owner = crate::smp_store::uuid_string(uuid);
            let mut asks: Vec<_> = e
                .orders
                .entries(e.now)
                .filter(|(bid, o)| !*bid && o.owner == owner)
                .map(|(_, o)| (o.item.clone(), o.remaining_qty, o.unit_price))
                .collect();
            asks.sort();
            asks
        }

        fn click_offers(host: &mut FakeSellHost, smp: &mut Smp, uuid: u128, now: i64) {
            smp.economy.as_mut().unwrap().now = now;
            clicked(host, smp, uuid, LIST_OFFERS as i32);
        }

        fn offer_lore(host: &FakeSellHost, uuid: u128) -> Vec<String> {
            button_lore(host, uuid, LIST_OFFERS)
        }

        fn button_lore(host: &FakeSellHost, uuid: u128, slot: usize) -> Vec<String> {
            let button = host.open_windows[&uuid].1[slot].as_ref().unwrap();
            let nbt = button.components().unwrap().as_nbt();
            let Some(Tag::List(lines)) = nbt.get(&"minecraft:lore".into()) else {
                return Vec::new();
            };
            lines
                .iter()
                .map(|line| match line {
                    Tag::String(s) => s.to_string().unwrap_or_default(),
                    _ => String::new(),
                })
                .collect()
        }

        #[test]
        fn a_click_overtaken_by_a_price_refresh_lists_nothing() {
            let (mut host, mut smp, me, dir) = diamonds_on_offer("offers-refresh");
            let shown = shown_price(&smp, me.uuid);
            undercut(&host, &mut smp, shown - 10);
            // The once-a-minute redraw lands before the click that was aimed at the old price.
            render_open(&host, &mut smp, me.uuid).unwrap();
            click_offers(&mut host, &mut smp, me.uuid, 50_000);
            assert!(asks(&smp, me.uuid).is_empty());
            assert!(smp.sell_boxes.contains_key(&me.uuid));
            click_offers(&mut host, &mut smp, me.uuid, 60_000);
            assert_eq!(
                asks(&smp, me.uuid),
                [("minecraft:diamond".into(), 16, shown - 11)]
            );
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn repeated_clicks_right_after_a_price_change_list_nothing() {
            let (mut host, mut smp, me, dir) = diamonds_on_offer("offers-double");
            let shown = shown_price(&smp, me.uuid);
            undercut(&host, &mut smp, shown - 10);
            for now in [10_000, 10_010, 10_900] {
                click_offers(&mut host, &mut smp, me.uuid, now);
                assert!(asks(&smp, me.uuid).is_empty(), "listed at {now}");
            }
            // The refused clicks didn't start the second again.
            click_offers(&mut host, &mut smp, me.uuid, 11_000);
            assert_eq!(asks(&smp, me.uuid)[0].2, shown - 11);
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn a_click_right_after_the_players_own_deposit_lists() {
            let (mut host, mut smp, me, dir) = diamonds_on_offer("offers-deposit");
            host.give_slot(me.uuid, 1, "minecraft:emerald", 8);
            clicked(&mut host, &mut smp, me.uuid, (SIZE + 28) as i32);
            click_offers(&mut host, &mut smp, me.uuid, 10_000);
            assert_eq!(asks(&smp, me.uuid).len(), 2);
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn a_click_that_moves_nothing_still_shows_the_new_price() {
            let (mut host, mut smp, me, dir) = diamonds_on_offer("offers-empty-slot");
            let shown = shown_price(&smp, me.uuid);
            let before = offer_lore(&host, me.uuid);
            undercut(&host, &mut smp, shown - 10);
            clicked(&mut host, &mut smp, me.uuid, (SIZE + 28) as i32);
            assert_eq!(shown_price(&smp, me.uuid), shown - 11);
            assert_ne!(offer_lore(&host, me.uuid), before);
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn moving_another_item_does_not_hide_a_new_price() {
            // A deposit, then a withdrawal, each redrawing the box with the undercut price.
            for withdraw in [false, true] {
                let (mut host, mut smp, me, dir) =
                    diamonds_on_offer(&format!("offers-moved-{withdraw}"));
                host.give_slot(me.uuid, 1, "minecraft:emerald", 8);
                if withdraw {
                    clicked(&mut host, &mut smp, me.uuid, (SIZE + 28) as i32);
                }
                let shown = shown_price(&smp, me.uuid);
                undercut(&host, &mut smp, shown - 10);
                let slot = if withdraw { 1 } else { SIZE + 28 };
                clicked(&mut host, &mut smp, me.uuid, slot as i32);
                click_offers(&mut host, &mut smp, me.uuid, 10_050);
                assert!(asks(&smp, me.uuid).is_empty(), "withdraw: {withdraw}");
                click_offers(&mut host, &mut smp, me.uuid, 11_050);
                assert_eq!(asks(&smp, me.uuid)[0].2, shown - 11);
                std::fs::remove_dir_all(dir).ok();
            }
        }

        #[test]
        fn a_deposit_does_not_hide_that_another_item_is_now_offered() {
            let (mut host, mut smp, me, dir) = diamonds_on_offer("offers-swapped");
            smp.market.config.orders.max_orders_per_player = 1;
            host.give_slot(me.uuid, 1, "minecraft:emerald", 8);
            clicked(&mut host, &mut smp, me.uuid, (SIZE + 28) as i32);
            let offered = |smp: &Smp| {
                let plan = smp.sell_boxes[&me.uuid].offers.as_ref().unwrap();
                plan.entries[0].item.clone()
            };
            assert_eq!(offered(&smp), "minecraft:diamond");
            // Diamonds are no longer worth listing: emeralds take the one free order.
            let instant = smp.market.value("minecraft:diamond", 1, false).0;
            undercut(&host, &mut smp, instant + 1);
            host.give_slot(me.uuid, 2, "minecraft:flint", 1);
            clicked(&mut host, &mut smp, me.uuid, (SIZE + 29) as i32);
            assert_eq!(offered(&smp), "minecraft:emerald");
            click_offers(&mut host, &mut smp, me.uuid, 60_000);
            assert!(asks(&smp, me.uuid).is_empty());
            click_offers(&mut host, &mut smp, me.uuid, 62_000);
            assert_eq!(asks(&smp, me.uuid)[0].0, "minecraft:emerald");
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn a_clock_set_back_does_not_block_the_list_button() {
            let (mut host, mut smp, me, dir) = diamonds_on_offer("offers-clock");
            let shown = shown_price(&smp, me.uuid);
            undercut(&host, &mut smp, shown - 10);
            click_offers(&mut host, &mut smp, me.uuid, 10_000);
            assert!(asks(&smp, me.uuid).is_empty());
            click_offers(&mut host, &mut smp, me.uuid, 5_000);
            assert_eq!(asks(&smp, me.uuid)[0].2, shown - 11);
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn an_item_crossing_the_players_own_buy_order_is_not_offered() {
            let (mut host, mut smp, me, dir) = diamonds_on_offer("offers-cross");
            host.give_slot(me.uuid, 1, "minecraft:emerald", 8);
            clicked(&mut host, &mut smp, me.uuid, (SIZE + 28) as i32);
            let funds = crate::smp_economy::Config {
                starting_balance: 10_000,
                ..Default::default()
            };
            let mut economy =
                crate::smp_economy::Economy::open(&dir.join("funded"), funds).unwrap();
            economy.seen(me.uuid, &me.name);
            economy.now = 10_000;
            smp.economy = Ok(economy);
            // A bid resting under the market, which then falls below it.
            place(&host, &mut smp, &me, true, 1, 200);
            smp.market.config.items.insert(
                "minecraft:diamond".into(),
                smp_market::Price { buy: 100, sell: 50 },
            );
            let coins = smp.economy.as_ref().unwrap().balance(me.uuid);
            render_open(&host, &mut smp, me.uuid)
                .map(|items| host.set_menu_items(me.uuid, items))
                .unwrap();
            assert!(
                !offer_lore(&host, me.uuid)
                    .iter()
                    .any(|l| l.contains("Diamond"))
            );
            // The offers changed by themselves: the first click only asks.
            click_offers(&mut host, &mut smp, me.uuid, 11_000);
            host.tells.clear();
            click_offers(&mut host, &mut smp, me.uuid, 12_100);
            let listed: Vec<_> = asks(&smp, me.uuid).into_iter().map(|a| a.0).collect();
            assert_eq!(listed, ["minecraft:emerald"]);
            assert_eq!(host.count_item(me.uuid, "minecraft:diamond"), 16);
            assert_eq!(host.count_item(me.uuid, "minecraft:emerald"), 0);
            assert_eq!(smp.economy.as_ref().unwrap().balance(me.uuid), coins);
            assert!(
                !host
                    .tells
                    .iter()
                    .any(|(_, out)| out.iter().any(|o| matches!(o, Out::Error(_))))
            );
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn the_list_button_shows_every_offer_it_will_post() {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            let (mut smp, dir) = test_smp("offers-all", uuid);
            smp.market.config.orders.enabled = true;
            smp.economy.as_mut().unwrap().now = 10_000;
            let items = [
                "diamond",
                "emerald",
                "iron_ingot",
                "gold_ingot",
                "copper_ingot",
                "coal",
                "redstone",
                "lapis_lazuli",
                "quartz",
                "amethyst_shard",
                "flint",
                "clay_ball",
            ];
            assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
            for (slot, item) in items.iter().enumerate() {
                let id = format!("minecraft:{item}");
                smp.market
                    .config
                    .items
                    .insert(id.clone(), smp_market::Price { buy: 100, sell: 20 });
                host.give_slot(uuid, slot, &id, 2);
                let menu = if slot < 9 {
                    SIZE + 27 + slot
                } else {
                    SIZE + slot - 9
                };
                clicked(&mut host, &mut smp, uuid, menu as i32);
            }
            let lore = offer_lore(&host, uuid);
            assert_eq!(lore.iter().filter(|l| l.contains(" × ")).count(), 12);
            click_offers(&mut host, &mut smp, uuid, 10_000);
            assert_eq!(asks(&smp, uuid).len(), 12);
            std::fs::remove_dir_all(dir).ok();
        }

        #[test]
        fn list_offers_button_lists_profitable_items_and_returns_skipped_ones() {
            let (uuid, me) = alex();
            let mut host = FakeSellHost::new(uuid);
            host.give_slot(uuid, 0, "minecraft:diamond", 16);
            host.give_slot(uuid, 1, "minecraft:ender_pearl", 8);
            let (mut smp, dir) = test_smp("list-offers", uuid);
            smp.market.config.orders.enabled = true;
            smp.market.config.orders.tax_percent = 0;
            smp.market.config.dynamic.spread_percent = 35.0;
            smp.market.config.items.insert(
                "minecraft:ender_pearl".into(),
                smp_market::Price { buy: 0, sell: 12 },
            );
            smp.economy.as_mut().unwrap().now = 10_000;

            assert!(open(&mut host, &mut smp, &me, true, "sell").is_empty());
            // Move diamonds (slot 0 -> menu slot SIZE+27) and ender pearls (slot 1 -> SIZE+28).
            clicked(&mut host, &mut smp, uuid, (SIZE + 27) as i32);
            clicked(&mut host, &mut smp, uuid, (SIZE + 28) as i32);
            assert_eq!(host.count_item(uuid, "minecraft:diamond"), 0);
            assert_eq!(host.count_item(uuid, "minecraft:ender_pearl"), 0);

            let items = render_open(&host, &mut smp, uuid).expect("menu open");
            assert_eq!(
                host.item_id(items[LIST_OFFERS].as_ref().unwrap()),
                "minecraft:red_banner"
            );

            // Click "List as Sell Offers" (slot 51), then simulate client close callback.
            clicked(&mut host, &mut smp, uuid, LIST_OFFERS as i32);
            closed(&mut host, &mut smp, uuid);

            // Diamonds listed as a Sell Offer; ender pearls (no NPC buy / no asks) returned untouched.
            let e = smp.economy.as_ref().unwrap();
            assert_eq!(e.balance(uuid), 0, "must not instant-sell");
            let asks: Vec<_> = e.orders.entries(e.now).filter(|(bid, _)| !*bid).collect();
            assert_eq!(asks.len(), 1);
            assert_eq!(asks[0].1.item, "minecraft:diamond");
            assert_eq!(asks[0].1.remaining_qty, 16);
            assert_eq!(host.count_item(uuid, "minecraft:diamond"), 0);
            assert_eq!(
                host.count_item(uuid, "minecraft:ender_pearl"),
                8,
                "unlisted items must return to player inventory"
            );
            std::fs::remove_dir_all(dir).ok();
        }
    }
}
