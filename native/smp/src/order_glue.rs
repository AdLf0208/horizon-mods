//! /orders views store the actions actually shown, including immutable order
//! IDs. A row is never resolved by its position in a newly sorted list.
use super::{GameBag, Smp, sell, tell};
use crate::{
    host::{Game, MAIN, OFFHAND},
    smp_economy::{Economy, Out, Player},
    smp_market::{Bag, Counts, Market, item_id, title_name},
    smp_market_menu::Cell,
    smp_orderbook::{NewOrder, Quote, Sale},
    smp_perm::Grants,
    smp_store::uuid_string,
};
use mod_api::{ItemStack, Text};
use std::collections::HashMap;

fn parse_order_id(raw: &str) -> Result<u64, String> {
    raw.trim_start_matches('#')
        .parse()
        .map_err(|_| "Invalid order ID.".into())
}

#[derive(Clone)]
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
    let button = match cell {
        Cell::Buy(id, n) => Button::Buy(smp.market.buy_quote(e, uuid, id, *n)),
        Cell::Sell(id, _) | Cell::SellAll(id) => {
            let have = g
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
            let mut items = Counts::default();
            items.give(id, qty);
            let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
            Button::Sell(
                id.clone(),
                qty,
                smp.market.sale_quote(e, uuid, &items, played, None),
            )
        }
        _ => return None,
    };
    Some((
        button.draw(g, e, matches!(cell, Cell::SellAll(_)), None),
        button,
    ))
}

#[derive(Clone, Copy, Default)]
enum Tab {
    #[default]
    All,
    Bids,
    Asks,
    Mine,
}

#[derive(Default, Clone, Copy)]
struct Page {
    tab: Tab,
    index: usize,
    detail: Option<u64>,
}

enum Action {
    Show(Page),
    Deliver(u64),
    Buy(u64, Button),
    Cancel(u64),
    Claim,
    Close,
}

#[derive(Default)]
pub(super) struct View {
    pub window: i32,
    page: Page,
    actions: HashMap<usize, Action>,
}

fn open(g: &mut Game<'_>, smp: &mut Smp, who: u128, mut page: Page) -> Result<(), String> {
    let e = smp.economy.as_ref().map_err(|_| "Economy unavailable.")?;
    let mut slots = vec![None; 54];
    let mut actions = HashMap::new();
    let owner = uuid_string(who);
    let mut entries: Vec<_> = e
        .orders
        .entries(e.now)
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
                    "Cancel and return to mail"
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
        slots[45] = Some(g.button("minecraft:arrow", "Back", "white"));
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
            slots[45] = Some(g.button("minecraft:arrow", "Previous", "white"));
            actions.insert(
                45,
                Action::Show(Page {
                    index: page.index - 1,
                    ..page
                }),
            );
        }
        if page.index + 1 < pages {
            slots[53] = Some(g.button("minecraft:arrow", "Next", "white"));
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
                &[("Try another tab or post an order.".into(), "gray")],
            ));
        }
        format!("Order Book · {} · {}/{}", tab_name, page.index + 1, pages)
    };
    for cell in slots.iter_mut().skip(45).take(9) {
        if cell.is_none() {
            *cell = Some(g.button("minecraft:gray_stained_glass_pane", " ", "gray"));
        }
    }
    for (slot, icon, label, tab) in [
        (46, "book", "All", Tab::All),
        (47, "emerald", "Buy Orders", Tab::Bids),
        (48, "gold_ingot", "Sell Offers", Tab::Asks),
        (50, "player_head", "My Orders", Tab::Mine),
    ] {
        let active = std::mem::discriminant(&page.tab) == std::mem::discriminant(&tab);
        let tab_lore = if active {
            vec![("Active tab".into(), "aqua")]
        } else {
            Vec::new()
        };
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
    slots[49] = Some(g.with_lore(
        g.button("minecraft:writable_book", "Post an order", "yellow"),
        &[
            ("/order buy <item|hand> <count> <price>".into(), "green"),
            ("/order sell <item|hand> <count> <price>".into(), "gold"),
            (
                format!(
                    "Seller tax: {}%",
                    smp.market.config.orders.tax_percent.min(99)
                ),
                "gray",
            ),
        ],
    ));
    let waiting = e.orders.waiting(who);
    slots[51] = Some(g.button(
        "minecraft:chest",
        &format!("Claim Mail ({waiting})"),
        "aqua",
    ));
    actions.insert(51, Action::Claim);
    slots[52] = Some(g.button("minecraft:barrier", "Close", "red"));
    actions.insert(52, Action::Close);
    let window = g
        .native_open_menu(who, 6, Text::literal(title), slots)
        .ok_or("Could not open orders.")?;
    smp.order_menus.insert(
        who,
        View {
            window,
            page,
            actions,
        },
    );
    Ok(())
}

pub(super) fn command(
    g: &mut Game<'_>,
    smp: &mut Smp,
    me: &Player,
    trades: bool,
    line: &str,
) -> Result<Vec<Out>, String> {
    if !smp.market.config.enabled || !smp.market.config.orders.enabled {
        return Err("Orders are closed.".into());
    }
    if !trades || smp.in_trade(me.uuid) || !g.is_local_player(me.uuid) {
        return Err(
            "Use orders in survival or adventure after finishing your trade or transfer.".into(),
        );
    }
    let e = smp.economy.as_mut().map_err(|_| "Economy unavailable.")?;
    e.now = crate::now_ms();
    e.seen(me.uuid, &me.name);
    let words: Vec<_> = line.split_whitespace().collect();
    match words.as_slice() {
        ["orders"]=>{open(g,smp,me.uuid,Page::default())?; Ok(vec![])},
        ["order","claim"]=>Ok(vec![Out::Reply(e.claim_orders(me.uuid,&mut GameBag(g)))]),
        ["order", "cancel", id] => Ok(vec![Out::Reply(
            e.cancel_order(me.uuid, parse_order_id(id)?)?,
        )]),
        ["order",side @ ("buy"|"sell"),raw,n,p]=>{
            let mut bag=GameBag(g);
            let item=if *raw=="hand" {
                let Some((item,_,true))=bag.held() else {return Err("Hold a plain stackable item.".into())};
                item
            } else {item_id(raw)};
            let order=NewOrder{buy:*side=="buy",item,qty:n.parse().map_err(|_|"Invalid quantity.")?,price:p.parse().map_err(|_|"Invalid price.")?};
            smp.market.place(e,me,&mut bag,order)
        }
        _=>Err("Use /orders, /order buy|sell <item|hand> <count> <price>, /order cancel <id> or /order claim.".into())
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
    let Some(view) = smp.order_menus.get_mut(&uuid) else {
        return;
    };
    let Some(action) = view.actions.remove(&(slot as usize)) else {
        return;
    };
    let mut page = view.page;
    let Ok(e) = &mut smp.economy else { return };
    e.now = crate::now_ms();
    g.acting = Some(uuid);
    let mut out = match action {
        Action::Show(next) => {
            page = next;
            vec![]
        }
        Action::Claim => vec![Out::Reply(e.claim_orders(uuid, &mut GameBag(g)))],
        Action::Cancel(id) => {
            page.detail = None;
            vec![e.cancel_order(uuid, id).map_or_else(Out::Error, Out::Reply)]
        }
        Action::Deliver(id) => {
            if e.orders
                .get(id)
                .is_some_and(|(bid, o)| bid && o.expires_ms > e.now)
            {
                let out = sell::deliver(g, smp, &me, id);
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
    if let Err(err) = open(g, smp, uuid, page) {
        out.push(Out::Error(err));
    }
    tell(g, uuid, out);
}

#[cfg(test)]
mod tests {
    use super::*;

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
