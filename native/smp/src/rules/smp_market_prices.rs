// The market's moving prices (smp_market's `dynamic`): each item has one
// base price (config.json's `buy`, the same as its `sell` when the market
// trades it both ways), a factor that scales it, and a history. A purchase
// pushes the factor up and a sale down, at once, by an elasticity per item
// (rare, dear items move faster than common ones). A trade of n items costs
// the area under the price along the way it moves the price (`fill`): the
// same curve both ways above `buy_min_factor`, so there a sale exactly
// retraces a purchase, and a round trip earns nothing, whoever trades and
// however the price was pushed. Below `buy_min_factor` a purchase is priced
// at that floor instead, so a glut that crashes the sell price never makes
// buying cheap (a round trip that crosses the floor loses the difference).
// A sale trades the fewest items still paying the batch's whole payout:
// no trailing item adding no whole coin is taken, and nothing at all
// when the batch pays 0 coins (see `fill`). Within a minute the price moves at most `max_minute_move_percent`
// from where the minute began: the rest of a trade waits for the next minute
// (never priced flat: buying slowly while the price drifts back, then
// dumping at a flat edge, would earn). At `min_factor`..`max_factor` the
// price stops and a trade goes at that bound, the least the market ever pays
// or the most it ever asks. Between trades the factor drifts back toward
// 1 (mean reversion). Items made of one another (`smp_recipes`) share one
// factor, with an elasticity by value, so crafting can't beat the market. The
// history: one point a minute for 24 h, one an hour for 30 days
// (`market_prices.json`), the day's movers and news (`summary`). No game types. Added
// to the game as `game::smp_market_prices`; also a module of this crate, for
// its tests.

use super::smp_market::Price;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 3_600_000;
/// Points kept: a day of minutes, 30 days of hours.
pub const MINUTES: usize = 1440;
pub const HOURS: usize = 720;

/// The least share of its base price the market pays (since 0.33, with no
/// daily sale caps: an item sold without end falls to it and stays there
/// while the selling goes on).
pub const MIN_FACTOR: f64 = 0.2;
/// The least share of its base price the market asks when buying is priced
/// (default): a dumped item is still asked at its base price, so a selling
/// glut never turns `/market` into a clearance bin.
pub const BUY_MIN_FACTOR: f64 = 1.0;
/// The default floor before 0.33: a config that still has it gets
/// `MIN_FACTOR` (`smp_market::migrate`).
pub const OLD_MIN_FACTOR: f64 = 0.6;
/// The most items that move a price 1% (unless `depth` says otherwise): the
/// cheap items farms make reach the floor within 10,000 sold.
pub const MAX_DEPTH: f64 = 50.0;

/// `config.json`'s `market.dynamic`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dynamic {
    pub enabled: bool,
    pub min_factor: f64,
    pub max_factor: f64,
    /// The least share of its base price a purchase is priced at, however
    /// far the factor has been sold below it (clamped between `min_factor`
    /// and `max_factor` by `validate`): sells keep the full curve, buys
    /// never go below this.
    pub buy_min_factor: f64,
    /// How long the factor takes to come halfway back to 1.
    pub half_life_hours: f64,
    /// Unused since 0.29 (trades move the price at once, along one curve):
    /// kept so older configs read the same.
    pub max_trade_impact_percent: f64,
    pub max_player_impact_percent: f64,
    /// How far the price may move within one minute (either way).
    pub max_minute_move_percent: f64,
    /// How far the market's prices sit either side of the mid price, in percent: it asks the mid
    /// plus this to sell and pays the mid minus this to buy. 20 makes what it asks 50% more than
    /// what it pays.
    pub spread_percent: f64,
    /// Items that move the price 1%, by item (else from its price: dear
    /// items move faster).
    pub depth: BTreeMap<String, f64>,
    /// A day's supply change that makes news, and the least volume for it.
    pub news_percent: f64,
    pub news_min_volume: u64,
}

impl Default for Dynamic {
    fn default() -> Self {
        Self {
            enabled: true,
            min_factor: MIN_FACTOR,
            max_factor: 1.6,
            buy_min_factor: BUY_MIN_FACTOR,
            half_life_hours: 6.0,
            max_trade_impact_percent: 2.0,
            max_player_impact_percent: 2.0,
            max_minute_move_percent: 5.0,
            spread_percent: 20.0,
            depth: BTreeMap::new(),
            news_percent: 30.0,
            news_min_volume: 64,
        }
    }
}

impl Dynamic {
    /// Its numbers made sane: factors around 1, caps positive.
    pub fn validate(&mut self) {
        let ok = |v: f64, lo: f64, hi: f64, d: f64| if v.is_finite() { v.clamp(lo, hi) } else { d };
        let d = Dynamic::default();
        // The sell floor may now go to 1% of base: with the payout stop in
        // `fill`, a sale still never takes an item adding no whole coin
        // instead of printing the flat-floor price for ever.
        self.min_factor = ok(self.min_factor, 0.01, 1.0, d.min_factor);
        self.max_factor = ok(self.max_factor, 1.0, 20.0, d.max_factor);
        self.buy_min_factor = ok(self.buy_min_factor, 0.01, 20.0, d.buy_min_factor)
            .clamp(self.min_factor, self.max_factor);
        self.half_life_hours = ok(self.half_life_hours, 0.1, 24.0 * 30.0, d.half_life_hours);
        self.max_trade_impact_percent = ok(
            self.max_trade_impact_percent,
            0.0,
            50.0,
            d.max_trade_impact_percent,
        );
        self.max_player_impact_percent = ok(
            self.max_player_impact_percent,
            0.0,
            50.0,
            d.max_player_impact_percent,
        );
        self.max_minute_move_percent = ok(
            self.max_minute_move_percent,
            0.0,
            50.0,
            d.max_minute_move_percent,
        );
        self.spread_percent = ok(self.spread_percent, 0.0, 90.0, d.spread_percent);
        self.depth.retain(|_, v| v.is_finite() && *v > 0.0);
    }
}

/// Honest time-to-sell estimate for a Sell Offer, derived from actual 24h buyer demand
/// and active offers queued at or below the target price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SellTime {
    /// Expected to fill in under 1 hour.
    UnderHour,
    /// Expected to fill in `1..=23` hours.
    Hours(u64),
    /// Expected to fill in `1..=7` days.
    Days(u64),
    /// Very slow relative to expiry (> 7 days) or zero recent buyers.
    Slow { no_buyers: bool },
}

impl SellTime {
    pub fn estimate(qty: u32, queue_ahead: u64, bought_24h: u64) -> Self {
        if bought_24h == 0 {
            return Self::Slow { no_buyers: true };
        }
        let total = queue_ahead.saturating_add(u64::from(qty));
        let hours = (total as f64) * 24.0 / (bought_24h as f64);
        if hours < 1.0 {
            Self::UnderHour
        } else if hours < 24.0 {
            Self::Hours((hours.ceil() as u64).clamp(1, 23))
        } else if hours <= 168.0 {
            Self::Days(((hours / 24.0).ceil() as u64).clamp(1, 7))
        } else {
            Self::Slow { no_buyers: false }
        }
    }

    /// Compact estimate for per-item lines (e.g. `< 1h`, `~3h`, `~2d`, `slow`).
    pub fn short(self) -> String {
        match self {
            Self::UnderHour => "< 1h".into(),
            Self::Hours(h) => format!("~{h}h"),
            Self::Days(d) => format!("~{d}d"),
            Self::Slow { .. } => "slow".into(),
        }
    }

    /// Full honest phrase for summary lines.
    pub fn label(self) -> String {
        match self {
            Self::UnderHour => "< 1h".into(),
            Self::Hours(h) => format!("~{h}h"),
            Self::Days(d) => format!("~{d}d"),
            Self::Slow { no_buyers: true } => "Slow demand · no recent buyers".into(),
            Self::Slow { no_buyers: false } => "Slow demand · may take days".into(),
        }
    }

    pub fn color(self) -> &'static str {
        match self {
            Self::UnderHour | Self::Hours(_) => "aqua",
            Self::Days(_) => "gray",
            Self::Slow { .. } => "yellow",
        }
    }

    /// Rank for taking the slowest (most conservative) estimate in a batch.
    pub fn rank(self) -> u64 {
        match self {
            Self::UnderHour => 0,
            Self::Hours(h) => h,
            Self::Days(d) => d * 24,
            Self::Slow { no_buyers: false } => 10_000,
            Self::Slow { no_buyers: true } => 20_000,
        }
    }
}

/// One point of history: its start (ms), the closing reference price, the items
/// traded (both sides) and the items players sold.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "(i64, f64, u32, u32)", into = "(i64, f64, u32, u32)")]
pub struct Point {
    pub t: i64,
    pub price: f64,
    pub volume: u32,
    pub sold: u32,
}

impl From<(i64, f64, u32, u32)> for Point {
    fn from((t, price, volume, sold): (i64, f64, u32, u32)) -> Self {
        Self {
            t,
            price,
            volume,
            sold,
        }
    }
}

impl From<Point> for (i64, f64, u32, u32) {
    fn from(p: Point) -> Self {
        (p.t, (p.price * 100.0).round() / 100.0, p.volume, p.sold)
    }
}

/// Which history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    Minute,
    Hour,
}

/// The price of one now (`mid`), and what one costs to buy and one brings
/// when sold, in whole coins (the price moves a little as a trade goes, and
/// coins round against the trader).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quote {
    pub mid: f64,
    pub buy: i64,
    pub sell: i64,
}

/// One item's moving price.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    pub factor: f64,
    pub minutes: Vec<Point>,
    pub hours: Vec<Point>,
    // Aligned to the newest points. Older books have only reference prices.
    // Keep the four-field point arrays readable by previous servers.
    pub minute_quotes: Vec<(i64, i64)>,
    pub hour_quotes: Vec<(i64, i64)>,
    /// The log of the factor when this minute began (the minute's band is
    /// around it).
    pub open: f64,
    /// This minute's volume and sales.
    pub volume: u32,
    pub sold: u32,
    /// The hour being summed.
    pub hour_volume: u32,
    pub hour_sold: u32,
    /// P2P order-book buyer fills over the last 24h (`(minute_ms, qty)`), kept
    /// separate from NPC curve `volume`/`sold` so NPC elasticity invariants hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub p2p_buys: Vec<(i64, u32)>,
}

/// `market_prices.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Book {
    pub items: BTreeMap<String, Track>,
    /// The start of the minute the flows are for.
    pub minute: i64,
    /// The UTC day the last summary was for.
    pub summary_day: i64,
    /// The last daily summary's lines (for the web page and Kira).
    pub last_summary: Vec<String>,
    /// The base price each item's history is quoted in (since 0.29).
    pub bases: BTreeMap<String, f64>,
    /// Per-player UTC-day sold item counts for `market.guard.daily_items`:
    /// uuid -> (utc_day, item_id -> count).
    pub guard_daily: BTreeMap<String, (i64, BTreeMap<String, u32>)>,
    /// Per-player UTC-hour market sale coin earnings for `market.guard.warn_coins_per_hour`:
    /// uuid -> (utc_hour, coins_earned).
    pub guard_hourly: BTreeMap<String, (i64, i64)>,
}

/// What `value` coins of a purchase cost in whole coins (rounded up; a
/// hundredth of a coin forgiven, so a whole price stays whole).
pub fn to_pay(value: f64) -> i64 {
    (value - 0.01).ceil().max(0.0) as i64
}

/// What `value` coins of a sale bring in whole coins (rounded down).
pub fn to_get(value: f64) -> i64 {
    (value + 0.01).floor().max(0.0) as i64
}

/// One price for an item the market both buys and sells at `buy` and `sell`
/// (before 0.29 they differed): their geometric mean, whole, at least 1.
pub fn one_price(buy: i64, sell: i64) -> i64 {
    match (buy > 0, sell > 0) {
        (true, true) => ((buy as f64 * sell as f64).sqrt().round() as i64).max(1),
        (true, false) => buy,
        _ => sell.max(0),
    }
}

/// The base mid price of an item priced `buy` and `sell`.
pub fn base_mid(buy: i64, sell: i64) -> f64 {
    match (buy > 0, sell > 0) {
        (true, true) => (buy as f64 + sell as f64) / 2.0,
        (true, false) => buy as f64,
        _ => sell as f64,
    }
}

/// What a purchase (`buy`) or a sale is worth against the mid price: the spread on its side.
fn side(config: &Dynamic, buy: bool) -> f64 {
    let spread = config.spread_percent / 100.0;
    if buy { 1.0 + spread } else { 1.0 - spread }
}

/// The buy floor as a factor (a config `validate` has not clamped could
/// still hold anything: a non-positive floor is no floor at all).
fn buy_min(config: &Dynamic) -> f64 {
    if config.buy_min_factor > 0.0 && config.buy_min_factor.is_finite() {
        config.buy_min_factor
    } else {
        0.0
    }
}

/// The area under the buy curve from `s0` to `s1` (`s1 >= s0`), in items:
/// the price along the way is `mid * max(e^s, floor)`, integrated exactly
/// (`ds/delta` items per log step), so below the floor every unit goes at
/// `floor` and above it at the curve, which a purchase pushes up through.
fn buy_curve(mid: f64, delta: f64, s0: f64, s1: f64, floor: f64) -> f64 {
    if s1 <= s0 || delta <= 0.0 {
        return 0.0;
    }
    let sb = if floor > 0.0 {
        floor.ln()
    } else {
        f64::NEG_INFINITY
    };
    let floored = (s1.min(sb) - s0).max(0.0) / delta * mid * floor;
    let lo = s0.max(sb);
    let curve = if s1 > lo {
        mid / delta * (s1.exp() - lo.exp())
    } else {
        0.0
    };
    floored + curve
}

impl Book {
    fn track(&mut self, id: &str) -> &mut Track {
        self.items.entry(id.to_owned()).or_insert_with(|| Track {
            factor: 1.0,
            ..Track::default()
        })
    }

    /// The factor now (1 for an item never traded).
    pub fn factor(&self, id: &str) -> f64 {
        self.items
            .get(id)
            .map_or(1.0, |t| if t.factor > 0.0 { t.factor } else { 1.0 })
    }

    /// The price now of an item based at `mid` (one unit moving its log
    /// factor `delta`): one, and what one costs and brings.
    pub fn quote(&self, config: &Dynamic, id: &str, mid: f64, delta: f64) -> Quote {
        Quote {
            mid: mid * self.factor(id),
            buy: to_pay(self.one(config, id, mid, delta, true)),
            sell: to_get(self.one(config, id, mid, delta, false)),
        }
    }

    /// One unit's value now along the curve (within the bounds; the
    /// minute's band aside, so a side the band has closed still shows what
    /// its next one goes for). A buy is priced at the curve floored at
    /// `buy_min_factor` (`buy_curve`), a sell on the plain curve, so a buy
    /// is always at least the matching sell: the floored curve is never
    /// below the plain one, the upward interval never below the downward
    /// one at the same price, and `1 + spread >= 1 - spread > 0`.
    fn one(&self, config: &Dynamic, id: &str, mid: f64, delta: f64, buy: bool) -> f64 {
        let s0 = self.factor(id).ln();
        if buy {
            let floor = buy_min(config);
            if delta <= 0.0 {
                return mid * s0.exp().max(floor) * side(config, true);
            }
            let s1 = (s0 + delta).min(config.max_factor.ln().max(s0));
            let travel = (s1 - s0).max(0.0);
            let value = buy_curve(mid, delta, s0, s1, floor)
                + (1.0 - travel / delta).max(0.0) * mid * s1.exp().max(floor);
            return value * side(config, true);
        }
        let s1 = (s0 - delta).max(config.min_factor.ln().min(s0));
        let value = if delta <= 0.0 || s1 == s0 {
            mid * s0.exp()
        } else {
            mid / delta * (s1.exp() - s0.exp()).abs()
                + (1.0 - (s1 - s0).abs() / delta).max(0.0) * mid * s1.exp()
        };
        value * side(config, false)
    }

    /// Items that move `id` (based at `mid`) by 1%.
    pub fn depth(config: &Dynamic, id: &str, mid: f64) -> f64 {
        config
            .depth
            .get(id)
            .copied()
            .unwrap_or_else(|| (400.0 / mid.max(0.01)).clamp(2.0, MAX_DEPTH))
    }

    /// How far one of `id` (based at `mid`) moves the log of its factor.
    pub fn unit_move(config: &Dynamic, id: &str, mid: f64) -> f64 {
        0.01 / Self::depth(config, id, mid)
    }

    /// The area under the curve for `qty` (possibly fractional, e.g. recipe
    /// decomposition of planks into logs) without stopping: a buy on the
    /// floored curve (`buy_curve`), a sell on the plain curve down to
    /// `min_factor`, each side then against the mid by the spread. At a bound
    /// the price stops and the rest of `qty` goes at it. Returns `(value, s1)`.
    pub(crate) fn fill_curve_f64(
        &self,
        config: &Dynamic,
        id: &str,
        mid: f64,
        delta: f64,
        qty: f64,
        buy: bool,
    ) -> (f64, f64) {
        let s0 = self.factor(id).ln();
        if qty <= 0.0 || !qty.is_finite() {
            return (0.0, s0);
        }
        let sign = if buy { 1.0 } else { -1.0 };
        let spread = side(config, buy);
        let floor = buy_min(config);
        // How far the price may still go: to its bound. Trading never stops short of it, and
        // the minute's drift back is all that moves it against the trader.
        let bound = if buy {
            config.max_factor.ln() - s0
        } else {
            s0 - config.min_factor.ln()
        };
        if delta <= 0.0 {
            let each = if buy {
                mid * s0.exp().max(floor)
            } else {
                mid * s0.exp()
            };
            return (qty * each * spread, s0);
        }
        let reach = (qty * delta).min(bound.max(0.0));
        let s1 = s0 + sign * reach;
        let curve = if buy {
            buy_curve(mid, delta, s0, s1, floor)
        } else {
            mid / delta * (s1.exp() - s0.exp()).abs()
        };
        let at = if buy { s1.exp().max(floor) } else { s1.exp() };
        let flat = (qty - reach / delta).max(0.0) * mid * at;
        ((curve + flat) * spread, s1)
    }

    /// The area under the curve for exactly `n` (no stopping): delegates to
    /// [`Self::fill_curve_f64`].
    pub(crate) fn fill_curve(
        &self,
        config: &Dynamic,
        id: &str,
        mid: f64,
        delta: f64,
        n: u32,
        buy: bool,
    ) -> (f64, f64) {
        self.fill_curve_f64(config, id, mid, delta, f64::from(n), buy)
    }

    /// Largest purchase prefix where no additional whole-coin charge exceeds
    /// the limit. Orders can request billions of units. The unrounded cost
    /// minus the limit budget is convex, so find its minimum, then the end
    /// of the rounded minimum plateau (the next coin would exceed the limit).
    pub(crate) fn buy_prefix(
        &self,
        config: &Dynamic,
        id: &str,
        mid: f64,
        delta: f64,
        qty: u32,
        limit: i64,
    ) -> u32 {
        let cost = |n| self.fill_curve(config, id, mid, delta, n, true).0;
        let (mut lo, mut hi) = (0, qty);
        while lo < hi {
            let n = lo + (hi - lo) / 2;
            if cost(n + 1) - cost(n) <= limit as f64 {
                lo = n + 1;
            } else {
                hi = n;
            }
        }
        let excess = |n| to_pay(cost(n)) - i64::from(n) * limit;
        let minimum = excess(lo);
        hi = qty;
        while lo < hi {
            let n = lo + (hi - lo).div_ceil(2);
            if excess(n) == minimum {
                lo = n;
            } else {
                hi = n - 1;
            }
        }
        lo
    }

    /// How many of `n` sold now to take: the fewest whose whole-coin
    /// payout (`to_get` of the curve area) equals selling all `n`. The
    /// payout for `k` items is the integral of a positive curve, floored
    /// to whole coins, so it never falls as `k` grows and `n` itself
    /// always reaches the target: the smallest such `k` is exact by
    /// binary search. Trailing items that add no whole coin are never
    /// taken, and when the whole batch pays 0 coins nothing is taken at
    /// all — while a stack whose items are each worth a fraction of a
    /// coin still sells, pooling to its full payout.
    fn sell_prefix(&self, config: &Dynamic, id: &str, mid: f64, delta: f64, n: u32) -> u32 {
        let total = |k: u32| to_get(self.fill_curve(config, id, mid, delta, k, false).0);
        let target = total(n);
        if target == 0 {
            return 0;
        }
        let (mut lo, mut hi) = (1u64, u64::from(n));
        while lo < hi {
            let m = (lo + hi) / 2;
            if total(m as u32) == target {
                hi = m;
            } else {
                lo = m + 1;
            }
        }
        lo as u32
    }

    /// What `n` of `id` (based at `mid`, each moving the log factor by
    /// `delta`) are worth bought (`buy`) or sold now: the area under the
    /// price as the trade moves it, exactly, so the same items sold back
    /// retrace it above the buy floor, each side against the mid by the
    /// spread. A buy trades all `n`. A sell trades only the fewest items
    /// paying the whole batch's payout (`sell_prefix`): trailing items
    /// adding no whole coin — and a batch paying 0 coins in all — stay
    /// with the caller, never taken for nothing. At a bound the price
    /// stops and the rest of a buy goes at it. The value, the log factor
    /// after, and how many of the `n` go.
    pub fn fill(
        &self,
        config: &Dynamic,
        id: &str,
        mid: f64,
        delta: f64,
        n: u32,
        buy: bool,
    ) -> (f64, f64, u32) {
        if buy {
            let (value, s1) = self.fill_curve(config, id, mid, delta, n, buy);
            return (value, s1, n);
        }
        let done = self.sell_prefix(config, id, mid, delta, n);
        let (value, s1) = self.fill_curve(config, id, mid, delta, done, false);
        (value, s1, done)
    }

    /// A trade of `n` of `id` (based at `mid`, `delta` a unit) now: its
    /// value (`fill` — a sell may trade fewer than `n`, see there), the
    /// factor moved at once for `id` and every item in `family` (the items
    /// it is made of or into) by what traded, the volume counted.
    #[allow(
        clippy::too_many_arguments,
        reason = "one trade's facts, read in one place"
    )]
    pub fn trade(
        &mut self,
        config: &Dynamic,
        id: &str,
        family: &[String],
        mid: f64,
        delta: f64,
        n: u32,
        buy: bool,
    ) -> f64 {
        let (value, s1, done) = self.fill(config, id, mid, delta, n, buy);
        let factor = s1.exp();
        self.track(id).factor = factor;
        for other in family {
            self.track(other).factor = factor;
        }
        let t = self.track(id);
        t.volume = t.volume.saturating_add(done);
        t.hour_volume = t.hour_volume.saturating_add(done);
        if !buy {
            t.sold = t.sold.saturating_add(done);
            t.hour_sold = t.hour_sold.saturating_add(done);
        }
        value
    }

    /// Commits a continuous (possibly fractional) trade of `qty` units of `id`
    /// onto its curve and family, used when recipe-linked derived sales push
    /// volume onto their base ingredients.
    #[allow(
        clippy::too_many_arguments,
        reason = "one trade's facts, read in one place"
    )]
    pub(crate) fn trade_f64(
        &mut self,
        config: &Dynamic,
        id: &str,
        family: &[String],
        mid: f64,
        delta: f64,
        qty: f64,
        buy: bool,
    ) -> f64 {
        if qty <= 0.0 || !qty.is_finite() {
            return 0.0;
        }
        let (value, s1) = self.fill_curve_f64(config, id, mid, delta, qty, buy);
        let factor = s1.exp();
        self.track(id).factor = factor;
        for other in family {
            self.track(other).factor = factor;
        }
        let vol = qty.round().clamp(0.0, f64::from(u32::MAX)) as u32;
        if vol > 0 {
            let t = self.track(id);
            t.volume = t.volume.saturating_add(vol);
            t.hour_volume = t.hour_volume.saturating_add(vol);
            if !buy {
                t.sold = t.sold.saturating_add(vol);
                t.hour_sold = t.hour_sold.saturating_add(vol);
            }
        }
        value
    }

    /// Items made of one another share one factor: each family's takes the
    /// first member's that has one (after a config adds a family).
    /// At load: each minute's band opens where its price is, and a book
    /// from before 0.29 (no `bases`), whose history is quoted in the old
    /// mid of buy and sell (`old`), gets it scaled to the one price of now
    /// (`bases`), so the charts and the moves see no
    /// cliff. The items it scaled, by how much.
    pub fn settle(
        &mut self,
        old: &BTreeMap<String, f64>,
        bases: &BTreeMap<String, f64>,
    ) -> BTreeMap<String, f64> {
        let mut scaled = BTreeMap::new();
        if self.bases.is_empty() {
            for (id, t) in self.items.iter_mut() {
                let (Some(&was), Some(&now)) = (old.get(id), bases.get(id)) else {
                    continue;
                };
                if was > 0.0 && now > 0.0 && (now / was - 1.0).abs() > 1e-9 {
                    let k = now / was;
                    for p in t.minutes.iter_mut().chain(t.hours.iter_mut()) {
                        p.price *= k;
                    }
                    scaled.insert(id.clone(), k);
                }
            }
        }
        for t in self.items.values_mut() {
            t.open = if t.factor > 0.0 { t.factor.ln() } else { 0.0 };
        }
        self.bases = bases.clone();
        scaled
    }

    pub fn link(&mut self, families: &[Vec<String>]) {
        for f in families {
            // The family's lowest factor: joining a family never raises
            // a price, so nobody can buy a dumped member cheap before a
            // deploy and sell it dear after it. A member with no history
            // counts at 1, the factor it prices at now.
            let Some((factor, open)) = f
                .iter()
                .map(|id| match self.items.get(id) {
                    Some(t) if t.factor > 0.0 => (t.factor, t.open),
                    _ => (1.0, 0.0),
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
            else {
                continue;
            };
            for id in f {
                let t = self.track(id);
                t.factor = factor;
                t.open = open;
            }
        }
    }

    /// Close the minute at the supplied prices before opening the next trading band.
    pub fn tick(&mut self, config: &Dynamic, prices: &BTreeMap<String, Price>, now: i64) -> bool {
        let minute = now.div_euclid(MINUTE_MS) * MINUTE_MS;
        if self.minute == 0 {
            self.minute = minute;
            return false;
        }
        if minute <= self.minute {
            return false;
        }
        // After a long stop, one step for the whole gap (the reversion
        // covers it), its point at the last minute.
        let gap = ((minute - self.minute) / MINUTE_MS).max(1) as f64;
        let decay = 0.5f64.powf(gap / (config.half_life_hours * 60.0));
        let (lo, hi) = (config.min_factor.ln(), config.max_factor.ln());
        let closed = self.minute;
        for (id, price) in prices {
            let t = self.track(id);
            let log = (t.factor.max(1e-9).ln() * decay).clamp(lo, hi);
            t.factor = log.exp();
            t.open = log;
            let p = Point {
                t: closed,
                price: price.reference(),
                volume: std::mem::take(&mut t.volume),
                sold: std::mem::take(&mut t.sold),
            };
            let sides = (price.buy, price.sell);
            t.minute_quotes.push(sides);
            t.minutes.push(p);
            if t.minutes.len() > MINUTES {
                let extra = t.minutes.len() - MINUTES;
                t.minutes.drain(..extra);
                t.minute_quotes
                    .drain(..t.minute_quotes.len().saturating_sub(MINUTES));
            }
            let cutoff = minute - 24 * HOUR_MS;
            if !t.p2p_buys.is_empty() {
                t.p2p_buys.retain(|(ts, _)| *ts >= cutoff);
            }
            if minute.div_euclid(HOUR_MS) != closed.div_euclid(HOUR_MS) {
                t.hour_quotes.push(sides);
                t.hours.push(Point {
                    t: closed.div_euclid(HOUR_MS) * HOUR_MS,
                    price: p.price,
                    volume: std::mem::take(&mut t.hour_volume),
                    sold: std::mem::take(&mut t.hour_sold),
                });
                if t.hours.len() > HOURS {
                    let extra = t.hours.len() - HOURS;
                    t.hours.drain(..extra);
                    t.hour_quotes
                        .drain(..t.hour_quotes.len().saturating_sub(HOURS));
                }
            }
        }
        // Items no longer traded go.
        self.items.retain(|id, _| prices.contains_key(id));
        self.minute = minute;
        true
    }

    pub fn history(&self, id: &str, span: Span) -> &[Point] {
        match self.items.get(id) {
            Some(t) => match span {
                Span::Minute => &t.minutes,
                Span::Hour => &t.hours,
            },
            None => &[],
        }
    }

    pub fn chart_history(
        &self,
        id: &str,
        span: Span,
    ) -> impl DoubleEndedIterator<Item = (&Point, Option<Price>)> {
        let points = self.history(id, span);
        let quotes = self.items.get(id).map_or(&[][..], |track| match span {
            Span::Minute => track.minute_quotes.as_slice(),
            Span::Hour => track.hour_quotes.as_slice(),
        });
        points.iter().enumerate().map(move |(i, point)| {
            let quote = quotes.len().checked_sub(points.len() - i).map(|index| {
                let (buy, sell) = quotes[index];
                Price { buy, sell }
            });
            (point, quote)
        })
    }

    /// Records P2P order-book buyer demand without touching the NPC price curve
    /// or NPC `volume`/`sold` counters. Bucketed by minute for bounded size.
    pub fn record_order_buy(&mut self, id: &str, n: u32, now: i64) {
        if n == 0 {
            return;
        }
        let bucket = now.div_euclid(MINUTE_MS) * MINUTE_MS;
        let cutoff = bucket - 24 * HOUR_MS;
        let t = self.track(id);
        t.p2p_buys.retain(|(ts, _)| *ts >= cutoff);
        if let Some((_, qty)) = t.p2p_buys.last_mut().filter(|(ts, _)| *ts == bucket) {
            *qty = qty.saturating_add(n);
        } else {
            t.p2p_buys.push((bucket, n));
        }
    }

    /// Items of `id` bought by players (NPC buys + P2P fills) over the last 24h.
    /// Uses minute precision where available, falling back to hourly history if
    /// minute points don't yet span the full 24 hours.
    pub fn bought_24h(&self, id: &str, now: i64) -> u64 {
        let Some(t) = self.items.get(id) else {
            return 0;
        };
        let since = now - 24 * HOUR_MS;
        let live = u64::from(t.volume.saturating_sub(t.sold));
        let minutes: u64 = t
            .minutes
            .iter()
            .rev()
            .take_while(|p| p.t >= since)
            .map(|p| u64::from(p.volume.saturating_sub(p.sold)))
            .sum();
        let oldest_minute = t.minutes.first().map(|p| p.t).unwrap_or(i64::MAX);
        let earlier_hours: u64 = if oldest_minute > since {
            t.hours
                .iter()
                // An hour the minutes reach into is counted by them.
                .filter(|p| p.t >= since && p.t + HOUR_MS <= oldest_minute)
                .map(|p| u64::from(p.volume.saturating_sub(p.sold)))
                .sum()
        } else {
            0
        };
        let p2p: u64 = t
            .p2p_buys
            .iter()
            .filter(|(ts, _)| *ts >= since)
            .map(|(_, qty)| u64::from(*qty))
            .sum();
        live + minutes + earlier_hours + p2p
    }

    /// Items of `id` traded in the last `hours` (minutes for a day, hours
    /// beyond).
    pub fn volume(&self, id: &str, now: i64, hours: u32) -> u64 {
        let Some(t) = self.items.get(id) else {
            return 0;
        };
        let since = now - i64::from(hours) * HOUR_MS;
        let live = u64::from(t.volume);
        if hours <= 24 {
            return live
                + t.minutes
                    .iter()
                    .rev()
                    .take_while(|p| p.t >= since)
                    .map(|p| u64::from(p.volume))
                    .sum::<u64>();
        }
        live + u64::from(t.hour_volume)
            + t.hours
                .iter()
                .rev()
                .take_while(|p| p.t >= since)
                .map(|p| u64::from(p.volume))
                .sum::<u64>()
    }

    /// Items players sold of `id` between `from` and `to` (hours, then
    /// minutes not yet in an hour).
    fn sold_between(&self, id: &str, from: i64, to: i64) -> u64 {
        let Some(t) = self.items.get(id) else {
            return 0;
        };
        let hours: u64 = t
            .hours
            .iter()
            .filter(|p| p.t >= from && p.t < to)
            .map(|p| u64::from(p.sold))
            .sum();
        let last_hour = t.hours.last().map_or(i64::MIN, |p| p.t + HOUR_MS);
        let minutes: u64 = t
            .minutes
            .iter()
            .filter(|p| p.t >= from.max(last_hour) && p.t < to)
            .map(|p| u64::from(p.sold))
            .sum();
        hours + minutes
    }

    /// The change of `id`'s price over the last `minutes`, in percent (None
    /// without a point that old).
    /// The last price written to `id`'s history, player offers included: what
    /// [`Self::change`] compares with, so both ends are the same price.
    pub fn latest(&self, id: &str) -> Option<f64> {
        Some(self.items.get(id)?.minutes.last()?.price)
    }

    pub fn change(&self, id: &str, now: i64, minutes: u32, price_now: f64) -> Option<f64> {
        let t = self.items.get(id)?;
        let at = now - i64::from(minutes) * MINUTE_MS;
        let then = if minutes <= MINUTES as u32 {
            t.minutes.iter().find(|p| p.t >= at)?
        } else {
            t.hours.iter().find(|p| p.t >= at)?
        };
        (then.price > 0.0).then(|| (price_now / then.price - 1.0) * 100.0)
    }

    /// The day's movers and news, for the chat and Discord: the three
    /// biggest risers and fallers over 24 h (at least 1%), then supply
    /// changes of at least `news_percent` (today's sales against the day
    /// before's, both busy enough). `names`: each item's display name and
    /// mid now.
    pub fn summary(
        &self,
        config: &Dynamic,
        items: &[(String, String, f64)],
        now: i64,
    ) -> Vec<String> {
        let mut moves: Vec<(f64, &str)> = items
            .iter()
            .filter_map(|(id, name, mid)| {
                Some((self.change(id, now, 24 * 60, *mid)?, name.as_str()))
            })
            .filter(|(c, _)| c.abs() >= 1.0)
            .collect();
        moves.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut lines = Vec::new();
        let fmt = |v: &[(f64, &str)]| {
            v.iter()
                .map(|(c, n)| format!("{n} {}", arrow(*c)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let up: Vec<_> = moves
            .iter()
            .filter(|m| m.0 > 0.0)
            .take(3)
            .copied()
            .collect();
        let down: Vec<_> = moves
            .iter()
            .rev()
            .filter(|m| m.0 < 0.0)
            .take(3)
            .copied()
            .collect();
        if !up.is_empty() {
            lines.push(format!("Market today: up {}", fmt(&up)));
        }
        if !down.is_empty() {
            lines.push(format!("Market today: down {}", fmt(&down)));
        }
        let day = 24 * HOUR_MS;
        for (id, name, _) in items {
            let today = self.sold_between(id, now - day, now + 1);
            let before = self.sold_between(id, now - 2 * day, now - day);
            if today.max(before) < config.news_min_volume || before == 0 {
                continue;
            }
            let c = (today as f64 / before as f64 - 1.0) * 100.0;
            if c.abs() >= config.news_percent {
                let how = if c > 0.0 { "up" } else { "down" };
                lines.push(format!(
                    "News: {name} supply {how} {:.0}% today ({today} sold, {before} the day before).",
                    c.abs()
                ));
            }
        }
        lines
    }
}

/// `▲ 2.4%` or `▼ 1.0%`.
pub fn arrow(change: f64) -> String {
    if change >= 0.0 {
        format!("▲ {change:.1}%")
    } else {
        format!("▼ {:.1}%", -change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_800_000_000_000;

    /// The curve alone: no spread between buying and selling.
    fn flat() -> Dynamic {
        Dynamic {
            spread_percent: 0.0,
            ..Dynamic::default()
        }
    }

    fn closes() -> BTreeMap<String, Price> {
        [("minecraft:diamond", 250), ("minecraft:wheat", 2)]
            .iter()
            .map(|(k, v)| (k.to_string(), Price { buy: *v, sell: *v }))
            .collect()
    }

    fn book() -> Book {
        let mut b = Book::default();
        b.tick(&Dynamic::default(), &closes(), T0);
        b
    }

    const D: &str = "minecraft:diamond";

    /// One diamond's move (based at 250: 0.5%).
    fn delta() -> f64 {
        Book::unit_move(&Dynamic::default(), D, 250.0)
    }

    /// Buys or sells `n` diamonds (as many as the minute allows): the coins
    /// paid (negative) or received, and how many.
    fn deal(b: &mut Book, n: u32, buy: bool) -> (i64, u32) {
        let done = b.fill(&flat(), D, 250.0, delta(), n, buy).2;
        let v = b.trade(&flat(), D, &[], 250.0, delta(), n, buy);
        (if buy { -to_pay(v) } else { to_get(v) }, done)
    }

    #[test]
    fn purchases_raise_and_sales_lower_the_price_at_once_along_one_curve() {
        let c = flat();
        let mut b = book();
        let q = b.quote(&c, D, 250.0, delta());
        // One price; one diamond moves it 0.5%, so one costs and brings the
        // price give or take a quarter of a percent.
        assert_eq!((q.mid, q.buy, q.sell), (250.0, 251, 249));
        assert_eq!(deal(&mut b, 1, false), (249, 1));
        assert!((b.factor(D) - (-0.005f64).exp()).abs() < 1e-12, "at once");
        assert_eq!(deal(&mut b, 1, true), (-250, 1));
        assert!((b.factor(D) - 1.0).abs() < 1e-12, "and back");
        // Wheat is deep: a whole stack moves it under 1.5%.
        let w = Book::unit_move(&c, "minecraft:wheat", 2.0);
        b.trade(&c, "minecraft:wheat", &[], 2.0, w, 64, false);
        assert!(1.0 - b.factor("minecraft:wheat") < 0.015);
        // Its family moves with it.
        let fam = vec!["minecraft:hay_block".to_string()];
        b.trade(&c, "minecraft:wheat", &fam, 2.0, w, 64, true);
        assert_eq!(b.factor("minecraft:hay_block"), b.factor("minecraft:wheat"));
    }

    #[test]
    fn a_round_trip_earns_nothing_for_1_64_and_past_the_bound() {
        // 1, 64, and 2,000 (far past the floor and the ceiling: every one trades, and the same
        // count comes back).
        for n in [1u32, 64, 2000] {
            for first_buy in [true, false] {
                let mut b = book();
                let (a, done) = deal(&mut b, n, first_buy);
                let (z, back) = deal(&mut b, done, !first_buy);
                assert_eq!(back, done);
                assert!(a + z <= 0, "{n} {first_buy}: {a} {z}");
                // Bought first, at or above 1.0: the curve is retraced
                // exactly, only the rounding of whole coins (at most 2)
                // remains. Sold first, the way back down is below the buy
                // floor (1.0), so rebuying is priced at the floor and loses
                // the drop on top of the rounding, by design.
                if n <= 8 && first_buy {
                    assert!(a + z >= -2, "{n} {first_buy}: {a} {z}");
                }
            }
        }
        // Two players: one pumps, the other sells into it: together they
        // lose, whatever the split.
        let mut b = book();
        let paid = -deal(&mut b, 9, true).0;
        let got = deal(&mut b, 9, false).0;
        assert!(got <= paid, "{got} {paid}");
    }

    #[test]
    fn whatever_the_trades_and_the_drift_items_back_where_they_were_cost_money() {
        let mut b = book();
        let mut seed = 7u64;
        let mut rand = |m: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % m
        };
        let (mut coins, mut held, mut now) = (0i64, 0i64, T0);
        for step in 0..5_000 {
            let n = 1 + rand(200) as u32;
            let buy = held < i64::from(n) || (held < 2_000 && rand(2) == 0);
            let (c, n) = deal(&mut b, n, buy);
            coins += c;
            held += if buy { i64::from(n) } else { -i64::from(n) };
            if step % 7 == 0 {
                now += MINUTE_MS * (1 + rand(30) as i64);
                b.tick(&Dynamic::default(), &closes(), now);
            }
        }
        // Back to no items: sold at the end, a minute at a time.
        while held > 0 {
            let (c, n) = deal(&mut b, held as u32, false);
            coins += c;
            held -= i64::from(n);
            now += MINUTE_MS;
            b.tick(&Dynamic::default(), &closes(), now);
        }
        assert!(coins <= 0, "{coins}");
    }

    #[test]
    fn trading_never_stops_for_a_minute_and_the_price_keeps_moving() {
        let c = flat();
        let mut b = book();
        // 0.5% a diamond: 640 sold at once reach the floor, and all of them trade.
        let (v, s1, done) = b.fill(&c, D, 250.0, delta(), 640, false);
        assert_eq!(done, 640);
        assert!((s1 - c.min_factor.ln()).abs() < 1e-9, "{s1}");
        assert!(v > 0.0);
        b.trade(&c, D, &[], 250.0, delta(), 640, false);
        // Selling more goes on at the floor, and buying back is fine.
        assert_eq!(b.fill(&c, D, 250.0, delta(), 5, false).2, 5);
        assert_eq!(b.fill(&c, D, 250.0, delta(), 5, true).2, 5);
        // Ten sold in one go move the price on the curve, whatever the minute has seen.
        let mut b = book();
        b.trade(&c, D, &[], 250.0, delta(), 10, false);
        b.trade(&c, D, &[], 250.0, delta(), 10, false);
        assert!((b.factor(D) - (-0.1f64).exp()).abs() < 1e-9);
    }

    #[test]
    fn the_market_asks_half_as_much_again_as_it_pays() {
        let q = book().quote(&Dynamic::default(), D, 250.0, delta());
        let ratio = q.buy as f64 / q.sell as f64;
        assert!((1.45..1.55).contains(&ratio), "{} {}", q.buy, q.sell);
    }

    #[test]
    fn the_price_drifts_back_and_stays_in_bounds() {
        let c = Dynamic::default();
        let mut b = book();
        for m in 1..=600 {
            b.trade(&c, D, &[], 250.0, delta(), 640, true);
            // At the bound the rest goes at it: the most it ever asks.
            b.tick(&c, &closes(), T0 + m * MINUTE_MS);
            assert!(b.factor("minecraft:diamond") <= c.max_factor + 1e-9);
        }
        // At the bound (less a minute's drift).
        let top = b.factor("minecraft:diamond");
        assert!((top - c.max_factor).abs() < 0.01, "{top}");
        // Six hours of quiet: halfway back (in the log).
        b.tick(&c, &closes(), T0 + 600 * MINUTE_MS + 6 * HOUR_MS);
        let f = b.factor("minecraft:diamond");
        assert!((f.ln() - top.ln() / 2.0).abs() < 1e-6, "{f}");
    }

    #[test]
    fn linking_a_family_never_raises_a_price() {
        // The family takes its lowest member's factor: re-linking at a
        // deploy must not let anyone buy a dumped member at a third of
        // base and sell it at base the moment the new families apply.
        let mut b = book();
        b.track(D).factor = 0.33;
        b.track("minecraft:wheat").factor = 1.0;
        b.link(&[vec![D.to_string(), "minecraft:wheat".to_string()]]);
        assert_eq!(b.factor(D), 0.33);
        assert_eq!(b.factor("minecraft:wheat"), 0.33);
        // Reversed member order: lowest factor wins regardless of position.
        let mut b = book();
        b.track("minecraft:wheat").factor = 1.0;
        b.track(D).factor = 0.33;
        b.link(&[vec!["minecraft:wheat".to_string(), D.to_string()]]);
        assert_eq!(b.factor("minecraft:wheat"), 0.33);
        assert_eq!(b.factor(D), 0.33);
        // A member with no history joins at the family's low, not at 1.
        let mut b = book();
        b.track(D).factor = 0.5;
        b.link(&[vec![D.to_string(), "minecraft:stone".to_string()]]);
        assert_eq!(b.factor("minecraft:stone"), 0.5);
        // An untracked member (current factor 1.0) pulls down an elevated one
        // so joining a family never raises the untracked member above 1.0.
        let mut b = book();
        b.track(D).factor = 1.5;
        b.link(&[vec![D.to_string(), "minecraft:stone".to_string()]]);
        assert_eq!(b.factor(D), 1.0);
        assert_eq!(b.factor("minecraft:stone"), 1.0);
    }

    #[test]
    fn volume_and_history() {
        let c = Dynamic::default();
        let mut b = book();
        for m in 1..=12 {
            b.trade(&c, D, &[], 250.0, delta(), 2, true);
            b.tick(&c, &closes(), T0 + m * MINUTE_MS);
        }
        let now = T0 + 12 * MINUTE_MS;
        assert_eq!(b.volume("minecraft:diamond", now, 24), 24);
        assert_eq!(b.history("minecraft:diamond", Span::Minute).len(), 12);
        let h = b.history("minecraft:diamond", Span::Minute);
        assert!(h.windows(2).all(|w| w[1].t == w[0].t + MINUTE_MS));
        // A point written and read back keeps its numbers.
        let json = serde_json::to_string(&b).unwrap();
        let back: Book = serde_json::from_str(&json).unwrap();
        assert_eq!(back.history("minecraft:diamond", Span::Minute).len(), 12);
        assert!((back.factor("minecraft:diamond") - b.factor("minecraft:diamond")).abs() < 1e-12);
    }

    #[test]
    fn legacy_closes_and_new_sides_survive_hour_rollover_and_reload() {
        let mut book: Book = serde_json::from_value(serde_json::json!({
            "minute": 7_140_000,
            "items": {"minecraft:diamond": {
                "minutes": [[7080000, 248.5, 4, 3]],
                "hours": [[0, 250.0, 8, 2]]
            }}
        }))
        .unwrap();
        let prices = BTreeMap::from([(
            D.to_owned(),
            Price {
                buy: 260,
                sell: 215,
            },
        )]);
        book.tick(&Dynamic::default(), &prices, 7_200_000);
        let saved = serde_json::to_value(&book).unwrap();
        assert_eq!(
            saved["items"][D]["minutes"][0],
            serde_json::json!([7080000, 248.5, 4, 3])
        );
        let loaded: Book = serde_json::from_value(saved).unwrap();
        for span in [Span::Minute, Span::Hour] {
            let quotes: Vec<_> = loaded.chart_history(D, span).map(|(_, p)| p).collect();
            assert_eq!(
                quotes,
                [
                    None,
                    Some(Price {
                        buy: 260,
                        sell: 215
                    })
                ]
            );
        }
    }

    #[test]
    fn hours_are_summed_and_the_day_makes_news() {
        let c = Dynamic::default();
        let mut b = book();
        let mut now = T0;
        // Yesterday 100 wheat an hour; today 200.
        for h in 0..48 {
            let n = if h < 24 { 100 } else { 200 };
            for m in 0..60 {
                if m == 0 {
                    let w = Book::unit_move(&c, "minecraft:wheat", 2.0);
                    b.trade(&c, "minecraft:wheat", &[], 2.0, w, n, false);
                }
                now += MINUTE_MS;
                b.tick(&c, &closes(), now);
            }
        }
        assert!(b.history("minecraft:wheat", Span::Hour).len() >= 47);
        let lines = b.summary(
            &c,
            &[(
                "minecraft:wheat".into(),
                "Wheat".into(),
                2.0 * b.factor("minecraft:wheat"),
            )],
            now,
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("News: Wheat supply up 100% today")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("Market today: down Wheat ▼")),
            "{lines:?}"
        );
    }

    #[test]
    fn one_price_and_whole_coin_rounding() {
        // One price from the old two: their geometric mean, whole.
        assert_eq!(one_price(400, 100), 200);
        assert_eq!(one_price(30, 8), 15);
        assert_eq!(one_price(2, 1), 1);
        assert_eq!((one_price(5, 0), one_price(0, 1)), (5, 1));
        assert_eq!((to_pay(250.004), to_get(249.996)), (250, 250));
        assert_eq!((to_pay(1.94), to_get(1.94)), (2, 1));
    }

    #[test]
    fn validate_allows_a_percent_floor_and_bounds_the_buy_floor() {
        let mut c = Dynamic {
            min_factor: 0.001,
            buy_min_factor: 0.001,
            ..Dynamic::default()
        };
        c.validate();
        assert_eq!(c.min_factor, 0.01);
        // A buy floor under the sell floor would never bind: kept at it.
        assert_eq!(c.buy_min_factor, 0.01);
        let mut c = Dynamic {
            min_factor: 0.01,
            buy_min_factor: 99.0,
            ..Dynamic::default()
        };
        c.validate();
        assert_eq!(c.min_factor, 0.01);
        assert_eq!(c.buy_min_factor, c.max_factor);
        // A config from before the field reads the default.
        let c: Dynamic = serde_json::from_value(serde_json::json!({"min_factor": 0.05})).unwrap();
        assert_eq!(c.buy_min_factor, BUY_MIN_FACTOR);
        assert_eq!(c.min_factor, 0.05);
        let mut c = Dynamic {
            buy_min_factor: f64::NAN,
            ..Dynamic::default()
        };
        c.validate();
        assert_eq!(c.buy_min_factor, BUY_MIN_FACTOR);
    }

    #[test]
    fn a_dump_never_makes_buying_cheaper_than_the_buy_floor() {
        // buy_min_factor stays at the default 1.0.
        let c = Dynamic {
            min_factor: 0.05,
            ..Dynamic::default()
        };
        let mut b = book();
        // Flood diamond to the sell floor: at the floor a unit still brings
        // 250 * 0.05 * 0.8 = 10 coins, so every one of the 10,000 sells.
        b.trade(&c, D, &[], 250.0, delta(), 10_000, false);
        assert!((b.factor(D) - 0.05).abs() < 1e-9, "{}", b.factor(D));
        let q = b.quote(&c, D, 250.0, delta());
        assert!((8..=10).contains(&q.sell), "{q:?}");
        // One diamond is still asked at the base price plus the spread.
        assert_eq!(q.buy, 300, "{q:?}");
        assert!(q.buy >= q.sell, "{q:?}");
        // At every factor, buying is never cheaper than selling, and below
        // the buy floor never cheaper than the floor itself.
        for f in [0.05, 0.1, 0.2, 0.5, 0.99, 1.0, 1.6] {
            let mut b = book();
            b.track(D).factor = f;
            let q = b.quote(&c, D, 250.0, delta());
            assert!(q.buy >= q.sell, "{f} {q:?}");
            if f < 1.0 {
                assert!(q.buy >= 300, "{f} {q:?}");
            }
        }
        // Buying still pushes the factor up cleanly along the curve: 599
        // units climb from 0.05 almost to 1.0 (ln 20 / 0.005), each one
        // priced at the floor on the way.
        let mut b = book();
        b.track(D).factor = 0.05;
        let (v, _s1, done) = b.fill(&c, D, 250.0, delta(), 599, true);
        assert_eq!(done, 599);
        assert!((v - 599.0 * 300.0).abs() < 1e-6 * v, "{v}");
        b.trade(&c, D, &[], 250.0, delta(), 599, true);
        assert!(
            (b.factor(D) - 0.05 * (599.0 * delta()).exp()).abs() < 1e-9,
            "{}",
            b.factor(D)
        );
        assert!(b.quote(&c, D, 250.0, delta()).buy > 300);
        // A round trip below the floor loses the floor premium: 100 bought
        // at 300 each sell back on the plain curve for a tenth of that.
        let mut b = book();
        b.track(D).factor = 0.05;
        let paid = to_pay(b.trade(&c, D, &[], 250.0, delta(), 100, true));
        let got = to_get(b.trade(&c, D, &[], 250.0, delta(), 100, false));
        assert_eq!(paid, 30_000);
        assert!(got > 0 && got < paid / 10, "{got} {paid}");
    }

    #[test]
    fn selling_takes_only_the_items_that_add_a_coin() {
        let c = Dynamic {
            min_factor: 0.01,
            ..Dynamic::default()
        };
        // Independent oracle: each unit's worth is the area under the sell
        // curve over its own step (spread 20% included), floored at 0.01;
        // cumulative sums are the batch values for selling that many.
        let sf = 0.01f64.ln();
        let oracle = |mid: f64, dl: f64, s0: f64, n: u32| {
            let unit = |i: u32| {
                let start = s0 - f64::from(i - 1) * dl;
                let end = start - dl;
                let (hi, lo) = (start.max(sf), end.max(sf));
                let curve = if hi > lo {
                    mid / dl * (hi.exp() - lo.exp())
                } else {
                    0.0
                };
                let flat = ((sf - end) / dl).clamp(0.0, 1.0) * mid * sf.exp();
                (curve + flat) * 0.8
            };
            let mut v = vec![0.0];
            for i in 1..=n {
                let prev = v[i as usize - 1];
                v.push(prev + unit(i));
            }
            assert!(v.windows(2).all(|w| w[1] >= w[0]), "payouts never fall");
            v
        };
        let whole = |v: f64| (v + 0.01).floor().max(0.0) as i64;
        let fewest = |values: &[f64], n: u32| {
            (1..=n).find(|&k| whole(values[k as usize]) == whole(values[n as usize]))
        };
        // A deep dump: the payout reaches the whole stack's value before
        // the stack ends, and the trailing items adding no whole coin
        // stay. (Pick the stack size the oracle says has a trailing tail.)
        let (mid, dl, s0) = (2.0, 0.01, 0.2f64.ln());
        let values = oracle(mid, dl, s0, 600);
        let (n, k) = (400..=600u32)
            .find_map(|n| fewest(&values, n).filter(|&k| k < n).map(|k| (n, k)))
            .expect("a stack with trailing items");
        let target = whole(values[n as usize]);
        assert!(target > 0, "{target}");
        assert!(whole(values[k as usize - 1]) < target, "k is the fewest");
        let mut b = book();
        b.track(D).factor = 0.2;
        let (v, s1, done) = b.fill(&c, D, mid, dl, n, false);
        assert_eq!(done, k, "n {n}");
        assert!(
            (v - values[k as usize]).abs() < 1e-6 * values[k as usize].max(1.0),
            "{v} {}",
            values[k as usize]
        );
        assert_eq!(to_get(v), target);
        let s1_want = (s0 - f64::from(k) * dl).max(sf);
        assert!((s1 - s1_want).abs() < 1e-9, "{s1} {s1_want}");
        // Only those items trade: the factor stops there, volume is it.
        b.trade(&c, D, &[], mid, dl, n, false);
        assert!((b.factor(D) - s1_want.exp()).abs() < 1e-9);
        assert_eq!(b.items[D].sold, k);
        // A stack of 1-coin items still sells, pooling fractions to the
        // full payout for the stack (64 of them at factor 1).
        let values = oracle(1.0, dl, 0.0, 64);
        let target = whole(values[64]);
        assert!(target > 0, "{}", values[64]);
        let k = fewest(&values, 64).unwrap();
        let mut b = book();
        b.track(D).factor = 1.0;
        let (v, _s1, done) = b.fill(&c, D, 1.0, dl, 64, false);
        assert_eq!(done, k);
        assert_eq!(to_get(v), target);
        b.trade(&c, D, &[], 1.0, dl, 64, false);
        assert_eq!(b.items[D].sold, k);
        // One such item alone pays 0 coins: it is returned, never taken.
        let mut b = book();
        b.track(D).factor = 1.0;
        let (v, _s1, done) = b.fill(&c, D, 1.0, dl, 1, false);
        assert_eq!((done, v), (0, 0.0));
        b.trade(&c, D, &[], 1.0, dl, 1, false);
        assert_eq!(b.factor(D), 1.0);
        assert_eq!(b.items[D].sold, 0);
        // Saturated at the floor: even 64 items pay 0 coins in all
        // (64 * 0.01 * 0.8), so the whole stack stays.
        let values = oracle(1.0, dl, sf, 64);
        assert_eq!(whole(values[64]), 0, "{}", values[64]);
        let mut b = book();
        b.track(D).factor = 0.01;
        let (v, _s1, done) = b.fill(&c, D, 1.0, dl, 64, false);
        assert_eq!((done, v), (0, 0.0));
        b.trade(&c, D, &[], 1.0, dl, 64, false);
        assert!((b.factor(D) - 0.01).abs() < 1e-12, "{}", b.factor(D));
        assert_eq!(b.items[D].sold, 0);
    }

    #[test]
    fn the_first_part_of_an_hour_counts_once_in_demand() {
        let mut b = book();
        let now = 48 * HOUR_MS;
        let t = b.track(D);
        // Recording began at 45:30: the hour and its minute hold the same sale.
        t.minutes.push(Point {
            t: 45 * HOUR_MS + 30 * MINUTE_MS,
            price: 100.0,
            volume: 7,
            sold: 0,
        });
        t.hours.push(Point {
            t: 45 * HOUR_MS,
            price: 100.0,
            volume: 7,
            sold: 0,
        });
        assert_eq!(b.bought_24h(D, now), 7);
    }

    #[test]
    fn bought_24h_and_sell_time_reflect_real_demand_and_queue() {
        let mut b = book();
        let now = 48 * HOUR_MS;
        // Older hourly demand (within 24h) + recent minute demand + P2P order volume.
        {
            let t = b.track(D);
            t.hours.push(Point {
                t: now - 26 * HOUR_MS,
                price: 100.0,
                volume: 500,
                sold: 0,
            });
            t.hours.push(Point {
                t: now - 10 * HOUR_MS,
                price: 100.0,
                volume: 100,
                sold: 40,
            });
            t.minutes.push(Point {
                t: now - 5 * MINUTE_MS,
                price: 100.0,
                volume: 20,
                sold: 5,
            });
        }
        let factor_before = b.factor(D);
        b.record_order_buy(D, 25, now);
        assert_eq!(
            b.factor(D),
            factor_before,
            "P2P volume must not shift NPC factor"
        );
        assert_eq!(
            b.items[D].volume, 0,
            "P2P volume must stay separate from NPC curve volume"
        );
        // 60 (hourly within 24h) + 15 (minutes) + 25 (P2P) = 100 bought in 24h.
        assert_eq!(b.bought_24h(D, now), 100);

        assert_eq!(
            SellTime::estimate(10, 0, 0),
            SellTime::Slow { no_buyers: true }
        );
        assert_eq!(SellTime::estimate(2, 0, 100), SellTime::UnderHour);
        assert_eq!(SellTime::estimate(25, 0, 100), SellTime::Hours(6));
        assert_eq!(SellTime::estimate(25, 175, 100), SellTime::Days(2));
        assert_eq!(
            SellTime::estimate(800, 0, 100),
            SellTime::Slow { no_buyers: false }
        );
    }
}
