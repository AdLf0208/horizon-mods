//! Limit orders, custody and executable quotes. The SMP state lock covers quoting,
//! inventory checks and settlement. Only the NPC leg advances the market curve.
use crate::{
    smp_economy::{DAY_MS, Economy, MAX_AMOUNT, Out, Player},
    smp_market::{Bag, Counts, Market, item_name, valid_id},
    smp_market_prices::{Book, base_mid},
    smp_store::{parse_uuid, uuid_string},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn net_unit_price(gross: i64, tax_percent: u32) -> i64 {
    gross.saturating_sub(gross.saturating_mul(i64::from(tax_percent.min(99))) / 100)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub tax_percent: u32,
    pub max_orders_per_player: usize,
    pub expire_hours: u64,
    pub min_order_coins: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            tax_percent: 3,
            max_orders_per_player: 12,
            expire_hours: 72,
            min_order_coins: 50,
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

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Orders {
    last_id: u64,
    bids: BTreeMap<u64, BuyOrder>,
    asks: BTreeMap<u64, SellOffer>,
    mail: BTreeMap<String, Vec<OrderMail>>,
}

impl Orders {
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

    pub fn prices(
        &self,
        market: &Market,
        economy: &Economy,
        item: &str,
        who: u128,
        now: i64,
    ) -> Vec<String> {
        let p = market.price(item);
        let mut lines = Vec::new();
        for (buy, npc) in [(true, p.buy), (false, p.sell)] {
            let makers = self.makers(buy, item, who, now);
            let Some(first) = makers.first() else {
                continue;
            };
            let price = first.unit_price;
            let depth: u64 = makers
                .iter()
                .take_while(|o| o.unit_price == price)
                .map(|o| u64::from(o.remaining_qty))
                .sum();
            let net = if buy {
                price
            } else {
                net_unit_price(price, market.config.orders.tax_percent)
            };
            let best = npc == 0 || if buy { price <= npc } else { net >= npc };
            let tag = if best { "Best " } else { "" };
            let tax = if buy {
                String::new()
            } else {
                format!(
                    " ({} after {}% tax)",
                    economy.money(net),
                    market.config.orders.tax_percent.min(99)
                )
            };
            let action = if buy {
                "Buy from players"
            } else {
                "Sell to players"
            };
            lines.push(format!(
                "{tag}{action}: {depth} @ {} each{tax}",
                economy.money(price)
            ));
        }
        lines
    }

    pub fn waiting(&self, who: u128) -> u64 {
        self.mail
            .get(&uuid_string(who))
            .into_iter()
            .flatten()
            .map(|m| m.qty)
            .sum()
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
    pub item: String,
    pub requested_qty: u32,
    pub players: Vec<Fill>,
    pub npc_qty: u32,
    pub npc_coins: i64,
    pub qty: u32,
    pub total: i64,
}

impl Quote {
    pub fn lore(&self, economy: &Economy) -> Vec<(String, &'static str)> {
        let mut lines = Vec::new();
        let mut fills = self.players.iter().peekable();
        while let Some(fill) = fills.next() {
            let mut n = fill.qty;
            while let Some(other) = fills.next_if(|next| next.price == fill.price) {
                n += other.qty;
            }
            lines.push((
                format!("Players: {n} @ {} each", economy.money(fill.price)),
                "aqua",
            ));
        }
        let tax: i64 = self.players.iter().map(|f| f.tax).sum();
        if tax > 0 {
            lines.push((format!("Seller tax: {}", economy.money(tax)), "gold"));
        }
        if self.npc_qty > 0 {
            lines.push((
                format!(
                    "Market: {} for {}",
                    self.npc_qty,
                    economy.money(self.npc_coins)
                ),
                "gray",
            ));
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

    fn fill(
        &mut self,
        orders: &mut Orders,
        who: &str,
        quote: &Quote,
        buy: bool,
        economy: &Economy,
    ) -> Vec<Out> {
        let mut out = vec![];
        for fill in &quote.players {
            let n = fill.qty;
            let gross = fill.price * i64::from(n);
            let net = gross - fill.tax;
            let (owner, message) = if buy {
                let ask = orders.asks.get_mut(&fill.id).expect("quoted offer");
                ask.remaining_qty -= n;
                let owner = ask.owner.clone();
                self.credit(&owner, net);
                if ask.remaining_qty == 0 {
                    orders.asks.remove(&fill.id);
                }
                (
                    owner,
                    format!(
                        "Sold {n} {} for {} after tax.",
                        item_name(&quote.item),
                        economy.money(net)
                    ),
                )
            } else {
                let bid = orders.bids.get_mut(&fill.id).expect("quoted bid");
                bid.order.remaining_qty -= n;
                bid.escrow_coins -= gross;
                let owner = bid.order.owner.clone();
                if bid.order.remaining_qty == 0 {
                    orders.bids.remove(&fill.id);
                }
                orders.deliver(&owner, &quote.item, n);
                (
                    owner,
                    format!(
                        "{n} {} delivered. Use /order claim.",
                        item_name(&quote.item)
                    ),
                )
            };
            self.tax += fill.tax;
            self.events.push(serde_json::json!({"kind":"order_fill","id":fill.id,"item":quote.item,"qty":n,"amount":gross,
                "from":if buy {who} else {&owner},"to":if buy {&owner} else {who},"tax":fill.tax}));
            out.push(Out::Tell(
                parse_uuid(&owner).expect("validated owner"),
                message,
            ));
        }
        let sign = if buy { -1 } else { 1 };
        if quote.npc_qty > 0 {
            self.events.push(serde_json::json!({"kind":format!("{} {} {}",if buy {"buy"} else {"sell"},quote.npc_qty,quote.item),
                "amount":quote.npc_coins, "flow":if buy {"burned"}else{"minted"},
                (if buy {"from"}else{"to"}):who}));
        }
        self.npc += sign * quote.npc_coins;
        self.credit(who, sign * quote.total);
        out
    }
}

impl Economy {
    pub fn cancel_order(&mut self, who: u128, id: u64) -> Result<String, String> {
        let (bid, o) = self
            .orders
            .get(id)
            .ok_or("Order already filled or expired.")?;
        if o.owner != uuid_string(who) {
            return Err("You can only cancel your own orders.".into());
        }
        let mut next = self.orders.clone();
        let mut changes = Settlement::default();
        next.release(id, &mut changes);
        changes.events.push(serde_json::json!({"kind":"order_cancel","id":id,"to":o.owner,"amount":if bid {o.unit_price*i64::from(o.remaining_qty)} else {0}}));
        self.settle_orders(next, changes)?;
        Ok(if bid {
            "Order cancelled. Coins refunded."
        } else {
            "Offer cancelled. Items in /order claim."
        }
        .into())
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
        let owner = uuid_string(who);
        let Some(mail) = self.orders.mail.get_mut(&owner) else {
            return "No order mail waiting.".into();
        };
        let mut claimed = 0u64;
        for m in mail.iter_mut() {
            let room = bag.room(&m.item);
            let n = m.qty.min(u64::from(room)) as u32;
            if n > 0 {
                let given = bag.give(&m.item, n).min(n);
                m.qty -= u64::from(given);
                claimed += u64::from(given);
            }
        }
        mail.retain(|m| m.qty > 0);
        if mail.is_empty() {
            self.orders.mail.remove(&owner);
        }
        if claimed > 0 {
            self.orders_changed();
        }
        format!(
            "Claimed {claimed} items. {} waiting in order mail.",
            self.orders.waiting(who)
        )
    }

    /// A failed inventory operation may have moved only part of a stack.
    /// Keep any undeliverable remainder in durable custody.
    fn return_items(&mut self, who: u128, bag: &mut dyn Bag, item: &str, n: u32) {
        if n == 0 {
            return;
        }
        let left = n.saturating_sub(bag.give(item, n));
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

impl Market {
    /// Compare the next resting price with the incremental whole-coin cost
    /// on the curve. Integrate NPC units as one batch so rounding is shared.
    fn route(&self, e: &Economy, book: &Book, r: Request<'_>, npc_limit: u32) -> Quote {
        let Request {
            who,
            item,
            qty,
            buy,
            route,
        } = r;
        let mut q = Quote {
            item: item.to_owned(),
            requested_qty: qty,
            ..Default::default()
        };
        let base = self.base(item);
        if base.buy <= 0 && base.sell <= 0 {
            return q;
        }
        let mut npc_left =
            if matches!(route, Route::Market) && (if buy { base.buy } else { base.sell }) > 0 {
                npc_limit.min(qty)
            } else {
                0
            };
        let makers = e.orders.makers(buy, item, who, e.now);
        let mut left = qty;
        let mut npc = 0;
        for o in makers {
            if left == 0 {
                break;
            }
            match route {
                Route::Limit(p) if (buy && o.unit_price > p) || (!buy && o.unit_price < p) => break,
                Route::Delivery(id) if o.id != id => continue,
                _ => {}
            }
            while npc_left > 0 && left > 0 {
                let next = self.value_on(book, item, npc + 1, buy).0;
                let unit = next - q.npc_coins;
                let maker_net = net_unit_price(o.unit_price, self.config.orders.tax_percent);
                if if buy {
                    unit >= o.unit_price
                } else {
                    unit <= maker_net
                } {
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
            let n = left.min(o.remaining_qty);
            let gross = i64::from(n) * o.unit_price;
            let tax = gross * i64::from(self.config.orders.tax_percent.min(99)) / 100;
            q.players.push(Fill {
                id: o.id,
                qty: n,
                price: o.unit_price,
                tax,
            });
            q.total = q
                .total
                .saturating_add(if buy { gross } else { gross - tax });
            left -= n;
        }
        npc += npc_left.min(left);
        if npc > 0 {
            (q.npc_coins, q.npc_qty) = self.value_on(book, item, npc, buy);
            q.total = q.total.saturating_add(q.npc_coins);
        }
        q.qty = q.npc_qty + q.players.iter().map(|f| f.qty).sum::<u32>();
        q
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
        let mut out = changes.fill(&mut next, &owner, &q, true, e);
        if let Err(err) = e.settle_orders(next, changes) {
            return vec![Out::Error(err)];
        }
        if q.npc_qty > 0 {
            self.moved(item, q.npc_qty, true);
        }
        let given = bag.give(item, q.qty);
        if given < q.qty {
            e.orders.deliver(&owner, item, q.qty - given);
            e.orders_changed();
            out.push(Out::Reply("Undelivered items are in /order claim.".into()));
        }
        out.push(Out::Reply(format!(
            "Bought {} {} for {}.",
            q.qty,
            item_name(item),
            e.money(q.total)
        )));
        out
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
        let key = uuid_string(who);
        let guard = &self.config.guard;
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
            // the price of another member of the same recipe family.
            scratch
                .items
                .entry(item.clone())
                .or_insert_with(|| crate::smp_market_prices::Track {
                    factor: self.book.factor(&item),
                    ..Default::default()
                });
            let mut limit = qty;
            if let Some(cap) = guard.daily_items.get(&item) {
                let sold = self
                    .book
                    .guard_daily
                    .get(&key)
                    .filter(|(day, _)| *day == e.now.div_euclid(DAY_MS))
                    .and_then(|(_, m)| m.get(&item))
                    .copied()
                    .unwrap_or_default();
                let minimum = guard.new_player_hours.saturating_mul(3600);
                limit = if (played.max(0) as u64) < minimum {
                    0
                } else {
                    cap.saturating_sub(sold)
                };
            }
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
                let base = self.base(&item);
                let family = self.family.get(&item).map_or(&[][..], Vec::as_slice);
                scratch.trade(
                    &self.config.dynamic,
                    &item,
                    family,
                    base_mid(base.buy, base.sell),
                    self.unit_move(&item),
                    q.npc_qty,
                    false,
                );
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
                out.extend(changes.fill(&mut next, &uuid_string(me.uuid), q, false, e));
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
            out.push(Out::Reply(format!(
                "Sold {} {} for {}.",
                q.qty,
                item_name(&q.item),
                e.money(q.total)
            )));
        }
        out
    }

    pub fn place(
        &self,
        e: &mut Economy,
        me: &Player,
        bag: &mut dyn Bag,
        order: NewOrder,
    ) -> Result<Vec<Out>, String> {
        let NewOrder {
            buy,
            item,
            qty,
            price,
        } = order;
        let config = &self.config.orders;
        if !self.config.enabled || !config.enabled {
            return Err("Orders are closed.".into());
        }
        if !valid_id(&item) || !self.config.items.contains_key(&item) || !bag.stackable(&item) {
            return Err("Choose a plain stackable market item. Use /ah for unique items.".into());
        }
        let base = self.base(&item);
        if base.buy <= 0 && base.sell <= 0 {
            return Err("That item has no market price.".into());
        }
        let npc = self.price(&item);
        let value = price
            .checked_mul(i64::from(qty))
            .ok_or("Order too large.")?;
        if qty == 0 || price <= 0 || value > MAX_AMOUNT {
            return Err("Invalid order quantity or price.".into());
        }
        if value < config.min_order_coins {
            return Err(format!(
                "Minimum order: {}.",
                e.money(config.min_order_coins)
            ));
        }
        if buy && npc.buy > 0 && price > npc.buy {
            return Err(format!(
                "The market sells for {}. Lower your bid or use /buy.",
                e.money(npc.buy)
            ));
        }
        if !buy && price < npc.sell {
            return Err(format!(
                "The market pays {}. Raise your offer or use /sell.",
                e.money(npc.sell)
            ));
        }
        let owner = uuid_string(me.uuid);
        if e.orders
            .entries(e.now)
            .filter(|(_, o)| o.owner == owner)
            .count()
            >= config.max_orders_per_player
        {
            return Err("Order limit reached. Cancel an order first.".into());
        }
        if buy && e.balance(me.uuid) < value {
            return Err(format!("You need {} for escrow.", e.money(value)));
        }
        if !buy && bag.count(&item) < qty {
            return Err("Not enough plain, unquarantined items.".into());
        }
        let q = self.route(
            e,
            &self.book,
            Request {
                who: me.uuid,
                item: &item,
                qty,
                buy,
                route: Route::Limit(price),
            },
            0,
        );
        let mut changes = Settlement::default();
        let mut next = e.orders.clone();
        let mut out = changes.fill(&mut next, &owner, &q, buy, e);
        let remaining = qty - q.qty;
        if buy {
            next.deliver(&owner, &item, q.qty);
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
            out.push(Out::Reply(format!(
                "Order #{id}: {remaining} {} @ {}.",
                item_name(&item),
                e.money(price)
            )));
        }
        if q.qty > 0 {
            let message = if buy { " Use /order claim." } else { "" };
            out.push(Out::Reply(format!(
                "Filled {} for {}.{message}",
                q.qty,
                e.money(q.total)
            )));
        }
        let taken = if buy { 0 } else { bag.take(&item, qty) };
        if !buy && taken != qty {
            e.return_items(me.uuid, bag, &item, taken);
            return Err("Inventory changed. Offer cancelled.".into());
        }
        if let Err(err) = e.settle_orders(next, changes) {
            e.return_items(me.uuid, bag, &item, taken);
            return Err(err);
        }
        Ok(out)
    }
}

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
    fn post(m: &Market, e: &mut Economy, who: u128, buy: bool, n: u32, price: i64) {
        let mut bag = Inventory::new(n);
        m.place(e, &player(who), &mut bag, order(buy, ITEM, n, price))
            .unwrap();
        assert_eq!(bag.count, if buy { n } else { 0 });
    }

    #[test]
    fn escrow_partial_cancel_and_repeated_cancel() {
        let (mut m, mut e, _) = setup("escrow");
        post(&m, &mut e, 1, true, 10, 200);
        assert_eq!(e.balance(1), 98_000);
        let mut bag = Inventory::new(4);
        let result = m.sell(&mut e, &player(2), &mut bag, &[ITEM]);
        assert!(result.iter().any(|o| matches!(o, Out::Tell(1, _))));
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
        post(&m, &mut e, 1, false, 3, 200);
        post(&m, &mut e, 2, false, 4, 200);
        post(&m, &mut e, 3, false, 2, 180);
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
        post(&m, &mut e, 1, true, 2, 200);
        post(&m, &mut e, 2, true, 2, 200);
        post(&m, &mut e, 3, true, 1, 210);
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
        m.place(
            &mut e,
            &player(1),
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
        let (m, mut e, _) = setup("cross");
        post(&m, &mut e, 1, false, 3, 180);
        post(&m, &mut e, 2, true, 5, 220);
        assert_eq!(e.balance(2), 99_020);
        assert_eq!(e.orders.bids[&2].escrow_coins, 440);
        assert_eq!(e.orders.waiting(2), 3);
        post(&m, &mut e, 3, false, 2, 190);
        assert_eq!(e.balance(3), 100_427);
        assert_eq!(e.orders.waiting(2), 5);
        assert!(e.orders.bids.is_empty() && e.orders.asks.is_empty());
        assert_eq!(m.book.factor(ITEM), 1.0);
    }

    #[test]
    fn self_trades_skip_both_sides() {
        let (mut m, mut e, _) = setup("self");
        post(&m, &mut e, 1, false, 4, 180);
        post(&m, &mut e, 1, true, 4, 200);
        let mut bag = Inventory::new(1);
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
        post(&m, &mut e, 1, false, 2, 180);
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
        post(&m, &mut e, 1, true, 2, 220);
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
        post(&m, &mut e, 1, true, 1, 200);
        let prices = e.orders.prices(&m, &e, ITEM, 2, e.now);
        assert!(prices[0].starts_with("Sell to players"));
        assert!(prices[0].contains("194 coins after 3% tax"));
        let mut bag = Inventory::new(1);
        let before = e.balance(2);
        let out = m.sell(&mut e, &player(2), &mut bag, &[ITEM]);
        assert!(
            out.iter()
                .any(|o| matches!(o, Out::Reply(s) if s.contains("196 coins")))
        );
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
        m.place(
            &mut e,
            &player(1),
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
        let (m, mut e, _) = setup("expiry-isolated");
        post(&m, &mut e, 1, true, 1, 200);
        post(&m, &mut e, 2, true, 1, 200);
        e.remove_account_for_test(1);
        e.now = 72 * 3_600_000;
        e.expire_orders().unwrap();
        assert!(e.orders.bids.contains_key(&1));
        assert!(!e.orders.bids.contains_key(&2));
    }

    #[test]
    fn partial_take_restores_items_and_leaves_the_crossing_bid_intact() {
        let (m, mut e, _) = setup("partial-take");
        post(&m, &mut e, 1, true, 5, 200);
        let before = e.orders.clone();
        let mut bag = Inventory::new(5);
        bag.take_limit = 2;
        bag.writable = 1;
        assert!(
            m.place(&mut e, &player(2), &mut bag, order(false, ITEM, 5, 180))
                .is_err()
        );
        assert_eq!((bag.count, e.orders.waiting(2)), (4, 1));
        assert_eq!(e.orders.bids, before.bids);
        assert_eq!(e.orders.waiting(1), 0);
        assert_eq!(e.balance(2), 100_000);
    }

    #[test]
    fn failed_settlement_returns_the_whole_offer_and_does_not_publish_a_fill() {
        let (m, mut e, _) = setup("failed-settlement");
        post(&m, &mut e, 1, true, 2, 200);
        let before = e.orders.clone();
        let mut bag = Inventory::new(5);
        let error = m
            .place(&mut e, &player(99), &mut bag, order(false, ITEM, 5, 180))
            .unwrap_err();
        assert_eq!(error, "Unknown account.");
        assert_eq!(bag.count, 5);
        assert_eq!(e.orders, before);
        assert!(!e.flows().burned.contains_key("order_tax"));
    }

    #[test]
    fn cancelled_offer_partial_claim_and_failed_give_preserve_mail() {
        let (mut m, mut e, _) = setup("claim");
        post(&m, &mut e, 1, false, 10, 190);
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
        let (m, mut e, path) = setup("restart");
        post(&m, &mut e, 1, true, 3, 190);
        post(&m, &mut e, 2, false, 9, 210);
        post(&m, &mut e, 3, false, 1, 180);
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
            order(false, ITEM, 2, 100),
            order(true, ITEM, 1, 300),
            order(false, "minecraft:shulker_box", 1, 100),
            order(true, STONE, 1, 1),
        ] {
            assert!(m.place(&mut e, &me, &mut bag, bad).is_err());
        }
        m.config.orders.max_orders_per_player = 1;
        post(&m, &mut e, 1, true, 1, 180);
        assert!(
            m.place(&mut e, &me, &mut bag, order(false, ITEM, 1, 200))
                .is_err()
        );
        assert_eq!(bag.count, 5);
        assert_eq!(e.balance(1), 99_820);
    }
}
