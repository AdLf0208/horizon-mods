//! /orders views store the actions actually shown, including immutable order
//! IDs. A row is never resolved by its position in a newly sorted list.
use super::{
    GameBag, Smp, listing, tell,
    trading::{self as ui, Frame, Navigation},
};
use crate::{
    host::Game,
    smp_economy::{Economy, Out, Player},
    smp_market::{Bag, Counts, Market, item_id, title_name},
    smp_market_menu::{self as menu, Cell, Draft, PER_PAGE, Page as MarketPage},
    smp_orderbook::{NewOrder, QuickOfferQuote, Quote, Sale, SellOffer, Submission, unit_amount},
    smp_perm::Grants,
    smp_store::uuid_string,
};
use crate::{
    smp_auction::{AuctionHouse, Listing, Page as AuctionPage, Parcel},
    smp_style,
};
use mod_api::{ItemStack, Text};
use smp_style::{Span, icons};
use std::collections::{BTreeMap, HashMap};

fn parse_order_id(raw: &str) -> Result<u64, String> {
    raw.trim_start_matches('#')
        .parse()
        .map_err(|_| "Invalid order ID.".into())
}

#[derive(Clone, PartialEq)]
pub(super) enum Button {
    Buy(Quote),
    Sell(String, u32, Sale),
    QuickOffer(QuickOfferQuote),
}

fn counted_name(item: &str, qty: u32) -> String {
    let mut name = title_name(item);
    // Keep material names and existing plurals such as Oak Planks intact.
    const COUNTABLE: &[&str] = &[
        "Apple", "Block", "Brick", "Carrot", "Diamond", "Egg", "Emerald", "Ingot", "Log", "Nugget",
        "Pearl", "Rod", "Sapling", "Seed", "Shard", "Slice", "Stick",
    ];
    if qty > 1
        && name
            .split_whitespace()
            .next_back()
            .is_some_and(|word| COUNTABLE.contains(&word))
    {
        name.push('s');
    }
    name
}

impl Button {
    fn worse_than(&self, old: &Self) -> bool {
        match (self, old) {
            (Self::Buy(new), Self::Buy(prev)) => {
                new.item != prev.item || new.total > prev.total || new.qty != prev.qty
            }
            (Self::Sell(_, new_qty, new), Self::Sell(_, prev_qty, prev)) => {
                new_qty != prev_qty || !new.honors(prev)
            }
            _ => true,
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
        if let Self::QuickOffer(q) = self {
            let order = NewOrder {
                buy: false,
                item: q.item.clone(),
                qty: q.qty,
                price: q.unit_price,
            };
            return match market.submit_order(
                e,
                me,
                bag,
                order,
                Submission::Menu {
                    original: None,
                    quoted: &q.quoted,
                },
                played,
            ) {
                Ok(lines) => lines,
                Err(err) => vec![smp_style::error(err)],
            };
        }
        let fresh = match self {
            Self::Buy(q) => Self::Buy(market.buy_quote(e, me.uuid, &q.item, q.qty)),
            Self::Sell(item, n, _) => {
                let qty = bag.count(item).min(*n);
                if qty == 0 {
                    return vec![Out::Error(format!(
                        "You have no {} to sell.",
                        crate::smp_market::title_name(item)
                    ))];
                }
                let mut items = Counts::default();
                items.give(item, qty);
                let sale = market.sale_quote(e, me.uuid, &items, played, None);
                Self::Sell(item.clone(), qty, sale)
            }
            Self::QuickOffer(_) => unreachable!(),
        };
        if fresh.worse_than(self) {
            let msg = match (&fresh, self) {
                (Self::Buy(new), Self::Buy(prev)) if new.qty < prev.qty => {
                    "Offer no longer available. Review the new quote."
                }
                (Self::Sell(_, new_qty, _), Self::Sell(_, prev_qty, _)) if new_qty < prev_qty => {
                    "Inventory changed. Review the new quote."
                }
                _ => "Price changed. Review the new quote.",
            };
            return vec![smp_style::error(msg)];
        }
        match fresh {
            Self::Buy(q) if !market.config.orders.enabled => {
                market.buy(e, me, bag, &[&q.item, &q.qty.to_string()])
            }
            Self::Sell(item, qty, _) if !market.config.orders.enabled => {
                market.sell_guarded(e, me, bag, &[&item, &qty.to_string()], e.now, played)
            }
            Self::Buy(q) => market.exchange_buy(e, me, bag, &q.item, q.qty, Some(&q)),
            Self::Sell(_, _, sale) => market.exchange_sell(e, me, bag, sale, None),
            Self::QuickOffer(_) => unreachable!(),
        }
    }

    fn draw(&self, g: &Game<'_>, all: bool) -> ItemStack {
        if let Self::QuickOffer(q) = self {
            let icon = if all {
                "minecraft:redstone_block"
            } else {
                icons::REJECT
            };
            let name = counted_name(&q.item, q.qty);
            let count = Economy::number(q.qty.into());
            let label = if all {
                format!("List All ({count} {name})")
            } else {
                format!("List {count} {name}")
            };
            let mut price = vec![Span::new(
                format!("{}c", Economy::number(q.offer_total)),
                "green",
            )];
            if q.qty > 1 {
                price.push(Span::new(
                    format!(" · {}c each", Economy::number(q.unit_price)),
                    "gray",
                ));
            }
            if q.gain_percent > 0 {
                price.push(Span::new(format!(" (+{}%)", q.gain_percent), "green"));
            }
            let lore = vec![
                price,
                vec![Span::new(
                    format!("Est. sell time · {}", q.est_time.label()),
                    q.est_time.color(),
                )],
            ];
            return g.trade_tooltip(
                g.button_count(icon, q.qty.min(64), &label, "white"),
                &[Span::new(label, "white")],
                &lore,
            );
        }
        let (q, icon, verb) = match self {
            Self::Buy(q) => (q, icons::CONFIRM, "Buy"),
            Self::Sell(_, _, sale) if all => {
                (&sale.lines[0], "minecraft:redstone_block", "Sell All")
            }
            Self::Sell(_, _, sale) => (&sale.lines[0], icons::REJECT, "Sell"),
            Self::QuickOffer(_) => unreachable!(),
        };
        let name = counted_name(&q.item, q.requested_qty.max(q.qty));
        let count = Economy::number(q.qty.into());
        let label = if all && q.qty == q.requested_qty {
            format!("{verb} ({count} {name})")
        } else if all {
            format!(
                "Sell {count} of {} {name}",
                Economy::number(q.requested_qty.into())
            )
        } else {
            format!("{verb} {count} {name}")
        };
        let mut price = vec![Span::new(
            format!("{}c", Economy::number(q.total)),
            q.amount_color(),
        )];
        if q.qty > 1 {
            price.push(Span::new(
                format!(" · {}c each", unit_amount(q.total, q.qty)),
                "gray",
            ));
        }
        let mut lore = vec![price];
        if q.npc_qty > 0 && q.npc_qty < q.qty {
            lore.push(vec![]);
            for (source, qty, coins) in [
                ("Players", q.qty - q.npc_qty, q.total - q.npc_coins),
                ("Market", q.npc_qty, q.npc_coins),
            ] {
                let count = Economy::number(qty.into());
                let unit = unit_amount(coins, qty);
                lore.push(vec![Span::new(
                    format!("{source}  {count} × {unit}c"),
                    "gray",
                )]);
            }
        }
        g.trade_tooltip(
            g.button_count(icon, q.qty.min(64), &label, "white"),
            &[Span::new(label, "white")],
            &lore,
        )
    }
}

fn min_npc_sell_qty(m: &Market, id: &str) -> Option<u32> {
    if !m.can_npc_sell(id) || m.value(id, 64, false).0 <= 0 {
        return None;
    }
    let (mut lo, mut hi) = (1u32, 64u32);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if m.value(id, mid, false).0 > 0 {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Some(lo)
}

pub(super) fn sell_unavailable(
    m: &Market,
    e: &Economy,
    who: u128,
    id: &str,
    have: u32,
    played: i64,
) -> Vec<(String, &'static str)> {
    if m.base(id).buy <= 0 && m.base(id).sell <= 0 {
        return vec![("No buyers".into(), "gray")];
    }
    if have == 0 {
        return vec![("None in inventory".into(), "gray")];
    }
    if m.can_npc_sell(id) && m.npc_sale_limit(e, who, id, 1, played) == 0 {
        return vec![("Sell limit reached".into(), "gray")];
    }
    if m.config.orders.enabled
        && e.orders
            .entries(e.now)
            .any(|(bid, o)| bid && o.item == id && o.owner == uuid_string(who))
    {
        return vec![("You can’t fill your own Buy Order".into(), "gray")];
    }
    if let Some(min_n) = min_npc_sell_qty(m, id) {
        let each = m.sell_fraction(id).unwrap_or_else(|| "Less than 1c".into());
        let mut lines = vec![(format!("{each} each"), "gray")];
        if min_n > 1 {
            lines.push((format!("Need at least {min_n} to sell"), "gray"));
        }
        return lines;
    }
    vec![("No buyers".into(), "gray")]
}

pub(super) fn sell_instant_status(
    smp: &Smp,
    who: u128,
    id: &str,
    have: u32,
    played: i64,
) -> Result<(u32, i64), Vec<(String, &'static str)>> {
    let e = smp.economy.as_ref().unwrap();
    if have == 0 {
        return Err(sell_unavailable(&smp.market, e, who, id, 0, played));
    }
    let mut items = Counts::default();
    items.give(id, have);
    let sale = smp.market.sale_quote(e, who, &items, played, None);
    let Some(line) = sale.lines.first().filter(|l| l.total > 0) else {
        return Err(sell_unavailable(&smp.market, e, who, id, have, played));
    };
    Ok((line.qty, sale.total))
}

pub(super) fn validate_custom_instant(
    g: &mut Game<'_>,
    smp: &Smp,
    who: u128,
    id: &str,
    kind: menu::InstantKind,
    qty: u32,
) -> Result<(), String> {
    g.acting = Some(who);
    match kind {
        menu::InstantKind::Buy => {
            let room = g.native_room_for(id);
            if room == 0 {
                return Err("Your inventory is full.".into());
            }
            if qty > room {
                return Err(format!(
                    "Inventory only has room for {}.",
                    Economy::number(room.into())
                ));
            }
            Ok(())
        }
        menu::InstantKind::Sell => {
            let have = g.native_count_items(id);
            if have == 0 {
                return Err("None in inventory.".into());
            }
            if qty > have {
                return Err(format!(
                    "Only {} in inventory.",
                    Economy::number(have.into())
                ));
            }
            let e = smp.economy.as_ref().unwrap();
            let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
            let mut items = Counts::default();
            items.give(id, qty);
            let sale = smp.market.sale_quote(e, who, &items, played, None);
            let Some(line) = sale.lines.first().filter(|l| l.total > 0) else {
                let lines = sell_unavailable(&smp.market, e, who, id, have, played);
                let reason = lines
                    .into_iter()
                    .map(|(text, _)| text)
                    .collect::<Vec<_>>()
                    .join(" — ");
                return Err(format!("{reason}."));
            };
            if line.qty < qty {
                return Err(format!(
                    "You can sell up to {}.",
                    Economy::number(line.qty.into())
                ));
            }
            Ok(())
        }
        menu::InstantKind::QuickOffer => {
            let have = g.native_count_items(id);
            if have == 0 {
                return Err("None in inventory.".into());
            }
            if qty > have {
                return Err(format!(
                    "Only {} in inventory.",
                    Economy::number(have.into())
                ));
            }
            Ok(())
        }
    }
}

fn book_lines(smp: &Smp, who: u128, id: &str) -> Vec<Vec<Span>> {
    let m = &smp.market;
    let e = smp.economy.as_ref().unwrap();
    let mut lines = vec![];
    let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
    let owner = uuid_string(who);
    for bids in [false, true] {
        let (heading, (price, units)) = if bids {
            lines.push(vec![]);
            let limit = m.npc_sale_limit(e, who, id, 64, played).min(64);
            let quote = if !m.can_npc_sell(id) || limit == 0 {
                (0, 0)
            } else {
                let single = m.value(id, 1, false);
                if single.0 == 0 && limit > 1 {
                    m.value(id, limit, false)
                } else {
                    single
                }
            };
            ("Buy Orders", quote)
        } else {
            let quote = if m.base(id).buy > 0 {
                m.value(id, 1, true)
            } else {
                (0, 0)
            };
            ("Sell Offers", quote)
        };
        let tiers = e.orders.tiers(m, id, bids, who, e.now, usize::MAX);
        let color = if bids { "green" } else { "red" };
        lines.push(vec![Span::new(heading, "white")]);
        if tiers.is_empty() {
            lines.push(vec![Span::new("Players  —", "gray")]);
        }
        for &(gross, qty, _) in tiers.iter().take(4) {
            lines.push(vec![
                Span::new(
                    format!("Players  {} × ", Economy::number(qty as i64)),
                    "gray",
                ),
                Span::new(format!("{}c", Economy::number(gross)), color),
            ]);
        }
        if tiers.len() > 4 {
            lines.push(vec![Span::new(
                format!("{} more price levels", tiers.len() - 4),
                "gray",
            )]);
        }
        if price > 0 {
            lines.push(vec![
                Span::new("Market  ", "gray"),
                Span::new(format!("{}c", Economy::number(price)), color),
                Span::new(
                    if units > 1 {
                        format!(" for {units}")
                    } else {
                        " each".into()
                    },
                    "gray",
                ),
            ]);
        } else {
            lines.push(vec![Span::new("Market  —", "gray")]);
        }
    }
    if e.orders
        .entries(e.now)
        .any(|(_, o)| o.owner == owner && o.item == id)
    {
        lines.push(vec![]);
        lines.push(vec![Span::new("Your trades are hidden", "gray")]);
    }
    lines
}

pub(super) fn market_button(
    g: &mut Game<'_>,
    smp: &Smp,
    who: u128,
    cell: &Cell,
) -> (ItemStack, Option<Button>) {
    let e = smp.economy.as_ref().unwrap();
    let m = &smp.market;
    let (id, requested, kind, all) = match cell {
        Cell::Buy(id, n) => (id, *n, 0u8, false),
        Cell::Sell(id, n) => (id, *n, 1u8, false),
        Cell::SellAll(id) => (id, g.native_count_items(id), 1u8, true),
        Cell::QuickOffer(id, n) => (id, *n, 2u8, false),
        Cell::QuickOfferAll(id) => (id, g.native_count_items(id), 2u8, true),
        _ => unreachable!(),
    };
    let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
    let have = g.native_count_items(id);
    let verb = match kind {
        0 => "Buy",
        1 => "Sell",
        _ => "List",
    };
    let label = if all {
        format!("{verb} All")
    } else {
        format!("{verb} {requested}")
    };
    let disabled = |g: &Game<'_>, lines: Vec<(String, &'static str)>| {
        (
            g.with_lore(
                g.button_count(
                    "minecraft:gray_concrete",
                    requested.clamp(1, 64),
                    &label,
                    "gray",
                ),
                &lines,
            ),
            None,
        )
    };
    let reason = |g: &Game<'_>, why: String| disabled(g, vec![(why, "gray")]);
    let button = if kind == 0 {
        let q = m.buy_quote(e, who, id, requested);
        if q.qty == 0 || q.total <= 0 {
            let own = m.config.orders.enabled
                && e.orders
                    .entries(e.now)
                    .any(|(bid, o)| !bid && o.item == *id && o.owner == uuid_string(who));
            return reason(
                g,
                if own {
                    "You can’t fill your own Sell Offer"
                } else {
                    "None for sale"
                }
                .into(),
            );
        }
        if q.qty < requested {
            return reason(g, format!("Only {} for sale", q.qty));
        }
        if e.balance(who) < q.total {
            return disabled(g, vec![(format!("Requires {}", e.money(q.total)), "red")]);
        }
        let room = g.native_room_for(id);
        if room < requested {
            return reason(
                g,
                if room == 0 {
                    "Inventory full".into()
                } else {
                    format!("Room for {room} more")
                },
            );
        }
        Button::Buy(q)
    } else if kind == 2 {
        if have == 0 {
            return reason(g, "None in inventory".into());
        }
        if requested > have {
            return reason(g, format!("Only {have} in inventory"));
        }
        let Some(q) = m.quick_offer_quote(e, who, id, requested, played, None) else {
            return reason(g, "Instant sell is already best".into());
        };
        let order = NewOrder {
            buy: false,
            item: id.clone(),
            qty: requested,
            price: q.unit_price,
        };
        if let Err(err) = m.order_preview(e, who, &mut GameBag::new(g), &order, None, played) {
            return reason(g, err);
        }
        Button::QuickOffer(q)
    } else {
        if have == 0 {
            return disabled(g, sell_unavailable(m, e, who, id, have, played));
        }
        if requested > have {
            return reason(g, format!("Only {have} in inventory"));
        }
        let mut items = Counts::default();
        items.give(id, requested);
        let sale = m.sale_quote(e, who, &items, played, None);
        let Some(q) = sale.lines.first() else {
            return disabled(g, sell_unavailable(m, e, who, id, have, played));
        };
        if q.qty < requested && !all {
            return reason(g, format!("You can sell up to {}", q.qty));
        }
        Button::Sell(id.clone(), requested, sale)
    };
    (button.draw(g, all), Some(button))
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Tab {
    #[default]
    All,
    Bids,
    Asks,
    Auctions,
    MyBids,
}
impl Tab {
    const PRIVATE: [&'static str; 5] = [
        "All Trades",
        "Buy Orders",
        "Sell Offers",
        "Auctions",
        "My Bids",
    ];
    const TABS: [Self; 5] = [
        Self::All,
        Self::Bids,
        Self::Asks,
        Self::Auctions,
        Self::MyBids,
    ];
    fn name(self) -> &'static str {
        Self::PRIVATE[self as usize]
    }
    fn color(self) -> &'static str {
        match self {
            Self::Bids | Self::MyBids => "green",
            Self::Asks => "red",
            Self::Auctions => "gold",
            Self::All => "white",
        }
    }
}
#[derive(Clone, Default, PartialEq, Debug)]
pub(super) struct List {
    tab: Tab,
    sort: usize,
    index: usize,
    query: String,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Quantity,
    Price,
    Depth,
    Confirm,
}
impl Step {
    fn name(self) -> &'static str {
        match self {
            Self::Quantity => "Quantity",
            Self::Price | Self::Depth => "Unit price",
            Self::Confirm => "Confirm",
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Editor {
    item: String,
    draft: Draft,
    step: Step,
    previous: Vec<(Step, Draft)>,
    original: Option<SellOffer>,
    auction_total: Option<i64>,
    /// The inventory stack `/ah sell` was opened with; only it is sold.
    picked: Option<(usize, ItemStack)>,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Location {
    List(List),
    Book(String),
    Mail(usize),
    Group(String, Option<bool>, usize),
    Detail(u64),
    Draft(Editor),
}
impl List {
    fn tabs(&self, auctions_enabled: bool) -> &'static [&'static str] {
        if auctions_enabled {
            &Tab::PRIVATE
        } else {
            &Tab::PRIVATE[..3]
        }
    }

    fn heading(&self) -> &'static str {
        match self.tab {
            Tab::All => "My Trades",
            Tab::Auctions => "My Auctions",
            Tab::Bids => "My Buy Orders",
            Tab::Asks => "My Sell Offers",
            _ => self.tab.name(),
        }
    }

    fn sorts(&self) -> &'static [&'static str] {
        &["Newest", "A–Z", "Z–A"]
    }
}

impl Location {
    pub fn list(menus: &menu::Menus, who: u128) -> Self {
        let saved = menus
            .profiles
            .get(&who)
            .map(|p| p.my_orders)
            .unwrap_or_default();
        let mut list = List::default();
        if saved.sort < list.sorts().len() {
            list.sort = saved.sort;
        }
        Self::List(list)
    }
    pub fn auction_trades(menus: &menu::Menus, who: u128, bids: bool) -> Self {
        let mut location = Self::list(menus, who);
        if let Self::List(list) = &mut location {
            list.tab = if bids { Tab::MyBids } else { Tab::All };
        }
        location
    }
    pub fn create(item: String, buy: bool) -> Self {
        Self::Draft(Editor {
            item,
            draft: Draft::new(buy),
            step: Step::Quantity,
            previous: vec![],
            original: None,
            auction_total: None,
            picked: None,
        })
    }
    pub(super) fn auction_offer(
        market: &Market,
        line: &str,
        held: impl FnOnce() -> Option<(String, u32, bool)>,
    ) -> Option<Self> {
        if !market.config.enabled || !market.config.orders.enabled {
            return None;
        }
        let mut words = line.split_whitespace();
        if words.next()? != "ah" || words.next()? != "sell" {
            return None;
        }
        let total = crate::smp_economy::parse_amount(words.next()?)?;
        let count = words.next().map(str::parse::<u32>).transpose().ok()?;
        if words.next().is_some() {
            return None;
        }
        let (item, have, true) = held()? else {
            return None;
        };
        Self::stack_offer(market, item, have, count.unwrap_or(have), total)
    }

    pub(super) fn stack_offer(
        market: &Market,
        item: String,
        have: u32,
        qty: u32,
        total: i64,
    ) -> Option<Self> {
        let base = market.config.items.get(&item)?;
        if qty == 0
            || qty > have
            || (base.buy <= 0 && base.sell <= 0)
            || !crate::smp_market::valid_id(&item)
        {
            return None;
        }
        // /ah quotes the whole lot. Round up without adding to a large total.
        let price = 1 + (total - 1) / i64::from(qty);
        Some(Self::Draft(Editor {
            item,
            draft: Draft {
                buy: false,
                qty: Some(qty),
                price: Some(price),
            },
            step: Step::Confirm,
            previous: vec![],
            original: None,
            auction_total: Some(total),
            picked: None,
        }))
    }
    pub fn label(&self) -> String {
        match self {
            Self::List(list) => {
                let name = list.heading();
                if list.query.is_empty() {
                    name.into()
                } else {
                    format!("{name} · {}", menu::short(&list.query))
                }
            }
            Self::Book(item) => format!("Order Book · {}", menu::short(&title_name(item))),
            Self::Group(item, buy, _) => format!(
                "{} · {}",
                match buy {
                    Some(true) => "Buy Orders",
                    Some(false) => "Sell Offers",
                    None => "My Trades",
                },
                menu::short(&title_name(item))
            ),
            Self::Mail(_) => "Trade Mailbox".into(),
            Self::Detail(id) => format!("Order #{id}"),
            Self::Draft(Editor {
                original: Some(old),
                step,
                ..
            }) => format!("Edit #{} · {}", old.id, step.name()),
            Self::Draft(editor) => format!(
                "{} · {}",
                if editor.draft.buy {
                    "Buy Order"
                } else {
                    "Sell Offer"
                },
                editor.step.name()
            ),
        }
    }
    pub fn is_search(&self) -> bool {
        matches!(self, Self::List(list) if !list.query.is_empty())
    }
    pub fn input_value(&self) -> Option<i64> {
        let Self::Draft(editor) = self else {
            return None;
        };
        match editor.step {
            Step::Quantity => editor.draft.qty.map(i64::from),
            Step::Price | Step::Depth => editor.draft.price,
            Step::Confirm => None,
        }
    }

    pub fn input_hint(&self, g: &mut Game<'_>) -> String {
        match self {
            Self::Draft(editor) if editor.step == Step::Quantity => {
                if editor.draft.buy {
                    return "Whole numbers".into();
                }
                let have = editor.available(g.native_count_items(&editor.item));
                format!("{have} available")
            }
            Self::Draft(_) => "Whole coins only".into(),
            _ => "Enter an item".into(),
        }
    }

    pub fn input(
        &mut self,
        g: &mut Game<'_>,
        raw: &str,
        nav: &mut Navigation,
        who: u128,
    ) -> Result<(), String> {
        match self {
            Self::List(list) => {
                let query = menu::sanitize(raw);
                if list.query != query || list.index != 0 {
                    nav.push(who, Frame::Orders(Self::List(list.clone())));
                }
                list.query = query;
                list.index = 0;
            }
            Self::Draft(editor) => {
                let mut next = editor.draft.clone();
                if editor.step == Step::Quantity {
                    next.qty = None;
                } else {
                    next.price = None;
                }
                next.custom(raw)?;
                if editor.step == Step::Quantity && !next.buy {
                    let have = editor.available(g.native_count_items(&editor.item));
                    if next.qty.is_some_and(|qty| qty > have) {
                        return Err(format!("Only {have} eligible items available."));
                    }
                }
                editor.advance(next);
            }
            _ => return Err("Input is closed.".into()),
        }
        Ok(())
    }
}
impl Editor {
    fn available(&self, inventory: u32) -> u32 {
        // `/ah sell` offers the one stack it was opened with, nothing else.
        self.picked
            .as_ref()
            .map_or(inventory, |(_, stack)| stack.count())
            .saturating_add(self.original.as_ref().map_or(0, |o| o.remaining_qty))
    }

    fn go_to(&mut self, step: Step, draft: Draft) {
        self.previous.push((self.step, self.draft.clone()));
        self.step = step;
        self.draft = draft;
    }
    fn advance(&mut self, next: Draft) {
        let step = if next.price.is_none() {
            Step::Price
        } else {
            Step::Confirm
        };
        self.go_to(step, next);
    }
    fn back(&mut self) {
        (self.step, self.draft) = self.previous.pop().expect("previous draft step");
    }
}
#[derive(Clone, PartialEq)]
enum Action {
    Back,
    Close,
    Claim(bool),
    Auction(u64),
    Parcel(usize, Parcel),
    Delivery(usize, crate::smp_orderbook::OrderMail),
    Search,
    ResetFilters,
    Side,
    Sort,
    Page(usize),
    Detail(u64),
    Group(String, Option<bool>, u64),
    Replace(bool, SellOffer),
    Cancel(u64, u32),
    Edit(Step),
    ToggleBook,
    Set(Draft),
    Custom,
    Confirm(NewOrder, Quote),
}
pub(super) struct View {
    pub window: i32,
    pub location: Location,
    actions: HashMap<usize, Action>,
}

struct Row {
    side: Tab,
    item: String,
    label: String,
    count: usize,
    created: i64,
    lore: Vec<(String, &'static str)>,
    action: Action,
}
pub(super) fn order_banner(buy: bool) -> &'static str {
    if buy {
        "minecraft:lime_banner"
    } else {
        "minecraft:red_banner"
    }
}

fn private_row(orders: &[(bool, &SellOffer)]) -> Row {
    let (buy, first) = orders[0];
    let count = orders.len();
    let mixed = orders.iter().any(|(bid, _)| *bid != buy);
    let mut lore = Vec::new();
    for bids in [true, false] {
        let mut side = orders
            .iter()
            .filter(|(bid, _)| *bid == bids)
            .map(|(_, o)| *o);
        let Some(order) = side.next() else { continue };
        let mut remaining = i64::from(order.remaining_qty);
        let mut low = order.unit_price;
        let mut high = low;
        for o in side {
            remaining += i64::from(o.remaining_qty);
            low = low.min(o.unit_price);
            high = high.max(o.unit_price);
        }
        let price = if low == high {
            format!("{}c", Economy::number(low))
        } else {
            format!("{}–{}c", Economy::number(low), Economy::number(high))
        };
        let qty = Economy::number(remaining);
        if mixed {
            let (label, color) = if bids {
                ("Buying", "green")
            } else {
                ("Selling", "red")
            };
            lore.push((format!("{label} · {qty} × {price}"), color));
        } else {
            lore.push((format!("{qty} remaining"), "gray"));
            lore.push((format!("{price} each"), "white"));
        }
    }
    let action = if count == 1 {
        Action::Detail(first.id)
    } else {
        let newest = orders.iter().map(|(_, o)| o.id).max().unwrap();
        Action::Group(first.item.clone(), (!mixed).then_some(buy), newest)
    };
    Row {
        side: if mixed {
            Tab::All
        } else if buy {
            Tab::Bids
        } else {
            Tab::Asks
        },
        item: first.item.clone(),
        label: title_name(&first.item),
        count,
        created: orders.iter().map(|(_, o)| o.created_ms).max().unwrap(),
        lore,
        action,
    }
}

fn group_orders<'a>(
    e: &'a Economy,
    who: u128,
    item: &str,
    buy: Option<bool>,
) -> Vec<(bool, &'a SellOffer)> {
    let owner = uuid_string(who);
    let mut orders: Vec<_> = e
        .orders
        .entries(e.now)
        .filter(|(bid, o)| {
            buy.is_none_or(|side| side == *bid) && o.owner == owner && o.item == item
        })
        .collect();
    orders.sort_unstable_by_key(|&(bid, o)| {
        (
            !bid,
            if bid { -o.unit_price } else { o.unit_price },
            o.created_ms,
            o.id,
        )
    });
    orders
}

pub(super) fn my_auction_trades<'a>(
    auctions: &'a AuctionHouse,
    owner: &'a str,
    now: i64,
) -> impl Iterator<Item = &'a Listing> {
    auctions.data.listings.iter().filter(move |l| {
        l.ends > now
            && (l.seller == owner || (l.auction && l.bid.as_ref().is_some_and(|b| b.uuid == owner)))
    })
}

fn rows(e: &Economy, who: u128, list: &List, auctions: Option<&AuctionHouse>) -> Vec<Row> {
    let owner = uuid_string(who);
    let mut rows: Vec<_> = {
        let mut groups = std::collections::BTreeMap::new();
        for (bid, order) in e.orders.entries(e.now) {
            if order.owner == owner
                && (list.tab == Tab::All || list.tab == if bid { Tab::Bids } else { Tab::Asks })
            {
                groups
                    .entry(&order.item)
                    .or_insert_with(Vec::new)
                    .push((bid, order));
            }
        }
        groups
            .into_values()
            .map(|orders| private_row(&orders))
            .collect()
    };
    if matches!(list.tab, Tab::All | Tab::Auctions | Tab::MyBids)
        && let Some(a) = auctions
    {
        for l in my_auction_trades(a, &owner, e.now) {
            let side = if l.seller == owner {
                Tab::Auctions
            } else {
                Tab::MyBids
            };
            if list.tab != Tab::All && list.tab != side {
                continue;
            }
            let price = if side == Tab::MyBids {
                (
                    format!("Leading bid #{} · {} held", l.id, e.money(l.amount())),
                    "green",
                )
            } else {
                let kind = if l.auction { "Auction" } else { "Buy Now" };
                (
                    format!("{kind} #{} · {}", l.id, e.money(l.amount())),
                    "gold",
                )
            };
            rows.push(Row {
                side,
                item: l.item.clone(),
                label: title_name(&l.item),
                count: l.count as usize,
                created: l.created,
                lore: vec![
                    price,
                    (
                        format!("Ends in {}", crate::smp_auction::span(l.ends - e.now)),
                        "gray",
                    ),
                ],
                action: Action::Auction(l.id),
            });
        }
    }
    rows.retain(|r| menu::matches(&r.item, &list.query));
    match list.sort {
        2 => rows.sort_by(|a, b| b.label.cmp(&a.label)),
        0 => rows.sort_by_key(|r| {
            let id = match r.action {
                Action::Detail(id) | Action::Group(_, _, id) | Action::Auction(id) => id,
                _ => unreachable!(),
            };
            std::cmp::Reverse((r.created, id))
        }),
        _ => rows.sort_by(|a, b| a.label.cmp(&b.label)),
    }
    rows
}

struct Screen {
    slots: Vec<Option<ItemStack>>,
    actions: HashMap<usize, Action>,
    title: String,
}
impl Screen {
    fn put(&mut self, slot: usize, icon: ItemStack, action: Action) {
        self.slots[slot] = Some(icon);
        self.actions.insert(slot, action);
    }
    fn pages(&mut self, g: &Game<'_>, index: &mut usize, pages: usize) {
        let pages = pages.max(1);
        *index = (*index).min(pages - 1);
        if pages > 1 {
            self.title.push_str(&format!(" · {}/{}", *index + 1, pages));
        }
        for (slot, target) in menu::page_turns(*index, pages) {
            self.put(slot, ui::arrow(g, slot, target), Action::Page(target));
        }
        self.clear_grid();
    }

    fn clear_grid(&mut self) {
        for i in 0..PER_PAGE {
            self.slots[menu::product_slot(i)] = None;
        }
    }

    fn public_book(&mut self, g: &Game<'_>, market: &Market, e: &Economy, item: &str) {
        self.clear_grid();
        let mut buys = BTreeMap::<i64, u64>::new();
        let mut sells = BTreeMap::<i64, u64>::new();
        for (buy, order) in e.orders.entries(e.now).filter(|(_, o)| o.item == item) {
            let levels = if buy { &mut buys } else { &mut sells };
            let price = market.maker_price(&market.book, item, buy, order.unit_price);
            if price > 0 {
                *levels.entry(price).or_default() += u64::from(order.remaining_qty);
            }
        }
        if buys.is_empty() && sells.is_empty() {
            self.slots[menu::GRID_CENTER] =
                Some(g.button("minecraft:paper", "No active player orders", "gray"));
            return;
        }

        // Share the grid evenly, lending unused slots to the busier side.
        let buy_slots = buys.len().min(PER_PAGE - sells.len().min(PER_PAGE / 2));
        for (buy, mut levels, start, capacity) in [
            (true, buys, 0, buy_slots),
            (false, sells, buy_slots, PER_PAGE - buy_slots),
        ] {
            let (side, color) = if buy {
                ("Buying", "green")
            } else {
                ("Selling", "red")
            };
            for i in 0..levels.len().min(capacity) {
                let (price, qty) = if i + 1 == capacity && levels.len() > 1 {
                    let low = Economy::number(*levels.first_key_value().unwrap().0);
                    let high = Economy::number(*levels.last_key_value().unwrap().0);
                    (format!("{low}–{high}c"), levels.values().sum())
                } else {
                    let (price, qty) = if buy {
                        levels.pop_last()
                    } else {
                        levels.pop_first()
                    }
                    .unwrap();
                    (format!("{}c", Economy::number(price)), qty)
                };
                let count = if qty > 9999 { 1 } else { qty as u32 };
                let title = format!("{side} · {price} each");
                let amount = format!("{} × {}", Economy::number(qty as i64), title_name(item));
                self.slots[menu::product_slot(start + i)] = Some(g.with_lore(
                    g.button_count(order_banner(buy), count, &title, color),
                    &[(amount, "white")],
                ));
            }
        }
    }

    fn list(
        &mut self,
        g: &Game<'_>,
        e: &Economy,
        who: u128,
        list: &mut List,
        auctions: Option<&AuctionHouse>,
    ) {
        let rows = rows(e, who, list, auctions);
        self.pages(g, &mut list.index, rows.len().div_ceil(PER_PAGE));
        if rows.is_empty() {
            if list.query.is_empty() && list.tab == Tab::All {
                self.slots[menu::GRID_CENTER] =
                    Some(g.button("minecraft:paper", "No active trades", "gray"));
            } else {
                self.put(
                    menu::GRID_CENTER,
                    g.with_lore(
                        g.button("minecraft:paper", "No matching trades", "gray"),
                        &[("Reset filters".into(), "aqua")],
                    ),
                    Action::ResetFilters,
                );
            }
        }
        self.put(
            menu::TYPE,
            ui::cycle(g, "Type", list.tabs(auctions.is_some()), list.tab as usize),
            Action::Side,
        );
        self.put(
            menu::SORT,
            ui::cycle(g, "Sort", list.sorts(), list.sort),
            Action::Sort,
        );
        self.put(menu::SEARCH, ui::search(g, &list.query), Action::Search);
        for (i, row) in rows
            .iter()
            .skip(list.index * PER_PAGE)
            .take(PER_PAGE)
            .enumerate()
        {
            self.order_row(g, menu::product_slot(i), row, auctions);
        }
    }

    fn order_row(&mut self, g: &Game<'_>, slot: usize, row: &Row, auctions: Option<&AuctionHouse>) {
        if let Action::Auction(id) = row.action {
            let stack = auctions
                .and_then(|a| a.listing(id))
                .and_then(|l| l.stack.as_deref())
                .and_then(|data| super::decode_stack(g, data))
                .unwrap_or_else(|| g.named_stack(&row.item, row.count as u32, &row.label, "white"));
            self.put(slot, g.append_lore(stack, &row.lore), row.action.clone());
            return;
        }
        let name = match row.action {
            Action::Detail(id) => {
                let side = if row.side == Tab::Bids {
                    "Buy Order"
                } else {
                    "Sell Offer"
                };
                vec![
                    Span::new(side, row.side.color()),
                    Span::new(format!(" #{id} · "), "gray"),
                    Span::new(&row.label, "white"),
                ]
            }
            Action::Group(_, None, _) => vec![
                Span::new(&row.label, "white"),
                Span::new(format!(" · {} orders", row.count), "gray"),
            ],
            _ => vec![
                Span::new(
                    format!("{} {}", row.count, row.side.name()),
                    row.side.color(),
                ),
                Span::new(" · ", "gray"),
                Span::new(&row.label, "white"),
            ],
        };
        let count = if row.count > 9999 {
            1
        } else {
            row.count as u32
        };
        let icon = g.button_count(&row.item, count, &row.label, "white");
        let lore: Vec<_> = row
            .lore
            .iter()
            .map(|(text, color)| vec![Span::new(text, color)])
            .collect();
        self.put(
            slot,
            g.trade_tooltip(icon, &name, &lore),
            row.action.clone(),
        );
    }
    fn detail(&mut self, g: &Game<'_>, e: &Economy, who: u128, id: u64) {
        let Some((bid, o)) = e
            .orders
            .get(id)
            .filter(|(_, o)| o.expires_ms > e.now && o.owner == uuid_string(who))
        else {
            self.slots[13] = Some(g.button("minecraft:paper", "Trade no longer active", "gray"));
            return;
        };
        let name = title_name(&o.item);
        let qty = o.remaining_qty;
        let count = Economy::number(qty.into());
        let side = if bid { "Buy Order" } else { "Sell Offer" };
        let cancel = if bid {
            vec![(format!("Refund · {}", e.money(o.held_value())), "green")]
        } else {
            vec![
                (format!("Return {count} × {name}"), "green"),
                ("Overflow goes to Mailbox".into(), "gray"),
            ]
        };
        self.slots[4] = Some(g.with_lore(
            g.button(&o.item, &format!("{side} #{id} · {name}"), "white"),
            &[
                (
                    format!(
                        "{count} of {} remaining",
                        Economy::number(o.total_qty.into())
                    ),
                    "gray",
                ),
                (
                    format!("{} each", e.money(o.unit_price)),
                    if bid { "red" } else { "green" },
                ),
            ],
        ));
        self.put(
            20,
            g.with_lore(
                g.button("minecraft:oak_sign", &format!("Edit {side} #{id}"), "white"),
                &[
                    (
                        format!("{count} × {name} @ {}c", Economy::number(o.unit_price)),
                        "white",
                    ),
                    ("Editing resets your queue position".into(), "gray"),
                ],
            ),
            Action::Replace(bid, o.clone()),
        );
        self.put(
            24,
            g.with_lore(
                g.button(icons::REJECT, &format!("Cancel {side} #{id}"), "white"),
                &cancel,
            ),
            Action::Cancel(id, qty),
        );
    }
}

impl Screen {
    fn draft(&mut self, g: &mut Game<'_>, smp: &Smp, who: u128, editor: &Editor) {
        let e = smp.economy.as_ref().unwrap();
        let Editor {
            item, draft, step, ..
        } = editor;
        let buy = draft.buy;
        let inventory = g.native_count_items(item);
        let have = editor.available(inventory);
        let original = editor.original.as_ref();
        let config = &smp.market.config.orders;
        let side = if buy { "Buy Order" } else { "Sell Offer" };
        let mut info = vec![];
        if !buy && matches!(step, Step::Quantity | Step::Confirm) {
            let (count, place) = match &editor.picked {
                Some((_, stack)) => (stack.count(), "in this stack"),
                None => (inventory, "in inventory"),
            };
            info.push((format!("{} {place}", Economy::number(count.into())), "gray"));
            if let Some(old) = original {
                info.push((
                    format!("{} already held", Economy::number(old.remaining_qty.into())),
                    "gray",
                ));
            }
        }
        let custom = match step {
            Step::Quantity => {
                if buy {
                    let choices = draft.quantities(have);
                    let first = 14 - choices.len();
                    for (i, (label, next)) in choices.into_iter().enumerate() {
                        let n = next.qty.unwrap();
                        let color = if draft.qty == Some(n) {
                            "aqua"
                        } else {
                            "white"
                        };
                        let count = if n > 9999 { 1 } else { n };
                        self.put(
                            first + 2 * i,
                            g.button_count("minecraft:paper", count, &label, color),
                            Action::Set(next),
                        );
                    }
                } else {
                    for (slot, n) in [(10usize, 16u32), (12, 64), (14, 256)] {
                        let label = format!("{} items", Economy::number(n.into()));
                        if n <= have {
                            let color = if draft.qty == Some(n) {
                                "aqua"
                            } else {
                                "white"
                            };
                            self.put(
                                slot,
                                g.button_count("minecraft:paper", n, &label, color),
                                Action::Set(Draft {
                                    qty: Some(n),
                                    ..draft.clone()
                                }),
                            );
                        } else {
                            let why = if have == 0 {
                                "None in inventory".into()
                            } else {
                                format!("Only {} available", Economy::number(have.into()))
                            };
                            self.slots[slot] = Some(g.with_lore(
                                g.button_count(
                                    "minecraft:gray_concrete",
                                    n.min(64),
                                    &label,
                                    "gray",
                                ),
                                &[(why, "gray")],
                            ));
                        }
                    }
                    if have > 0 {
                        let label = format!("All ({})", Economy::number(have.into()));
                        let color = if draft.qty == Some(have) {
                            "aqua"
                        } else {
                            "white"
                        };
                        let count = if have > 9999 { 1 } else { have };
                        self.put(
                            16,
                            g.button_count("minecraft:paper", count, &label, color),
                            Action::Set(Draft {
                                qty: Some(have),
                                ..draft.clone()
                            }),
                        );
                    } else {
                        self.slots[16] = Some(g.with_lore(
                            g.button_count("minecraft:gray_concrete", 1, "All", "gray"),
                            &[("None in inventory".into(), "gray")],
                        ));
                    }
                }
                Some(("Custom Quantity", draft.qty.map(i64::from)))
            }
            Step::Price | Step::Depth => {
                // Presets include the player's own best order. The book shows
                // only the other players they can actually trade with.
                let owner = uuid_string(who);
                let orders = || e.orders.entries(e.now).filter(|(_, o)| o.item == *item);
                let effective = |(bid, o): (bool, &SellOffer)| {
                    smp.market
                        .maker_price(&smp.market.book, item, bid, o.unit_price)
                };
                let owner = owner.as_str();
                let other = |side| {
                    orders()
                        .filter(move |(bid, o)| *bid == side && o.owner != owner)
                        .map(effective)
                        .filter(|&price| price > 0)
                };
                let bid = other(true).max();
                let ask = other(false).min();
                let competing = if buy { bid } else { ask };
                let own = orders()
                    .filter(|(bid, o)| *bid == buy && o.owner == owner)
                    .map(effective)
                    .filter(|&price| price > 0);
                let own = if buy { own.max() } else { own.min() };
                let prices = own.into_iter().chain(competing);
                let top = if buy { prices.max() } else { prices.min() }.unwrap_or_default();
                let own_other = (own == Some(top)).then(|| match competing {
                    Some(price) => format!("Other players · {}c", Economy::number(price)),
                    None => "No other players".into(),
                });
                if *step == Step::Price {
                    for (label, price, color) in
                        [("Top bid", bid, "green"), ("Lowest offer", ask, "red")]
                    {
                        let value = price
                            .map_or_else(|| "—".into(), |n| format!("{}c", Economy::number(n)));
                        info.push((format!("{label} · {value}"), color));
                    }
                    info.push(("Click for order book".into(), "aqua"));
                }
                let mut seen = Vec::new();
                let reference = if smp.market.base(item).buy > 0 {
                    smp.market.value(item, 1, true).0
                } else {
                    0
                };
                for (i, (_, next)) in draft.prices(top, reference).into_iter().enumerate() {
                    let slot = 20 + 2 * i;
                    let mut lore = Vec::new();
                    let label = match i {
                        0 if buy => "Match highest Buy Order",
                        0 => "Match lowest Sell Offer",
                        1 if buy => "Bid 1c more",
                        1 => "Ask 1c less",
                        _ => "1c below Market",
                    };
                    if let Some(price) = next.price {
                        if seen.contains(&price) {
                            continue;
                        }
                        seen.push(price);
                        let label = format!("{label} · {}c", Economy::number(price));
                        if i < 2
                            && let Some(other) = &own_other
                        {
                            let owned = if i == 0 {
                                format!("Your {side}")
                            } else {
                                format!("Your {side} · {}c", Economy::number(top))
                            };
                            lore.push((owned, "gray"));
                            lore.push((other.clone(), "gray"));
                        } else if i == 2 {
                            lore.push((
                                format!("Market sells at {}c", Economy::number(reference)),
                                "gray",
                            ));
                        }
                        let icon = [
                            "minecraft:paper",
                            "minecraft:emerald",
                            "minecraft:gold_nugget",
                        ][i];
                        let color = if draft.price == Some(price) {
                            "aqua"
                        } else {
                            "white"
                        };
                        self.put(
                            slot,
                            g.with_lore(g.button(icon, &label, color), &lore),
                            Action::Set(next),
                        );
                    } else {
                        let why = if i == 2 && reference == 0 {
                            "Market isn’t selling".into()
                        } else if i < 2 && top == 0 {
                            format!("No {side}s")
                        } else {
                            "Minimum price · 1c".into()
                        };
                        lore.push((why, "gray"));
                        self.slots[slot] = Some(
                            g.with_lore(g.button("minecraft:gray_concrete", label, "gray"), &lore),
                        );
                    }
                }
                Some(("Custom Unit Price", draft.price))
            }
            Step::Confirm => {
                let order = draft.order(item).unwrap();
                let (qty, price) = (order.qty, order.price);
                let quantity = Economy::number(qty.into());
                let unit = Economy::number(price);
                let fixed_stack = matches!(smp.navigation.parent(who), Some(Frame::Listing(_)));
                if !fixed_stack {
                    self.put(
                        20,
                        g.button_count(
                            "minecraft:paper",
                            if qty > 9999 { 1 } else { qty },
                            &format!("Edit quantity · {quantity}"),
                            "white",
                        ),
                        Action::Edit(Step::Quantity),
                    );
                }
                let limit = if buy { "maximum" } else { "minimum" };
                let mut edit = g.button(
                    "minecraft:oak_sign",
                    &format!("Edit {limit} · {unit}c each"),
                    "white",
                );
                // Explain whole-coin rounding on the price control. Once edited,
                // the original stack amount no longer describes the current offer.
                if let Some(total) = editor.auction_total
                    && editor
                        .previous
                        .first()
                        .is_none_or(|(_, initial)| initial == draft)
                    && let Some(rounded) = price.checked_mul(i64::from(qty))
                    && rounded != total
                {
                    edit = g.with_lore(
                        edit,
                        &[
                            (
                                format!("Entered · {} for {quantity}", e.money(total)),
                                "gray",
                            ),
                            (
                                format!("Rounded up · {} for {quantity}", e.money(rounded)),
                                "gray",
                            ),
                        ],
                    );
                }
                self.put(
                    if fixed_stack { 22 } else { 24 },
                    edit,
                    Action::Edit(Step::Price),
                );
                let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
                let mut terms = vec![];
                let mut label = match original {
                    Some(old) => format!("Replace {side} #{}", old.id),
                    None => format!("Confirm {side}"),
                };
                match smp.market.order_preview(
                    e,
                    who,
                    &mut GameBag::new(g),
                    &order,
                    original,
                    played,
                ) {
                    Err(err) => {
                        terms.push((
                            format!("{quantity} × {} @ {unit}c", title_name(item)),
                            "gray",
                        ));
                        if let Some(total) = price.checked_mul(i64::from(qty)) {
                            let color = if buy { "red" } else { "gray" };
                            terms.push((format!("Total · {}", e.money(total)), color));
                        }
                        terms.push((err, "red"));
                        self.slots[31] = Some(g.with_lore(
                            g.button("minecraft:gray_concrete", &label, "gray"),
                            &terms,
                        ));
                    }
                    Ok((value, q)) => {
                        let remaining = qty - q.qty;
                        let rest = price * i64::from(remaining);
                        let name = counted_name(item, qty);
                        if remaining == 0 && original.is_none() {
                            let verb = if buy { "Buy" } else { "Sell" };
                            label = format!("{verb} {quantity} {name} Now");
                            if value != q.total {
                                terms.push((format!("Your {limit} · {unit}c each"), "gray"));
                            }
                        } else if q.qty == 0 {
                            terms.push((
                                format!("{quantity} × {} @ {unit}c", title_name(item)),
                                "gray",
                            ));
                        } else {
                            terms.push((
                                format!("{quantity} {name} · {unit}c {limit} each"),
                                "gray",
                            ));
                        }
                        if q.qty > 0 {
                            let mixed = q.npc_qty > 0 && q.npc_qty < q.qty;
                            if !mixed {
                                let source = if q.npc_qty > 0 { "Market" } else { "Players" };
                                let average = unit_amount(q.total, q.qty);
                                let suffix = if q.qty == 1 { "" } else { " each (avg.)" };
                                terms.push((format!("{source} · {average}c{suffix}"), "white"));
                            }
                            let verb = if buy { "Buy now" } else { "Sell now" };
                            let filled = Economy::number(q.qty.into());
                            let now = if remaining > 0 {
                                format!("{verb} · {filled} for {}", e.money(q.total))
                            } else if buy {
                                format!("You pay · {}", e.money(q.total))
                            } else {
                                format!("You receive · {}", e.money(q.total))
                            };
                            terms.push((now, q.amount_color()));
                            if mixed {
                                for (source, count, coins) in [
                                    ("Players", q.qty - q.npc_qty, q.total - q.npc_coins),
                                    ("Market", q.npc_qty, q.npc_coins),
                                ] {
                                    let count = Economy::number(count.into());
                                    terms.push((
                                        format!("{source} · {count} for {}", e.money(coins)),
                                        "gray",
                                    ));
                                }
                            }
                            if !buy {
                                let fee = q.players.iter().map(|fill| fill.tax).sum::<i64>();
                                if fee > 0 {
                                    terms
                                        .push((format!("Fee included · −{}", e.money(fee)), "red"));
                                }
                            }
                        }
                        if remaining > 0 {
                            let left = Economy::number(remaining.into());
                            if buy {
                                let hold = if q.qty > 0 {
                                    format!("Hold for {left}")
                                } else {
                                    "Hold".into()
                                };
                                terms.push((format!("{hold} · {}", e.money(rest)), "red"));
                                if q.qty > 0 {
                                    terms.push((
                                        format!("Total cost · {}", e.money(q.total + rest)),
                                        "red",
                                    ));
                                }
                                if value != q.total + rest && original.is_none() {
                                    terms.push((
                                        format!("Maximum cost · {}", e.money(value)),
                                        "red",
                                    ));
                                }
                            } else {
                                let net =
                                    crate::smp_orderbook::net_unit_price(rest, config.tax_percent);
                                if q.qty > 0 {
                                    terms
                                        .push((format!("List {left} · {}", e.money(rest)), "gray"));
                                } else if remaining > 1 && rest > net {
                                    terms.push((format!("Total · {}", e.money(rest)), "gray"));
                                }
                                if rest > net {
                                    terms.push((format!("Fee · −{}", e.money(rest - net)), "red"));
                                }
                                let payout = if q.qty > 0 {
                                    "Total if all sell"
                                } else {
                                    "If sold"
                                };
                                terms.push((
                                    format!("{payout} · {}", e.money(q.total + net)),
                                    "green",
                                ));
                            }
                        }
                        if let Some(old) = original {
                            let held = if buy {
                                e.money(old.held_value())
                            } else {
                                format!(
                                    "{} × {}",
                                    Economy::number(old.remaining_qty.into()),
                                    title_name(item)
                                )
                            };
                            terms.push((format!("Already held · {held}"), "gray"));
                            terms.push(old.replacement_terms(e, &order, &q));
                            if remaining > 0 {
                                terms.push(("Rejoins the back of the queue".into(), "gray"));
                            }
                        }
                        if buy {
                            terms.push(("Delivery · Mailbox".into(), "gray"));
                        } else if remaining > 0 && (fixed_stack || editor.auction_total.is_some()) {
                            terms.push(("Market · Manage in My Trades".into(), "aqua"));
                        }
                        self.put(
                            31,
                            g.with_lore(g.button(icons::CONFIRM, &label, "white"), &terms),
                            Action::Confirm(order, q),
                        );
                    }
                }
                None
            }
        };
        if let Some((name, current)) = custom {
            let mut lore = vec![];
            if let Some(n) = current {
                let suffix = if *step == Step::Quantity { "" } else { "c" };
                lore.push((format!("Current · {}{suffix}", Economy::number(n)), "aqua"));
            } else if *step == Step::Quantity && !buy {
                lore.push((
                    format!("{} available", Economy::number(have.into())),
                    "gray",
                ));
            }
            self.put(
                31,
                g.with_lore(g.button("minecraft:oak_sign", name, "white"), &lore),
                Action::Custom,
            );
        }
        if matches!(step, Step::Price | Step::Depth) {
            let qty = Economy::number(draft.qty.unwrap().into());
            let name = format!("{qty} × {}", title_name(item));
            let icon = g.button(item, &name, "white");
            let icon = if *step == Step::Depth {
                let mut lines = book_lines(smp, who, item);
                lines.push(vec![Span::new("Click for best prices", "aqua")]);
                g.trade_tooltip(icon, &[Span::new(name, "white")], &lines)
            } else {
                g.with_lore(icon, &info)
            };
            self.put(4, icon, Action::ToggleBook);
        } else {
            self.slots[4] = Some(g.with_lore(g.button(item, &title_name(item), "white"), &info));
        }
    }
}

pub(super) fn open(
    g: &mut Game<'_>,
    smp: &mut Smp,
    who: u128,
    mut location: Location,
) -> Result<(), String> {
    smp.economy
        .as_mut()
        .map_err(|_| "Economy unavailable.")?
        .now = crate::now_ms();
    if !smp.market.config.enabled || !smp.market.config.orders.enabled {
        return Err("Orders are closed.".into());
    }
    g.acting = Some(who);
    let e = smp.economy.as_ref().unwrap();
    let auctions = ui::auctions(smp);
    if let Location::List(list) = &mut location
        && auctions.is_none()
        && matches!(list.tab, Tab::Auctions | Tab::MyBids)
    {
        list.tab = Tab::All;
    }
    let rows = match &location {
        Location::Draft(_) => 4,
        Location::Detail(_) => 3,
        _ => 6,
    };
    let footer = (rows - 1) * 9;
    let mut screen = Screen {
        title: match &location {
            Location::List(list) => list.heading().into(),
            _ => location.label(),
        },
        slots: vec![
            Some(if rows == 6 {
                ui::divider(g)
            } else {
                ui::pane(g)
            });
            rows * 9
        ],
        actions: HashMap::new(),
    };
    let mut back = smp.navigation.parent(who).map(|p| p.label(smp));
    match &mut location {
        Location::List(list) => screen.list(g, e, who, list, auctions),
        Location::Book(item) => screen.public_book(g, &smp.market, e, item),
        Location::Mail(index) => {
            let orders = e.orders.mail_of(who);
            let parcels = auctions.map_or(&[][..], |a| a.mail_of(who));
            let total = orders.len() + parcels.len();
            screen.pages(g, index, total.div_ceil(PER_PAGE));
            if total == 0 {
                screen.slots[menu::GRID_CENTER] =
                    Some(g.button("minecraft:paper", "Mailbox is empty", "gray"));
            }
            let start = *index * PER_PAGE;
            for i in start..total.min(start + PER_PAGE) {
                let (stack, item, count, data, source, action) = if let Some(m) = orders.get(i) {
                    let stack = g.button_count(
                        &m.item,
                        m.qty.clamp(1, 64) as u32,
                        &format!("{} × {}", m.qty, title_name(&m.item)),
                        "white",
                    );
                    (
                        stack,
                        &m.item,
                        m.qty,
                        None,
                        "Orders",
                        Action::Delivery(i, m.clone()),
                    )
                } else {
                    let n = i - orders.len();
                    let p = &parcels[n];
                    let stack = p
                        .stack
                        .as_deref()
                        .and_then(|d| super::decode_stack(g, d))
                        .unwrap_or_else(|| {
                            g.named_stack(
                                &p.item,
                                p.count,
                                &format!("{} × {}", p.count, title_name(&p.item)),
                                "white",
                            )
                        });
                    (
                        stack,
                        &p.item,
                        u64::from(p.count),
                        p.stack.as_deref(),
                        p.why.as_str(),
                        Action::Parcel(n, p.clone()),
                    )
                };
                let fits = u64::from(ui::parcel_fits(g, who, item, count, data));
                let hint = if fits == 0 {
                    ("Free inventory space first".into(), "yellow")
                } else if fits < count {
                    (format!("Claim {fits} of {count}"), "aqua")
                } else {
                    ("Claim parcel".into(), "aqua")
                };
                screen.put(
                    menu::product_slot(i - start),
                    g.append_lore(stack, &[(source.into(), "gray"), hint]),
                    action,
                );
            }
        }
        Location::Group(item, buy, index) => {
            let orders = group_orders(e, who, item, *buy);
            screen.pages(g, index, orders.len().div_ceil(PER_PAGE));
            if orders.is_empty() {
                screen.slots[menu::GRID_CENTER] =
                    Some(g.button("minecraft:paper", "No active orders", "yellow"));
            }
            for (i, order) in orders
                .iter()
                .skip(*index * PER_PAGE)
                .take(PER_PAGE)
                .enumerate()
            {
                let mut row = private_row(&[*order]);
                row.item = order_banner(order.0).into();
                row.count = order.1.remaining_qty as usize;
                screen.order_row(g, menu::product_slot(i), &row, None);
            }
        }
        Location::Detail(id) => screen.detail(g, e, who, *id),
        Location::Draft(editor) => {
            if let Some((step, _)) = editor.previous.last() {
                back = Some(step.name().into());
            }
            screen.draft(g, smp, who, editor);
        }
    }
    if let Some(label) = &back {
        screen.put(footer, ui::back(g, label), Action::Back);
    }
    if let Location::Draft(editor) = &location {
        // Only offer a shortcut to abandon a draft if Back goes one step.
        if !editor.previous.is_empty()
            || matches!(smp.navigation.parent(who), Some(Frame::Listing(_)))
        {
            let cancel = if editor.original.is_some() {
                "Discard Changes"
            } else if editor.draft.buy {
                "Discard Order"
            } else {
                "Discard Offer"
            };
            screen.put(
                footer + 8,
                g.button(icons::CLOSE, cancel, "red"),
                Action::Close,
            );
        }
    } else {
        let mail_slot = if rows == 6 { menu::MAIL } else { footer + 8 };
        screen.put(
            mail_slot,
            ui::order_claim(g, e, auctions, who, matches!(location, Location::Mail(_))),
            Action::Claim(ui::has_mail(e, auctions, who)),
        );
    }
    let title = smp_style::money_title(&screen.title, e.balance(who));
    ui::retire(smp, who);
    let window = g
        .native_open_menu(who, rows as u8, Text::literal(title), screen.slots)
        .ok_or("Could not open orders.")?;
    smp.order_menus.insert(
        who,
        View {
            window,
            location,
            actions: screen.actions,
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
                    "/market search [words]",
                    "/market search ",
                    "Search all categories. Omit words for private input.",
                ),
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
                rows.extend([
                    HelpRow::run("/orders", "Browse player trades."),
                    HelpRow::run("/market mine", "Manage your trades and bids."),
                    HelpRow::run("/market mail", "View deliveries."),
                ]);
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
            Some("Collect purchases with /order claim."),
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
            Some("List plain, stackable items only."),
        ),
        "cancel" => smp_style::help_rows(
            "Cancel an Order",
            &[HelpRow::suggest(
                "/order cancel #5",
                "/order cancel #",
                "Replace #5 with the ID from My Trades.",
            )],
            Some("Unused coins refund to your balance. Unsold items return to your inventory."),
        ),
        _ => smp_style::help_rows(
            "Order Book",
            &[
                HelpRow::run("/orders", "Browse player trades in Market."),
                HelpRow::suggest(
                    "/orders search [words]",
                    "/orders search ",
                    "Search the selected side. Omit words for private input.",
                ),
                HelpRow::run("/orders mine", "Manage your orders."),
                HelpRow::run("/orders mail", "View waiting deliveries."),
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
    if !smp.market.config.enabled || !smp.market.config.orders.enabled {
        return Err("Orders are closed.".into());
    }
    check_player(g, smp, me, trades)
}

fn check_player(g: &Game<'_>, smp: &Smp, me: &Player, trades: bool) -> Result<(), String> {
    if !trades || smp.in_trade(me.uuid) || !g.is_local_player(me.uuid) {
        return Err(
            "Use orders in survival or adventure after finishing your trade or transfer.".into(),
        );
    }
    Ok(())
}

pub(super) fn open_auction_offer(
    g: &mut Game<'_>,
    smp: &mut Smp,
    me: &Player,
    trades: bool,
    mut location: Location,
) -> Vec<Out> {
    if let Err(why) = check_access(g, smp, me, trades) {
        return vec![smp_style::error(why)];
    }
    if let Location::Draft(editor) = &mut location {
        editor.picked = g
            .player_ref(me.uuid)
            .and_then(|p| p.selected_slot(&*g.h))
            .and_then(|slot| {
                let stack = g.native_player_stacks(me.uuid)?.get_mut(slot)?.take()?;
                Some((slot, stack))
            });
    }
    ui::reset(smp, me.uuid);
    Frame::Orders(location).open(g, smp, me.uuid)
}

pub(super) fn command(
    g: &mut Game<'_>,
    smp: &mut Smp,
    me: &Player,
    trades: bool,
    line: &str,
) -> Result<Vec<Out>, String> {
    let words: Vec<_> = line.split_whitespace().collect();
    // Items already in order mail stay claimable while orders are closed.
    if words != ["order", "claim"]
        && (!smp.market.config.enabled || !smp.market.config.orders.enabled)
    {
        return Err("Orders are closed.".into());
    }
    match words.as_slice() {
        ["orders"] | [_, "search", ..] | [_, "mine" | "mail"] => {
            check_access(g, smp, me, trades)?;
            ui::reset(smp, me.uuid);
            smp.economy
                .as_mut()
                .map_err(|_| "Economy unavailable.")?
                .seen(me.uuid, &me.name);
            let mut prefs = smp.market_menus.prefs_of(me.uuid);
            prefs.filter = menu::Filter::PlayerOrders;
            let players = Frame::MarketCommand(MarketPage::Search(0), prefs);
            let destination = match words.as_slice() {
                [_, "search", query @ ..] => {
                    return Ok(players.search_command(g, smp, me.uuid, &query.join(" ")));
                }
                [_, "mine"] => Frame::Orders(Location::list(&smp.market_menus, me.uuid)),
                [_, "mail"] => Frame::Orders(Location::Mail(0)),
                _ => players,
            };
            return Ok(destination.open(g, smp, me.uuid));
        }
        ["order"] | ["order" | "orders", "help"] => return Ok(help("order", true)),
        ["order", side @ ("buy" | "sell" | "cancel")]
        | ["order", side @ ("buy" | "sell"), "help"] => return Ok(help(side, true)),
        _ => {}
    }
    check_player(g, smp, me, trades)?;
    let e = smp.economy.as_mut().map_err(|_| "Economy unavailable.")?;
    e.now = crate::now_ms();
    e.seen(me.uuid, &me.name);
    match words.as_slice() {
        ["order", "claim"] => Ok(ui::claim_all(
            g,
            e,
            smp.auction
                .as_mut()
                .filter(|a| a.config.enabled && smp.switches.on(crate::smp_switch::Part::Auction)),
            me.uuid,
        )),
        ["order", "cancel", id] => Ok(vec![e.cancel_order_to_bag(
            me.uuid,
            parse_order_id(id)?,
            Some(&mut GameBag::new(g)),
        )?]),
        ["order", side @ ("buy" | "sell"), raw, n, p] => {
            let mut bag = GameBag::new(g);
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

pub(super) fn clicked(g: &mut Game<'_>, smp: &mut Smp, who: u128, slot: i32, right: bool) {
    let Some(player) = g.player_info(who) else {
        return;
    };
    let me = Player {
        uuid: who,
        name: player.name,
        may: Grants::NONE,
    };
    let Some(view) = smp.order_menus.get(&who) else {
        return;
    };
    let Some(action) = view.actions.get(&(slot as usize)).cloned() else {
        return;
    };
    if right
        && !matches!(
            action,
            Action::Claim(_) | Action::Side | Action::Sort | Action::Search
        )
    {
        return;
    }
    if action == Action::Close
        || action == Action::Back && matches!(view.location, Location::Book(_))
    {
        if matches!(smp.navigation.parent(who), Some(Frame::Listing(_))) {
            return listing::cancel(g, smp, who);
        }
        if let Some(parent) = smp.navigation.pop(who) {
            let out = parent.open(g, smp, who);
            return tell(g, who, out);
        }
        ui::reset(smp, who);
        g.native_close_menu(who);
        return;
    }
    if let Err(why) = check_access(g, smp, &me, matches!(player.game_mode, 0 | 2)) {
        tell(g, who, vec![smp_style::error(why)]);
        return;
    }
    let mut location = view.location.clone();
    let from = Frame::Orders(location.clone());
    let auctions_enabled = ui::auctions(smp).is_some();
    let listing_slot = if matches!(action, Action::Confirm(..))
        && let Some(Frame::Listing(form)) = smp.navigation.parent(who)
    {
        match form.offer_slot(g, smp, who) {
            Ok(slot) => Some(slot),
            Err(why) => return tell(g, who, vec![smp_style::error(why)]),
        }
    } else if matches!(action, Action::Confirm(..))
        && let Location::Draft(Editor {
            picked: Some((slot, stack)),
            ..
        }) = &location
    {
        match listing::selected(g, who, *slot, Some(stack)) {
            Ok(_) => Some(*slot),
            Err(why) => return tell(g, who, vec![smp_style::error(why)]),
        }
    } else {
        None
    };
    let nav = &mut smp.navigation;
    g.acting = Some(who);
    let Ok(e) = &mut smp.economy else { return };
    e.now = crate::now_ms();
    let mut out = vec![];
    let mut destination = None;
    match action {
        Action::Close => unreachable!(),
        Action::Back => match &mut location {
            Location::Draft(editor) if !editor.previous.is_empty() => {
                editor.back();
            }
            _ => destination = nav.pop(who),
        },
        Action::Search if right => {
            if location.is_search() {
                destination = nav.clear_search(who);
            } else {
                return ui::feedback(g, who, "No active search to clear.");
            }
        }
        Action::ResetFilters => {
            let Location::List(list) = &mut location else {
                return;
            };
            nav.push(who, from);
            list.tab = Tab::All;
            list.index = 0;
            list.query.clear();
        }
        Action::Custom | Action::Search => {
            let what = match &location {
                Location::Draft(editor) if editor.step == Step::Quantity => "Quantity",
                Location::Draft(editor) if editor.draft.buy => "Max. per item",
                Location::Draft(_) => "Min. per item",
                _ => "Search my trades",
            };
            ui::prompt(g, smp, who, from, what);
            return;
        }
        Action::Side | Action::Sort => {
            let Location::List(list) = &mut location else {
                return;
            };
            if action == Action::Side {
                list.tab = Tab::TABS
                    [menu::step(list.tab as usize, list.tabs(auctions_enabled).len(), right)];
            } else {
                list.sort = menu::step(list.sort, list.sorts().len(), right);
                smp.market_menus.change_profile(who).my_orders.sort = list.sort;
            }
            list.index = 0;
        }
        Action::Page(n) => match &mut location {
            Location::List(l) => l.index = n,
            Location::Mail(i) | Location::Group(_, _, i) => *i = n,
            _ => return,
        },
        Action::Auction(id) => {
            if auctions_enabled
                && let Some(a) = &smp.auction
                && my_auction_trades(a, &uuid_string(who), e.now).any(|l| l.id == id)
            {
                nav.push(who, from);
                let parent = AuctionPage::Mine(0, None);
                destination = Some(Frame::Auction(AuctionPage::Confirm(id, Box::new(parent))));
            } else {
                out.push(smp_style::warn("Listing no longer available."));
            }
        }
        Action::Group(item, buy, _) => {
            nav.push(who, from);
            location = Location::Group(item, buy, 0);
        }
        Action::Replace(buy, old) => {
            nav.push(who, from);
            location = Location::Draft(Editor {
                item: old.item.clone(),
                draft: Draft {
                    buy,
                    qty: Some(old.remaining_qty),
                    price: Some(old.unit_price),
                },
                step: Step::Confirm,
                previous: vec![],
                original: Some(old),
                auction_total: None,
                picked: None,
            });
        }
        Action::Detail(id) => {
            nav.push(who, from);
            location = Location::Detail(id);
        }
        Action::Claim(_) if right => {
            if matches!(location, Location::Mail(_)) {
                destination = nav.pop(who);
                if destination.is_none() {
                    ui::reset(smp, who);
                    g.native_close_menu(who);
                    return;
                }
            } else {
                nav.push(who, from);
                location = Location::Mail(0);
            }
        }
        Action::Delivery(index, parcel) => {
            if e.orders.mail_of(who).get(index) == Some(&parcel) {
                out.push(e.claim_order_mail(who, &mut GameBag::new(g), Some(index)));
            } else {
                out.push(smp_style::warn(
                    "Mailbox changed. Review the current parcels.",
                ));
            }
        }
        Action::Parcel(index, parcel) => {
            if let Some(a) = smp
                .auction
                .as_mut()
                .filter(|a| auctions_enabled && a.mail_of(who).get(index) == Some(&parcel))
            {
                out.extend(a.claim(who, &mut GameBag::new(g), Some(index)));
            } else {
                out.push(smp_style::warn(
                    "Mailbox changed. Review the current parcels.",
                ));
            }
        }
        Action::Claim(true) => {
            out.extend(ui::claim_all(
                g,
                e,
                smp.auction.as_mut().filter(|_| auctions_enabled),
                who,
            ));
        }
        Action::Claim(_) => {
            return ui::feedback(
                g,
                who,
                "No items to claim in this view. Check your mailbox.",
            );
        }
        Action::Cancel(id, qty) => {
            if e.orders
                .get(id)
                .is_some_and(|(_, o)| o.remaining_qty == qty && o.expires_ms > e.now)
            {
                match e.cancel_order_to_bag(who, id, Some(&mut GameBag::new(g))) {
                    Ok(message) => {
                        out.push(message);
                        destination = nav.pop(who);
                    }
                    Err(err) => out.push(smp_style::error(err)),
                }
            } else {
                out.push(smp_style::warn(
                    "Order changed. Review the remaining quantity.",
                ));
            }
        }
        Action::ToggleBook => {
            let Location::Draft(editor) = &mut location else {
                return;
            };
            editor.step = match editor.step {
                Step::Price => Step::Depth,
                Step::Depth => Step::Price,
                _ => return,
            };
        }
        Action::Edit(step) => {
            if let Location::Draft(editor) = &mut location {
                editor.go_to(step, editor.draft.clone());
            }
        }
        Action::Set(next) => {
            if let Location::Draft(editor) = &mut location {
                editor.advance(next);
            }
        }
        Action::Confirm(order, quoted) => {
            let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
            let mut bag = GameBag(g, listing_slot);
            let Location::Draft(editor) = &location else {
                return;
            };
            let original = editor.original.as_ref();
            let fully_filled = quoted.qty == order.qty;
            let submission = Submission::Menu {
                original,
                quoted: &quoted,
            };
            match smp
                .market
                .submit_order(e, &me, &mut bag, order, submission, played)
            {
                Ok(receipt) => {
                    out = receipt;
                    if listing_slot.is_some() {
                        listing::pop_forms(nav, who);
                    }
                    if original.is_some() {
                        // The replaced ID no longer has a detail page.
                        nav.pop(who);
                    }
                    if editor.auction_total.is_some() && !fully_filled {
                        // Keep the AH browse page beneath the newly posted Market offer.
                        destination = Some(Frame::Orders(Location::List(List {
                            tab: Tab::Asks,
                            ..List::default()
                        })));
                    } else if let Some(parent) = nav.pop(who) {
                        destination = Some(parent);
                    } else if editor.auction_total.is_some() {
                        // A direct /ah sell filled immediately. Only the receipt remains.
                        ui::reset(smp, who);
                        g.native_close_menu(who);
                        return tell(g, who, out);
                    } else {
                        destination = Some(Frame::Orders(Location::list(&smp.market_menus, who)));
                    }
                }
                Err(why) => out.push(smp_style::error(why)),
            }
        }
    }
    out.extend(
        destination
            .unwrap_or(Frame::Orders(location))
            .open(g, smp, who),
    );
    tell(g, who, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offer_opened_with_one_stack_is_limited_to_it() {
        let mut host = mod_api::testing::FakeHost::new();
        let emerald = mod_api::Identifier::parse("minecraft:emerald").unwrap();
        host.registries.resolve_items([emerald.clone()]).unwrap();
        let key = mod_api::prelude::ItemsHost::item_key(&host, &emerald).unwrap();
        let mut editor = Editor {
            item: "minecraft:emerald".into(),
            draft: Draft::new(false),
            step: Step::Quantity,
            previous: vec![],
            original: None,
            auction_total: None,
            picked: None,
        };
        // Ten picked, 64 more elsewhere.
        assert_eq!(editor.available(74), 74);
        editor.picked = Some((0, ItemStack::new(key, 10).unwrap()));
        assert_eq!(editor.available(74), 10);
    }

    #[test]
    fn auction_lot_opens_an_editable_offer_at_a_whole_coin_floor() {
        let (market, _, dir) = book("auction-lot");
        let held = || Some(("minecraft:netherrack".into(), 64, true));
        for (line, qty, price, gross) in [
            ("ah sell 1,000", 64, 16, 1024),
            ("ah sell 100 4", 4, 25, 100),
            ("ah sell 1 3", 3, 1, 3),
        ] {
            let location = Location::auction_offer(&market, line, held).unwrap();
            assert_eq!(location.label(), "Sell Offer · Confirm");
            let Location::Draft(mut editor) = location else {
                panic!("expected offer confirmation");
            };
            let order = editor.draft.order(&editor.item).unwrap();
            assert!(!order.buy);
            assert_eq!(
                (order.qty, order.price, order.value().unwrap()),
                (qty, price, gross)
            );
            editor.go_to(Step::Price, editor.draft.clone());
            editor.back();
            assert_eq!(editor.step, Step::Confirm);
            assert_eq!(editor.draft.order(&editor.item).unwrap(), order);
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn auction_conversion_leaves_other_listings_and_validation_to_ah() {
        let (mut market, _, dir) = book("auction-fallback");
        let held = || Some(("minecraft:netherrack".into(), 4, true));
        for line in [
            "ah auction 100 2",
            "ah sell 0",
            "ah sell 1,5",
            "ah sell 100 0",
            "ah sell 100 5",
            "ah sell 100 x",
            "ah sell 100 2 extra",
        ] {
            assert!(
                Location::auction_offer(&market, line, held).is_none(),
                "{line}"
            );
        }
        for (item, eligible) in [("minecraft:netherrack", false), ("minecraft:unknown", true)] {
            let stack = || Some((item.into(), 4, eligible));
            assert!(Location::auction_offer(&market, "ah sell 100", stack).is_none());
        }
        market.config.orders.enabled = false;
        assert!(Location::auction_offer(&market, "ah sell 100", held).is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn changing_quantity_keeps_the_reviewed_price_and_prior_confirmation() {
        let Location::Draft(mut editor) = Location::create("minecraft:diamond".into(), true) else {
            unreachable!()
        };
        let mut draft = Draft::new(true);
        draft.custom("16").unwrap();
        editor.advance(draft.clone());
        draft.custom("150").unwrap();
        editor.advance(draft.clone());
        editor.go_to(Step::Quantity, editor.draft.clone());
        let (_, new_quantity) = editor
            .draft
            .quantities(0)
            .into_iter()
            .find(|(_, d)| d.qty == Some(64))
            .unwrap();
        editor.advance(new_quantity);
        assert_eq!(editor.step, Step::Confirm);
        assert_eq!(editor.draft.qty, Some(64));
        assert_eq!(editor.draft.price, Some(150));
        editor.back();
        assert_eq!(editor.step, Step::Quantity);
        editor.back();
        assert_eq!(editor.step, Step::Confirm);
        assert_eq!(editor.draft, draft);
    }

    fn book(name: &str) -> (Market, Economy, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("smp-bazaar-{name}-{}", std::process::id()));
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        let mut market = Market::new(Default::default(), &[]);
        market.config.orders.enabled = true;
        let item = "minecraft:netherrack";
        market
            .config
            .items
            .insert(item.into(), crate::smp_market::Price { buy: 1, sell: 0 });
        let order = |id| serde_json::json!({"id":id,"item":item,"owner":uuid_string(2),"unit_price":1,"remaining_qty":50,"total_qty":50,"expires_ms":100});
        let mut bid = order(3);
        bid["escrow_coins"] = 50.into();
        e.orders = crate::smp_orderbook::Orders::load(Some(
            &serde_json::json!({"last_id":3,"asks":{"1":order(1),"2":order(2)},"bids":{"3":bid}}),
        ))
        .unwrap();
        (market, e, dir)
    }

    #[test]
    fn public_orders_rank_distinct_active_traders_on_the_selected_side() {
        let (mut market, mut e, dir) = book("popular");
        // Netherrack has three orders across both sides from a single owner.
        let offer = |id, item, owner, expires| {
            serde_json::json!({
                "id": id, "item": item, "owner": uuid_string(owner), "unit_price": 1,
                "remaining_qty": 50, "total_qty": 50, "expires_ms": expires
            })
        };
        let mut book = serde_json::to_value(&e.orders).unwrap();
        book["last_id"] = 7.into();
        book["asks"]["4"] = offer(4, "minecraft:stone", 2, 100);
        book["asks"]["5"] = offer(5, "minecraft:stone", 3, 100);
        book["asks"]["6"] = offer(6, "minecraft:apple", 4, 100);
        book["asks"]["7"] = offer(7, "minecraft:apple", 5, 1);
        e.orders = crate::smp_orderbook::Orders::load(Some(&book)).unwrap();
        e.now = 2;
        market.config.items.clear();
        for name in ["apple", "netherrack", "stone", "acacia_log"] {
            market
                .config
                .items
                .insert(item_id(name), crate::smp_market::Price { buy: 1, sell: 0 });
        }
        let mut menus = menu::Menus::default();
        menus.views.insert(1, (Some(1), MarketPage::Search(0)));
        let mut labels = |filter, sort| {
            menus.prefs.insert(
                1,
                menu::Prefs {
                    filter,
                    sort,
                    ..Default::default()
                },
            );
            menus
                .layout(&Default::default(), &market, 1, &e.orders.summaries(e.now))
                .into_iter()
                .filter_map(|cell| match cell {
                    Cell::Item(id) => Some(title_name(&id)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        use menu::{Filter, Sort};
        assert_eq!(
            labels(Filter::All, Sort::Popular),
            ["Stone", "Apple", "Netherrack", "Acacia Log"]
        );
        assert_eq!(
            labels(Filter::PlayerOrders, Sort::Popular),
            ["Stone", "Apple", "Netherrack"]
        );
        assert_eq!(labels(Filter::Buying, Sort::Popular), ["Netherrack"]);
        assert_eq!(
            labels(Filter::Selling, Sort::AtoZ),
            ["Apple", "Netherrack", "Stone"]
        );
        std::fs::remove_dir_all(dir).ok();
    }

    fn auction(id: u64, seller: u128, bidder: u128) -> Listing {
        Listing {
            id,
            seller: uuid_string(seller),
            seller_name: "Seller".into(),
            item: "minecraft:diamond".into(),
            count: 4,
            stack: None,
            price: 100,
            auction: true,
            bid: Some(crate::smp_auction::Bid {
                uuid: uuid_string(bidder),
                name: "Bidder".into(),
                amount: 420,
            }),
            created: 1,
            ends: 3_900_000,
        }
    }

    #[test]
    fn my_trades_opens_on_all_and_explicit_my_bids_shows_only_current_holds() {
        let (_, e, dir) = book("my-bids");
        let mut a = AuctionHouse::open(&e, Default::default());
        let mut expired = auction(4, 1, 2);
        expired.ends = e.now;
        let mut iron = auction(5, 1, 2);
        iron.item = "minecraft:iron_ingot".into();
        a.data.listings = vec![
            auction(1, 1, 2),
            auction(2, 2, 1),
            auction(3, 1, 3),
            expired,
            iron,
        ];
        let mut menus = menu::Menus::default();
        let legacy = serde_json::from_str(r#"{"my_orders":{"side":4,"sort":1}}"#).unwrap();
        menus.profiles.insert(2, legacy);
        let Location::List(home) = Location::list(&menus, 2) else {
            unreachable!()
        };
        assert_eq!(home.heading(), "My Trades");
        assert_eq!(home.sort, 1);
        let Location::List(mut list) = Location::auction_trades(&menus, 2, true) else {
            unreachable!()
        };
        assert_eq!(list.heading(), "My Bids");
        assert_eq!(
            list.tabs(false),
            ["All Trades", "Buy Orders", "Sell Offers"]
        );
        let bids = rows(&e, 2, &list, Some(&a));
        assert_eq!(bids.len(), 2);
        assert!(bids[0].action == Action::Auction(1));
        assert!(bids[1].action == Action::Auction(5));
        assert_eq!(
            bids[0].lore[0],
            ("Leading bid #1 · 420 coins held".into(), "green")
        );
        assert_eq!(bids[0].lore[1].0, "Ends in 1h 05m");
        list.query = "diamond".into();
        assert_eq!(rows(&e, 2, &list, Some(&a)).len(), 1);
        a.data.listings[0].bid.as_mut().unwrap().uuid = uuid_string(3);
        assert!(rows(&e, 2, &list, Some(&a)).is_empty());
        list.tab = Tab::Auctions;
        let listings = rows(&e, 2, &list, Some(&a));
        assert_eq!(listings.len(), 1);
        assert!(listings[0].action == Action::Auction(2));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn all_trades_pages_leading_bids_with_buy_orders_and_keeps_custom_stacks() {
        use mod_api::{Identifier, Tag, testing::FakeHost};
        let mut host = FakeHost::new();
        host.registries
            .resolve_items(
                ["minecraft:stone", "minecraft:diamond"].map(|id| Identifier::parse(id).unwrap()),
            )
            .unwrap();
        let g = Game::new(&mut host);
        let (_, e, dir) = book("all-trades");
        let mut a = AuctionHouse::open(&e, Default::default());
        a.data.listings = (1..=34).map(|id| auction(id, 1, 2)).collect();
        let custom = g.with_lore(
            g.named_stack("minecraft:diamond", 4, "Keepsake", "aqua"),
            &[("Original lore".into(), "gold")],
        );
        a.data.listings[33].stack = Some(super::super::encode_stack(&g, &custom).unwrap());
        a.data.listings.push(auction(35, 2, 1));
        assert_eq!(ui::mine_orders(&g, &e, 2, Some(&a)).count(), 38);
        let page = |index| {
            let mut list = List {
                index,
                ..Default::default()
            };
            let mut screen = Screen {
                slots: vec![None; 54],
                actions: HashMap::new(),
                title: list.heading().into(),
            };
            screen.list(&g, &e, 2, &mut list, Some(&a));
            screen
        };
        let first = page(0);
        assert!(first.actions[&0] == Action::Auction(35));
        assert!(first.actions[&1] == Action::Auction(34));
        assert!(first.actions[&42] == Action::Auction(1));
        assert!(first.actions[&49] == Action::Page(1));
        let stack = first.slots[1].as_ref().unwrap();
        let data = stack.components().unwrap().as_nbt();
        let original = custom.components().unwrap().as_nbt();
        assert_eq!(
            data.get(&"minecraft:custom_name".into()),
            original.get(&"minecraft:custom_name".into())
        );
        let Some(Tag::List(lore)) = data.get(&"minecraft:lore".into()) else {
            panic!("missing bid lore");
        };
        let Some(Tag::Compound(line)) = lore.last() else {
            panic!("missing original lore");
        };
        assert_eq!(
            line.get(&"text".into()),
            Some(&Tag::String("Original lore".into()))
        );
        let second = page(1);
        assert!(matches!(second.actions[&0], Action::Group(_, None, 3)));
        assert_eq!(second.slots[0].as_ref().unwrap().count(), 3);
        assert!(second.slots[1].is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn private_groups_show_the_range_and_select_best_price_first_on_each_side() {
        let (_, mut e, dir) = book("private-groups");
        let mut data = serde_json::to_value(&e.orders).unwrap();
        data["last_id"] = 5.into();
        data["asks"]["1"]["unit_price"] = 9.into();
        data["asks"]["2"]["remaining_qty"] = 3.into();
        for id in [4, 5] {
            let mut bid = data["bids"]["3"].clone();
            bid["id"] = id.into();
            bid["unit_price"] = 6.into();
            bid["escrow_coins"] = 300.into();
            data["bids"][id.to_string()] = bid;
        }
        e.orders = crate::smp_orderbook::Orders::load(Some(&data)).unwrap();
        let list = List {
            ..Default::default()
        };
        assert!(rows(&e, 1, &list, None).is_empty());
        let mine = rows(&e, 2, &list, None);
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].count, 5);
        assert_eq!(mine[0].lore[0].0, "Buying · 150 × 1–6c");
        assert_eq!(mine[0].lore[1].0, "Selling · 53 × 1–9c");
        let ids = |buy| {
            group_orders(&e, 2, "minecraft:netherrack", buy)
                .into_iter()
                .map(|(_, o)| o.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(None), [4, 5, 3, 2, 1]);
        assert_eq!(ids(Some(true)), [4, 5, 3]);
        assert_eq!(ids(Some(false)), [2, 1]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn public_tabs_group_items_private_rows_keep_ids_and_filter_hides_npc_only_items() {
        use crate::smp_market_menu::{Filter, Menus};
        let (market, mut e, dir) = book("tabs");
        let id = "minecraft:netherrack";
        let filtered = |tab| {
            rows(
                &e,
                2,
                &List {
                    tab,
                    ..Default::default()
                },
                None,
            )
        };
        assert!(filtered(Tab::Bids)[0].action == Action::Detail(3));
        let mine = filtered(Tab::Asks);
        assert_eq!(mine.len(), 1);
        assert!(mine[0].action == Action::Group(id.into(), Some(false), 2));
        assert_eq!(mine[0].count, 2);
        assert_eq!(mine[0].lore[0].0, "100 remaining");
        let mut menus = Menus::default();
        menus.views.insert(1, (Some(9), MarketPage::Search(0)));
        menus.prefs.entry(1).or_default().filter = Filter::PlayerOrders;
        let layout = |e: &Economy| {
            menus
                .layout(&Default::default(), &market, 1, &e.orders.summaries(e.now))
                .into_iter()
                .filter_map(|cell| {
                    if let Cell::Item(id) = cell {
                        Some(id)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(layout(&e), [id]);
        e.now = 100;
        assert!(layout(&e).is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn unavailable_sell_lore_explains_inventory_own_bids_and_limits() {
        let (mut market, mut e, dir) = book("lore");
        let id = "minecraft:netherrack";
        let empty = sell_unavailable(&market, &e, 1, id, 0, 0);
        assert_eq!(empty, [("None in inventory".into(), "gray")]);
        assert_eq!(
            sell_unavailable(&market, &e, 2, id, 1, 0)[0].0,
            "You can’t fill your own Buy Order"
        );
        e.seen(2, "Maker");
        e.cancel_order(2, 3).unwrap();
        assert_eq!(sell_unavailable(&market, &e, 1, id, 1, 0)[0].0, "No buyers");
        market
            .config
            .guard
            .daily_items
            .insert("minecraft:diamond".into(), 0);
        assert_eq!(
            sell_unavailable(&market, &e, 1, "minecraft:diamond", 1, 0)[0].0,
            "Sell limit reached"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn my_trades_round_trips_the_exact_market_page() {
        use crate::smp_market_menu::{Click, Menus};
        let shop = Default::default();
        let mut market = Market::new(Default::default(), &[]);
        market.config.orders.enabled = true;
        let mut menus = Menus::default();
        for page in [
            MarketPage::Categories(0),
            MarketPage::Category(2, 1),
            MarketPage::Search(1),
            MarketPage::Favorites(0),
        ] {
            menus.views.insert(1, (Some(9), page.clone()));
            assert_eq!(
                menus.click(&shop, &market, 1, 17, &Default::default()),
                Click::Mine
            );
            let from = menus.views[&1].1.clone();
            assert_eq!(from, page);
            let mut nav = Navigation::default();
            let frame = Frame::Market(from, menus.prefs_of(1));
            nav.push(1, frame.clone());
            assert_eq!(nav.pop(1), Some(frame));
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
    fn mixed_purchase_shows_total_and_unit_price_above_both_sources() {
        use mod_api::{Identifier, Tag, testing::FakeHost};
        let mut host = FakeHost::new();
        host.registries
            .resolve_items([Identifier::parse("minecraft:lime_concrete").unwrap()])
            .unwrap();
        let game = Game::new(&mut host);
        let button = Button::Buy(Quote {
            buy: true,
            item: "minecraft:diamond".into(),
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
        let stack = button.draw(&game, false);
        let patch = stack.components().unwrap().as_nbt();
        let Some(Tag::List(lines)) = patch.get(&"minecraft:lore".into()) else {
            panic!("missing quote")
        };
        fn text(tag: &Tag) -> String {
            let Tag::Compound(c) = tag else {
                panic!("missing component")
            };
            let Tag::String(s) = &c[&"text".into()] else {
                panic!("missing text")
            };
            let mut line = s.to_string().unwrap();
            if let Some(Tag::List(extra)) = c.get(&"extra".into()) {
                for part in extra {
                    line.push_str(&text(part));
                }
            }
            line
        }
        assert_eq!(
            text(&patch[&"minecraft:custom_name".into()]),
            "Buy 2,304 Diamonds"
        );
        assert_eq!(
            lines.iter().map(text).collect::<Vec<_>>(),
            [
                "460,400c · 199.83c each",
                "",
                "Players  4 × 100c",
                "Market  2,300 × 200c",
            ]
        );
    }

    #[test]
    fn cancel_id_accepts_the_gui_order_label() {
        assert_eq!(parse_order_id("#5"), Ok(5));
        assert_eq!(parse_order_id("5"), Ok(5));
    }
}
