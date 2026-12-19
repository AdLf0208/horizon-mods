//! /orders views store the actions actually shown, including immutable order
//! IDs. A row is never resolved by its position in a newly sorted list.
use super::{GameBag, Smp, sell, tell};
use crate::{
    host::{Game, MAIN, OFFHAND},
    smp_economy::{Economy, Out, Player},
    smp_market::{Bag, Counts, Market, item_id, title_name},
    smp_market_menu::{Cell, EXCHANGE, Page as MarketPage},
    smp_orderbook::{NewOrder, Quote, Sale},
    smp_perm::Grants,
    smp_store::uuid_string,
    smp_style,
};
use mod_api::{ItemStack, Text};
use std::collections::HashMap;

fn parse_order_id(raw: &str) -> Result<u64, String> {
    raw.trim_start_matches('#')
        .parse()
        .map_err(|_| "Invalid order ID.".into())
}

#[derive(Clone, PartialEq)]
pub(super) enum Button {
    Buy(Quote),
    Sell(String, u32, Sale),
}

impl Button {
    pub fn worse_than(&self, old: &Self) -> bool {
        match (self, old) {
            (Self::Buy(new), Self::Buy(prev)) => new.total > prev.total || new.qty != prev.qty,
            (Self::Sell(_, new_qty, new), Self::Sell(_, prev_qty, prev)) => {
                new_qty != prev_qty || !new.honors(prev)
            }
            _ => true,
        }
    }

    pub fn item(&self) -> &str {
        match self {
            Self::Buy(q) => &q.item,
            Self::Sell(id, ..) => id,
        }
    }

    pub fn execute(
        &self,
        market: &mut Market,
        e: &mut Economy,
        me: &Player,
        bag: &mut dyn Bag,
        played: i64,
    ) -> Vec<Out> {
        match self {
            Self::Buy(q) => market.exchange_buy(e, me, bag, &q.item, q.qty, Some(q)),
            Self::Sell(item, n, old) => {
                if *n == 0 || bag.count(item) == 0 {
                    return vec![Out::Error(format!(
                        "You have no {} to sell.",
                        title_name(item)
                    ))];
                }
                let mut items = Counts::default();
                items.give(item, bag.count(item).min(*n));
                let sale = market.sale_quote(e, me.uuid, &items, played, None);
                market.exchange_sell(e, me, bag, sale, Some(old))
            }
        }
    }

    fn draw(&self, g: &Game<'_>, e: &Economy, all: bool, note: Option<&str>) -> ItemStack {
        let (verb, color, icon, n, total, mut lore) = match self {
            Self::Buy(q) => ("Buy", "green", "lime_concrete", q.qty, q.total, q.lore(e)),
            Self::Sell(_, _, sale) => (
                "Sell",
                "red",
                "red_concrete",
                sale.lines.first().map_or(0, |q| q.qty),
                sale.total,
                sale.lines.iter().flat_map(|q| q.lore(e)).collect(),
            ),
        };
        let label = if all {
            format!("{verb} all ({n})")
        } else {
            format!("{verb} {n}")
        };
        if n == 0 {
            return g.button(
                "minecraft:gray_concrete",
                &format!("{verb} unavailable"),
                "gray",
            );
        }
        let mut b = g.button(
            &format!("minecraft:{icon}"),
            &format!("{label} for {}", e.money(total)),
            color,
        );
        let _ = b.set_count(n.min(64));
        lore.push((format!("Total: {}", e.money(total)), "white"));
        if let Some(note) = note {
            lore.push((note.to_owned(), "yellow"));
        }
        g.with_lore(b, &lore)
    }
}

pub(super) fn market_button(
    g: &Game<'_>,
    smp: &Smp,
    uuid: u128,
    cell: &Cell,
) -> Option<(ItemStack, Button)> {
    let e = smp.economy.as_ref().ok()?;
    let (item_stack, button) = match cell {
        Cell::Buy(id, n) => {
            let button = Button::Buy(smp.market.buy_quote(e, uuid, id, *n));
            (button.draw(g, e, false, None), button)
        }
        Cell::Sell(id, _) | Cell::SellAll(id) => {
            let have: u32 = g
                .native_player_stacks(uuid)
                .unwrap_or_default()
                .iter()
                .enumerate()
                .filter(|(slot, _)| *slot < MAIN || *slot == OFFHAND)
                .filter_map(|(_, stack)| stack.as_ref())
                .filter(|stack| crate::host::sellable_plain(stack) && g.item_id(stack) == *id)
                .map(mod_api::ItemStack::count)
                .sum();
            let qty = if let Cell::Sell(_, n) = cell {
                (*n).min(have)
            } else {
                have
            };
            let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
            let mut items = Counts::default();
            items.give(id, qty);
            let sale = smp.market.sale_quote(e, uuid, &items, played, None);
            let button = Button::Sell(id.clone(), qty, sale);
            let is_all = matches!(cell, Cell::SellAll(_));
            let stack = if have == 0 {
                // Still show the live sell price when the player has none in inventory,
                // only showing "Sell unavailable" when neither players nor the NPC buy it.
                let preview_qty = match cell {
                    Cell::Sell(_, n) => *n,
                    _ => 1,
                };
                let mut preview_items = Counts::default();
                preview_items.give(id, preview_qty);
                let preview = smp.market.sale_quote(e, uuid, &preview_items, played, None);
                let shown_qty = preview.lines.first().map_or(0, |q| q.qty);
                if shown_qty == 0 {
                    g.button("minecraft:gray_concrete", "Sell unavailable", "gray")
                } else if is_all {
                    let mut lore =
                        vec![(format!("1 sells for {}", e.money(preview.total)), "gray")];
                    lore.push(("You have none to sell.".into(), "dark_gray"));
                    g.with_lore(g.button("minecraft:hopper", "Sell all (0)", "gray"), &lore)
                } else {
                    let mut lore: Vec<(String, &'static str)> =
                        preview.lines.iter().flat_map(|q| q.lore(e)).collect();
                    lore.push((format!("Total: {}", e.money(preview.total)), "white"));
                    lore.push(("You have none to sell.".into(), "dark_gray"));
                    let mut b = g.button(
                        "minecraft:gray_concrete",
                        &format!("Sell {shown_qty} for {}", e.money(preview.total)),
                        "gray",
                    );
                    let _ = b.set_count(shown_qty.min(64));
                    g.with_lore(b, &lore)
                }
            } else {
                button.draw(g, e, is_all, None)
            };
            (stack, button)
        }
        _ => return None,
    };
    Some((item_stack, button))
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    All,
    Bids,
    Asks,
    Mine,
}

#[derive(Default, Clone, Copy, PartialEq)]
struct Page {
    tab: Tab,
    index: usize,
    detail: Option<u64>,
}

#[derive(Clone)]
pub(super) struct Location {
    page: Page,
    market: MarketPage,
}

impl Location {
    pub(super) fn from_market(market: MarketPage) -> Self {
        Self {
            page: Page::default(),
            market,
        }
    }
}

#[derive(Clone, PartialEq)]
enum Action {
    Market(MarketPage),
    Show(Page),
    Deliver(u64),
    Buy(u64, Button),
    Cancel(u64),
    Claim,
    Close,
}

pub(super) struct View {
    pub window: i32,
    title: String,
    location: Location,
    actions: HashMap<usize, Action>,
}

fn market_switch(market: &MarketPage) -> (usize, String, Action) {
    let label = match market {
        MarketPage::Item(id, ..) => format!("Back to {}", title_name(id)),
        MarketPage::Category(..) => "Back to category".into(),
        MarketPage::Search(_) => "Back to search".into(),
        MarketPage::Main => "Market".into(),
    };
    (EXCHANGE, label, Action::Market(market.clone()))
}

pub(super) fn open(
    g: &mut Game<'_>,
    smp: &mut Smp,
    who: u128,
    location: Location,
    refresh: Option<i32>,
) -> Result<(), String> {
    let Location { mut page, market } = location;
    let filter = match &market {
        MarketPage::Item(item, ..) => Some(item),
        _ => None,
    };
    let e = smp.economy.as_mut().map_err(|_| "Economy unavailable.")?;
    e.now = crate::now_ms();
    let mut slots = vec![None; 54];
    let mut actions = HashMap::new();
    let owner = uuid_string(who);
    let mut entries: Vec<_> = e
        .orders
        .entries(e.now)
        .filter(|(_, o)| filter.is_none_or(|id| id == &o.item))
        .filter(|(bid, o)| match page.tab {
            Tab::All => true,
            Tab::Bids => *bid,
            Tab::Asks => !*bid,
            Tab::Mine => o.owner == owner,
        })
        .collect();
    entries.sort_by_key(|(bid, o)| {
        (
            &o.item,
            !*bid,
            if *bid { -o.unit_price } else { o.unit_price },
            o.created_ms,
            o.id,
        )
    });
    let empty = entries.is_empty();
    let tab_name = match page.tab {
        Tab::All => "All",
        Tab::Bids => "Buy Orders",
        Tab::Asks => "Sell Offers",
        Tab::Mine => "My Orders",
    };
    let pages = entries.len().max(1).div_ceil(45);
    page.index = page.index.min(pages - 1);
    let detail = page
        .detail
        .and_then(|id| e.orders.get(id))
        .filter(|(_, o)| o.expires_ms > e.now);
    let title = if let Some((bid, o)) = detail {
        let label = title_name(&o.item);
        slots[13] = Some(g.button(
            &o.item,
            &format!("{} × {label} @ {}", o.remaining_qty, e.money(o.unit_price)),
            "white",
        ));
        if o.owner == owner {
            slots[22] = Some(g.button(
                "minecraft:barrier",
                if bid {
                    "Cancel and refund coins"
                } else {
                    "Cancel and return items"
                },
                "red",
            ));
            actions.insert(22, Action::Cancel(o.id));
        } else {
            let mut choices = vec![(19, 1), (21, 16), (23, 64)];
            if !matches!(o.remaining_qty, 1 | 16 | 64) {
                choices.push((25, o.remaining_qty.min(2304)));
            }
            for (slot, n) in choices {
                if n > o.remaining_qty {
                    continue;
                }
                let q = smp.market.buy_quote(e, who, &o.item, n);
                if q.qty != n || q.total > i64::from(n) * o.unit_price {
                    continue;
                }
                let button = Button::Buy(q);
                let note = (slot == 25 && o.remaining_qty > 2304)
                    .then_some("Limited to 2,304 items per click.");
                slots[slot] = Some(button.draw(g, e, slot == 25 && note.is_none(), note));
                actions.insert(slot, Action::Buy(o.id, button));
            }
        }
        slots[45] = Some(g.button(smp_style::icons::NAV, "Back", "white"));
        actions.insert(
            45,
            Action::Show(Page {
                detail: None,
                ..page
            }),
        );
        format!("Order #{} · {}", o.id, o.owner_name)
    } else {
        page.detail = None;
        for (slot, (bid, o)) in entries
            .into_iter()
            .skip(page.index * 45)
            .take(45)
            .enumerate()
        {
            let (side, color, verb) = if bid {
                ("Buy order", "green", "Deliver items")
            } else {
                ("Sell offer", "gold", "Review purchase")
            };
            let mine = o.owner == owner;
            let name = format!("{side} · {}", title_name(&o.item));
            slots[slot] = Some(g.with_lore(
                g.button(&o.item, &name, color),
                &[
                    (
                        format!("{} left @ {} each", o.remaining_qty, e.money(o.unit_price)),
                        "white",
                    ),
                    (format!("#{} · {}", o.id, o.owner_name), "gray"),
                    (
                        (if mine { "Review cancellation" } else { verb }).into(),
                        "aqua",
                    ),
                ],
            ));
            actions.insert(
                slot,
                if bid && !mine {
                    Action::Deliver(o.id)
                } else {
                    Action::Show(Page {
                        detail: Some(o.id),
                        ..page
                    })
                },
            );
        }
        if page.index > 0 {
            slots[45] = Some(g.button(smp_style::icons::NAV, "Previous", "white"));
            actions.insert(
                45,
                Action::Show(Page {
                    index: page.index - 1,
                    ..page
                }),
            );
        }
        if page.index + 1 < pages {
            slots[53] = Some(g.button(smp_style::icons::NAV, "Next", "white"));
            actions.insert(
                53,
                Action::Show(Page {
                    index: page.index + 1,
                    ..page
                }),
            );
        }
        if empty {
            slots[22] = Some(g.with_lore(
                g.button("minecraft:paper", "No orders here", "gray"),
                &[("Use /order help to post an order.".into(), "gray")],
            ));
        }
        let heading = filter.map_or_else(|| "Order Book".into(), |id| title_name(id));
        format!("{heading} · {tab_name} · {}/{}", page.index + 1, pages)
    };
    for cell in slots.iter_mut().skip(45).take(9) {
        if cell.is_none() {
            *cell = Some(g.button(smp_style::icons::FILLER, " ", "gray"));
        }
    }
    for (slot, icon, label, tab) in [
        (46, "book", "All", Tab::All),
        (47, "emerald", "Buy Orders", Tab::Bids),
        (48, "gold_ingot", "Sell Offers", Tab::Asks),
        (49, "player_head", "My Orders", Tab::Mine),
    ] {
        let active = page.tab == tab;
        let mut tab_lore = if active {
            vec![("Active tab".into(), "aqua")]
        } else {
            Vec::new()
        };
        if tab == Tab::Mine {
            tab_lore.push(("Use /order help to post an order.".into(), "gray"));
            tab_lore.push((
                format!(
                    "Seller fee: {}%",
                    smp.market.config.orders.tax_percent.min(99)
                ),
                "gray",
            ));
        }
        slots[slot] = Some(g.with_lore(
            g.button(
                &format!("minecraft:{icon}"),
                label,
                if active { "aqua" } else { "white" },
            ),
            &tab_lore,
        ));
        actions.insert(
            slot,
            Action::Show(Page {
                tab,
                ..Default::default()
            }),
        );
    }
    let (slot, label, action) = market_switch(&market);
    slots[slot] = Some(g.button(smp_style::icons::PORTAL, &label, "aqua"));
    actions.insert(slot, action);
    let waiting = e.orders.waiting(who);
    let mail_label = if waiting > 0 {
        format!("Claim Items ({waiting})")
    } else {
        "Claim Items".into()
    };
    let mut mail_lore: Vec<(String, &'static str)> = e
        .orders
        .mail_of(who)
        .iter()
        .take(8)
        .map(|m| (format!("{}× {}", m.qty, title_name(&m.item)), "white"))
        .collect();
    let extra = e.orders.mail_of(who).len().saturating_sub(8);
    if extra > 0 {
        mail_lore.push((format!("… and {extra} more"), "gray"));
    }
    if mail_lore.is_empty() {
        mail_lore.push(("Nothing waiting to claim".into(), "dark_gray"));
    } else {
        mail_lore.push(("Click to claim into your inventory".into(), "green"));
    }
    let mail_btn = g.button(
        smp_style::icons::CLAIM,
        &mail_label,
        if waiting > 0 { "green" } else { "gray" },
    );
    slots[51] = Some(g.with_lore(mail_btn, &mail_lore));
    actions.insert(51, Action::Claim);
    slots[52] = Some(g.button(smp_style::icons::CLOSE, "Close", "red"));
    actions.insert(52, Action::Close);
    // Reuse a window only when every click still refers to the same order
    // and quote. A queued click cannot accept a price or quantity change.
    if let Some(view) = smp.order_menus.get(&who)
        && refresh == Some(view.window)
        && title == view.title
        && actions == view.actions
    {
        g.native_set_menu_items(who, slots);
        return Ok(());
    }
    let window = g
        .native_open_menu(who, 6, Text::literal(title.clone()), slots)
        .ok_or("Could not open orders.")?;
    smp.order_menus.insert(
        who,
        View {
            window,
            title,
            location: Location { page, market },
            actions,
        },
    );
    Ok(())
}

pub(super) fn help(topic: &str, enabled: bool) -> Vec<Out> {
    use smp_style::HelpRow;
    match topic {
        "market" => {
            let mut rows = vec![
                HelpRow::run("/market", "Browse prices and trade."),
                HelpRow::suggest(
                    "/market diamond",
                    "/market ",
                    "See prices and trade diamonds.",
                ),
                HelpRow::suggest(
                    "/worth diamond",
                    "/worth ",
                    "Check current buy and sell prices.",
                ),
                HelpRow::suggest(
                    "/buy diamond 16",
                    "/buy ",
                    "Buy 16 at the best available prices.",
                ),
                HelpRow::run("/sell", "Put items in the box and close it to sell."),
            ];
            if enabled {
                rows.push(HelpRow::run(
                    "/orders",
                    "Browse orders and claim waiting items.",
                ));
            }
            smp_style::help_rows("Market", &rows, None)
        }
        "buy" => smp_style::help_rows(
            "Buy Orders",
            &[
                HelpRow::suggest(
                    "/order buy diamond 16 200",
                    "/order buy ",
                    "Buy up to 16 at 200 each or less.",
                ),
                HelpRow::suggest(
                    "/order buy hand 16 200",
                    "/order buy hand ",
                    "Use the item in your hand.",
                ),
            ],
            Some("Coins are reserved for unfilled orders. Collect purchases with /order claim."),
        ),
        "sell" => smp_style::help_rows(
            "Sell Offers",
            &[
                HelpRow::suggest(
                    "/order sell diamond 16 200",
                    "/order sell ",
                    "Offer 16 diamonds at 200 each.",
                ),
                HelpRow::suggest(
                    "/order sell hand 16 200",
                    "/order sell hand ",
                    "Sell 16 of the item in your hand.",
                ),
            ],
            Some("Only plain, stackable items can be listed. Seller fees apply."),
        ),
        "cancel" => smp_style::help_rows(
            "Cancel an Order",
            &[HelpRow::suggest(
                "/order cancel #5",
                "/order cancel #",
                "Replace #5 with the ID from My Orders.",
            )],
            Some("Unused coins refund to your balance. Unsold items return to your inventory."),
        ),
        _ => smp_style::help_rows(
            "Order Book",
            &[
                HelpRow::run("/orders", "Browse offers or manage My Orders."),
                HelpRow::suggest(
                    "/order buy diamond 16 200",
                    "/order buy ",
                    "Bid for 16 diamonds at 200 each.",
                ),
                HelpRow::suggest(
                    "/order sell hand 16 200",
                    "/order sell hand ",
                    "Sell 16 of the item in your hand at 200 each.",
                ),
                HelpRow::suggest(
                    "/order cancel #5",
                    "/order cancel #",
                    "Cancel your order by ID.",
                ),
                HelpRow::run("/order claim", "Collect waiting items."),
            ],
            None,
        ),
    }
}

fn check_access(g: &Game<'_>, smp: &Smp, me: &Player, trades: bool) -> Result<(), String> {
    if !trades || smp.in_trade(me.uuid) || !g.is_local_player(me.uuid) {
        return Err(
            "Use orders in survival or adventure after finishing your trade or transfer.".into(),
        );
    }
    Ok(())
}

pub(super) fn start(
    g: &mut Game<'_>,
    smp: &mut Smp,
    me: &Player,
    trades: bool,
    market: MarketPage,
) -> Result<(), String> {
    if !smp.market.config.enabled || !smp.market.config.orders.enabled {
        return Err("Orders are closed.".into());
    }
    check_access(g, smp, me, trades)?;
    let e = smp.economy.as_mut().map_err(|_| "Economy unavailable.")?;
    e.seen(me.uuid, &me.name);
    open(g, smp, me.uuid, Location::from_market(market), None)
}

pub(super) fn command(
    g: &mut Game<'_>,
    smp: &mut Smp,
    me: &Player,
    trades: bool,
    line: &str,
) -> Result<Vec<Out>, String> {
    let words: Vec<_> = line.split_whitespace().collect();
    if words != ["order", "claim"]
        && (!smp.market.config.enabled || !smp.market.config.orders.enabled)
    {
        return Err("Orders are closed.".into());
    }
    match words.as_slice() {
        ["orders"] => {
            start(g, smp, me, trades, MarketPage::Main)?;
            return Ok(vec![]);
        }
        ["order"] | ["order" | "orders", "help"] => return Ok(help("order", true)),
        ["order", side @ ("buy" | "sell" | "cancel")]
        | ["order", side @ ("buy" | "sell"), "help"] => return Ok(help(side, true)),
        _ => {}
    }
    check_access(g, smp, me, trades)?;
    let e = smp.economy.as_mut().map_err(|_| "Economy unavailable.")?;
    e.now = crate::now_ms();
    e.seen(me.uuid, &me.name);
    match words.as_slice() {
        ["order", "claim"] => Ok(vec![e.claim_orders_out(me.uuid, &mut GameBag(g))]),
        ["order", "cancel", id] => Ok(vec![e.cancel_order_to_bag(
            me.uuid,
            parse_order_id(id)?,
            Some(&mut GameBag(g)),
        )?]),
        ["order", side @ ("buy" | "sell"), raw, n, p] => {
            let mut bag = GameBag(g);
            let item = if *raw == "hand" {
                let Some((item, _, true)) = bag.held() else {
                    return Err("Hold a plain stackable item.".into());
                };
                item
            } else {
                item_id(raw)
            };
            let order = NewOrder {
                buy: *side == "buy",
                item,
                qty: n.parse().map_err(|_| "Invalid quantity.")?,
                price: p.parse().map_err(|_| "Invalid price.")?,
            };
            let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(me.uuid));
            smp.market.place(e, me, &mut bag, order, line, played)
        }
        _ => Ok(help("order", true)),
    }
}

pub(super) fn clicked(g: &mut Game<'_>, smp: &mut Smp, uuid: u128, slot: i32) {
    if !g.is_local_player(uuid) || smp.in_trade(uuid) {
        return;
    }
    let Some(player) = g.player_info(uuid) else {
        return;
    };
    if !matches!(player.game_mode, 0 | 2) {
        return;
    }
    let me = Player {
        uuid,
        name: player.name,
        may: Grants::NONE,
    };
    let Some(view) = smp.order_menus.get(&uuid) else {
        return;
    };
    let Some(action) = view.actions.get(&(slot as usize)).cloned() else {
        return;
    };
    let window = view.window;
    let mut location = view.location.clone();
    let Ok(e) = &mut smp.economy else { return };
    e.now = crate::now_ms();
    g.acting = Some(uuid);
    let mut out = match action {
        Action::Market(page) => {
            let now = e.now;
            let out = super::open_market_page(g, smp, uuid, page, now);
            tell(g, uuid, out);
            return;
        }
        Action::Show(next) => {
            location.page = next;
            vec![]
        }
        Action::Claim => vec![e.claim_orders_out(uuid, &mut GameBag(g))],
        Action::Cancel(id) => {
            location.page.detail = None;
            vec![
                e.cancel_order_to_bag(uuid, id, Some(&mut GameBag(g)))
                    .unwrap_or_else(Out::Error),
            ]
        }
        Action::Deliver(id) => {
            if e.orders
                .get(id)
                .is_some_and(|(bid, o)| bid && o.expires_ms > e.now)
            {
                let out = sell::deliver(g, smp, &me, id, location);
                tell(g, uuid, out);
                return;
            }
            vec![Out::Error(
                "Order filled or expired. List refreshed.".into(),
            )]
        }
        Action::Buy(id, button) => {
            if e.orders.get(id).is_some_and(|(_, o)| o.expires_ms > e.now) {
                button.execute(&mut smp.market, e, &me, &mut GameBag(g), 0)
            } else {
                vec![Out::Error(
                    "Offer filled or expired. Check the new prices.".into(),
                )]
            }
        }
        Action::Close => {
            g.native_close_menu(uuid);
            smp.order_menus.remove(&uuid);
            return;
        }
    };
    if let Err(err) = open(g, smp, uuid, location, Some(window)) {
        out.push(Out::Error(err));
    }
    tell(g, uuid, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_50_round_trips_the_exact_market_page() {
        use crate::smp_market_menu::{Click, Menus, Origin};
        let shop = Default::default();
        let mut config = crate::smp_market::Config::default();
        config.orders.enabled = true;
        let market = Market::new(config, &[]);
        let mut menus = Menus::default();
        for page in [
            MarketPage::Main,
            MarketPage::Item("minecraft:diamond".into(), Origin::Category(2), 1),
            MarketPage::Item("minecraft:diamond".into(), Origin::Search, 1),
        ] {
            menus.views.insert(1, (Some(9), page.clone()));
            let Click::Orders(from) = menus.click(&shop, &market, 1, 50) else {
                panic!("missing orders switch")
            };
            let (slot, label, action) = market_switch(&from);
            assert_eq!(slot, 50);
            assert!(action == Action::Market(page.clone()));
            if matches!(page, MarketPage::Item(..)) {
                assert_eq!(label, "Back to Diamond");
            }
        }
        // Lists use slot 50 for sorting. An orders view can still return to either list.
        for (page, expected) in [
            (MarketPage::Category(2, 1), "Back to category"),
            (MarketPage::Search(1), "Back to search"),
        ] {
            menus.views.insert(1, (Some(9), page.clone()));
            assert!(matches!(menus.layout(&shop, &market, 1)[50], Cell::Sort(_)));
            let (slot, label, action) = market_switch(&page);
            assert_eq!(slot, 50);
            assert_eq!(label, expected);
            assert!(action == Action::Market(page));
        }
    }

    #[test]
    fn refresh_cannot_authorize_selling_more_of_the_same_stack() {
        let item = "minecraft:cobblestone";
        let button = |qty, total| {
            let line = Quote {
                item: item.into(),
                requested_qty: 64,
                qty,
                total,
                ..Default::default()
            };
            Button::Sell(
                item.into(),
                64,
                Sale {
                    lines: vec![line],
                    total,
                },
            )
        };
        let old = button(1, 50);
        assert!(button(64, 63).worse_than(&old));
        assert!(!button(1, 55).worse_than(&old));
    }

    #[test]
    fn capped_purchase_keeps_both_price_legs_and_the_total() {
        use mod_api::{Identifier, Tag, testing::FakeHost};
        let mut host = FakeHost::new();
        host.registries
            .resolve_items([Identifier::parse("minecraft:lime_concrete").unwrap()])
            .unwrap();
        let game = Game::new(&mut host);
        let dir = std::env::temp_dir().join(format!("smp-order-lore-{}", std::process::id()));
        let e = Economy::open(&dir, Default::default()).unwrap();
        let button = Button::Buy(Quote {
            qty: 2304,
            players: vec![crate::smp_orderbook::Fill {
                id: 1,
                qty: 4,
                price: 100,
                tax: 12,
            }],
            npc_qty: 2300,
            npc_coins: 460_000,
            total: 460_400,
            ..Default::default()
        });
        let stack = button.draw(&game, &e, false, Some("Limited to 2,304 items per click."));
        let patch = stack.components().unwrap().as_nbt();
        let Some(Tag::List(lines)) = patch.get(&"minecraft:lore".into()) else {
            panic!("missing quote")
        };
        for expected in [
            "Players: 4 @ 100 coins each",
            "Market: 2300 for 460,000 coins",
            "Total: 460,400 coins",
            "Limited to 2,304 items per click.",
        ] {
            assert!(lines.iter().any(|line| matches!(line, Tag::Compound(c) if c.get(&"text".into()) == Some(&Tag::String(expected.into())))));
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn cancel_id_accepts_the_gui_order_label() {
        assert_eq!(parse_order_id("#5"), Ok(5));
        assert_eq!(parse_order_id("5"), Ok(5));
    }
}
