//! Limit orders, custody and executable quotes. The SMP state lock covers quoting,
//! inventory checks and settlement. Only the NPC leg advances the market curve.
use crate::{
    smp_economy::{DAY_MS, Economy, MAX_AMOUNT, Out, Player},
    smp_market::{Bag, Counts, Market, Price, item_name, title_name, valid_id},
    smp_market_prices::{Book, SellTime, base_mid},
    smp_store::{parse_uuid, uuid_string},
    smp_style,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) fn net_unit_price(gross: i64, tax_percent: u32) -> i64 {
    gross.saturating_sub(gross.saturating_mul(i64::from(tax_percent.min(99))) / 100)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub tax_percent: u32,
    pub max_orders_per_player: usize,
    pub expire_hours: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            tax_percent: 3,
            max_orders_per_player: 12,
            expire_hours: 72,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SellOffer {
    pub id: u64,
    pub owner: String,
    pub owner_name: String,
    pub item: String,
    pub unit_price: i64,
    pub total_qty: u32,
    pub remaining_qty: u32,
    pub created_ms: i64,
    pub expires_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuyOrder {
    #[serde(flatten)]
    pub order: SellOffer,
    pub escrow_coins: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrderMail {
    pub item: String,
    pub qty: u64,
}

/// Summary of order fills that occurred while the order owner was offline.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OfflineFills {
    pub sales: u32,
    pub items_sold: u64,
    pub coins_earned: i64,
    pub buys: u32,
    pub items_bought: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Orders {
    last_id: u64,
    bids: BTreeMap<u64, BuyOrder>,
    asks: BTreeMap<u64, SellOffer>,
    mail: BTreeMap<String, Vec<OrderMail>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    offline: BTreeMap<String, OfflineFills>,
}

#[derive(Default, Debug, PartialEq)]
pub struct SideSummary {
    pub traders: usize,
    pub best: i64,
    pub qty: u64,
    pub count: usize,
}

#[derive(Default, Debug, PartialEq)]
pub struct Summary {
    pub traders: usize,
    pub bids: SideSummary,
    pub asks: SideSummary,
}

impl Summary {
    pub(crate) fn apply_to(&self, price: &mut Price, tax_percent: u32) {
        if self.asks.count > 0 && (price.buy == 0 || self.asks.best < price.buy) {
            price.buy = self.asks.best;
        }
        price.sell = price.sell.max(net_unit_price(self.bids.best, tax_percent));
    }

    pub fn count(&self) -> usize {
        self.bids.count + self.asks.count
    }
}

/// See [`Orders::best_offers`].
#[derive(Debug, Default)]
pub struct BestOffers(BTreeMap<String, [Vec<SellOffer>; 2]>);

impl BestOffers {
    /// The orders `who` could trade one `item` with, best first.
    fn makers(&self, buy: bool, item: &str, who: u128) -> Vec<&SellOffer> {
        let owner = uuid_string(who);
        self.0
            .get(item)
            .into_iter()
            .flat_map(|sides| &sides[usize::from(!buy)])
            .filter(|o| o.owner != owner)
            .collect()
    }
}

impl Orders {
    pub fn summaries(&self, now: i64) -> BTreeMap<&str, Summary> {
        let mut items = BTreeMap::<&str, Summary>::new();
        // Count each owner once across both sides and once per side, regardless of
        // how many orders they split their quantity into.
        let mut seen = std::collections::HashMap::new();
        for (bid, order) in self.entries(now) {
            let item = items.entry(&order.item).or_default();
            let sides = seen
                .entry((&order.item, &order.owner))
                .or_insert([false; 2]);
            if !sides[0] && !sides[1] {
                item.traders += 1;
            }
            let side = if bid { &mut item.bids } else { &mut item.asks };
            if !sides[bid as usize] {
                sides[bid as usize] = true;
                side.traders += 1;
            }
            side.best = if bid || side.count == 0 {
                side.best.max(order.unit_price)
            } else {
                side.best.min(order.unit_price)
            };
            side.qty += u64::from(order.remaining_qty);
            side.count += 1;
        }
        items
    }

    pub(crate) fn priced_summaries(&self, market: &Market, now: i64) -> BTreeMap<&str, Summary> {
        let mut summaries = self.summaries(now);
        for (item, summary) in &mut summaries {
            for (bid, side) in [(true, &mut summary.bids), (false, &mut summary.asks)] {
                if side.count > 0 {
                    side.best = market.maker_price(&market.book, item, bid, side.best);
                }
            }
        }
        summaries
    }

    /// Executable depth excludes the viewer's own orders. Limit after merging equal prices.
    pub fn tiers(
        &self,
        market: &Market,
        item: &str,
        bids: bool,
        viewer: u128,
        now: i64,
        limit: usize,
    ) -> Vec<(i64, u64, usize)> {
        let mut tiers: Vec<(i64, u64, usize)> = Vec::new();
        for order in self.makers(!bids, item, viewer, now) {
            let effective = market.maker_price(&market.book, item, bids, order.unit_price);
            if effective == 0 {
                continue;
            }
            if let Some((price, qty, count)) = tiers.last_mut()
                && *price == effective
            {
                *qty += u64::from(order.remaining_qty);
                *count += 1;
            } else if tiers.len() < limit {
                tiers.push((effective, u64::from(order.remaining_qty), 1));
            } else {
                break;
            }
        }
        tiers
    }

    pub(crate) fn load(value: Option<&serde_json::Value>) -> Result<Self, String> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let data = Self::deserialize(value).map_err(|e| format!("Invalid order book: {e}"))?;
        for (id, o) in data
            .asks
            .iter()
            .chain(data.bids.iter().map(|(id, b)| (id, &b.order)))
        {
            if *id != o.id
                || o.id == 0
                || o.id > data.last_id
                || !valid_id(&o.item)
                || o.remaining_qty == 0
                || o.remaining_qty > o.total_qty
                || o.unit_price <= 0
                || o.unit_price > MAX_AMOUNT / i64::from(o.total_qty)
                || parse_uuid(&o.owner).map(uuid_string).as_ref() != Some(&o.owner)
            {
                return Err(format!("Invalid persisted order #{id}"));
            }
        }
        for (id, b) in &data.bids {
            if data.asks.contains_key(id)
                || b.escrow_coins != b.order.unit_price * i64::from(b.order.remaining_qty)
            {
                return Err(format!("Invalid escrow for order #{id}"));
            }
        }
        Ok(data)
    }

    pub fn entries(&self, now: i64) -> impl Iterator<Item = (bool, &SellOffer)> {
        self.bids
            .values()
            .map(|b| (true, &b.order))
            .chain(self.asks.values().map(|a| (false, a)))
            .filter(move |(_, o)| o.expires_ms > now)
    }

    pub fn get(&self, id: u64) -> Option<(bool, &SellOffer)> {
        self.bids
            .get(&id)
            .map(|b| (true, &b.order))
            .or_else(|| self.asks.get(&id).map(|o| (false, o)))
    }

    fn makers(&self, buy: bool, item: &str, who: u128, now: i64) -> Vec<&SellOffer> {
        let owner = uuid_string(who);
        let mut orders: Vec<_> = self
            .entries(now)
            .filter(|(bid, o)| *bid != buy && o.item == item && o.owner != owner)
            .map(|(_, o)| o)
            .collect();
        orders.sort_unstable_by_key(|o| {
            (
                if buy { o.unit_price } else { -o.unit_price },
                o.created_ms,
                o.id,
            )
        });
        orders
    }

    /// What `makers` would put first for any viewer, from one pass over the
    /// book: the best order of each item and side, and the best of another
    /// owner for a viewer who owns that one.
    pub fn best_offers(&self, now: i64) -> BestOffers {
        let key = |bid: bool, o: &SellOffer| {
            let price = if bid { -o.unit_price } else { o.unit_price };
            (price, o.created_ms, o.id)
        };
        let mut best = BTreeMap::<String, [Vec<SellOffer>; 2]>::new();
        for (bid, order) in self.entries(now) {
            let side = &mut best.entry(order.item.clone()).or_default()[usize::from(bid)];
            match side.iter().position(|o| o.owner == order.owner) {
                Some(i) if key(bid, order) < key(bid, &side[i]) => side[i] = order.clone(),
                Some(_) => continue,
                None => side.push(order.clone()),
            }
            side.sort_by_key(|o| key(bid, o));
            side.truncate(2);
        }
        BestOffers(best)
    }

    pub fn best_bid(&self, item: &str, who: u128, now: i64) -> Option<&SellOffer> {
        self.makers(false, item, who, now).into_iter().next()
    }

    pub fn waiting(&self, who: u128) -> u64 {
        self.mail
            .get(&uuid_string(who))
            .into_iter()
            .flatten()
            .map(|m| m.qty)
            .sum()
    }

    pub fn mail_of(&self, who: u128) -> &[OrderMail] {
        self.mail.get(&uuid_string(who)).map_or(&[], Vec::as_slice)
    }

    fn deliver(&mut self, owner: &str, item: &str, qty: u32) {
        if qty == 0 {
            return;
        }
        let parcels = self.mail.entry(owner.to_owned()).or_default();
        if let Some(m) = parcels.iter_mut().find(|m| m.item == item) {
            m.qty += u64::from(qty);
        } else {
            parcels.push(OrderMail {
                item: item.to_owned(),
                qty: u64::from(qty),
            });
        }
    }

    fn release(&mut self, id: u64, changes: &mut Settlement) {
        if let Some(b) = self.bids.remove(&id) {
            changes.refund(&b.order.owner, b.escrow_coins);
        } else if let Some(o) = self.asks.remove(&id) {
            self.deliver(&o.owner, &o.item, o.remaining_qty);
        }
    }

    /// Total remaining quantity of active Sell Offers priced at or below `max_price`.
    pub fn queue_ahead_asks(&self, item: &str, max_price: i64, now: i64) -> u64 {
        self.asks
            .values()
            .filter(|o| o.expires_ms > now && o.item == item && o.unit_price <= max_price)
            .map(|o| u64::from(o.remaining_qty))
            .sum()
    }

    pub fn active_count(&self, who: u128, now: i64) -> usize {
        let owner = uuid_string(who);
        self.entries(now).filter(|(_, o)| o.owner == owner).count()
    }

    fn record_offline(&mut self, owner: &str, sale: bool, qty: u32, net: i64) {
        let entry = self.offline.entry(owner.to_owned()).or_default();
        if sale {
            entry.sales = entry.sales.saturating_add(1);
            entry.items_sold = entry.items_sold.saturating_add(u64::from(qty));
            entry.coins_earned = entry.coins_earned.saturating_add(net);
        } else {
            entry.buys = entry.buys.saturating_add(1);
            entry.items_bought = entry.items_bought.saturating_add(u64::from(qty));
        }
    }

    pub fn take_offline(&mut self, who: u128) -> Option<OfflineFills> {
        self.offline.remove(&uuid_string(who))
    }
}

/// Real profit & time-to-sell quote for listing `qty` units as a competitive Sell Offer.
#[derive(Clone, Debug, PartialEq)]
pub struct QuickOfferQuote {
    pub item: String,
    pub qty: u32,
    pub unit_price: i64,
    pub instant_total: i64,
    pub offer_total: i64,
    pub gain: i64,
    pub gain_percent: i64,
    pub remaining: u32,
    pub bought_24h: u64,
    pub queue_ahead: u64,
    pub est_time: SellTime,
    pub quoted: Quote,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fill {
    pub id: u64,
    pub qty: u32,
    pub price: i64,
    pub tax: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Quote {
    pub buy: bool,
    pub item: String,
    pub requested_qty: u32,
    pub players: Vec<Fill>,
    pub npc_qty: u32,
    pub npc_coins: i64,
    pub qty: u32,
    pub total: i64,
}

fn trade_receipt(verb: &str, q: &Quote, e: &Economy) -> Out {
    use smp_style::*;
    rich(vec![
        Span::new(format!("{verb} "), WHITE),
        trade_item(q.qty, &q.item),
        Span::new(" for ", WHITE),
        Span::new(e.money(q.total), q.amount_color()),
    ])
}

/// The average is display-only. Settlement uses the exact quoted totals.
pub fn unit_amount(coins: i64, qty: u32) -> String {
    let count = i64::from(qty);
    let cents = (coins % count * 100 + count / 2) / count;
    let whole = Economy::number(coins / count + cents / 100);
    match cents % 100 {
        0 if coins > 0 && coins < count && cents == 0 => "<0.01".into(),
        0 => whole,
        n if n % 10 == 0 => format!("{whole}.{}", n / 10),
        n => format!("{whole}.{n:02}"),
    }
}

impl Quote {
    pub fn amount_color(&self) -> &'static str {
        if self.buy {
            smp_style::RED
        } else {
            smp_style::GREEN
        }
    }

    pub fn lore(&self) -> Vec<Vec<smp_style::Span>> {
        use smp_style::*;
        if self.qty == 0 {
            return Vec::new();
        }
        let average = unit_amount(self.total, self.qty);
        let mut lines = vec![vec![Span::new(format!("Average · {average}c each"), GRAY)]];
        let players = self.qty - self.npc_qty;
        let mut source = |label: &str, qty: u32, gross: i64, fee: i64| {
            let unit = unit_amount(gross, qty);
            let mut line = vec![
                Span::new(
                    format!("{label} · {} @ {unit}c → ", Economy::number(qty.into())),
                    WHITE,
                ),
                Span::new(
                    format!("{}c", Economy::number(gross - fee)),
                    self.amount_color(),
                ),
            ];
            if fee > 0 {
                line.push(Span::new(format!(" ({}c fee)", Economy::number(fee)), RED));
            }
            lines.push(line);
        };
        if players > 0 {
            let gross = self
                .players
                .iter()
                .map(|f| i64::from(f.qty) * f.price)
                .sum();
            let fee = if self.buy {
                0
            } else {
                self.players.iter().map(|f| f.tax).sum()
            };
            source("Players", players, gross, fee);
        }
        if self.npc_qty > 0 {
            source("Market", self.npc_qty, self.npc_coins, 0);
        }
        lines
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sale {
    pub lines: Vec<Quote>,
    pub total: i64,
}

impl Sale {
    // Counts yields one line per item in sorted order. A refresh must preserve
    // the same sold quantities, including items previously kept in full.
    pub fn honors(&self, old: &Self) -> bool {
        self.lines.len() == old.lines.len()
            && self.lines.iter().zip(&old.lines).all(|(new, prev)| {
                new.item == prev.item && new.qty == prev.qty && new.total >= prev.total
            })
    }
}

#[derive(Default)]
pub(crate) struct Settlement {
    pub balances: BTreeMap<String, i64>,
    pub refunds: BTreeMap<String, i64>,
    pub tax: i64,
    pub npc: i64,
    pub events: Vec<serde_json::Value>,
}

impl Settlement {
    fn credit(&mut self, owner: &str, delta: i64) {
        *self.balances.entry(owner.to_owned()).or_default() += delta;
    }

    pub(crate) fn refund(&mut self, owner: &str, delta: i64) {
        self.credit(owner, delta);
        *self.refunds.entry(owner.to_owned()).or_default() += delta;
    }

    fn fill(&mut self, orders: &mut Orders, who: &str, quote: &Quote, buy: bool) {
        for fill in &quote.players {
            let n = fill.qty;
            let gross = fill.price * i64::from(n);
            let net = gross - fill.tax;
            let owner = if buy {
                let ask = orders.asks.get_mut(&fill.id).expect("quoted offer");
                ask.remaining_qty -= n;
                let owner = ask.owner.clone();
                self.credit(&owner, net);
                if ask.remaining_qty == 0 {
                    orders.asks.remove(&fill.id);
                }
                owner
            } else {
                let bid = orders.bids.get_mut(&fill.id).expect("quoted bid");
                bid.order.remaining_qty -= n;
                let reserved = bid.order.unit_price * i64::from(n);
                bid.escrow_coins -= reserved;
                let owner = bid.order.owner.clone();
                if reserved > gross {
                    self.refund(&owner, reserved - gross);
                    self.events.push(serde_json::json!({
                        "kind":"order_refund", "id":fill.id, "to":owner, "amount":reserved - gross
                    }));
                }
                if bid.order.remaining_qty == 0 {
                    orders.bids.remove(&fill.id);
                }
                orders.deliver(&owner, &quote.item, n);
                owner
            };
            self.tax += fill.tax;
            self.events.push(serde_json::json!({"kind":"order_fill","id":fill.id,"item":quote.item,"qty":n,"amount":gross,
                "from":if buy {who} else {&owner},"to":if buy {&owner} else {who},"tax":fill.tax}));
            // Told at the owner's next tick, many fills in one line.
            orders.record_offline(&owner, buy, n, net);
        }
        let sign = if buy { -1 } else { 1 };
        if quote.npc_qty > 0 {
            self.events.push(serde_json::json!({"kind":format!("{} {} {}",if buy {"buy"} else {"sell"},quote.npc_qty,quote.item),
                "amount":quote.npc_coins, "flow":if buy {"burned"}else{"minted"},
                (if buy {"from"}else{"to"}):who}));
        }
        self.npc += sign * quote.npc_coins;
        self.credit(who, sign * quote.total);
    }
}

/// The least time between two lines about one player's fills.
const FILL_LINE_MS: i64 = 5_000;

impl Economy {
    /// Syncs connected players and tells them what filled: one line at most
    /// every few seconds, or one summary of what filled while they were away.
    pub fn tick_orders(&mut self, online: &[u128]) -> Vec<Out> {
        let was = std::mem::take(&mut self.online);
        self.online = online.iter().copied().collect();
        let mut out = Vec::new();
        for &who in online {
            let here = was.contains(&who);
            let last = self.fills_told.get(&who);
            if here && last.is_some_and(|&at| (0..FILL_LINE_MS).contains(&(self.now - at))) {
                continue;
            }
            let Some(summary) = self.orders.take_offline(who) else {
                continue;
            };
            self.fills_told.insert(who, self.now);
            self.orders_changed();
            let mut spans = vec![smp_style::Span::new(
                if here {
                    "Orders filled · "
                } else {
                    "While you were away · "
                },
                smp_style::GREEN,
            )];
            if summary.sales > 0 {
                let noun = if summary.items_sold == 1 {
                    "item"
                } else {
                    "items"
                };
                spans.push(smp_style::Span::new(
                    format!(
                        "Sold {} {noun} for ",
                        Economy::number(summary.items_sold as i64)
                    ),
                    smp_style::WHITE,
                ));
                spans.push(smp_style::Span::new(
                    self.money(summary.coins_earned),
                    smp_style::GOLD,
                ));
            }
            if summary.buys > 0 {
                if summary.sales > 0 {
                    spans.push(smp_style::Span::new(" · ", smp_style::GRAY));
                }
                let noun = if summary.items_bought == 1 {
                    "item"
                } else {
                    "items"
                };
                spans.push(smp_style::Span::new(
                    format!(
                        "Bought {} {noun} ",
                        Economy::number(summary.items_bought as i64)
                    ),
                    smp_style::WHITE,
                ));
                spans.push(smp_style::button(
                    "Claim",
                    "/order claim",
                    "Collect purchases",
                ));
            }
            out.push(Out::TellRich(who, spans));
        }
        out
    }

    pub fn cancel_order(&mut self, who: u128, id: u64) -> Result<String, String> {
        self.cancel_order_to_bag(who, id, None).map(|o| o.plain())
    }

    /// Cancels `who`'s order `#id`. When `bag` is provided (online local player),
    /// unsold sell-order items return directly to their inventory first, with only
    /// overflow stored in unclaimed pickup storage.
    pub fn cancel_order_to_bag(
        &mut self,
        who: u128,
        id: u64,
        bag: Option<&mut dyn Bag>,
    ) -> Result<Out, String> {
        let (bid, o) = self
            .orders
            .get(id)
            .ok_or("Order already filled or expired.")?;
        if o.owner != uuid_string(who) {
            return Err("You can only cancel your own orders.".into());
        }
        let item = o.item.clone();
        let qty = o.remaining_qty;
        let refund = o.unit_price.saturating_mul(i64::from(qty));
        let owner = o.owner.clone();
        let mut next = self.orders.clone();
        let mut changes = Settlement::default();
        if bid {
            next.release(id, &mut changes);
        } else {
            next.asks.remove(&id);
            if bag.is_none() {
                next.deliver(&owner, &item, qty);
            }
        }
        changes.events.push(serde_json::json!({"kind":"order_cancel","id":id,"to":owner,"amount":if bid {refund} else {0}}));
        self.settle_orders(next, changes)?;
        if bid {
            return Ok(smp_style::ok(format!(
                "Order #{id} cancelled. Refunded {}.",
                self.money(refund)
            )));
        }
        if let Some(bag) = bag {
            let room = bag.room(&item);
            let to_give = qty.min(room);
            let given = if to_give > 0 {
                bag.give(&item, to_give).min(to_give)
            } else {
                0
            };
            let left = qty.saturating_sub(given);
            if left > 0 {
                self.orders.deliver(&owner, &item, left);
                self.orders_changed();
            }
            let claim_btn =
                smp_style::button("Claim", "/order claim", "Click to claim waiting items");
            if left == 0 {
                Ok(smp_style::rich(vec![
                    smp_style::Span::new(
                        format!("Offer #{id} cancelled. Returned "),
                        smp_style::GREEN,
                    ),
                    smp_style::trade_item(given, &item),
                    smp_style::Span::new(".", smp_style::GREEN),
                ]))
            } else if given > 0 {
                Ok(smp_style::rich(vec![
                    smp_style::Span::new(
                        format!("Offer #{id} cancelled. Returned "),
                        smp_style::GREEN,
                    ),
                    smp_style::trade_item(given, &item),
                    smp_style::Span::new(format!(" ({left} left). "), smp_style::GREEN),
                    claim_btn,
                ]))
            } else {
                Ok(smp_style::rich(vec![
                    smp_style::Span::new(format!("Offer #{id} cancelled. "), smp_style::GOLD),
                    smp_style::trade_item(left, &item),
                    smp_style::Span::new(" waiting to claim. ", smp_style::GOLD),
                    claim_btn,
                ]))
            }
        } else {
            Ok(smp_style::rich(vec![
                smp_style::Span::new(format!("Offer #{id} cancelled. "), smp_style::GOLD),
                smp_style::trade_item(qty, &item),
                smp_style::Span::new(" waiting to claim. ", smp_style::GOLD),
                smp_style::button("Claim", "/order claim", "Click to claim waiting items"),
            ]))
        }
    }

    pub fn expire_orders(&mut self) -> Result<(), String> {
        let expired: Vec<_> = self
            .orders
            .entries(i64::MIN)
            .filter(|(_, o)| o.expires_ms <= self.now)
            .map(|(_, o)| o.id)
            .collect();
        for id in expired {
            let Some((_, order)) = self.orders.get(id) else {
                continue;
            };
            let owner = order.owner.clone();
            let mut next = self.orders.clone();
            let mut changes = Settlement::default();
            next.release(id, &mut changes);
            changes
                .events
                .push(serde_json::json!({"kind":"order_expire","ids":[id]}));
            if let Err(error) = self.settle_orders(next, changes) {
                log::warn!("[smp] couldn't expire order #{id} for {owner}: {error}");
            }
        }
        Ok(())
    }

    pub(crate) fn mail_plain(&mut self, uuid: u128, item: &str, n: u32) {
        self.orders.deliver(&uuid_string(uuid), item, n);
        self.orders_changed();
    }

    pub fn claim_orders(&mut self, who: u128, bag: &mut dyn Bag) -> String {
        self.claim_orders_out(who, bag).plain()
    }

    pub fn claim_orders_out(&mut self, who: u128, bag: &mut dyn Bag) -> Out {
        self.claim_order_mail(who, bag, None)
    }

    pub(crate) fn claim_order_mail(
        &mut self,
        who: u128,
        bag: &mut dyn Bag,
        only: Option<usize>,
    ) -> Out {
        let owner = uuid_string(who);
        let Some(mail) = self.orders.mail.get_mut(&owner) else {
            return smp_style::info("Nothing waiting to claim.");
        };
        let mut claimed_items: Vec<(u32, String)> = Vec::new();
        let mut claimed_total = 0u64;
        for (index, m) in mail.iter_mut().enumerate() {
            if only.is_some_and(|selected| selected != index) {
                continue;
            }
            let room = bag.room(&m.item);
            let n = m.qty.min(u64::from(room)) as u32;
            if n > 0 {
                let given = bag.give(&m.item, n).min(n);
                if given > 0 {
                    m.qty -= u64::from(given);
                    claimed_total += u64::from(given);
                    claimed_items.push((given, m.item.clone()));
                }
            }
        }
        mail.retain(|m| m.qty > 0);
        if mail.is_empty() {
            self.orders.mail.remove(&owner);
        }
        if claimed_total > 0 {
            self.orders_changed();
        }
        let remaining = self.orders.waiting(who);
        if claimed_items.is_empty() {
            if remaining == 0 {
                smp_style::info("Nothing waiting to claim.")
            } else {
                smp_style::line_with_button(
                    format!("Your inventory is full ({remaining} waiting to claim)."),
                    smp_style::GOLD,
                    "Claim",
                    "/order claim",
                    "Click to claim waiting items",
                )
            }
        } else {
            let mut spans = vec![smp_style::Span::new("Claimed ", smp_style::GREEN)];
            for (idx, (given, id)) in claimed_items.iter().enumerate() {
                if idx > 0 {
                    spans.push(smp_style::Span::new(", ", smp_style::GREEN));
                }
                spans.push(smp_style::trade_item(*given, id));
            }
            if remaining == 0 {
                spans.push(smp_style::Span::new(".", smp_style::GREEN));
            } else {
                spans.push(smp_style::Span::new(
                    format!(" ({remaining} left — free space to claim the rest). "),
                    smp_style::GREEN,
                ));
                spans.push(smp_style::button(
                    "Claim",
                    "/order claim",
                    "Click to claim waiting items",
                ));
            }
            smp_style::rich(spans)
        }
    }

    /// A failed inventory operation may have moved only part of a stack.
    /// Keep any undeliverable remainder in durable custody.
    fn return_items(&mut self, who: u128, bag: &mut dyn Bag, item: &str, n: u32) {
        if n == 0 {
            return;
        }
        let fits = n.min(bag.room(item));
        let given = if fits == 0 {
            0
        } else {
            bag.give(item, fits).min(fits)
        };
        let left = n - given;
        if left > 0 {
            self.orders.deliver(&uuid_string(who), item, left);
            self.orders_changed();
        }
    }
}

#[derive(Clone, Copy)]
enum Route {
    Market,
    Limit(i64),
    Delivery(u64),
}

struct Request<'a> {
    who: u128,
    item: &'a str,
    qty: u32,
    buy: bool,
    route: Route,
}

pub(crate) enum Submission<'a> {
    Command(&'a str),
    Menu {
        original: Option<&'a SellOffer>,
        quoted: &'a Quote,
    },
}

impl SellOffer {
    pub(crate) fn held_value(&self) -> i64 {
        self.unit_price * i64::from(self.remaining_qty)
    }

    pub(crate) fn replacement_terms(
        &self,
        e: &Economy,
        order: &NewOrder,
        quote: &Quote,
    ) -> (String, &'static str) {
        let delta = self.replacement_delta(order, quote);
        match (order.buy, delta) {
            (true, n) if n < 0 => (format!("Refund · {}", e.money(-n)), "green"),
            (true, n) if n > 0 => (format!("Extra cost · {}", e.money(n)), "red"),
            (true, _) => ("No balance change".into(), "white"),
            (false, n) if n < 0 => (format!("Return {} to Claim Items", -n), "green"),
            (false, n) if n > 0 => (format!("Take {n} more from inventory"), "red"),
            (false, _) => ("No inventory change".into(), "white"),
        }
    }

    fn replacement_delta(&self, order: &NewOrder, quote: &Quote) -> i64 {
        if order.buy {
            let rest = order.price * i64::from(order.qty - quote.qty);
            quote.total + rest - self.held_value()
        } else {
            i64::from(order.qty) - i64::from(self.remaining_qty)
        }
    }
}

impl Market {
    /// One pair of executable prices for both chat and item lore. Equal
    /// offers fill first, but only a better price needs a depth annotation.
    pub fn price_lines(
        &self,
        economy: Option<&Economy>,
        item: &str,
        who: u128,
        now: i64,
    ) -> Vec<(String, &'static str)> {
        let p = self.price(item);
        let mut lines = Vec::new();
        for (buy, npc, label, color, depth_label) in [
            (true, p.buy, "Buy", "red", "available"),
            (false, p.sell, "Sell", "green", "wanted"),
        ] {
            let makers = economy
                .filter(|_| self.config.orders.enabled)
                .map(|e| e.orders.makers(buy, item, who, now))
                .unwrap_or_default();
            let mut prices = makers
                .into_iter()
                .map(|o| {
                    let price = self.maker_price(&self.book, item, !buy, o.unit_price);
                    let net = if buy {
                        price
                    } else {
                        net_unit_price(price, self.config.orders.tax_percent)
                    };
                    (net, u64::from(o.remaining_qty))
                })
                .filter(|(net, _)| *net > 0)
                .take_while(|(net, _)| npc == 0 || if buy { *net < npc } else { *net > npc })
                .peekable();
            let mut best = npc;
            let mut suffix = String::new();
            if let Some((price, mut depth)) = prices.next() {
                best = price;
                while let Some((_, n)) = prices.next_if(|(p, _)| *p == best) {
                    depth += n;
                }
                let next = prices.next().map_or(npc, |(p, _)| p);
                let fallback = if next > 0 {
                    format!(", then {}", Economy::number(next))
                } else {
                    String::new()
                };
                suffix = format!(" ({depth} {depth_label}{fallback})");
            }
            let value = if best > 0 {
                let money = economy.map_or_else(|| Economy::number(best), |e| e.money(best));
                format!("{money} each{suffix}")
            } else if !buy && let Some(each) = self.sell_fraction(item) {
                format!("{each} each")
            } else {
                "unavailable".into()
            };
            lines.push((format!("{label}: {value}"), color));
        }
        lines
    }

    /// Compare the next resting price with the incremental whole-coin cost
    /// on the curve. Integrate NPC units as one batch so rounding is shared.
    fn route(&self, e: &Economy, book: &Book, r: Request<'_>, npc_limit: u32) -> Quote {
        let makers = if self.config.orders.enabled {
            e.orders.makers(r.buy, r.item, r.who, e.now)
        } else {
            Vec::new()
        };
        self.route_over(book, r, npc_limit, makers)
    }

    /// [`Self::route`] against these resting orders, best first.
    fn route_over(
        &self,
        book: &Book,
        r: Request<'_>,
        npc_limit: u32,
        makers: Vec<&SellOffer>,
    ) -> Quote {
        let Request {
            who: _,
            item,
            qty,
            buy,
            route,
        } = r;
        let mut q = Quote {
            buy,
            item: item.to_owned(),
            requested_qty: qty,
            ..Default::default()
        };
        let base = self.base(item);
        if base.buy <= 0 && base.sell <= 0 {
            return q;
        }
        let npc_open = if buy {
            base.buy > 0
        } else {
            self.can_npc_sell(item)
        };
        let mut npc_left = if npc_open && !matches!(route, Route::Delivery(_)) {
            npc_limit.min(qty)
        } else {
            0
        };
        let buy_prefix = |n, limit| {
            let mid = base_mid(base.buy, base.sell);
            if self.config.dynamic.enabled {
                book.buy_prefix(
                    &self.config.dynamic,
                    item,
                    mid,
                    self.unit_move(item),
                    n,
                    limit,
                )
            } else if mid as i64 <= limit {
                n
            } else {
                0
            }
        };
        if buy && let Route::Limit(limit) = route {
            npc_left = buy_prefix(npc_left, limit);
        }
        let mut left = qty;
        let mut npc = 0;
        for o in makers {
            if left == 0 {
                break;
            }
            let price = self.maker_price(book, item, !buy, o.unit_price);
            if price == 0 {
                // A sub-coin NPC purchase leaves no executable whole-coin bid.
                break;
            }
            let maker_net = net_unit_price(price, self.config.orders.tax_percent);
            match route {
                Route::Limit(p) if (buy && price > p) || (!buy && maker_net < p) => break,
                Route::Delivery(id) if o.id != id => continue,
                _ => {}
            }
            if buy && npc_left > 0 {
                // A tie goes to the resting offer. The maximum NPC prefix
                // only grows as the sorted asks become more expensive.
                let end = buy_prefix(npc + npc_left.min(left), price - 1);
                let take = end.saturating_sub(npc);
                npc += take;
                left -= take;
                npc_left -= take;
            }
            while !buy && npc_left > 0 && left > 0 {
                let next = self.value_on(book, item, npc + 1, false).0;
                // Tax rounds once per fill. Compare the next NPC unit to the
                // average net bid for the remaining fill, keeping ties on book.
                let fill = i64::from(left.min(o.remaining_qty));
                let payout = net_unit_price(price * fill, self.config.orders.tax_percent);
                if (next - q.npc_coins).saturating_mul(fill) <= payout {
                    break;
                }
                npc += 1;
                npc_left -= 1;
                q.npc_coins = next;
                left -= 1;
            }
            if left == 0 {
                break;
            }
            let mut n = left.min(o.remaining_qty);
            if !buy && let Route::Limit(limit) = route {
                // Tax rounds down once per fill. Restrict a fractional
                // net price to the prefix still paying the requested floor.
                let shortfall = price * i64::from(self.config.orders.tax_percent.min(99))
                    - (price - limit) * 100;
                if shortfall > 0 {
                    n = n.min((99 / shortfall) as u32);
                }
            }
            let gross = i64::from(n).saturating_mul(price);
            let tax = gross - net_unit_price(gross, self.config.orders.tax_percent);
            q.players.push(Fill {
                id: o.id,
                qty: n,
                price,
                tax,
            });
            q.total = q
                .total
                .saturating_add(if buy { gross } else { gross - tax });
            left -= n;
        }
        if !buy && let Route::Limit(limit) = route {
            // Sales are bounded by the seller's inventory and daily allowance.
            for _ in 0..npc_left.min(left) {
                let next = self.value_on(book, item, npc + 1, false).0;
                if next - q.npc_coins < limit {
                    break;
                }
                npc += 1;
                q.npc_coins = next;
            }
        } else {
            npc += npc_left.min(left);
        }
        if npc > 0 {
            (q.npc_coins, q.npc_qty) = self.value_on(book, item, npc, buy);
            q.total = q.total.saturating_add(q.npc_coins);
        }
        q.qty = q.npc_qty + q.players.iter().map(|f| f.qty).sum::<u32>();
        q
    }

    /// Use the same one-unit routes as the instant buttons, independent of inventory.
    pub fn unit_prices(
        &self,
        economy: Option<&Economy>,
        who: u128,
        item: &str,
        played: i64,
    ) -> Price {
        let Some(e) = economy else {
            return self.price(item);
        };
        let sell = self.route(
            e,
            &self.book,
            Request {
                who,
                item,
                qty: 1,
                buy: false,
                route: Route::Market,
            },
            self.npc_sale_limit(e, who, item, 1, played),
        );
        Price {
            buy: self.buy_quote(e, who, item, 1).total,
            sell: sell.total,
        }
    }

    /// [`Self::unit_prices`] for many items, from one pass over the book.
    pub fn unit_prices_over(
        &self,
        e: &Economy,
        best: &BestOffers,
        who: u128,
        item: &str,
        played: i64,
    ) -> Price {
        let quote = |buy, npc_limit| {
            let makers = if self.config.orders.enabled {
                best.makers(buy, item, who)
            } else {
                Vec::new()
            };
            let request = Request {
                who,
                item,
                qty: 1,
                buy,
                route: Route::Market,
            };
            self.route_over(&self.book, request, npc_limit, makers)
                .total
        };
        Price {
            buy: quote(true, 1),
            sell: quote(false, self.npc_sale_limit(e, who, item, 1, played)),
        }
    }

    pub fn buy_quote(&self, e: &Economy, who: u128, item: &str, qty: u32) -> Quote {
        self.route(
            e,
            &self.book,
            Request {
                who,
                item,
                qty,
                buy: true,
                route: Route::Market,
            },
            qty,
        )
    }

    pub fn exchange_buy(
        &mut self,
        e: &mut Economy,
        me: &Player,
        bag: &mut dyn Bag,
        item: &str,
        n: u32,
        expected: Option<&Quote>,
    ) -> Vec<Out> {
        let q = self.buy_quote(e, me.uuid, item, n);
        if let Some(old) = expected
            && (q.item != old.item || q.qty != old.qty || q.total > old.total)
        {
            return vec![Out::Error(format!(
                "Price updated from {} for {} to {} for {}. Check the new quote and click again.",
                e.money(old.total),
                old.qty,
                e.money(q.total),
                q.qty
            ))];
        }
        if q.qty == 0 || q.total <= 0 || q.total > MAX_AMOUNT {
            return vec![Out::Error("No available offer at a valid price.".into())];
        }
        if e.balance(me.uuid) < q.total {
            return vec![Out::Error(format!("You need {}.", e.money(q.total)))];
        }
        if bag.room(item) < q.qty {
            return vec![Out::Error("Make room in your inventory first.".into())];
        }
        let owner = uuid_string(me.uuid);
        let mut changes = Settlement::default();
        let mut next = e.orders.clone();
        changes.fill(&mut next, &owner, &q, true);
        let mut out = Vec::new();
        if let Err(err) = e.settle_orders(next, changes) {
            return vec![Out::Error(err)];
        }
        if q.npc_qty > 0 {
            self.moved(item, q.npc_qty, true);
        }
        let player_qty = q.qty.saturating_sub(q.npc_qty);
        if player_qty > 0 {
            self.record_order_volume(item, player_qty, e.now);
        }
        let given = bag.give(item, q.qty);
        if given < q.qty {
            e.orders.deliver(&owner, item, q.qty - given);
            e.orders_changed();
            out.push(smp_style::line_with_button(
                format!("{}× {} waiting in Orders.", q.qty - given, title_name(item)),
                "gold",
                "Claim",
                "/order claim",
                "Collect purchases",
            ));
        }
        out.push(trade_receipt("Bought", &q, e));
        out
    }

    pub(crate) fn npc_sale_limit(
        &self,
        e: &Economy,
        who: u128,
        item: &str,
        qty: u32,
        played: i64,
    ) -> u32 {
        let Some(cap) = self.config.guard.daily_items.get(item) else {
            return qty;
        };
        let guard = &self.config.guard;
        let sold = self
            .book
            .guard_daily
            .get(&uuid_string(who))
            .filter(|(day, _)| *day == e.now.div_euclid(DAY_MS))
            .and_then(|(_, m)| m.get(item))
            .copied()
            .unwrap_or_default();
        let minimum = guard.new_player_hours.saturating_mul(3600);
        if (played.max(0) as u64) < minimum {
            0
        } else {
            cap.saturating_sub(sold)
        }
    }

    pub fn sale_quote(
        &self,
        e: &Economy,
        who: u128,
        items: &Counts,
        played: i64,
        delivery: Option<u64>,
    ) -> Sale {
        let mut sale = Sale::default();
        let mut scratch = Book::default();
        for (item, qty) in items.carried() {
            if let Some(id) = delivery
                && !e
                    .orders
                    .get(id)
                    .is_some_and(|(bid, o)| bid && o.item == item)
            {
                continue;
            }
            // Scratch contains only touched factors. Earlier lines can move
            // the price of another member of the same recipe family or a
            // shared recipe-linked base ingredient.
            self.seed_scratch(&mut scratch, &item);
            let limit = self.npc_sale_limit(e, who, &item, qty, played);
            let route = delivery.map_or(Route::Market, Route::Delivery);
            let q = self.route(
                e,
                &scratch,
                Request {
                    who,
                    item: &item,
                    qty,
                    buy: false,
                    route,
                },
                limit,
            );
            if q.qty == 0 {
                continue;
            }
            if q.npc_qty > 0 && self.config.dynamic.enabled {
                self.apply_trade_on(&mut scratch, &item, q.npc_qty, false);
            }
            sale.total = sale.total.saturating_add(q.total);
            sale.lines.push(q);
        }
        sale
    }

    pub(crate) fn exchange_sell(
        &mut self,
        e: &mut Economy,
        me: &Player,
        bag: &mut dyn Bag,
        sale: Sale,
        expected: Option<&Sale>,
    ) -> Vec<Out> {
        if let Some(old) = expected
            && !sale.honors(old)
        {
            return vec![Out::Error(format!(
                "Sale quote changed from {} to {}. Nothing sold. Check /sell again.",
                e.money(old.total),
                e.money(sale.total)
            ))];
        }
        if sale.total <= 0 || sale.total > MAX_AMOUNT {
            return vec![Out::Error(
                "Nothing can sell at this price or limit.".into(),
            )];
        }
        let mut changes = Settlement::default();
        let mut next = e.orders.clone();
        let mut out = Vec::new();
        let mut removed = Vec::new();
        let result = (|| {
            for q in &sale.lines {
                let n = bag.take(&q.item, q.qty);
                removed.push((&q.item, n));
                if n != q.qty {
                    return Err("Inventory changed. Nothing sold.".to_string());
                }
                changes.fill(&mut next, &uuid_string(me.uuid), q, false);
            }
            e.settle_orders(next, changes)
        })();
        if let Err(err) = result {
            for (item, n) in removed {
                e.return_items(me.uuid, bag, item, n);
            }
            return vec![Out::Error(err)];
        }
        for q in sale.lines {
            if q.npc_qty > 0 {
                self.record_sale(e, me, &q.item, q.npc_qty, q.npc_coins, e.now);
            }
            let player_qty = q.qty.saturating_sub(q.npc_qty);
            if player_qty > 0 {
                self.record_order_volume(&q.item, player_qty, e.now);
            }
            out.push(trade_receipt("Sold", &q, e));
        }
        out
    }

    pub fn place(
        &mut self,
        e: &mut Economy,
        me: &Player,
        bag: &mut dyn Bag,
        order: NewOrder,
        command: &str,
        played: i64,
    ) -> Result<Vec<Out>, String> {
        self.submit_order(e, me, bag, order, Submission::Command(command), played)
    }

    /// The rendered terms and settlement share eligibility, caps and rounding.
    pub(crate) fn order_preview(
        &self,
        e: &Economy,
        who: u128,
        bag: &mut dyn Bag,
        order: &NewOrder,
        original: Option<&SellOffer>,
        played: i64,
    ) -> Result<(i64, Quote), String> {
        let NewOrder {
            buy,
            ref item,
            qty,
            price,
        } = *order;
        let config = &self.config.orders;
        if !self.config.enabled || !config.enabled {
            return Err("Orders are closed.".into());
        }
        if !valid_id(item) || !self.config.items.contains_key(item) || !bag.stackable(item) {
            return Err("Choose a plain stackable market item. Use /ah for unique items.".into());
        }
        let base = self.base(item);
        if base.buy <= 0 && base.sell <= 0 {
            return Err("That item has no market price.".into());
        }
        let value = order.value()?;
        let owner = uuid_string(who);
        let mut available = 0;
        if let Some(old) = original {
            if old.owner != owner
                || old.item != *item
                || old.expires_ms <= e.now
                || e.orders.get(old.id) != Some((buy, old))
            {
                return Err("Order changed or expired. Review it again.".into());
            }
            if qty == old.remaining_qty && price == old.unit_price {
                return Err("Change the quantity or unit price first.".into());
            }
            if buy {
                if e.orders.bids[&old.id].escrow_coins != old.held_value() {
                    return Err("Order escrow changed.".into());
                }
            } else {
                available = old.remaining_qty;
            }
        } else if buy && e.balance(who) < value {
            return Err(format!("You need {}.", e.money(value)));
        }
        if !buy && bag.count(item) < qty.saturating_sub(available) {
            return Err("Not enough plain, unquarantined items.".into());
        }
        let q = self.route(
            e,
            &self.book,
            Request {
                who,
                item,
                qty,
                buy,
                route: Route::Limit(price),
            },
            if buy {
                qty
            } else {
                self.npc_sale_limit(e, who, item, qty, played)
            },
        );
        let remaining = qty - q.qty;
        if q.total > MAX_AMOUNT {
            return Err("Fill too large. Place a smaller order.".into());
        }
        if buy && let Some(old) = original {
            let needed = old.replacement_delta(order, &q);
            if e.balance(who) < needed {
                return Err(format!("You need {}.", e.money(needed)));
            }
        }
        // A self order, or a maker protected by today's NPC curve, may
        // still be on the book after routing. Don't leave a net cross
        // that becomes executable by a third party when the curve moves.
        if remaining > 0 {
            let filled: BTreeMap<_, _> = q.players.iter().map(|fill| (fill.id, fill.qty)).collect();
            if e.orders.entries(e.now).any(|(bid, maker)| {
                if bid == buy || maker.item != *item {
                    return false;
                }
                let (bid_price, ask_price) = if buy {
                    (price, maker.unit_price)
                } else {
                    (maker.unit_price, price)
                };
                // Another player's order counts at the price it trades at,
                // which the NPC curve may hold away from its limit. Your own
                // counts at its limit: that cross would cost you once prices move.
                let (bid_price, ask_price) = if maker.owner == owner {
                    (bid_price, ask_price)
                } else {
                    (
                        self.maker_price(&self.book, item, true, bid_price),
                        self.maker_price(&self.book, item, false, ask_price),
                    )
                };
                bid_price > 0
                    && ask_price > 0
                    && net_unit_price(bid_price, config.tax_percent) > ask_price
                    && filled.get(&maker.id) != Some(&maker.remaining_qty)
            }) {
                return Err(
                    "The remainder would cross a resting order. Adjust the price or quantity."
                        .into(),
                );
            }
        }
        if remaining > 0
            && e.orders
                .entries(e.now)
                .filter(|(_, o)| o.owner == owner && original.is_none_or(|old| old.id != o.id))
                .count()
                >= config.max_orders_per_player
        {
            return Err("Order limit reached. Cancel an order first.".into());
        }
        Ok((value, q))
    }

    /// A menu confirmation authorizes the displayed limit, including any immediate fills.
    pub(crate) fn submit_order(
        &mut self,
        e: &mut Economy,
        me: &Player,
        bag: &mut dyn Bag,
        order: NewOrder,
        submission: Submission<'_>,
        played: i64,
    ) -> Result<Vec<Out>, String> {
        let pending = self.pending_orders.remove(&me.uuid);
        let original = match submission {
            Submission::Command(_) => None,
            Submission::Menu { original, .. } => original,
        };
        let (value, q) = self.order_preview(e, me.uuid, bag, &order, original, played)?;
        if let Submission::Menu { quoted, .. } = submission
            && quoted != &q
        {
            return Err("Price changed. Review the new quote.".into());
        }
        let NewOrder {
            buy,
            ref item,
            qty,
            price,
        } = order;
        let config = &self.config.orders;
        let owner = uuid_string(me.uuid);
        let remaining = qty - q.qty;
        // A quote that changed since it was shown needs a new confirmation,
        // also when nothing would fill now and the order would only rest.
        if let Submission::Command(command) = submission
            && (q.qty > 0
                || value >= 10_000
                || pending
                    .as_ref()
                    .is_some_and(|p| p.changed(&order, command, &q)))
            && !pending.is_some_and(|p| p.matches(&order, command, &q, e.now))
        {
            let confirmation = Confirmation {
                order,
                command: command.to_owned(),
                quote: q,
                created_ms: e.now,
            };
            let preview = confirmation.preview(e, value);
            self.pending_orders.insert(me.uuid, confirmation);
            return Ok(preview);
        }
        let mut changes = Settlement::default();
        let mut next = e.orders.clone();
        // Release only into the staged settlement. All replacement orders
        // join the tail at their new price, even for quantity-only edits.
        let mut to_take = if buy { 0 } else { qty };
        if let Some(old) = original {
            if buy {
                next.release(old.id, &mut changes);
            } else {
                next.asks.remove(&old.id);
                to_take = qty.saturating_sub(old.remaining_qty);
                next.deliver(&owner, item, old.remaining_qty.saturating_sub(qty));
            }
            changes.events.push(serde_json::json!({
                "kind":"order_cancel", "id":old.id, "to":owner,
                "amount":if buy {old.held_value()} else {0}
            }));
        }
        changes.fill(&mut next, &owner, &q, buy);
        let mut out = Vec::new();
        if let Some(old) = original {
            let (line, color) = old.replacement_terms(e, &order, &q);
            out.push(Out::Styled(line, color));
        }
        if buy {
            next.deliver(&owner, item, q.qty);
        }
        if remaining > 0 {
            let id = next.last_id.checked_add(1).ok_or("Order IDs exhausted.")?;
            next.last_id = id;
            let expires_ms = e.now.saturating_add(
                i64::try_from(config.expire_hours.saturating_mul(3_600_000)).unwrap_or(i64::MAX),
            );
            let order = SellOffer {
                id,
                owner: owner.clone(),
                owner_name: me.name.clone(),
                item: item.clone(),
                total_qty: qty,
                remaining_qty: remaining,
                unit_price: price,
                created_ms: e.now,
                expires_ms,
            };
            let escrow_coins = if buy { price * i64::from(remaining) } else { 0 };
            changes.events.push(serde_json::json!({"kind":"order_open","id":id,"from":owner,"item":item,"qty":remaining,"price":price,"amount":escrow_coins}));
            if buy {
                changes.credit(&owner, -escrow_coins);
                next.bids.insert(
                    id,
                    BuyOrder {
                        order,
                        escrow_coins,
                    },
                );
            } else {
                next.asks.insert(id, order);
            }
            let side = if buy { "Buy Order" } else { "Sell Offer" };
            out.push(smp_style::rich(vec![
                smp_style::Span::new(format!("{side} #{id} · "), "green"),
                smp_style::trade_item(remaining, item),
                smp_style::Span::new(format!(" at {} each", e.money(price)), "gold"),
            ]));
            if buy {
                out.push(smp_style::kv("Held", e.money(escrow_coins), "red", None));
            }
        }
        if q.qty > 0 {
            let mut receipt = trade_receipt("Filled", &q, e);
            if buy && let Out::Rich(spans) = &mut receipt {
                spans.push(smp_style::Span::new(" ", "white"));
                spans.push(smp_style::button(
                    "Claim",
                    "/order claim",
                    "Collect purchases",
                ));
            }
            out.push(receipt);
        }
        let taken = if to_take == 0 {
            0
        } else {
            bag.take(item, to_take)
        };
        if taken != to_take {
            e.return_items(me.uuid, bag, item, taken);
            return Err("Inventory changed. Review the offer again.".into());
        }
        if let Err(err) = e.settle_orders(next, changes) {
            e.return_items(me.uuid, bag, item, taken);
            return Err(err);
        }
        if q.npc_qty > 0 {
            if buy {
                self.moved(item, q.npc_qty, true);
            } else {
                self.record_sale(e, me, item, q.npc_qty, q.npc_coins, e.now);
            }
        }
        let player_qty = q.qty.saturating_sub(q.npc_qty);
        if player_qty > 0 {
            self.record_order_volume(item, player_qty, e.now);
        }
        Ok(out)
    }

    /// Best competitive Sell Offer unit price for `item`: 1c below the lowest other
    /// player's ask and/or 1c below the live NPC buy price (whichever is lower).
    /// Returns `None` when there is no positive buyer price to undercut.
    pub fn quick_offer_price(&self, e: &Economy, who: u128, item: &str) -> Option<i64> {
        let owner = uuid_string(who);
        let other_ask = e
            .orders
            .entries(e.now)
            .filter(|(bid, o)| !*bid && o.item == item && o.owner != owner)
            .map(|(_, o)| o.unit_price)
            .min()
            .map(|p| (p - 1).max(1));
        let npc_buy = (self.base(item).buy > 0)
            .then(|| self.value(item, 1, true).0)
            .and_then(|p| (p > 1).then_some(p - 1));
        match (other_ask, npc_buy) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Computes exact real profit and time-to-sell for quick-listing `qty` units of `item`.
    /// Returns `None` unless listing strictly beats instant-selling and leaves a resting offer.
    pub fn quick_offer_quote(
        &self,
        e: &Economy,
        who: u128,
        item: &str,
        qty: u32,
        played: i64,
        instant_override: Option<i64>,
    ) -> Option<QuickOfferQuote> {
        if qty == 0
            || !self.config.enabled
            || !self.config.orders.enabled
            || !valid_id(item)
            || !self.config.items.contains_key(item)
        {
            return None;
        }
        let base = self.base(item);
        if base.buy <= 0 && base.sell <= 0 {
            return None;
        }
        let unit_price = self.quick_offer_price(e, who, item)?;
        if unit_price <= 0 || unit_price.checked_mul(i64::from(qty))? > MAX_AMOUNT {
            return None;
        }
        let npc_limit = self.npc_sale_limit(e, who, item, qty, played);
        let instant_total = instant_override.unwrap_or_else(|| {
            self.route(
                e,
                &self.book,
                Request {
                    who,
                    item,
                    qty,
                    buy: false,
                    route: Route::Market,
                },
                npc_limit,
            )
            .total
        });
        let quoted = self.route(
            e,
            &self.book,
            Request {
                who,
                item,
                qty,
                buy: false,
                route: Route::Limit(unit_price),
            },
            npc_limit,
        );
        if quoted.total > MAX_AMOUNT {
            return None;
        }
        let remaining = qty.saturating_sub(quoted.qty);
        if remaining == 0 {
            return None;
        }
        // Tax rounds once per fill: the least the rest can pay is as one fill.
        let resting = net_unit_price(
            unit_price.saturating_mul(i64::from(remaining)),
            self.config.orders.tax_percent,
        );
        let offer_total = quoted.total.saturating_add(resting);
        let gain = offer_total.saturating_sub(instant_total);
        if gain <= 0 {
            return None;
        }
        let gain_percent = if instant_total > 0 {
            gain.saturating_mul(100) / instant_total
        } else {
            0
        };
        let bought_24h = self.bought_24h(item, e.now);
        let queue_ahead = e.orders.queue_ahead_asks(item, unit_price, e.now);
        let est_time = SellTime::estimate(remaining, queue_ahead, bought_24h);
        Some(QuickOfferQuote {
            item: item.to_owned(),
            qty,
            unit_price,
            instant_total,
            offer_total,
            gain,
            gain_percent,
            remaining,
            bought_24h,
            queue_ahead,
            est_time,
            quoted,
        })
    }
}

pub(crate) struct Confirmation {
    order: NewOrder,
    command: String,
    quote: Quote,
    created_ms: i64,
}

impl Confirmation {
    fn matches(&self, order: &NewOrder, command: &str, quote: &Quote, now: i64) -> bool {
        // As in the menus, only the fill that was shown is authorized.
        &self.order == order
            && self.command == command
            && &self.quote == quote
            && (0..=15_000).contains(&now.saturating_sub(self.created_ms))
    }

    fn changed(&self, order: &NewOrder, command: &str, quote: &Quote) -> bool {
        // The same command can mean another order by now: `hand` is what is held.
        self.command == command && (&self.order != order || &self.quote != quote)
    }

    fn preview(&self, e: &Economy, value: i64) -> Vec<Out> {
        let o = &self.order;
        let quote = &self.quote;
        let side = if o.buy { "Buy" } else { "Sell" };
        let limit = e.money(o.price);
        let mut out = vec![Out::Styled(
            format!(
                "{side} {} {} · limit {limit} each · order value {}",
                o.qty,
                item_name(&o.item),
                e.money(value)
            ),
            "gold",
        )];
        if quote.qty > 0 {
            out.push(Out::Styled(
                format!("Fill now · {} for {}", quote.qty, e.money(quote.total)),
                quote.amount_color(),
            ));
            if quote.qty < o.qty {
                out.push(smp_style::info(format!(
                    "List {} at {limit} each.",
                    o.qty - quote.qty
                )));
            }
        } else {
            let held = if o.buy {
                e.money(value)
            } else {
                format!("{} {}", o.qty, item_name(&o.item))
            };
            out.push(Out::Styled(
                format!("Hold · {held}"),
                if o.buy { "red" } else { "white" },
            ));
        }
        out.push(smp_style::line_with_button(
            format!("Repeat /{} within 15s to confirm.", self.command),
            smp_style::GRAY,
            "Confirm",
            format!("/{}", self.command),
            "Click to confirm",
        ));
        out
    }
}

impl NewOrder {
    pub fn value(&self) -> Result<i64, String> {
        let value = self
            .price
            .checked_mul(i64::from(self.qty))
            .ok_or("Order too large.")?;
        if self.qty == 0 || self.price <= 0 || value > MAX_AMOUNT {
            return Err("Invalid order quantity or price.".into());
        }
        Ok(value)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewOrder {
    pub buy: bool,
    pub item: String,
    pub qty: u32,
    pub price: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{smp_market::Price, smp_perm::Grants};
    use std::{fs, path::PathBuf};

    const ITEM: &str = "minecraft:diamond";
    const STONE: &str = "minecraft:cobblestone";

    struct Inventory {
        count: u32,
        space: u32,
        writable: u32,
        take_limit: u32,
    }
    impl Inventory {
        fn new(n: u32) -> Self {
            Self {
                count: n,
                space: 2304,
                writable: 2304,
                take_limit: u32::MAX,
            }
        }
    }
    impl Bag for Inventory {
        fn stackable(&self, item: &str) -> bool {
            matches!(item, ITEM | STONE)
        }
        fn held(&self) -> Option<(String, u32, bool)> {
            None
        }
        fn carried(&self) -> Vec<(String, u32)> {
            vec![(ITEM.into(), self.count)]
        }
        fn count(&mut self, _: &str) -> u32 {
            self.count
        }
        fn room(&mut self, _: &str) -> u32 {
            self.space
        }
        fn give(&mut self, _: &str, n: u32) -> u32 {
            assert!(n <= self.space);
            let given = n.min(self.writable);
            self.count += given;
            self.space -= given;
            given
        }
        fn take(&mut self, _: &str, n: u32) -> u32 {
            let removed = n.min(self.count).min(self.take_limit);
            self.count -= removed;
            removed
        }
    }

    fn player(uuid: u128) -> Player {
        Player {
            uuid,
            name: format!("P{uuid}"),
            may: Grants::NONE,
        }
    }
    fn setup(test: &str) -> (Market, Economy, PathBuf) {
        let path = std::env::temp_dir().join(format!("smp-orders-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        let mut e = Economy::open(
            &path,
            crate::smp_economy::Config {
                starting_balance: 100_000,
                ..Default::default()
            },
        )
        .unwrap();
        for who in 1..=4 {
            e.seen(who, &player(who).name);
        }
        let mut m = Market::new(Default::default(), &[]);
        m.config.orders.enabled = true;
        m.config
            .items
            .insert(STONE.into(), Price { buy: 200, sell: 0 });
        (m, e, path)
    }
    fn order(buy: bool, item: &str, qty: u32, price: i64) -> NewOrder {
        NewOrder {
            buy,
            item: item.into(),
            qty,
            price,
        }
    }
    fn submit(
        m: &mut Market,
        e: &mut Economy,
        who: u128,
        bag: &mut Inventory,
        order: NewOrder,
    ) -> Result<Vec<Out>, String> {
        let out = m.place(e, &player(who), bag, order.clone(), "order", i64::MAX)?;
        if m.pending_orders.contains_key(&who) {
            return m.place(e, &player(who), bag, order, "order", i64::MAX);
        }
        Ok(out)
    }

    fn post(m: &mut Market, e: &mut Economy, who: u128, buy: bool, n: u32, price: i64) {
        let mut bag = Inventory::new(n);
        submit(m, e, who, &mut bag, order(buy, ITEM, n, price)).unwrap();
        assert_eq!(bag.count, if buy { n } else { 0 });
    }

    fn replace<'a>(old: &'a SellOffer, quoted: &'a Quote) -> Submission<'a> {
        Submission::Menu {
            original: Some(old),
            quoted,
        }
    }

    #[test]
    fn one_read_of_the_book_prices_each_viewer_without_their_own_orders() {
        let (mut m, mut e, path) = setup("best-offers");
        m.config.dynamic.enabled = false;
        m.config.items.insert(
            ITEM.into(),
            Price {
                buy: 1_000,
                sell: 0,
            },
        );
        post(&mut m, &mut e, 2, false, 1, 180);
        post(&mut m, &mut e, 2, false, 1, 181);
        post(&mut m, &mut e, 3, false, 1, 190);
        post(&mut m, &mut e, 1, true, 1, 100);
        post(&mut m, &mut e, 4, true, 1, 90);
        let best = e.orders.best_offers(e.now);
        // Buy from the cheapest other seller, sell to the best other bid, less 3% tax.
        for (who, buy, sell) in [(1, 180, 88), (2, 190, 97), (3, 180, 97), (4, 180, 97)] {
            let price = m.unit_prices_over(&e, &best, who, ITEM, 0);
            assert_eq!((price.buy, price.sell), (buy, sell), "viewer {who}");
        }
        fs::remove_dir_all(path).ok();
    }

    #[test]
    fn a_steady_offer_under_the_market_price_is_no_price_change() {
        let (mut m, mut e, path) = setup("steady-offer");
        m.config.items.insert(
            ITEM.into(),
            Price {
                buy: 1_000,
                sell: 0,
            },
        );
        post(&mut m, &mut e, 2, false, 1, 50);
        let now = e.now;
        for minute in 0..4 {
            m.tick_with_orders(now + minute * 60_000, Some(&e));
        }
        assert_eq!(m.change(ITEM, now + 3 * 60_000, 60), Some(0.0));
        fs::remove_dir_all(path).ok();
    }

    #[test]
    fn edit_bid_reuses_remaining_escrow_and_charges_only_fills_and_rest() {
        let (mut m, mut e, _) = setup("edit-bid");
        m.config.orders.max_orders_per_player = 1;
        post(&mut m, &mut e, 1, true, 6, 170);
        post(&mut m, &mut e, 2, false, 1, 165);
        post(&mut m, &mut e, 3, false, 3, 180);
        let old = e.orders.bids[&1].order.clone();
        assert_eq!(old.remaining_qty, 5);
        let mut bag = Inventory::new(0);
        let bid = order(true, ITEM, 5, 220);
        let (_, quote) = m
            .order_preview(&e, 1, &mut bag, &bid, Some(&old), 0)
            .unwrap();
        assert_eq!((quote.qty, quote.total), (3, 540));
        assert_eq!(
            old.replacement_terms(&e, &bid, &quote).0,
            "Extra cost · 130 coins"
        );
        // 850 held, 540 filled, 440 held after replacement. Only 130 more needed.
        e.transfer("pay", 1, 4, 98_851).unwrap();
        let before = e.orders.clone();
        assert!(
            m.submit_order(
                &mut e,
                &player(1),
                &mut bag,
                bid.clone(),
                replace(&old, &quote),
                0
            )
            .is_err()
        );
        assert_eq!(e.orders, before);
        e.transfer("pay", 4, 1, 1).unwrap();
        m.submit_order(
            &mut e,
            &player(1),
            &mut bag,
            bid.clone(),
            replace(&old, &quote),
            0,
        )
        .unwrap();
        assert_eq!(e.balance(1), 0);
        assert_eq!(e.orders.waiting(1), 4);
        assert_eq!(e.orders.bids[&3].escrow_coins, 440);
        assert_eq!(e.orders.bids.len(), 1);
        assert!(
            m.submit_order(&mut e, &player(1), &mut bag, bid, replace(&old, &quote), 0)
                .is_err()
        );
        assert_eq!(e.orders.waiting(1), 4);
    }

    #[test]
    fn edit_offer_returns_surplus_to_mail_and_only_takes_extra_inventory() {
        let (mut m, mut e, _) = setup("edit-ask");
        post(&mut m, &mut e, 1, false, 10, 230);
        post(&mut m, &mut e, 2, true, 2, 200);
        let old = e.orders.asks[&1].clone();
        let mut bag = Inventory::new(0);
        bag.space = 0;
        let ask = order(false, ITEM, 6, 190);
        let (_, quote) = m
            .order_preview(&e, 1, &mut bag, &ask, Some(&old), 0)
            .unwrap();
        m.submit_order(&mut e, &player(1), &mut bag, ask, replace(&old, &quote), 0)
            .unwrap();
        assert_eq!(e.balance(1), 100_388);
        assert_eq!(e.orders.waiting(1), 4);
        assert_eq!(e.orders.waiting(2), 2);
        let old = e.orders.asks[&3].clone();
        assert_eq!(old.remaining_qty, 4);
        let ask = order(false, ITEM, 7, 190);
        let mut bag = Inventory::new(3);
        let (_, quote) = m
            .order_preview(&e, 1, &mut bag, &ask, Some(&old), 0)
            .unwrap();
        let before = e.orders.clone();
        bag.take_limit = 2;
        assert!(
            m.submit_order(
                &mut e,
                &player(1),
                &mut bag,
                ask.clone(),
                replace(&old, &quote),
                0
            )
            .is_err()
        );
        assert_eq!(bag.count, 3);
        assert_eq!(e.orders, before);
        bag.take_limit = 3;
        m.submit_order(&mut e, &player(1), &mut bag, ask, replace(&old, &quote), 0)
            .unwrap();
        assert_eq!(bag.count, 0);
        assert_eq!(e.orders.asks[&4].remaining_qty, 7);
        assert_eq!(e.orders.waiting(1), 4);
    }

    #[test]
    fn failed_edit_keeps_old_offer_and_returns_only_taken_items_that_fit() {
        let (mut m, mut e, _) = setup("edit-rollback");
        post(&mut m, &mut e, 1, false, 5, 230);
        post(&mut m, &mut e, 2, true, 2, 200);
        let old = e.orders.asks[&1].clone();
        let mut bag = Inventory::new(4);
        bag.space = 1;
        let ask = order(false, ITEM, 9, 190);
        let (_, quote) = m
            .order_preview(&e, 1, &mut bag, &ask, Some(&old), 0)
            .unwrap();
        e.remove_account_for_test(1);
        let error = m
            .submit_order(&mut e, &player(1), &mut bag, ask, replace(&old, &quote), 0)
            .unwrap_err();
        assert_eq!(error, "Unknown account.");
        assert_eq!(bag.count, 1);
        assert_eq!(e.orders.waiting(1), 3);
        assert_eq!(e.orders.waiting(2), 0);
        assert_eq!(e.orders.asks[&1], old);
        assert_eq!(e.orders.bids[&2].escrow_coins, 400);
    }

    #[test]
    fn editing_an_offer_obeys_playtime_and_remaining_daily_allowance() {
        let (mut m, mut e, _) = setup("edit-guard");
        post(&mut m, &mut e, 1, false, 10, 230);
        m.config.guard.daily_items.insert(ITEM.into(), 2);
        m.config.guard.new_player_hours = 1;
        let old = e.orders.asks[&1].clone();
        let mut bag = Inventory::new(0);
        let ask = order(false, ITEM, 10, 100);
        let (_, locked) = m
            .order_preview(&e, 1, &mut bag, &ask, Some(&old), 3599)
            .unwrap();
        assert_eq!(locked.npc_qty, 0);
        let (_, quote) = m
            .order_preview(&e, 1, &mut bag, &ask, Some(&old), 3600)
            .unwrap();
        assert_eq!(quote.npc_qty, 2);
        m.submit_order(
            &mut e,
            &player(1),
            &mut bag,
            ask,
            replace(&old, &quote),
            3600,
        )
        .unwrap();
        let next = &e.orders.asks[&2];
        assert_eq!(next.remaining_qty, 8);
        let ask = order(false, ITEM, 8, 99);
        let (_, capped) = m
            .order_preview(&e, 1, &mut bag, &ask, Some(next), 3600)
            .unwrap();
        assert_eq!(capped.npc_qty, 0);
    }

    #[test]
    fn edited_bid_loses_priority_and_refunds_the_difference() {
        let (mut m, mut e, _) = setup("edit-fifo");
        post(&mut m, &mut e, 1, true, 5, 200);
        post(&mut m, &mut e, 2, true, 5, 200);
        let old = e.orders.bids[&1].order.clone();
        let bid = order(true, ITEM, 4, 200);
        let mut bag = Inventory::new(0);
        let (_, quote) = m
            .order_preview(&e, 1, &mut bag, &bid, Some(&old), 0)
            .unwrap();
        m.submit_order(&mut e, &player(1), &mut bag, bid, replace(&old, &quote), 0)
            .unwrap();
        assert_eq!(e.balance(1), 99_200);
        post(&mut m, &mut e, 3, false, 1, 190);
        assert_eq!(e.orders.waiting(2), 1);
        assert_eq!(e.orders.waiting(1), 0);
    }

    #[test]
    fn edits_reject_changed_quotes_partial_fills_expiry_and_lowered_limits() {
        let (mut m, mut e, _) = setup("edit-stale");
        post(&mut m, &mut e, 1, false, 4, 220);
        let old = e.orders.asks[&1].clone();
        let mut bag = Inventory::new(0);
        let ask = order(false, ITEM, 3, 180);
        let (_, quote) = m
            .order_preview(&e, 1, &mut bag, &ask, Some(&old), 0)
            .unwrap();
        assert!(
            m.order_preview(&e, 2, &mut bag, &ask, Some(&old), 0)
                .is_err()
        );
        m.config.orders.max_orders_per_player = 0;
        assert!(
            m.order_preview(&e, 1, &mut bag, &ask, Some(&old), 0)
                .is_err()
        );
        m.config.orders.max_orders_per_player = 12;
        post(&mut m, &mut e, 2, true, 1, 200);
        let before = e.orders.clone();
        assert!(
            m.submit_order(
                &mut e,
                &player(1),
                &mut bag,
                ask.clone(),
                replace(&old, &quote),
                0
            )
            .is_err()
        );
        assert_eq!(e.orders, before);
        e.cancel_order(2, 2).unwrap();
        post(&mut m, &mut e, 2, true, 1, 220);
        let before = e.orders.clone();
        assert!(
            m.submit_order(
                &mut e,
                &player(1),
                &mut bag,
                ask.clone(),
                replace(&old, &quote),
                0
            )
            .is_err()
        );
        assert_eq!(e.orders, before);
        let current = e.orders.asks[&1].clone();
        e.now = current.expires_ms;
        assert!(
            m.order_preview(&e, 1, &mut bag, &ask, Some(&current), 0)
                .is_err()
        );
    }

    #[test]
    fn depth_merges_equal_prices_before_limiting_and_excludes_expired_and_own_orders() {
        let (mut m, mut e, _) = setup("depth");
        for _ in 0..7 {
            submit(
                &mut m,
                &mut e,
                1,
                &mut Inventory::new(50),
                order(false, STONE, 50, 1),
            )
            .unwrap();
        }
        submit(
            &mut m,
            &mut e,
            2,
            &mut Inventory::new(64),
            order(false, STONE, 64, 2),
        )
        .unwrap();
        assert_eq!(
            e.orders.tiers(&m, STONE, false, 4, 0, 2),
            [(1, 350, 7), (2, 64, 1)]
        );
        assert_eq!(e.orders.tiers(&m, STONE, false, 1, 0, 1), [(2, 64, 1)]);
        assert!(
            e.orders
                .tiers(&m, STONE, false, 4, 72 * 3_600_000, 5)
                .is_empty()
        );
        for (qty, price) in [(10, 160), (20, 180), (5, 180), (1, 155)] {
            post(&mut m, &mut e, 3, true, qty, price);
        }
        assert_eq!(
            e.orders.tiers(&m, ITEM, true, 4, 0, 2),
            [(180, 25, 2), (160, 10, 1)]
        );
    }

    #[test]
    fn bazaar_presets_confirm_once_and_escrow_exactly_the_displayed_quantity_and_value() {
        use crate::smp_market_menu::{Click, Draft, Menus, Origin, Page};
        let (mut m, mut e, _) = setup("bazaar");
        let mut bag = Inventory::new(70);
        let mut menus = Menus::default();
        let shop = Default::default();
        for (slot, buy, top, expected) in [(29, true, 179, 180), (33, false, 201, 200)] {
            menus
                .views
                .insert(1, (Some(1), Page::Item(ITEM.into(), Origin::Search, 0)));
            let Click::Create(_, side) = menus.click(&shop, &m, 1, slot, &Default::default())
            else {
                panic!("missing create button")
            };
            assert_eq!(side, buy);
            let qty = Draft::new(side).quantities(bag.count)[1].1.clone();
            assert!(qty.order(ITEM).is_none());
            let order = qty.prices(top, 241)[1].1.order(ITEM).unwrap();
            assert_eq!((order.qty, order.price), (64, expected));
            let (_, quoted) = m.order_preview(&e, 1, &mut bag, &order, None, 0).unwrap();
            m.submit_order(
                &mut e,
                &player(1),
                &mut bag,
                order,
                Submission::Menu {
                    original: None,
                    quoted: &quoted,
                },
                0,
            )
            .unwrap();
        }
        assert_eq!(bag.count, 6);
        assert_eq!(e.balance(1), 88_480);
        assert_eq!(e.orders.bids[&1].escrow_coins, 11_520);
        assert_eq!(e.orders.asks[&2].remaining_qty, 64);
        assert_eq!(e.orders.asks[&2].unit_price, 200);
        assert!(m.pending_orders.is_empty());
    }

    #[test]
    fn persisted_gold_offer_cannot_be_cleared_in_stacks_and_flipped_to_the_npc() {
        use crate::smp_market_prices::{MINUTE_MS, Span};
        let (mut m, mut e, _) = setup("gold-protection");
        let gold = "minecraft:gold_ingot";
        m.config
            .items
            .insert(gold.into(), Price { buy: 13, sell: 13 });
        m.config.dynamic.depth.insert(gold.into(), 140.0);
        e.now = 59 * MINUTE_MS;
        e.orders = Orders::load(Some(&serde_json::json!({
            "last_id": 1, "asks": {"1": {
                "id": 1, "owner": uuid_string(1), "item": gold, "unit_price": 10,
                "remaining_qty": 128, "total_qty": 572, "expires_ms": 100 * MINUTE_MS
            }}
        })))
        .unwrap();
        assert_eq!(m.value(gold, 128, false), (1325, 128));
        let before = e.orders.clone();
        m.tick_with_orders(e.now, Some(&e));
        m.tick_with_orders(e.now + MINUTE_MS, Some(&e));
        let expected = Price { buy: 11, sell: 10 };
        for span in [Span::Minute, Span::Hour] {
            assert_eq!(
                m.book.chart_history(gold, span).next().unwrap().1,
                Some(expected)
            );
        }
        assert_eq!(m.unit_prices(Some(&e), 2, gold, 0), expected);
        assert_eq!(e.orders, before);
        let mut bag = Counts::default();
        for left in [64, 0] {
            m.buy(&mut e, &player(2), &mut bag, &[gold, "64"]);
            assert_eq!(bag.count(gold), 128 - left);
            assert_eq!(e.orders.asks.get(&1).map_or(0, |o| o.remaining_qty), left);
        }
        assert_eq!(e.balance(2), 100_000 - 1408);
        assert_eq!(e.balance(1), 100_000 + 1366);
        m.sell_guarded(
            &mut e,
            &player(2),
            &mut bag,
            &[gold, "128"],
            60 * MINUTE_MS,
            i64::MAX,
        );
        assert_eq!(bag.count(gold), 0);
        assert_eq!(e.balance(2), 100_000 - 83);
    }

    #[test]
    fn drifting_bid_refunds_only_the_filled_escrow_and_cannot_fund_a_cheaper_repurchase() {
        let (mut m, mut e, _) = setup("bid-protection");
        post(&mut m, &mut e, 1, true, 6, 220);
        m.config.dynamic.buy_min_factor = 0.6;
        m.book.items.entry(ITEM.into()).or_default().factor = 0.75;
        let mut bag = Inventory::new(6);
        assert_eq!(
            m.unit_prices(Some(&e), 2, ITEM, 0),
            Price {
                buy: 181,
                sell: 175
            }
        );
        assert_eq!(m.unit_prices(Some(&e), 1, ITEM, 0).sell, 119);
        m.sell(&mut e, &player(2), &mut bag, &[ITEM, "2"]);
        assert_eq!(e.balance(1), 100_000 - 4 * 220 - 360);
        assert_eq!(e.balance(2), 100_350);
        assert_eq!(e.orders.bids[&1].escrow_coins, 880);
        e.orders = Orders::load(Some(&serde_json::to_value(&e.orders).unwrap())).unwrap();
        m.sell(&mut e, &player(2), &mut bag, &[ITEM]);
        assert_eq!(e.orders.waiting(1), 6);
        assert_eq!(e.balance(1), 100_000 - 1080);
        assert_eq!(e.flows().burned["order_tax"], 31);
        assert_eq!(m.book.factor(ITEM), 0.75);
        m.buy(&mut e, &player(2), &mut bag, &[ITEM, "6"]);
        assert_eq!(bag.count, 6);
        assert!(e.balance(2) < 100_000);
    }

    #[test]
    fn worth_and_market_share_one_net_price_and_depth_per_side() {
        let (mut m, mut e, _) = setup("price-lines");
        let npc = vec![
            ("Buy: 241 coins each".into(), "red"),
            ("Sell: 159 coins each".into(), "green"),
        ];
        assert_eq!(m.price_lines(Some(&e), ITEM, 4, e.now), npc);
        post(&mut m, &mut e, 1, false, 6, 195);
        post(&mut m, &mut e, 2, false, 4, 195);
        post(&mut m, &mut e, 3, true, 10, 185);
        let prices = m.price_lines(Some(&e), ITEM, 4, e.now);
        assert_eq!(
            prices,
            [
                ("Buy: 195 coins each (10 available, then 241)".into(), "red"),
                ("Sell: 180 coins each (10 wanted, then 159)".into(), "green"),
            ]
        );
        let out = m
            .command(
                &mut e,
                &player(4),
                true,
                &mut Inventory::new(0),
                "worth diamond",
            )
            .unwrap();
        assert_eq!(out.len(), 4);
        assert_eq!(out[0], smp_style::subject("Diamond"));
        for (i, (text, color)) in prices.into_iter().enumerate() {
            let plain = out[i + 1].plain();
            let (label, rest) = text.split_once(": ").unwrap();
            assert!(
                plain.contains(label) && plain.contains(rest),
                "{plain} vs {text}"
            );
            assert!(
                matches!(&out[i + 1], Out::Rich(spans) if spans.iter().any(|s| s.color == color))
            );
        }
        assert!(out[3].plain().contains("1h") && out[3].plain().contains("traded"));
        assert_eq!(m.price_lines(Some(&e), ITEM, 3, e.now)[1], npc[1]);
        assert_eq!(m.price_lines(Some(&e), ITEM, 4, 72 * 3_600_000), npc);
    }

    #[test]
    fn confirmation_expires_is_single_use_and_binds_the_resolved_hand_item() {
        let (mut m, mut e, _) = setup("confirm");
        let mut bag = Inventory::new(0);
        let cmd = "order buy hand 100 100";
        let place = |m: &mut Market, e: &mut Economy, bag: &mut Inventory, item| {
            m.place(e, &player(1), bag, order(true, item, 100, 100), cmd, 0)
                .unwrap()
        };
        let first = place(&mut m, &mut e, &mut bag, ITEM);
        let confirm = first.last().unwrap().plain();
        assert!(
            confirm.contains(cmd) && confirm.contains("15s") && confirm.contains("[Confirm]"),
            "{first:?}"
        );
        place(&mut m, &mut e, &mut bag, STONE);
        place(&mut m, &mut e, &mut bag, ITEM);
        e.now = 15_001;
        place(&mut m, &mut e, &mut bag, ITEM);
        assert_eq!(e.balance(1), 100_000);
        assert!(e.orders.bids.is_empty());
        e.now += 15_000;
        place(&mut m, &mut e, &mut bag, ITEM);
        place(&mut m, &mut e, &mut bag, ITEM);
        assert_eq!(e.orders.bids.len(), 1);
        assert_eq!(e.orders.bids[&1].escrow_coins, 10_000);
        assert_eq!(e.balance(1), 90_000);
    }

    #[test]
    fn a_repeat_for_another_held_item_asks_again_instead_of_resting() {
        let (mut m, mut e, _) = setup("confirm-hand");
        post(&mut m, &mut e, 1, false, 2, 180);
        let mut bag = Inventory::new(0);
        let cmd = "order buy hand 2 190";
        let place = |m: &mut Market, e: &mut Economy, bag: &mut Inventory, item| {
            m.place(e, &player(2), bag, order(true, item, 2, 190), cmd, 0)
                .unwrap()
        };
        place(&mut m, &mut e, &mut bag, ITEM);
        // The market sells stone above this limit, so the order would only rest.
        place(&mut m, &mut e, &mut bag, STONE);
        assert_eq!(e.balance(2), 100_000);
        assert!(e.orders.bids.is_empty());
        place(&mut m, &mut e, &mut bag, STONE);
        assert_eq!(e.balance(2), 99_620);
    }

    #[test]
    fn confirmed_bid_sweeps_asks_and_market_then_escrows_only_the_rest() {
        let (mut m, mut e, _) = setup("confirm-buy");
        post(&mut m, &mut e, 1, false, 2, 195);
        post(&mut m, &mut e, 2, false, 2, 210);
        let mut bag = Inventory::new(0);
        let cmd = "order buy diamond 10 242";
        let bid = order(true, ITEM, 10, 242);
        let before = e.orders.clone();
        let preview = m
            .place(&mut e, &player(3), &mut bag, bid.clone(), cmd, 0)
            .unwrap();
        assert!(matches!(&preview[1], Out::Styled(t, _) if t.contains("1,293 coins")));
        assert_eq!(e.orders, before);
        assert_eq!(e.balance(3), 100_000);
        assert_eq!(m.book.factor(ITEM), 1.0);
        m.place(&mut e, &player(3), &mut bag, bid, cmd, 0).unwrap();
        assert_eq!(e.orders.waiting(3), 6);
        assert_eq!(e.balance(3), 100_000 - 1293 - 968);
        assert!(e.orders.asks.is_empty());
        assert_eq!(e.orders.bids[&3].escrow_coins, 968);
        assert_eq!(m.book.items[ITEM].volume, 2);
        assert_eq!(e.flows().burned["buy"], 483);
    }

    #[test]
    fn a_repeat_after_the_shown_fill_is_gone_asks_again_instead_of_resting() {
        let (mut m, mut e, _) = setup("confirm-gone");
        post(&mut m, &mut e, 1, false, 2, 180);
        let mut bag = Inventory::new(0);
        let bid = order(true, ITEM, 2, 190);
        let cmd = "order buy diamond 2 190";
        m.place(&mut e, &player(2), &mut bag, bid.clone(), cmd, 0)
            .unwrap();
        m.buy(&mut e, &player(3), &mut Inventory::new(0), &[ITEM, "2"]);
        m.place(&mut e, &player(2), &mut bag, bid.clone(), cmd, 0)
            .unwrap();
        assert_eq!(e.balance(2), 100_000);
        assert!(e.orders.bids.is_empty());
        m.place(&mut e, &player(2), &mut bag, bid, cmd, 0).unwrap();
        assert_eq!(e.balance(2), 99_620);
    }

    #[test]
    fn confirmation_requotes_after_the_offer_is_taken_and_respects_the_limit() {
        let (mut m, mut e, _) = setup("confirm-requote");
        post(&mut m, &mut e, 1, false, 2, 180);
        let mut bag = Inventory::new(0);
        let bid = order(true, ITEM, 2, 200);
        let cmd = "order buy diamond 2 200";
        m.place(&mut e, &player(2), &mut bag, bid.clone(), cmd, 0)
            .unwrap();
        m.buy(&mut e, &player(3), &mut Inventory::new(0), &[ITEM, "2"]);
        post(&mut m, &mut e, 1, false, 1, 190);
        // The repeat shows what would fill now instead of accepting it.
        m.place(&mut e, &player(2), &mut bag, bid.clone(), cmd, 0)
            .unwrap();
        assert_eq!(e.orders.waiting(2), 0);
        assert_eq!(e.balance(2), 100_000);
        m.place(&mut e, &player(2), &mut bag, bid, cmd, 0).unwrap();
        assert_eq!(e.orders.waiting(2), 1);
        assert_eq!(e.orders.bids[&3].escrow_coins, 200);
        assert_eq!(e.balance(2), 99_610);
        assert_eq!(m.book.factor(ITEM), 1.0);
    }

    #[test]
    fn confirmed_offer_respects_net_floor_and_only_moves_the_curve_for_npc_sales() {
        let (mut m, mut e, _) = setup("confirm-sell");
        post(&mut m, &mut e, 1, true, 2, 200);
        post(&mut m, &mut e, 2, true, 2, 190);
        let mut bag = Inventory::new(10);
        let cmd = "order sell diamond 10 159";
        let ask = order(false, ITEM, 10, 159);
        let before = e.orders.clone();
        m.place(&mut e, &player(3), &mut bag, ask.clone(), cmd, 0)
            .unwrap();
        assert_eq!(e.orders, before);
        assert_eq!(bag.count, 10);
        assert_eq!(e.balance(3), 100_000);
        m.place(&mut e, &player(3), &mut bag, ask, cmd, 0).unwrap();
        assert_eq!(bag.count, 0);
        assert_eq!(e.balance(3), 101_075);
        assert_eq!((e.orders.waiting(1), e.orders.waiting(2)), (2, 2));
        assert_eq!(e.orders.asks[&3].remaining_qty, 4);
        assert_eq!(m.book.items[ITEM].sold, 2);
        assert_eq!(e.flows().minted["sell"], 318);
        assert_eq!(e.flows().burned["order_tax"], 23);
    }

    #[test]
    fn crossed_offer_obeys_daily_guard_and_playtime_and_does_not_double_confirm() {
        let (mut m, mut e, _) = setup("confirm-guard");
        m.config.guard.daily_items.insert(ITEM.into(), 2);
        m.config.guard.new_player_hours = 1;
        let mut bag = Inventory::new(200);
        let ask = order(false, ITEM, 100, 100);
        for (who, played) in [(1, 3599), (2, 3600)] {
            for _ in 0..2 {
                m.place(
                    &mut e,
                    &player(who),
                    &mut bag,
                    ask.clone(),
                    "order sell diamond 100 100",
                    played,
                )
                .unwrap();
            }
        }
        assert_eq!(e.orders.asks[&1].remaining_qty, 100);
        assert_eq!(e.orders.asks[&2].remaining_qty, 98);
        assert_eq!(bag.count, 0);
        assert_eq!(m.book.items[ITEM].sold, 2);
    }

    #[test]
    fn large_buy_prefix_matches_the_first_unaffordable_marginal_coin() {
        let (m, _, _) = setup("prefix");
        let prices = (0..=500)
            .map(|n| m.value(ITEM, n, true).0)
            .collect::<Vec<_>>();
        for price in 230..=400 {
            let expected = prices
                .windows(2)
                .position(|w| w[1] - w[0] > price)
                .unwrap_or(500);
            assert_eq!(
                m.book.buy_prefix(
                    &m.config.dynamic,
                    ITEM,
                    200.0,
                    m.unit_move(ITEM),
                    500,
                    price
                ),
                expected as u32
            );
        }
        assert_eq!(
            m.book.buy_prefix(
                &m.config.dynamic,
                ITEM,
                200.0,
                m.unit_move(ITEM),
                1_000_000_000,
                400
            ),
            1_000_000_000
        );
    }

    #[test]
    fn escrow_partial_cancel_and_repeated_cancel() {
        let (mut m, mut e, _) = setup("escrow");
        post(&mut m, &mut e, 1, true, 10, 200);
        assert_eq!(e.balance(1), 98_000);
        let mut bag = Inventory::new(4);
        let result = m.sell(&mut e, &player(2), &mut bag, &[ITEM]);
        assert!(!result.iter().any(|o| matches!(o, Out::Tell(1, _))));
        let told = e.tick_orders(&[1]);
        assert!(told[0].plain().contains("Bought 4 items"), "{told:?}");
        assert_eq!(bag.count, 0);
        assert_eq!(e.orders.bids[&1].escrow_coins, 1200);
        assert_eq!(e.balance(2), 100_776);
        assert_eq!(e.orders.waiting(1), 4);
        assert!(e.cancel_order(2, 1).is_err());
        e.cancel_order(1, 1).unwrap();
        assert!(e.cancel_order(1, 1).is_err());
        assert_eq!(e.balance(1), 99_200);
    }

    #[test]
    fn cheapest_then_fifo_then_curve_only_for_the_remainder() {
        let (mut m, mut e, path) = setup("asks");
        post(&mut m, &mut e, 1, false, 3, 200);
        post(&mut m, &mut e, 2, false, 4, 200);
        post(&mut m, &mut e, 3, false, 2, 180);
        let mut bag = Inventory::new(0);
        m.buy(&mut e, &player(4), &mut bag, &[ITEM, "4"]);
        assert_eq!(e.balance(4), 99_240);
        assert_eq!(e.balance(3), 100_350);
        assert_eq!(e.balance(1), 100_388);
        assert_eq!(e.balance(2), 100_000);
        assert_eq!(m.book.factor(ITEM), 1.0);
        let mut npc = Market::new(Default::default(), &[]);
        let cost = npc.value(ITEM, 3, true).0;
        npc.moved(ITEM, 3, true);
        m.buy(&mut e, &player(4), &mut bag, &[ITEM, "8"]);
        assert_eq!(bag.count, 12);
        assert_eq!(e.balance(4), 98_240 - cost);
        assert_eq!(m.book.factor(ITEM), npc.book.factor(ITEM));
        assert_eq!(m.book.items[ITEM].volume, 3);
        assert_eq!(e.flows().burned["order_tax"], 52);
        assert_eq!(e.flows().burned["buy"], cost);
        assert_eq!(e.orders.entries(e.now).count(), 0);
        let log = fs::read_to_string(path.join("audit.log")).unwrap();
        assert!(log.contains("\"kind\":\"order_tax\""));
    }

    #[test]
    fn highest_bid_fifo_and_only_npc_sales_count_toward_limits() {
        let (mut m, mut e, _) = setup("bids");
        m.config.guard.daily_items.insert(ITEM.into(), 2);
        post(&mut m, &mut e, 1, true, 2, 200);
        post(&mut m, &mut e, 2, true, 2, 200);
        post(&mut m, &mut e, 3, true, 1, 210);
        let mut bag = Inventory::new(10);
        m.sell(&mut e, &player(4), &mut bag, &[ITEM, "2"]);
        assert_eq!(
            (
                e.orders.waiting(3),
                e.orders.waiting(1),
                e.orders.waiting(2)
            ),
            (1, 1, 0)
        );
        assert_eq!(m.book.factor(ITEM), 1.0);
        let npc = m.value(ITEM, 2, false).0;
        m.sell(&mut e, &player(4), &mut bag, &[ITEM]);
        assert_eq!(bag.count, 3);
        assert_eq!(e.orders.entries(e.now).count(), 0);
        assert_eq!(m.book.items[ITEM].sold, 2);
        assert_eq!(e.balance(4), 100_980 + npc);
        assert_eq!(e.flows().minted["sell"], npc);
    }

    #[test]
    fn closed_npc_sell_side_leaves_unfilled_units_in_the_box() {
        let (mut m, mut e, _) = setup("closed");
        submit(
            &mut m,
            &mut e,
            1,
            &mut Inventory::new(0),
            order(true, STONE, 5, 50),
        )
        .unwrap();
        let mut items = Counts::default();
        items.give(STONE, 11);
        m.sell_box(&mut e, &player(2), &mut items, 0, 0);
        assert_eq!(items.count(STONE), 6);
        assert_eq!(e.balance(2), 100_243);
        assert_eq!(e.orders.waiting(1), 5);
        assert_eq!(m.book.factor(STONE), 1.0);
    }

    #[test]
    fn crossing_limits_use_resting_price_and_reserve_only_the_remainder() {
        let (mut m, mut e, _) = setup("cross");
        post(&mut m, &mut e, 1, false, 3, 180);
        post(&mut m, &mut e, 2, true, 5, 220);
        assert_eq!(e.balance(2), 99_020);
        assert_eq!(e.orders.bids[&2].escrow_coins, 440);
        assert_eq!(e.orders.waiting(2), 3);
        post(&mut m, &mut e, 3, false, 2, 190);
        assert_eq!(e.balance(3), 100_427);
        assert_eq!(e.orders.waiting(2), 5);
        assert!(e.orders.bids.is_empty() && e.orders.asks.is_empty());
        assert_eq!(m.book.factor(ITEM), 1.0);
    }

    #[test]
    fn an_offer_priced_under_what_it_can_sell_at_blocks_no_bid() {
        let (mut m, mut e, _) = setup("penny");
        post(&mut m, &mut e, 1, false, 4, 180);
        // The NPC curve holds this offer far above its 1c limit.
        let mut data = serde_json::to_value(&e.orders).unwrap();
        data["asks"]["1"]["unit_price"] = 1.into();
        e.orders = Orders::load(Some(&data)).unwrap();
        assert!(m.maker_price(&m.book, ITEM, false, 1) > 10);
        post(&mut m, &mut e, 2, true, 1, 10);
        assert_eq!(e.orders.bids.len(), 1);
        assert_eq!(e.orders.asks[&1].remaining_qty, 4);
    }

    #[test]
    fn self_trades_skip_both_sides() {
        let (mut m, mut e, _) = setup("self");
        post(&mut m, &mut e, 1, false, 4, 180);
        let mut bag = Inventory::new(1);
        assert!(submit(&mut m, &mut e, 1, &mut bag, order(true, ITEM, 4, 200)).is_err());
        assert_eq!(e.balance(1), 100_000);
        // Existing books may already hold both sides for this owner.
        let mut data = serde_json::to_value(&e.orders).unwrap();
        data["last_id"] = 2.into();
        let mut bid = data["asks"]["1"].clone();
        bid["id"] = 2.into();
        bid["unit_price"] = 200.into();
        bid["escrow_coins"] = 800.into();
        data["bids"]["2"] = bid;
        e.orders = Orders::load(Some(&data)).unwrap();
        m.buy(&mut e, &player(1), &mut bag, &[ITEM]);
        m.sell(&mut e, &player(1), &mut bag, &[ITEM]);
        assert_eq!(e.orders.bids[&2].escrow_coins, 800);
        assert_eq!(e.orders.asks[&1].remaining_qty, 4);
        assert_eq!(e.orders.waiting(1), 0);
        assert!(!e.flows().burned.contains_key("order_tax"));
    }

    #[test]
    fn stale_buy_and_spam_click_leave_balance_and_inventory_intact() {
        let (mut m, mut e, _) = setup("stale-buy");
        post(&mut m, &mut e, 1, false, 2, 180);
        let mut bag = Inventory::new(0);
        let q = m.buy_quote(&e, 2, ITEM, 2);
        m.exchange_buy(&mut e, &player(2), &mut bag, ITEM, 2, Some(&q));
        let out = m.exchange_buy(&mut e, &player(2), &mut bag, ITEM, 2, Some(&q));
        assert!(matches!(&out[0],Out::Error(s) if s.contains("360 coins")));
        assert_eq!(e.balance(2), 99_640);
        assert_eq!(bag.count, 2);
        assert_eq!(m.book.factor(ITEM), 1.0);
        let refreshed = m.buy_quote(&e, 2, ITEM, 2);
        assert!(refreshed.total > 360);
        m.exchange_buy(&mut e, &player(2), &mut bag, ITEM, 2, Some(&refreshed));
        assert_eq!(bag.count, 4);
    }

    #[test]
    fn stale_sale_rejects_the_whole_batch_before_taking_items() {
        let (mut m, mut e, _) = setup("stale-sale");
        post(&mut m, &mut e, 1, true, 2, 220);
        let mut items = Counts::default();
        items.give(ITEM, 2);
        items.give("minecraft:coal", 3);
        let old = m.sale_quote(&e, 2, &items, 0, None);
        e.cancel_order(1, 1).unwrap();
        let new = m.sale_quote(&e, 2, &items, 0, None);
        assert!(new.total < old.total);
        let result = m.exchange_sell(&mut e, &player(2), &mut items, new, Some(&old));
        assert!(matches!(result[0], Out::Error(_)));
        assert_eq!(items.count(ITEM), 2);
        assert_eq!(items.count("minecraft:coal"), 3);
        assert_eq!(e.balance(2), 100_000);
        assert_eq!(m.book.factor(ITEM), 1.0);
    }

    #[test]
    fn tax_rounds_once_for_the_whole_bid_fill() {
        let (mut m, mut e, _) = setup("batch-tax");
        m.config.dynamic.enabled = false;
        m.config
            .items
            .insert(ITEM.into(), Price { buy: 0, sell: 18 });
        post(&mut m, &mut e, 1, true, 3, 18);
        let mut items = Counts::default();
        items.give(ITEM, 1);
        let one = m.sale_quote(&e, 2, &items, 0, None);
        assert_eq!(one.lines[0].players[0].qty, 1);
        items.give(ITEM, 1);
        assert_eq!(m.sale_quote(&e, 2, &items, 0, None).total, 36);
    }

    #[test]
    fn sell_uses_the_tax_adjusted_bid_against_the_npc_curve() {
        let (mut m, mut e, _) = setup("tax-vs-npc");
        m.config.items.insert(
            ITEM.into(),
            Price {
                buy: 246,
                sell: 246,
            },
        );
        assert_eq!(m.price(ITEM).sell, 196);
        post(&mut m, &mut e, 1, true, 1, 200);
        let prices = m.price_lines(Some(&e), ITEM, 2, e.now);
        assert_eq!(prices[1], ("Sell: 196 coins each".into(), "green"));
        let mut bag = Inventory::new(1);
        let before = e.balance(2);
        let out = m.sell(&mut e, &player(2), &mut bag, &[ITEM]);
        assert!(out.iter().any(|o| o.plain().contains("196 coins")));
        assert_eq!(e.balance(2), before + 196);
        assert_eq!(e.orders.waiting(1), 0);
        assert_eq!(e.orders.bids[&1].order.remaining_qty, 1);
    }

    #[test]
    fn stale_sell_cannot_capture_an_item_that_was_kept_in_the_old_quote() {
        let (mut m, mut e, _) = setup("newly-sellable");
        let mut items = Counts::default();
        items.give(STONE, 64);
        let old = m.sale_quote(&e, 2, &items, 0, None);
        assert!(old.lines.is_empty());
        submit(
            &mut m,
            &mut e,
            1,
            &mut Inventory::new(0),
            order(true, STONE, 1, 50),
        )
        .unwrap();
        let new = m.sale_quote(&e, 2, &items, 0, None);
        assert_eq!(new.lines.first().map(|q| q.qty), Some(1));
        let mut bag = Inventory::new(64);
        let out = m.exchange_sell(&mut e, &player(2), &mut bag, new, Some(&old));
        assert!(matches!(out.first(), Some(Out::Error(_))));
        assert_eq!(bag.count, 64);
        assert_eq!(e.balance(2), 100_000);
    }

    #[test]
    fn expiry_continues_after_one_order_cannot_refund_its_owner() {
        let (mut m, mut e, _) = setup("expiry-isolated");
        post(&mut m, &mut e, 1, true, 1, 200);
        post(&mut m, &mut e, 2, true, 1, 200);
        e.remove_account_for_test(1);
        e.now = 72 * 3_600_000;
        e.expire_orders().unwrap();
        assert!(e.orders.bids.contains_key(&1));
        assert!(!e.orders.bids.contains_key(&2));
    }

    #[test]
    fn partial_take_restores_items_and_leaves_the_crossing_bid_intact() {
        let (mut m, mut e, _) = setup("partial-take");
        post(&mut m, &mut e, 1, true, 5, 200);
        let before = e.orders.clone();
        let mut bag = Inventory::new(5);
        bag.take_limit = 2;
        bag.writable = 1;
        assert!(submit(&mut m, &mut e, 2, &mut bag, order(false, ITEM, 5, 180)).is_err());
        assert_eq!((bag.count, e.orders.waiting(2)), (4, 1));
        assert_eq!(e.orders.bids, before.bids);
        assert_eq!(e.orders.waiting(1), 0);
        assert_eq!(e.balance(2), 100_000);
    }

    #[test]
    fn failed_settlement_returns_the_whole_offer_and_does_not_publish_a_fill() {
        let (mut m, mut e, _) = setup("failed-settlement");
        post(&mut m, &mut e, 1, true, 2, 200);
        let before = e.orders.clone();
        let mut bag = Inventory::new(5);
        let error = submit(&mut m, &mut e, 99, &mut bag, order(false, ITEM, 5, 159)).unwrap_err();
        assert_eq!(error, "Unknown account.");
        assert_eq!(m.book.factor(ITEM), 1.0);
        assert!(!e.flows().minted.contains_key("sell"));
        assert_eq!(bag.count, 5);
        assert_eq!(e.orders, before);
        assert!(!e.flows().burned.contains_key("order_tax"));
    }

    #[test]
    fn cancelled_offer_partial_claim_and_failed_give_preserve_mail() {
        let (mut m, mut e, _) = setup("claim");
        post(&mut m, &mut e, 1, false, 10, 190);
        m.buy(&mut e, &player(2), &mut Inventory::new(0), &[ITEM, "3"]);
        e.cancel_order(1, 1).unwrap();
        let mut bag = Inventory::new(0);
        bag.space = 0;
        e.claim_orders(1, &mut bag);
        assert_eq!(e.orders.waiting(1), 7);
        bag.space = 4;
        bag.writable = 3;
        e.claim_orders(1, &mut bag);
        assert_eq!((bag.count, e.orders.waiting(1)), (3, 4));
        bag.space = 8;
        bag.writable = 8;
        e.claim_orders(1, &mut bag);
        e.claim_orders(1, &mut bag);
        assert_eq!((bag.count, e.orders.waiting(1)), (7, 0));
    }

    #[test]
    fn restart_and_expiry_return_escrow_exactly_once() {
        let (mut m, mut e, path) = setup("restart");
        post(&mut m, &mut e, 1, true, 3, 190);
        post(&mut m, &mut e, 2, false, 9, 210);
        post(&mut m, &mut e, 3, false, 1, 180);
        e.save().unwrap();
        let mut loaded = Economy::open(&path, Default::default()).unwrap();
        assert_eq!(loaded.orders, e.orders);
        assert_eq!(loaded.orders.waiting(1), 1);
        assert_eq!(loaded.orders.bids[&1].escrow_coins, 380);
        loaded.now = 72 * 3_600_000;
        loaded.expire_orders().unwrap();
        loaded.save().unwrap();
        let mut after = Economy::open(&path, Default::default()).unwrap();
        after.expire_orders().unwrap();
        assert_eq!(after.balance(1), 99_810);
        assert_eq!(after.orders.waiting(2), 9);
        assert_eq!(after.orders.waiting(1), 1);
        assert_eq!(after.orders.entries(0).count(), 0);
    }

    #[test]
    fn reject_invalid_orders_before_custody_changes() {
        let (mut m, mut e, _) = setup("limits");
        let mut bag = Inventory::new(5);
        let me = player(1);
        m.config
            .items
            .insert("minecraft:shulker_box".into(), Price { buy: 200, sell: 0 });
        for bad in [
            order(true, ITEM, u32::MAX, i64::MAX),
            order(true, ITEM, 1000, 200),
            order(false, ITEM, 6, 100),
            order(true, ITEM, 0, 300),
            order(true, ITEM, 1, 0),
            order(false, "minecraft:shulker_box", 1, 100),
        ] {
            assert!(m.place(&mut e, &me, &mut bag, bad, "order", 0).is_err());
        }
        m.config.orders.max_orders_per_player = 1;
        post(&mut m, &mut e, 1, true, 1, 180);
        assert!(
            m.place(
                &mut e,
                &me,
                &mut bag,
                order(false, ITEM, 1, 200),
                "order",
                0
            )
            .is_err()
        );
        assert_eq!(bag.count, 5);
        assert_eq!(e.balance(1), 99_820);
    }

    #[test]
    fn buy_quote_lore_omits_seller_tax_while_sell_quote_shows_it() {
        let (mut m, mut e, _dir) = setup("quote_lore");
        post(&mut m, &mut e, 2, false, 4, 200);
        let buy = m.buy_quote(&e, 1, ITEM, 2);
        assert!(buy.players.iter().any(|f| f.tax > 0));
        let buy_lore = buy.lore();
        assert!(
            buy_lore
                .iter()
                .flatten()
                .all(|span| !span.text.contains("fee")),
            "{buy_lore:?}"
        );

        post(&mut m, &mut e, 2, true, 4, 190);
        let mut counts = Counts::default();
        counts.give(ITEM, 2);
        let sale = m.sale_quote(&e, 1, &counts, 0, None);
        let sell_lore: Vec<_> = sale.lines.iter().flat_map(Quote::lore).collect();
        assert!(
            sell_lore
                .iter()
                .flatten()
                .any(|span| span.text.contains("fee") && span.color == "red"),
            "{sell_lore:?}"
        );

        m.config.orders.tax_percent = 0;
        let zero_sale = m.sale_quote(&e, 1, &counts, 0, None);
        assert_eq!(zero_sale.total, 380);
        assert!(
            zero_sale
                .lines
                .iter()
                .flat_map(|q| &q.players)
                .all(|f| f.tax == 0)
        );
        let zero_lore: Vec<_> = zero_sale.lines.iter().flat_map(Quote::lore).collect();
        assert!(
            zero_lore
                .iter()
                .flatten()
                .all(|span| !span.text.to_lowercase().contains("fee")),
            "{zero_lore:?}"
        );
    }

    #[test]
    fn claim_orders_lists_claimed_items_and_omits_zero_waiting() {
        let (_m, mut e, _dir) = setup("claim_clean");
        let mut bag = Inventory::new(0);
        assert_eq!(
            e.claim_orders_out(1, &mut bag).plain(),
            "Nothing waiting to claim."
        );

        e.mail_plain(1, "minecraft:iron_ingot", 50);
        let mut iron_bag = Inventory::new(0);
        let out = e.claim_orders_out(1, &mut iron_bag);
        let text = out.plain();
        assert_eq!(text, "Claimed 50 × Iron Ingot.");
        assert!(!text.contains("0 waiting"));
        assert!(!text.contains("minecraft:"));

        // Partial claim when inventory is tight includes remaining count and clickable [Claim].
        e.mail_plain(1, "minecraft:iron_ingot", 100);
        let mut small_bag = Inventory::new(0);
        small_bag.space = 64;
        let partial = e.claim_orders_out(1, &mut small_bag);
        assert!(
            partial.plain().contains("Claimed 64 × Iron Ingot"),
            "{partial:?}"
        );
        assert!(partial.plain().contains("36 left"), "{partial:?}");
        assert!(partial.plain().contains("[Claim]"), "{partial:?}");
    }

    #[test]
    fn online_sell_order_cancel_returns_items_to_inventory_first() {
        let (mut m, mut e, _dir) = setup("cancel_direct");
        post(&mut m, &mut e, 1, false, 10, 220);
        let id = e.orders.entries(e.now).next().unwrap().1.id;

        let mut bag = Inventory::new(0);
        bag.space = 6;
        let out = e.cancel_order_to_bag(1, id, Some(&mut bag)).unwrap();
        assert_eq!(bag.count, 6);
        assert_eq!(e.orders.waiting(1), 4);
        assert!(out.plain().contains("Returned 6 × Diamond"), "{out:?}");
        assert!(out.plain().contains("4 left"), "{out:?}");
        assert!(out.plain().contains("[Claim]"), "{out:?}");

        // Full inventory room returns everything directly with zero mail waiting.
        post(&mut m, &mut e, 1, false, 5, 220);
        let id2 = e.orders.entries(e.now).next().unwrap().1.id;
        let mut roomy = Inventory::new(0);
        let out2 = e.cancel_order_to_bag(1, id2, Some(&mut roomy)).unwrap();
        assert_eq!(roomy.count, 5);
        assert_eq!(e.orders.waiting(1), 4); // only the earlier 4 overflow
        assert_eq!(out2.plain(), "Offer #2 cancelled. Returned 5 × Diamond.");
    }

    #[test]
    fn quick_offer_estimate_takes_tax_once_from_the_whole_offer() {
        let (mut m, e, _dir) = setup("quick-offer-tax");
        m.config.orders.tax_percent = 3;
        let q = m.quick_offer_quote(&e, 1, ITEM, 100, 0, Some(0)).unwrap();
        // 24000c less 720c tax; taxed unit by unit it would read 23300c.
        assert_eq!((q.unit_price, q.offer_total), (240, 23_280));
    }

    #[test]
    fn quick_offer_quote_computes_real_gain_and_skips_unprofitable_items() {
        let (mut m, mut e, _dir) = setup("quick_offer");
        m.config.orders.tax_percent = 0;
        m.config.dynamic.spread_percent = 35.0;
        m.config
            .items
            .insert("minecraft:ender_pearl".into(), Price { buy: 0, sell: 12 });
        m.record_order_volume(ITEM, 48, e.now);

        // No player asks yet: undercuts NPC buy by 1c, strictly beating instant sell.
        let q = m
            .quick_offer_quote(&e, 1, ITEM, 16, 0, None)
            .expect("diamond offer beats instant sell");
        let npc_buy = m.value(ITEM, 1, true).0;
        assert_eq!(q.unit_price, npc_buy - 1);
        assert_eq!(q.offer_total - q.instant_total, q.gain);
        assert!(q.gain > 0);
        assert_eq!(q.est_time, SellTime::Hours(8));

        // When another player posts a cheaper ask, quick_offer_price undercuts it by 1c.
        post(&mut m, &mut e, 2, false, 10, q.unit_price - 10);
        let q2 = m
            .quick_offer_quote(&e, 1, ITEM, 16, 0, None)
            .expect("undercuts competing ask");
        assert_eq!(q2.unit_price, q.unit_price - 11);

        // buy == 0 with no player asks has no buyer reference price -> None (no fake guess).
        assert!(
            m.quick_offer_quote(&e, 1, "minecraft:ender_pearl", 16, 0, None)
                .is_none()
        );
    }

    #[test]
    fn fill_notifications_style_online_and_summarize_offline_on_join() {
        let (mut m, mut e, dir) = setup("fill_notifs");
        m.config.orders.tax_percent = 0;
        post(&mut m, &mut e, 1, false, 10, 220);

        // Player 1 is online: one line for the fills, at most every 5 seconds.
        e.online.insert(1);
        e.now = 10_000;
        let mut bag = Inventory::new(0);
        let _ = m.buy(&mut e, &player(2), &mut bag, &[ITEM, "1"]);
        let _ = m.buy(&mut e, &player(2), &mut bag, &[ITEM, "3"]);
        let line = |out: Vec<Out>| out.iter().map(Out::plain).collect::<Vec<_>>();
        assert_eq!(
            line(e.tick_orders(&[1])),
            ["Orders filled · Sold 4 items for 880 coins"]
        );
        e.now += 4_999;
        e.orders.record_offline(&uuid_string(1), true, 2, 100);
        assert!(e.tick_orders(&[1]).is_empty());
        e.now += 1;
        assert_eq!(
            line(e.tick_orders(&[1])),
            ["Orders filled · Sold 2 items for 100 coins"]
        );

        // Player 1 goes offline; remaining 6 sell, and a Buy Order fills while offline.
        e.online.remove(&1);
        post(&mut m, &mut e, 1, true, 5, 190);
        let mut bag2 = Inventory::new(0);
        let _ = m.buy(&mut e, &player(2), &mut bag2, &[ITEM, "6"]);
        let mut sell_bag = Inventory::new(5);
        let _ = m.sell(&mut e, &player(2), &mut sell_bag, &[ITEM]);
        e.save().unwrap();

        // Persists across Economy reload and delivers a single join summary once.
        let mut reloaded = Economy::open(&dir, Default::default()).unwrap();
        let join_out = reloaded.tick_orders(&[1]);
        assert_eq!(join_out.len(), 1, "{join_out:?}");
        let summary = join_out[0].plain();
        assert!(summary.contains("While you were away"), "{summary}");
        assert!(
            summary.contains("Sold 6 items for 1,320 coins"),
            "{summary}"
        );
        assert!(summary.contains("Bought 5 items"), "{summary}");
        assert!(summary.contains("[Claim]"), "{summary}");
        assert!(
            reloaded.tick_orders(&[1]).is_empty(),
            "offline summary must clear after delivery"
        );
    }
}
