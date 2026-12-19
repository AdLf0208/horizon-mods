//! Limit orders, custody and executable quotes. The SMP state lock covers quoting,
//! inventory checks and settlement. Only the NPC leg advances the market curve.
use crate::{
    smp_economy::{DAY_MS, Economy, MAX_AMOUNT, Out, Player},
    smp_market::{Bag, Counts, Market, item_name, title_name, valid_id},
    smp_market_prices::{Book, base_mid},
    smp_store::{parse_uuid, uuid_string},
    smp_style,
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
        if !self.buy && tax > 0 {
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
                "Order cancelled. Refunded {}.",
                self.money(refund)
            )));
        }
        let name = title_name(&item);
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
            if left == 0 {
                Ok(smp_style::ok(format!(
                    "Offer cancelled. Returned {given}× {name}."
                )))
            } else if given > 0 {
                Ok(smp_style::line_with_button(
                    format!("Offer cancelled. Returned {given}× {name} ({left} left)."),
                    smp_style::GREEN,
                    "Claim",
                    "/order claim",
                    "Click to claim waiting items",
                ))
            } else {
                Ok(smp_style::line_with_button(
                    format!("Offer cancelled. {left}× {name} waiting to claim."),
                    smp_style::GOLD,
                    "Claim",
                    "/order claim",
                    "Click to claim waiting items",
                ))
            }
        } else {
            Ok(smp_style::line_with_button(
                format!("Offer cancelled. {qty}× {name} waiting to claim."),
                smp_style::GOLD,
                "Claim",
                "/order claim",
                "Click to claim waiting items",
            ))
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
        let owner = uuid_string(who);
        let Some(mail) = self.orders.mail.get_mut(&owner) else {
            return smp_style::info("Nothing waiting to claim.");
        };
        let mut claimed_items: Vec<String> = Vec::new();
        let mut claimed_total = 0u64;
        for m in mail.iter_mut() {
            let room = bag.room(&m.item);
            let n = m.qty.min(u64::from(room)) as u32;
            if n > 0 {
                let given = bag.give(&m.item, n).min(n);
                if given > 0 {
                    m.qty -= u64::from(given);
                    claimed_total += u64::from(given);
                    claimed_items.push(format!("{given}× {}", title_name(&m.item)));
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
        } else if remaining == 0 {
            smp_style::ok(format!("Claimed {}.", claimed_items.join(", ")))
        } else {
            smp_style::line_with_button(
                format!(
                    "Claimed {} ({remaining} left — free space to claim the rest).",
                    claimed_items.join(", ")
                ),
                smp_style::GREEN,
                "Claim",
                "/order claim",
                "Click to claim waiting items",
            )
        }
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
            (true, p.buy, "Buy", "green", "available"),
            (false, p.sell, "Sell", "gold", "wanted"),
        ] {
            let makers = economy
                .filter(|_| self.config.orders.enabled)
                .map(|e| e.orders.makers(buy, item, who, now))
                .unwrap_or_default();
            let mut prices = makers
                .into_iter()
                .map(|o| {
                    let net = if buy {
                        o.unit_price
                    } else {
                        net_unit_price(o.unit_price, self.config.orders.tax_percent)
                    };
                    (net, u64::from(o.remaining_qty))
                })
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
            } else if !buy && self.base(item).sell > 0 {
                "under a coin each (stacks pool)".into()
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
        let Request {
            who,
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
        let npc_open = (if buy { base.buy } else { base.sell }) > 0;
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
        let makers = e.orders.makers(buy, item, who, e.now);
        let mut left = qty;
        let mut npc = 0;
        for o in makers {
            if left == 0 {
                break;
            }
            let maker_net = net_unit_price(o.unit_price, self.config.orders.tax_percent);
            match route {
                Route::Limit(p) if (buy && o.unit_price > p) || (!buy && maker_net < p) => break,
                Route::Delivery(id) if o.id != id => continue,
                _ => {}
            }
            if buy && npc_left > 0 {
                // A tie goes to the resting offer. The maximum NPC prefix
                // only grows as the sorted asks become more expensive.
                let end = buy_prefix(npc + npc_left.min(left), o.unit_price - 1);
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
                let payout = net_unit_price(o.unit_price * fill, self.config.orders.tax_percent);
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
                let shortfall = o.unit_price * i64::from(self.config.orders.tax_percent.min(99))
                    - (o.unit_price - limit) * 100;
                if shortfall > 0 {
                    n = n.min((99 / shortfall) as u32);
                }
            }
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

    fn npc_sale_limit(&self, e: &Economy, who: u128, item: &str, qty: u32, played: i64) -> u32 {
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
            // the price of another member of the same recipe family.
            scratch
                .items
                .entry(item.clone())
                .or_insert_with(|| crate::smp_market_prices::Track {
                    factor: self.book.factor(&item),
                    ..Default::default()
                });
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
        &mut self,
        e: &mut Economy,
        me: &Player,
        bag: &mut dyn Bag,
        order: NewOrder,
        command: &str,
        played: i64,
    ) -> Result<Vec<Out>, String> {
        let pending = self.pending_orders.remove(&me.uuid);
        let NewOrder {
            buy,
            ref item,
            qty,
            price,
        } = order;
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
        let owner = uuid_string(me.uuid);
        if buy && e.balance(me.uuid) < value {
            return Err(format!("You need {} for escrow.", e.money(value)));
        }
        if !buy && bag.count(item) < qty {
            return Err("Not enough plain, unquarantined items.".into());
        }
        let q = self.route(
            e,
            &self.book,
            Request {
                who: me.uuid,
                item,
                qty,
                buy,
                route: Route::Limit(price),
            },
            if buy {
                qty
            } else {
                self.npc_sale_limit(e, me.uuid, item, qty, played)
            },
        );
        let remaining = qty - q.qty;
        if q.total > MAX_AMOUNT {
            return Err("Fill too large. Place a smaller order.".into());
        }
        if remaining > 0
            && e.orders
                .entries(e.now)
                .filter(|(_, o)| o.owner == owner)
                .count()
                >= config.max_orders_per_player
        {
            return Err("Order limit reached. Cancel an order first.".into());
        }
        let crossing = q.qty > 0;
        if (crossing || value >= 10_000)
            && !pending.is_some_and(|p| p.matches(&order, command, crossing, e.now))
        {
            let confirmation = Confirmation {
                order,
                command: command.to_owned(),
                crossing,
                created_ms: e.now,
            };
            let preview = confirmation.preview(e, value, &q);
            self.pending_orders.insert(me.uuid, confirmation);
            return Ok(preview);
        }
        let mut changes = Settlement::default();
        let mut next = e.orders.clone();
        let mut out = changes.fill(&mut next, &owner, &q, buy, e);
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
            out.push(Out::Reply(format!(
                "Order #{id}: {remaining} {} @ {}.",
                item_name(item),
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
        let taken = if buy { 0 } else { bag.take(item, qty) };
        if !buy && taken != qty {
            e.return_items(me.uuid, bag, item, taken);
            return Err("Inventory changed. Offer cancelled.".into());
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
        Ok(out)
    }
}

pub(crate) struct Confirmation {
    order: NewOrder,
    command: String,
    crossing: bool,
    created_ms: i64,
}

impl Confirmation {
    fn matches(&self, order: &NewOrder, command: &str, crossing: bool, now: i64) -> bool {
        // A preview of a resting order cannot authorize a new immediate fill.
        &self.order == order
            && self.command == command
            && (self.crossing || !crossing)
            && (0..=15_000).contains(&now.saturating_sub(self.created_ms))
    }

    fn preview(&self, e: &Economy, value: i64, quote: &Quote) -> Vec<Out> {
        let o = &self.order;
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
        if self.crossing {
            let fees = if !o.buy && !quote.players.is_empty() {
                " after fees"
            } else {
                ""
            };
            out.push(Out::Styled(
                format!(
                    "{} of {} would fill immediately for {}{fees} at current prices.",
                    quote.qty,
                    o.qty,
                    e.money(quote.total)
                ),
                "green",
            ));
            out.push(Out::Styled(format!(
                "Fill at the best prices within your limit and list any remainder at {limit} each."
            ), "gray"));
        } else {
            let held = if o.buy {
                e.money(value)
            } else {
                format!("{} {}", o.qty, item_name(&o.item))
            };
            out.push(Out::Styled(
                format!("This order will reserve {held} until filled or cancelled."),
                "gray",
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

#[derive(Clone, PartialEq)]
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

    #[test]
    fn worth_and_market_share_one_net_price_and_depth_per_side() {
        let (mut m, mut e, _) = setup("price-lines");
        let npc = vec![
            ("Buy: 241 coins each".into(), "green"),
            ("Sell: 159 coins each".into(), "gold"),
        ];
        assert_eq!(m.price_lines(Some(&e), ITEM, 4, e.now), npc);
        post(&mut m, &mut e, 1, false, 6, 195);
        post(&mut m, &mut e, 2, false, 4, 195);
        post(&mut m, &mut e, 3, true, 10, 185);
        let prices = m.price_lines(Some(&e), ITEM, 4, e.now);
        assert_eq!(
            prices,
            [
                (
                    "Buy: 195 coins each (10 available, then 241)".into(),
                    "green"
                ),
                ("Sell: 180 coins each (10 wanted, then 159)".into(), "gold"),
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
    fn self_trades_skip_both_sides() {
        let (mut m, mut e, _) = setup("self");
        post(&mut m, &mut e, 1, false, 4, 180);
        post(&mut m, &mut e, 1, true, 4, 200);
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
        assert_eq!(prices[1], ("Sell: 196 coins each".into(), "gold"));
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
            order(false, "minecraft:shulker_box", 1, 100),
            order(true, STONE, 1, 1),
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
        let buy_lore = buy.lore(&e);
        assert!(
            buy_lore
                .iter()
                .all(|(line, _)| !line.contains("Seller tax")),
            "{buy_lore:?}"
        );

        post(&mut m, &mut e, 2, true, 4, 190);
        let mut counts = Counts::default();
        counts.give(ITEM, 2);
        let sale = m.sale_quote(&e, 1, &counts, 0, None);
        let sell_lore: Vec<_> = sale.lines.iter().flat_map(|q| q.lore(&e)).collect();
        assert!(
            sell_lore
                .iter()
                .any(|(line, color)| line.contains("Seller tax:") && *color == "gold"),
            "{sell_lore:?}"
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
        assert_eq!(text, "Claimed 50× Iron Ingot.");
        assert!(!text.contains("0 waiting"));
        assert!(!text.contains("minecraft:"));

        // Partial claim when inventory is tight includes remaining count and clickable [Claim].
        e.mail_plain(1, "minecraft:iron_ingot", 100);
        let mut small_bag = Inventory::new(0);
        small_bag.space = 64;
        let partial = e.claim_orders_out(1, &mut small_bag);
        assert!(
            partial.plain().contains("Claimed 64× Iron Ingot"),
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
        assert!(out.plain().contains("Returned 6× Diamond"), "{out:?}");
        assert!(out.plain().contains("4 left"), "{out:?}");
        assert!(out.plain().contains("[Claim]"), "{out:?}");

        // Full inventory room returns everything directly with zero mail waiting.
        post(&mut m, &mut e, 1, false, 5, 220);
        let id2 = e.orders.entries(e.now).next().unwrap().1.id;
        let mut roomy = Inventory::new(0);
        let out2 = e.cancel_order_to_bag(1, id2, Some(&mut roomy)).unwrap();
        assert_eq!(roomy.count, 5);
        assert_eq!(e.orders.waiting(1), 4); // only the earlier 4 overflow
        assert_eq!(out2.plain(), "Offer cancelled. Returned 5× Diamond.");
    }
}
