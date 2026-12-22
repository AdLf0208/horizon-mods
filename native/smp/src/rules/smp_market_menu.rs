//! Market page state, listing snapshots and fixed chest coordinates.
use super::smp_market::{self, LOADER, Market};
use super::smp_orderbook::Summary;
use super::smp_shop::Config as ShopConfig;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
#[derive(Default)]
pub struct Prices {
    pub live: HashMap<String, smp_market::Price>,
    pub demand: HashMap<String, u64>,
    pub owned: BTreeSet<String>,
    pub held: u32,
}
pub type ActiveItems<'a> = BTreeMap<&'a str, Summary>;

impl Prices {
    fn available(&self, market: &Market, id: &str) -> bool {
        market.config.items.contains_key(id) || (id == LOADER && self.live.contains_key(LOADER))
    }
}

pub const ROWS: u8 = 6;
// The orange divider runs between the seven product columns and the controls.
const GRID_WIDTH: usize = 7;
pub const PER_PAGE: usize = GRID_WIDTH * 5;
pub const GRID_CENTER: usize = product_slot(PER_PAGE / 2);
pub const PREV: usize = 48;
pub const NEXT: usize = 49;
pub const SORT: usize = 53;
pub const SEARCH: usize = 44;
pub const TYPE: usize = 52;
pub const MINE: usize = 17;
pub const MAIL: usize = 26;
const FAVORITES: usize = 8;

// Keep adjacent categories together when the picker fits two equal blocks.
fn category_slot(index: usize, count: usize) -> usize {
    let rows = count.div_ceil(GRID_WIDTH);
    let columns = count.div_ceil(rows);
    let top = (5 - rows) / 2;
    if columns.is_multiple_of(2) && count == rows * columns {
        let half = count / 2;
        let width = columns / 2;
        let local = index % half;
        let left = if index < half { 3 - width } else { 4 };
        return (top + local / width) * 9 + left + local % width;
    }
    let row = index / columns;
    let width = columns.min(count - row * columns);
    (top + row) * 9 + (GRID_WIDTH - width) / 2 + index % columns
}

pub fn step(index: usize, len: usize, right: bool) -> usize {
    (index + if right { len - 1 } else { 1 }) % len
}
/// The displayed targets are also the click targets, even when the live
/// catalog changes before the click. A single page has no page controls.
pub fn page_turns(index: usize, pages: usize) -> impl Iterator<Item = (usize, usize)> {
    [(PREV, true), (NEXT, false)]
        .into_iter()
        .filter(move |_| pages > 1)
        .map(move |(slot, reverse)| (slot, step(index, pages, reverse)))
}

pub const fn product_slot(i: usize) -> usize {
    i / GRID_WIDTH * 9 + i % GRID_WIDTH
}

#[derive(Clone, Debug, PartialEq)]
pub enum Catalog {
    Picker,
    All,
    Category(String, String, usize),
}

impl Catalog {
    pub fn selection(&self) -> Option<usize> {
        match self {
            Self::Category(_, _, i) => Some(*i),
            _ => None,
        }
    }
}

/// An item's page.
const ICON: usize = 13;
const MAP: usize = 31;
const BOOK: usize = MAP + 9;
const SELL_ALL: usize = 16;
const CUSTOM: usize = 31;

/// Which chart.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Chart {
    #[default]
    Day,
    Week,
}

/// Which items a list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Filter {
    #[default]
    #[serde(alias = "Buyable", alias = "Sellable")]
    All,
    PlayerOrders,
    Buying,
    Selling,
    Owned,
}

impl Filter {
    pub fn choices(orders: bool) -> &'static [Self] {
        if orders {
            &[
                Self::All,
                Self::PlayerOrders,
                Self::Buying,
                Self::Selling,
                Self::Owned,
            ]
        } else {
            &[Self::All, Self::Owned]
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "All Items",
            Self::PlayerOrders => "Player Trades",
            Self::Buying => "Players Buying",
            Self::Selling => "Players Selling",
            Self::Owned => "Owned",
        }
    }

    pub fn player_trades(self) -> bool {
        matches!(self, Self::PlayerOrders | Self::Buying | Self::Selling)
    }
}

/// How a list is ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sort {
    #[default]
    Popular,
    Demand,
    Catalog,
    Lowest,
    Highest,
    AtoZ,
    ZtoA,
}

impl Sort {
    pub const ALL: [Sort; 7] = [
        Sort::Popular,
        Sort::Demand,
        Sort::Catalog,
        Sort::Lowest,
        Sort::Highest,
        Sort::AtoZ,
        Sort::ZtoA,
    ];

    pub fn choices(orders: bool) -> &'static [Self] {
        if orders { &Self::ALL } else { &Self::ALL[2..] }
    }

    pub fn name(self) -> &'static str {
        match self {
            Sort::Popular => "Popular",
            Sort::Demand => "High Demand",
            Sort::Catalog => "Item Type",
            Sort::AtoZ => "A–Z",
            Sort::ZtoA => "Z–A",
            Sort::Lowest => "Lowest Price",
            Sort::Highest => "Highest Price",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub buy: bool,
    pub qty: Option<u32>,
    pub price: Option<i64>,
}

impl Draft {
    pub fn new(buy: bool) -> Self {
        Self {
            buy,
            qty: None,
            price: None,
        }
    }

    pub fn order(&self, item: &str) -> Option<super::smp_orderbook::NewOrder> {
        Some(super::smp_orderbook::NewOrder {
            buy: self.buy,
            item: item.to_owned(),
            qty: self.qty?,
            price: self.price?,
        })
    }

    pub fn custom(&mut self, text: &str) -> Result<(), String> {
        if self.qty.is_none() {
            self.qty = Some(
                text.trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("Enter a positive whole quantity.")?,
            );
        } else {
            self.price = Some(
                text.trim()
                    .parse::<i64>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("Enter a positive whole price.")?,
            );
        }
        Ok(())
    }

    pub fn quantities(&self, have: u32) -> Vec<(String, Self)> {
        [16, 64, 256, 1024]
            .into_iter()
            .filter(|&n| self.buy || n < have)
            .chain((!self.buy && have > 0).then_some(have))
            .map(|n| {
                let all = !self.buy && n == have;
                let name = super::smp_economy::Economy::number(n.into());
                let label = if all {
                    format!("All ({name})")
                } else {
                    format!("{name} items")
                };
                (
                    label,
                    Self {
                        qty: Some(n),
                        ..self.clone()
                    },
                )
            })
            .collect()
    }

    pub fn prices(&self, top: i64, market: i64) -> Vec<(String, Self)> {
        let (reference, improvement, better) = if self.buy {
            (
                "Match best buy order",
                "Offer 1 more",
                top.checked_add(1).unwrap_or(0),
            )
        } else {
            (
                "Match lowest sell offer",
                "Ask 1 less",
                top.saturating_sub(1),
            )
        };
        [
            (reference, top),
            (improvement, if top > 0 { better } else { 0 }),
            ("1 below Market’s selling price", market.saturating_sub(1)),
        ]
        .into_iter()
        .map(|(name, n)| {
            let price = (n > 0).then_some(n);
            let label = if n > 0 {
                format!("{name} · {n}c")
            } else {
                name.to_string()
            };
            (
                label,
                Self {
                    price,
                    ..self.clone()
                },
            )
        })
        .collect()
    }
}

/// Only favorites and sort orders survive closing a menu. Legacy navigation fields are ignored.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub favorites: BTreeSet<String>,
    pub loader_favorite_initialized: bool,
    pub sort: Sort,
    /// Saved High Demand: older builds can't read that `sort` and would drop the whole file.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub high_demand: bool,
    pub my_orders: OrderPreferences,
    pub auction_sort: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrderPreferences {
    pub sort: usize,
}

/// What a player chose for the lists, and the search they typed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefs {
    pub filter: Filter,
    pub sort: Sort,
    /// The words the search pages look for (empty: every item).
    pub query: String,
}

/// How long a player has to type a search after clicking it.
pub const SEARCH_MS: i64 = 60_000;
/// The longest search kept.
pub const QUERY_MAX: usize = 32;

/// Where an item's page came from, and so where Back goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A category (index, or the categories' count for "Other").
    Category(usize),
    Favorites,
    Search,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstantKind {
    Buy,
    Sell,
    QuickOffer,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    Categories(usize),
    Favorites(usize),
    /// A category (index, or the categories' count for "Other"), its page.
    Category(usize, usize),
    /// The items matching the search, its page.
    Search(usize),
    /// An item, and the list page to go back to.
    Item(String, Origin, usize),
    Quantity(String, bool),
    QuickOffer(String),
    ConfirmInstant(String, InstantKind, u32),
    Options,
}

impl Page {
    pub fn rows(&self) -> u8 {
        match self {
            Self::Quantity(..) | Self::QuickOffer(_) | Self::ConfirmInstant(..) | Self::Options => {
                4
            }
            Self::Item(..) => 5,
            _ => ROWS,
        }
    }

    pub fn browsing(&self) -> bool {
        self.listing() || matches!(self, Self::Categories(_))
    }

    pub fn listing(&self) -> bool {
        matches!(
            self,
            Self::Category(..) | Self::Search(_) | Self::Favorites(_)
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Empty,
    Filler,
    Catalog(Catalog),
    /// An item in a list (its prices and moves in the lore).
    Item(String),
    /// The item of the page, with every number.
    Detail(String),
    Buy(String, u32),
    Sell(String, u32),
    SellAll(String),
    QuickOffer(String, u32),
    QuickOfferAll(String),
    CustomQuantity,
    Chart(String),
    Book,
    Favorites,
    EmptyFavorites,
    Back,
    Page(usize),
    /// The filter of the lists (its current value).
    Filter(Filter),
    /// The sort of the lists (its current value).
    Sort(Sort),
    /// The search button, with the search kept.
    Search(String),
    Create(bool),
    Instant(bool),
    Options,
    Auctions(usize),
    Mine,
    NoResults,
    /// Only claim from a view that showed waiting deliveries.
    Claim(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Click {
    Nothing,
    Book(String),
    Auctions(String),
    Create(Page, bool),
    Mine,
    Mail,
    Clear,
    EmptySearch,
    ToggleFavorite(String),
    Claim,
    /// The page changed: show it.
    Show,
    Buy(String, u32),
    Sell(String, u32),
    SellAll(String),
    QuickOffer(String, u32),
    QuickOfferAll(String),
    CustomQuantity,
    Chart(String, Chart),
    /// Open a scoped search prompt.
    Search,
}

/// The categories: the shop's, then "Other" for the market's items in none.
pub fn categories(
    shop: &ShopConfig,
    market: &super::smp_market::Config,
    loaders: bool,
) -> Vec<(String, String, Vec<String>)> {
    let mut out: Vec<(String, String, Vec<String>)> = shop
        .categories
        .iter()
        .map(|c| {
            let items = c
                .items
                .iter()
                .filter(|i| market.items.contains_key(*i))
                .cloned()
                .collect();
            (c.icon.clone(), c.name.clone(), items)
        })
        .filter(|c: &(String, String, Vec<String>)| !c.2.is_empty())
        .collect();
    let listed: std::collections::HashSet<_> =
        out.iter().flat_map(|(_, _, ids)| ids.iter()).collect();
    let other: Vec<String> = market
        .items
        .keys()
        .filter(|i| !listed.contains(*i))
        .cloned()
        .collect();
    if !other.is_empty() {
        out.push(("minecraft:bundle".into(), "Other".into(), other));
    }
    if loaders {
        out.push((
            "minecraft:end_crystal".into(),
            "Special".into(),
            vec![LOADER.into()],
        ));
    }
    out
}

/// The open `/market` menus: window and page, by player.
#[derive(Default)]
pub struct Menus {
    pub profiles: HashMap<u128, Profile>,
    pub popular: HashMap<String, usize>,
    /// The hour and replay the counts are from.
    pub popular_seen: Option<(i64, u64)>,
    pub dirty: bool,
    pub read_only: bool,
    pub shown: HashMap<u128, Vec<Cell>>,
    pub views: HashMap<u128, (Option<i32>, Page)>,
    /// Each player's filter, sort and search, kept after the menu closes.
    pub prefs: HashMap<u128, Prefs>,
}

/// Each alternative requires all its words. Ignore empty alternatives, so
/// a trailing separator never makes every item match.
pub fn matches_query(haystack: &str, query: &str) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    let mut group = true;
    let mut has_term = false;
    let mut any_term = false;
    for part in query.split_inclusive('|') {
        for word in part.trim_end_matches('|').split_whitespace() {
            if word.eq_ignore_ascii_case("or") {
                if has_term && group {
                    return true;
                }
                group = true;
                has_term = false;
            } else {
                group &= haystack.contains(word);
                has_term = true;
                any_term = true;
            }
        }
        if part.ends_with('|') {
            if has_term && group {
                return true;
            }
            group = true;
            has_term = false;
        }
    }
    (has_term && group) || (!any_term && haystack.contains(query.trim()))
}

pub fn matches(id: &str, query: &str) -> bool {
    matches_query(
        &smp_market::item_name(id).to_lowercase(),
        &query.to_lowercase(),
    )
}

#[test]
fn alternative_queries_still_require_all_words_in_each_group() {
    for query in [
        "red wool OR blue wool",
        "red wool|blue wool",
        "red wool | blue wool |",
    ] {
        assert!(matches("minecraft:red_wool", query));
        assert!(matches("minecraft:blue_wool", query));
        assert!(!matches("minecraft:red_concrete", query));
        assert!(!matches("minecraft:white_wool", query));
    }
    assert!(matches("minecraft:iron_ore", "or"));
}

impl Menus {
    pub fn change_profile(&mut self, who: u128) -> &mut Profile {
        self.dirty = true;
        self.profiles.entry(who).or_default()
    }

    pub fn favorites(&self, who: u128) -> impl Iterator<Item = &String> {
        self.profiles
            .get(&who)
            .into_iter()
            .flat_map(|p| &p.favorites)
    }

    pub fn prefs_of(&self, uuid: u128) -> Prefs {
        self.prefs.get(&uuid).cloned().unwrap_or_default()
    }

    /// The market opened fresh for the player: no search waits or is kept.
    pub fn opened(&mut self, uuid: u128) {
        self.prefs.remove(&uuid);
        if let Some(saved) = self.profiles.get(&uuid) {
            self.prefs.insert(
                uuid,
                Prefs {
                    sort: saved.sort,
                    ..Default::default()
                },
            );
        }
    }
}

pub fn sanitize(text: &str) -> String {
    // No `§` codes: the query is shown back in the button's lore, where they would format it.
    let mut chars = text.trim().chars();
    let mut query = String::new();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            query.push(c);
        }
    }
    query
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(QUERY_MAX)
        .collect()
}

impl Menus {
    /// The items of a list page, filtered and sorted as the player chose.
    fn listing(
        &self,
        cats: &[(String, String, Vec<String>)],
        market: &Market,
        uuid: u128,
        origin: Origin,
        active: &ActiveItems,
        prices: &Prices,
    ) -> Vec<String> {
        let prefs = self.prefs_of(uuid);
        let mut items: Vec<String> = match origin {
            Origin::Favorites => self
                .favorites(uuid)
                .filter(|id| prices.available(market, id))
                .cloned()
                .collect(),
            Origin::Category(c) => cats.get(c).map(|c| c.2.clone()).unwrap_or_default(),
            Origin::Search => {
                let mut all = Vec::new();
                let mut seen = BTreeSet::new();
                for (.., list) in cats {
                    for (position, id) in list.iter().enumerate() {
                        if seen.insert(id) && (prefs.query.is_empty() || matches(id, &prefs.query))
                        {
                            all.push((position, id));
                        }
                    }
                }
                // With little history, show staples from across the catalog before
                // filling the entire first page with variants of one material.
                if prefs.query.is_empty()
                    && prefs.sort == Sort::Popular
                    && market.config.orders.enabled
                {
                    all.sort_by_key(|(position, _)| *position);
                }
                all.into_iter().map(|(_, id)| id.clone()).collect()
            }
        };
        let summary = |id: &String| active.get(id.as_str());
        items.retain(|id| match prefs.filter {
            Filter::All => true,
            Filter::Owned => prices.owned.contains(id),
            Filter::PlayerOrders => summary(id).is_some_and(|s| s.count() > 0),
            Filter::Buying => summary(id).is_some_and(|s| s.bids.count > 0),
            Filter::Selling => summary(id).is_some_and(|s| s.asks.count > 0),
        });
        // Owned ranks by sale proceeds. Player filters rank by the selected side of the book.
        let price = |id: &String| {
            if prefs.filter.player_trades() {
                let s = summary(id).unwrap();
                if prefs.filter == Filter::Buying || s.asks.count == 0 {
                    s.bids.best
                } else {
                    s.asks.best
                }
            } else {
                let p = prices
                    .live
                    .get(id)
                    .copied()
                    .unwrap_or_else(|| market.price(id));
                if prefs.filter == Filter::Owned || p.buy == 0 {
                    p.sell
                } else {
                    p.buy
                }
            }
        };
        let name = |id: &String| smp_market::item_name(id).to_lowercase();
        match prefs.sort {
            Sort::Popular if market.config.orders.enabled => {
                items.sort_by_cached_key(|id| {
                    let traders = summary(id).map_or(0, |item| match prefs.filter {
                        Filter::Buying => item.bids.traders,
                        Filter::Selling => item.asks.traders,
                        _ => item.traders,
                    });
                    let weekly = self.popular.get(id).copied().unwrap_or_default();
                    let alphabetical = weekly > 0 || traders > 0 || !prefs.query.is_empty();
                    (
                        std::cmp::Reverse(weekly),
                        std::cmp::Reverse(traders),
                        alphabetical.then(|| name(id)),
                    )
                });
            }
            Sort::Demand if market.config.orders.enabled => {
                items.sort_by_cached_key(|id| {
                    let bought = prices.demand.get(id).copied().unwrap_or_default();
                    let p = prices
                        .live
                        .get(id)
                        .copied()
                        .unwrap_or_else(|| market.price(id));
                    let base = market.base(id);
                    let unit = p.buy.max(p.sell).max(base.buy).max(base.sell).max(1) as u64;
                    let coin_demand = bought.saturating_mul(unit);
                    let needs_sellers = summary(id).is_none_or(|s| s.asks.count == 0);
                    let weekly = self.popular.get(id).copied().unwrap_or_default();
                    (
                        bought == 0,
                        std::cmp::Reverse(coin_demand),
                        !needs_sellers,
                        std::cmp::Reverse(weekly),
                        name(id),
                    )
                });
            }
            Sort::Popular | Sort::Demand | Sort::Catalog => {}
            Sort::AtoZ => items.sort_by_cached_key(name),
            Sort::ZtoA => {
                items.sort_by_cached_key(name);
                items.reverse();
            }
            Sort::Lowest => items.sort_by_cached_key(|id| (price(id) <= 0, price(id), name(id))),
            Sort::Highest => {
                items.sort_by_cached_key(|id| {
                    (price(id) <= 0, std::cmp::Reverse(price(id)), name(id))
                });
            }
        }
        items
    }

    #[cfg(test)]
    pub fn layout(
        &self,
        shop: &ShopConfig,
        market: &Market,
        uuid: u128,
        active: &ActiveItems,
    ) -> Vec<Cell> {
        let mut page = self.views[&uuid].1.clone();
        self.snapshot(shop, market, uuid, active, &Default::default(), &mut page)
            .0
    }

    pub fn show_auctions(cells: &mut [Cell], count: usize) {
        if count > 0 && matches!(cells[ICON], Cell::Detail(_)) {
            cells[4] = Cell::Auctions(count);
        }
    }

    pub fn snapshot(
        &self,
        shop: &ShopConfig,
        market: &Market,
        uuid: u128,
        active: &ActiveItems,
        prices: &Prices,
        page: &mut Page,
    ) -> (Vec<Cell>, String) {
        let prefs = self.prefs_of(uuid);
        let mut cells = vec![Cell::Filler; usize::from(page.rows()) * 9];
        let back = cells.len() - 9;
        cells[back] = Cell::Back;
        if page.browsing() {
            for i in 0..PER_PAGE {
                cells[product_slot(i)] = Cell::Empty;
            }
            if market.config.orders.enabled {
                cells[MINE] = Cell::Mine;
                cells[MAIL] = Cell::Claim(false);
            }
            if !matches!(page, Page::Favorites(_)) {
                cells[FAVORITES] = Cell::Favorites;
            }
            cells[SEARCH] = Cell::Search(prefs.query.clone());
        }
        let mut title = "Categories".to_string();
        let list = match page {
            Page::Category(c, p) => Some((Origin::Category(*c), p)),
            Page::Favorites(p) => Some((Origin::Favorites, p)),
            Page::Search(p) => Some((Origin::Search, p)),
            _ => None,
        };
        if let Some((origin, p)) = list {
            let cats = categories(shop, &market.config, prices.live.contains_key(LOADER));
            cells[TYPE] = Cell::Catalog(Catalog::Picker);
            // Special is a single server offer. Keep the player's market filters for Back.
            if let Origin::Category(c) = origin
                && let Some((_, name, ids)) = cats.get(c)
                && ids.as_slice() == [LOADER]
            {
                *p = 0;
                cells[product_slot(0)] = Cell::Item(LOADER.into());
                return (cells, name.clone());
            }
            let items = self.listing(&cats, market, uuid, origin, active, prices);
            let all = origin == Origin::Search && prefs.query.is_empty();
            let pages = items.len().div_ceil(PER_PAGE).max(1);
            *p = (*p).min(pages - 1);
            let label = match origin {
                Origin::Category(c) => cats.get(c).map_or("Market", |c| c.1.as_str()),
                Origin::Search if all && prefs.filter == Filter::All => "Market",
                Origin::Favorites => "Favorites",
                Origin::Search if prefs.query.is_empty() => prefs.filter.name(),
                Origin::Search => "Search",
            };
            title = if pages > 1 {
                format!("{label} · {}/{}", *p + 1, pages)
            } else {
                label.into()
            };
            for (i, id) in items
                .into_iter()
                .skip(*p * PER_PAGE)
                .take(PER_PAGE)
                .enumerate()
            {
                cells[product_slot(i)] = Cell::Item(id);
            }
            if cells[product_slot(0)] == Cell::Empty {
                cells[GRID_CENTER] = if origin == Origin::Favorites
                    && self.favorites(uuid).all(|id| !prices.available(market, id))
                {
                    Cell::EmptyFavorites
                } else {
                    Cell::NoResults
                };
            }
            for (slot, target) in page_turns(*p, pages) {
                cells[slot] = Cell::Page(target);
            }
            cells[SORT] = Cell::Options;
        } else if let Page::Options = page {
            title = "Filter & Sort".into();
            cells[11] = Cell::Filter(prefs.filter);
            cells[15] = Cell::Sort(prefs.sort);
        } else if let Page::Item(id, ..) = page {
            if market.config.orders.enabled {
                cells[29] = Cell::Create(true);
                cells[33] = Cell::Create(false);
                cells[BOOK] = Cell::Book;
            }
            title = format!("Market · {}", smp_market::title_name(id));
            cells[ICON] = Cell::Detail(id.clone());
            if market.base(id).buy > 0 || market.config.orders.enabled {
                cells[11] = Cell::Instant(true);
            }
            if market.can_npc_sell(id) || market.config.orders.enabled {
                cells[15] = Cell::Instant(false);
            }
            cells[MAP] = Cell::Chart(id.clone());
        } else if let Page::Quantity(id, buy) = page {
            title = if *buy {
                "Buy Instantly"
            } else {
                "Sell Instantly"
            }
            .into();
            cells[4] = Cell::Detail(id.clone());
            if *buy {
                for (slot, n) in [(10, 1), (13, 16), (16, 64)] {
                    cells[slot] = Cell::Buy(id.clone(), n);
                }
            } else {
                for (slot, n) in [(10, 1), (12, 16), (14, 64)] {
                    cells[slot] = Cell::Sell(id.clone(), n);
                }
                cells[SELL_ALL] = Cell::SellAll(id.clone());
            }
            cells[CUSTOM] = Cell::CustomQuantity;
        } else if let Page::QuickOffer(id) = page {
            title = "Quick Sell Offer".into();
            cells[4] = Cell::Detail(id.clone());
            for (slot, n) in [(10, 1), (12, 16), (14, 64)] {
                cells[slot] = Cell::QuickOffer(id.clone(), n);
            }
            cells[SELL_ALL] = Cell::QuickOfferAll(id.clone());
            cells[CUSTOM] = Cell::CustomQuantity;
        } else if let Page::ConfirmInstant(id, kind, qty) = page {
            title = match kind {
                InstantKind::Buy => "Confirm Buy",
                InstantKind::Sell => "Confirm Sell",
                InstantKind::QuickOffer => "Confirm Quick Offer",
            }
            .into();
            cells[4] = Cell::Detail(id.clone());
            cells[13] = match kind {
                InstantKind::Buy => Cell::Buy(id.clone(), *qty),
                InstantKind::Sell => Cell::Sell(id.clone(), *qty),
                InstantKind::QuickOffer => Cell::QuickOffer(id.clone(), *qty),
            };
            cells[CUSTOM] = Cell::CustomQuantity;
        } else if let Page::Categories(index) = page {
            let special = prices.live.contains_key(LOADER);
            let cats = categories(shop, &market.config, special);
            let pages = cats.len().div_ceil(PER_PAGE).max(1);
            *index = (*index).min(pages - 1);
            if pages > 1 {
                title = format!("Categories · {}/{}", *index + 1, pages);
            }
            for (slot, target) in page_turns(*index, pages) {
                cells[slot] = Cell::Page(target);
            }
            let start = *index * PER_PAGE;
            let visible = (cats.len() - start).min(PER_PAGE);
            // The two 3x3 groups leave the centre free for Special.
            let center_special = special && start + visible == cats.len() && visible == 19;
            for (i, (icon, name, _)) in cats.into_iter().skip(start).take(visible).enumerate() {
                let slot = if center_special && i == visible - 1 {
                    GRID_CENTER
                } else {
                    category_slot(i, visible - usize::from(center_special))
                };
                cells[slot] = Cell::Catalog(Catalog::Category(icon, name, start + i));
            }
            cells[TYPE] = Cell::Catalog(Catalog::All);
        }
        (cells, title)
    }

    #[cfg(test)]
    pub fn click(
        &mut self,
        shop: &ShopConfig,
        market: &Market,
        uuid: u128,
        slot: usize,
        active: &ActiveItems,
    ) -> Click {
        self.shown
            .insert(uuid, self.layout(shop, market, uuid, active));
        self.dispatch(uuid, slot, false, market.config.orders.enabled)
    }

    pub fn dispatch(&mut self, uuid: u128, slot: usize, right: bool, orders: bool) -> Click {
        let Some(cells) = self.shown.get(&uuid) else {
            return Click::Nothing;
        };
        let Some(cell) = cells.get(slot) else {
            return Click::Nothing;
        };
        let Some((_, page)) = self.views.get_mut(&uuid) else {
            return Click::Nothing;
        };
        let prefs = self.prefs.entry(uuid).or_default();
        if right
            && !matches!(
                cell,
                Cell::Item(_)
                    | Cell::Detail(_)
                    | Cell::Filter(_)
                    | Cell::Sort(_)
                    | Cell::Chart(_)
                    | Cell::Claim(_)
                    | Cell::Search(_)
                    | Cell::Create(false)
            )
        {
            return Click::Nothing;
        }
        match (cell, page.clone()) {
            (Cell::Catalog(Catalog::Picker), from) => {
                let index = match from {
                    Page::Category(c, _) => c / PER_PAGE,
                    _ => 0,
                };
                prefs.query.clear();
                *page = Page::Categories(index);
                Click::Show
            }
            (Cell::Catalog(tab @ (Catalog::All | Catalog::Category(..))), _) => {
                let target = tab
                    .selection()
                    .map_or(Page::Search(0), |c| Page::Category(c, 0));
                if *page == target && prefs.query.is_empty() {
                    return Click::Nothing;
                }
                prefs.query.clear();
                *page = target;
                Click::Show
            }
            (Cell::Favorites, _) => {
                prefs.query.clear();
                prefs.filter = Filter::All;
                *page = Page::Favorites(0);
                Click::Show
            }
            (Cell::EmptyFavorites, _) => {
                *page = Page::Categories(0);
                Click::Show
            }
            (Cell::Item(id) | Cell::Detail(id), _) if right => Click::ToggleFavorite(id.clone()),
            (Cell::Item(id), Page::Favorites(p)) => {
                *page = Page::Item(id.clone(), Origin::Favorites, p);
                Click::Show
            }
            (Cell::Auctions(_), Page::Item(id, ..)) => Click::Auctions(id),
            (Cell::Book, Page::Item(id, ..)) if orders => Click::Book(id),
            (Cell::Mine, _) => Click::Mine,
            (Cell::Create(false), Page::Item(id, ..)) if right && orders => {
                *page = Page::QuickOffer(id);
                Click::Show
            }
            (Cell::Create(buy), from) => Click::Create(from, *buy),
            (Cell::Claim(_), _) if right => Click::Mail,
            (Cell::Claim(true), _) => Click::Claim,
            (Cell::Claim(false), _) => Click::Nothing,
            (Cell::Instant(buy), Page::Item(id, ..)) => {
                *page = Page::Quantity(id, *buy);
                Click::Show
            }
            (Cell::Options, _) => {
                *page = Page::Options;
                Click::Show
            }
            (Cell::NoResults, _) => {
                prefs.query.clear();
                prefs.filter = Filter::All;
                *page = first_page(page);
                Click::Show
            }
            (Cell::Search(q), _) if right => {
                if q.is_empty() {
                    Click::EmptySearch
                } else {
                    Click::Clear
                }
            }
            (Cell::Search(_), _) => Click::Search,
            (Cell::Filter(f), _) => {
                let options = Filter::choices(orders);
                let current = options
                    .iter()
                    .position(|choice| choice == f)
                    .unwrap_or_default();
                prefs.filter = options[step(current, options.len(), right)];
                Click::Show
            }
            (Cell::Sort(s), _) => {
                let choices = Sort::choices(orders);
                let current = choices
                    .iter()
                    .position(|choice| choice == s)
                    .unwrap_or_default();
                prefs.sort = choices[step(current, choices.len(), right)];
                Click::Show
            }
            (Cell::Item(id), Page::Category(c, p)) => {
                *page = Page::Item(id.clone(), Origin::Category(c), p);
                Click::Show
            }
            (Cell::Item(id), Page::Search(p)) => {
                *page = Page::Item(id.clone(), Origin::Search, p);
                Click::Show
            }
            (Cell::Back, Page::Item(_, origin, p)) => {
                *page = match origin {
                    Origin::Category(c) => Page::Category(c, p),
                    Origin::Search => Page::Search(p),
                    Origin::Favorites => Page::Favorites(p),
                };
                Click::Show
            }
            (Cell::Back, _) => {
                *page = Page::Categories(0);
                Click::Show
            }
            (Cell::Page(target), _) => {
                match page {
                    Page::Categories(p)
                    | Page::Category(_, p)
                    | Page::Search(p)
                    | Page::Favorites(p) => *p = *target,
                    Page::Item(..)
                    | Page::Options
                    | Page::Quantity(..)
                    | Page::QuickOffer(_)
                    | Page::ConfirmInstant(..) => {
                        return Click::Nothing;
                    }
                }
                Click::Show
            }
            (Cell::Buy(id, n), _) => Click::Buy(id.clone(), *n),
            (Cell::Sell(id, n), _) => Click::Sell(id.clone(), *n),
            (Cell::SellAll(id), _) => Click::SellAll(id.clone()),
            (Cell::QuickOffer(id, n), _) => Click::QuickOffer(id.clone(), *n),
            (Cell::QuickOfferAll(id), _) => Click::QuickOfferAll(id.clone()),
            (Cell::CustomQuantity, _) => Click::CustomQuantity,
            (Cell::Chart(id), _) => {
                Click::Chart(id.clone(), if right { Chart::Week } else { Chart::Day })
            }
            _ => Click::Nothing,
        }
    }

    /// Resolve a direct item shortcut without adding its category to Back history.
    pub fn page_of(
        &self,
        shop: &ShopConfig,
        market: &Market,
        uuid: u128,
        id: &str,
        active: &ActiveItems,
        prices: &Prices,
    ) -> Option<Page> {
        if !market.config.items.contains_key(id) {
            return None;
        }
        let cats = categories(shop, &market.config, prices.live.contains_key(LOADER));
        let c = cats
            .iter()
            .position(|c| c.2.iter().any(|i| i == id))
            .unwrap_or(0);
        let p = self
            .listing(&cats, market, uuid, Origin::Category(c), active, prices)
            .iter()
            .position(|i| i == id)
            .unwrap_or(0)
            / PER_PAGE;
        Some(Page::Item(id.to_owned(), Origin::Category(c), p))
    }
}

pub fn short(query: &str) -> String {
    if query.chars().count() > 16 {
        format!("{}…", query.chars().take(15).collect::<String>())
    } else {
        query.to_string()
    }
}

/// A list page's first page (after the filter or sort changed).
pub fn first_page(page: &Page) -> Page {
    match page {
        Page::Category(c, _) => Page::Category(*c, 0),
        Page::Favorites(_) => Page::Favorites(0),
        _ => Page::Search(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configs() -> (ShopConfig, Market) {
        (ShopConfig::default(), Market::new(Default::default(), &[]))
    }

    /// A market of four items, none in the shop's categories (so all under
    /// "Other", category 0), at fixed prices.
    fn small() -> (ShopConfig, Market) {
        let mut config = smp_market::Config::default();
        config.dynamic.enabled = false;
        config.items.clear();
        for (id, buy, sell) in [
            ("minecraft:apple", 10, 4),
            ("minecraft:banana", 30, 0),
            ("minecraft:coal", 0, 7),
            ("minecraft:diamond", 200, 150),
        ] {
            config
                .items
                .insert(id.into(), smp_market::Price { buy, sell });
        }
        let shop = ShopConfig {
            categories: Vec::new(),
            ..ShopConfig::default()
        };
        (shop, Market::new(config, &[]))
    }

    /// The items a list page shows, in order.
    fn shown(m: &Menus, shop: &ShopConfig, market: &Market) -> Vec<String> {
        m.layout(shop, market, 1, &Default::default())
            .into_iter()
            .filter_map(|c| match c {
                Cell::Item(id) => Some(id.trim_start_matches("minecraft:").to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn filters_and_sorts_a_category() {
        let (shop, market) = small();
        let mut m = Menus::default();
        m.views.insert(1, (Some(3), Page::Category(0, 0)));
        assert_eq!(
            shown(&m, &shop, &market),
            ["apple", "banana", "coal", "diamond"]
        );
        let cases = [
            (
                Filter::All,
                Sort::AtoZ,
                vec!["apple", "banana", "coal", "diamond"],
            ),
            (
                Filter::All,
                Sort::ZtoA,
                vec!["diamond", "coal", "banana", "apple"],
            ),
            (
                Filter::All,
                Sort::Lowest,
                vec!["coal", "apple", "banana", "diamond"],
            ),
            (
                Filter::All,
                Sort::Highest,
                vec!["diamond", "banana", "apple", "coal"],
            ),
        ];
        for (filter, sort, want) in cases {
            let prefs = m.prefs.entry(1).or_default();
            (prefs.filter, prefs.sort) = (filter, sort);
            assert_eq!(shown(&m, &shop, &market), want, "{filter:?} {sort:?}");
        }
    }

    #[test]
    fn the_filter_and_sort_buttons_step_through_their_choices() {
        let (shop, mut market) = small();
        market.config.orders.enabled = true;
        let mut m = Menus::default();
        m.views.insert(1, (Some(3), Page::Category(0, 0)));
        assert_eq!(
            m.click(&shop, &market, 1, SORT, &Default::default()),
            Click::Show
        );
        let mut filters = Vec::new();
        for _ in 0..5 {
            assert_eq!(
                m.click(&shop, &market, 1, 11, &Default::default()),
                Click::Show
            );
            filters.push(m.prefs_of(1).filter);
        }
        assert_eq!(
            filters,
            [
                Filter::PlayerOrders,
                Filter::Buying,
                Filter::Selling,
                Filter::Owned,
                Filter::All
            ]
        );
        let mut sorts = Vec::new();
        for _ in 0..7 {
            assert_eq!(
                m.click(&shop, &market, 1, 15, &Default::default()),
                Click::Show
            );
            sorts.push(m.prefs_of(1).sort);
        }
        assert_eq!(
            sorts,
            [
                Sort::Demand,
                Sort::Catalog,
                Sort::Lowest,
                Sort::Highest,
                Sort::AtoZ,
                Sort::ZtoA,
                Sort::Popular
            ]
        );
        assert_eq!(m.views[&1].1, Page::Options);
    }

    #[test]
    fn sell_presets_include_each_available_quantity_and_all_once() {
        let amounts = |have| {
            Draft::new(false)
                .quantities(have)
                .into_iter()
                .map(|(_, draft)| draft.qty.unwrap())
                .collect::<Vec<_>>()
        };
        assert!(amounts(0).is_empty());
        assert_eq!(amounts(9), [9]);
        assert_eq!(amounts(64), [16, 64]);
        assert_eq!(amounts(1024), [16, 64, 256, 1024]);
        assert_eq!(amounts(1199), [16, 64, 256, 1024, 1199]);
    }

    #[test]
    fn custom_order_inputs_require_positive_numbers() {
        let mut draft = Draft::new(false);
        assert!(draft.custom("-1").is_err());
        draft.custom(" 37 ").unwrap();
        draft.custom("199").unwrap();
        let order = draft.order("minecraft:diamond").unwrap();
        assert_eq!((order.buy, order.qty, order.price), (false, 37, 199));
    }

    #[test]
    fn a_search_lists_matches_from_every_category_and_back_returns_to_it() {
        let (shop, market) = configs();
        let mut m = Menus::default();
        m.views.insert(1, (Some(3), Page::Search(0)));
        assert_eq!(
            m.click(&shop, &market, 1, SEARCH, &Default::default()),
            Click::Search
        );
        assert_eq!(sanitize("§cdia§lmond"), "diamond");
        m.prefs.entry(1).or_default().query = sanitize(" DIAMOND ");
        m.views.insert(1, (Some(3), Page::Search(0)));
        let found = shown(&m, &shop, &market);
        assert!(found.contains(&"diamond".to_owned()));
        assert!(found.iter().all(|i| i.contains("diamond")), "{found:?}");
        // The filter works on the results too.
        m.prefs.entry(1).or_default().filter = Filter::Owned;
        assert!(shown(&m, &shop, &market).is_empty());
        m.prefs.entry(1).or_default().filter = Filter::All;
        assert!(shown(&m, &shop, &market).contains(&"diamond".to_owned()));
        // An item's page from the results goes back to them.
        let at = m
            .layout(&shop, &market, 1, &Default::default())
            .iter()
            .position(|c| *c == Cell::Item("minecraft:diamond".into()))
            .unwrap();
        assert_eq!(
            m.click(&shop, &market, 1, at, &Default::default()),
            Click::Show
        );
        assert!(
            matches!(&m.views[&1].1, Page::Item(id, Origin::Search, 0) if id == "minecraft:diamond")
        );
        assert_eq!(
            m.click(&shop, &market, 1, 36, &Default::default()),
            Click::Show
        );
        assert_eq!(m.views[&1].1, Page::Search(0));
        assert_eq!(
            m.click(&shop, &market, 1, 45, &Default::default()),
            Click::Show
        );
        assert_eq!(m.views[&1].1, Page::Categories(0));
    }

    #[test]
    fn a_search_matches_every_word_and_nothing_else() {
        let (shop, market) = small();
        let mut m = Menus::default();
        m.views.insert(1, (Some(3), Page::Search(0)));
        for (query, want) in [
            ("an", vec!["banana"]),
            ("A", vec!["apple", "banana", "coal", "diamond"]),
            ("COAL", vec!["coal"]),
            ("minecraft", vec![]),
            ("coal apple", vec![]),
            ("zzz", vec![]),
            ("", vec!["apple", "banana", "coal", "diamond"]),
        ] {
            m.prefs.entry(1).or_default().query = query.into();
            assert_eq!(shown(&m, &shop, &market), want, "{query:?}");
        }
    }

    #[test]
    fn categories_page_without_overwriting_market_controls() {
        let (mut shop, mut market) = small();
        market.config.orders.enabled = true;
        let mut menus = Menus::default();
        menus.views.insert(1, (Some(3), Page::Categories(0)));
        for i in 0..37 {
            shop.categories.push(super::super::smp_shop::Category {
                name: format!("Group {i}"),
                icon: "minecraft:apple".into(),
                items: market.config.items.keys().cloned().collect(),
            });
            let cells = menus.layout(&shop, &market, 1, &Default::default());
            let mut visible = Vec::new();
            for (slot, cell) in cells.iter().enumerate() {
                if let Cell::Catalog(Catalog::Category(_, _, index)) = cell {
                    assert!(slot < 45 && slot % 9 < 7);
                    visible.push(*index);
                }
            }
            visible.sort_unstable();
            assert_eq!(visible, (0..(i + 1).min(35)).collect::<Vec<_>>());
            assert_eq!(cells[8], Cell::Favorites);
            assert_eq!(cells[17], Cell::Mine);
            assert_eq!(cells[26], Cell::Claim(false));
            assert_eq!(cells[44], Cell::Search(String::new()));
            assert_eq!(cells[52], Cell::Catalog(Catalog::All));
            assert_eq!(cells[NEXT] == Cell::Page(1), i >= 35);
        }
        menus.click(&shop, &market, 1, NEXT, &Default::default());
        let cells = menus.layout(&shop, &market, 1, &Default::default());
        let slot = cells
            .iter()
            .position(
                |c| matches!(c, Cell::Catalog(Catalog::Category(_, name, _)) if name == "Group 36"),
            )
            .unwrap();
        menus.click(&shop, &market, 1, slot, &Default::default());
        assert_eq!(menus.views[&1].1, Page::Category(36, 0));
        menus.click(&shop, &market, 1, 52, &Default::default());
        assert_eq!(menus.views[&1].1, Page::Categories(1));
    }

    #[test]
    fn empty_results_clear_both_search_and_filter() {
        let (shop, market) = small();
        let mut menus = Menus::default();
        menus.views.insert(1, (Some(3), Page::Search(0)));
        menus.prefs.insert(
            1,
            Prefs {
                query: "missing".into(),
                filter: Filter::PlayerOrders,
                ..Default::default()
            },
        );
        assert_eq!(
            menus.click(&shop, &market, 1, 21, &Default::default()),
            Click::Show
        );
        assert_eq!(
            shown(&menus, &shop, &market),
            ["apple", "banana", "coal", "diamond"]
        );
    }

    #[test]
    fn item_auctions_require_live_listings_but_not_orders() {
        let (shop, mut market) = configs();
        market.config.orders.enabled = false;
        let mut menus = Menus::default();
        let id = String::from("minecraft:diamond");
        let page = Page::Item(id.clone(), Origin::Search, 2);
        menus.views.insert(1, (Some(3), page.clone()));
        let mut cells = menus.layout(&shop, &market, 1, &Default::default());
        Menus::show_auctions(&mut cells, 0);
        assert!(!cells.iter().any(|c| matches!(c, Cell::Auctions(_))));
        Menus::show_auctions(&mut cells, 2);
        let slot = cells.iter().position(|c| *c == Cell::Auctions(2)).unwrap();
        menus.shown.insert(1, cells);
        assert_eq!(menus.dispatch(1, slot, false, false), Click::Auctions(id));
        assert_eq!(menus.views[&1].1, page);
    }

    #[test]
    fn categories_then_items_then_an_items_page_and_back() {
        let (shop, market) = configs();
        let mut m = Menus::default();
        m.views.insert(1, (Some(3), Page::Categories(0)));
        let cells = m.layout(&shop, &market, 1, &Default::default());
        assert_eq!(cells[52], Cell::Catalog(Catalog::All));
        let mining = cells
            .iter()
            .position(
                |c| matches!(c, Cell::Catalog(Catalog::Category(_, name, _)) if name == "Mining"),
            )
            .unwrap();
        assert_eq!(
            m.click(&shop, &market, 1, mining, &Default::default()),
            Click::Show
        );
        let cells = m.layout(&shop, &market, 1, &Default::default());
        let at = cells
            .iter()
            .position(|c| *c == Cell::Item("minecraft:diamond".into()))
            .unwrap();
        assert_eq!(
            m.click(&shop, &market, 1, at, &Default::default()),
            Click::Show
        );
        let cells = m.layout(&shop, &market, 1, &Default::default());
        assert_eq!(cells[ICON], Cell::Detail("minecraft:diamond".into()));
        let product = m.views[&1].clone();
        assert_eq!(
            m.click(&shop, &market, 1, 11, &Default::default()),
            Click::Show
        );
        assert_eq!(
            m.click(&shop, &market, 1, 16, &Default::default()),
            Click::Buy("minecraft:diamond".into(), 64)
        );
        m.views.insert(1, product.clone());
        assert_eq!(
            m.click(&shop, &market, 1, 15, &Default::default()),
            Click::Show
        );
        let mut page = m.views[&1].1.clone();
        let prices = Prices {
            held: 65,
            ..Default::default()
        };
        let (cells, _) = m.snapshot(&shop, &market, 1, &Default::default(), &prices, &mut page);
        m.shown.insert(1, cells);
        assert_eq!(
            m.dispatch(1, 10, false, true),
            Click::Sell("minecraft:diamond".into(), 1)
        );
        assert_eq!(
            m.click(&shop, &market, 1, SELL_ALL, &Default::default()),
            Click::SellAll("minecraft:diamond".into())
        );
        m.views.insert(1, product);
        assert_eq!(
            m.click(&shop, &market, 1, MAP, &Default::default()),
            Click::Chart("minecraft:diamond".into(), Chart::Day)
        );
        assert_eq!(
            m.dispatch(1, MAP, true, true),
            Click::Chart("minecraft:diamond".into(), Chart::Week)
        );
        assert_eq!(
            m.click(&shop, &market, 1, 36, &Default::default()),
            Click::Show
        );
        assert_eq!(m.views[&1].1, Page::Category(1, 0));
        assert_eq!(
            m.click(&shop, &market, 1, 45, &Default::default()),
            Click::Show
        );
        assert_eq!(m.views[&1].1, Page::Categories(0));
        assert_eq!(
            m.click(&shop, &market, 1, 0, &Default::default()),
            Click::Nothing
        );
    }

    #[test]
    fn a_side_the_market_doesnt_trade_has_no_buttons() {
        let (shop, market) = configs();
        let mut m = Menus::default();
        let page = m
            .page_of(
                &shop,
                &market,
                1,
                "minecraft:bread",
                &Default::default(),
                &Default::default(),
            )
            .unwrap();
        m.views.insert(1, (Some(3), page));
        let cells = m.layout(&shop, &market, 1, &Default::default());
        assert_eq!(cells[11], Cell::Instant(true));
        assert_eq!(cells[15], Cell::Filler, "the market doesn't buy bread");
        assert_eq!(cells[SELL_ALL], Cell::Filler);
        assert_eq!(
            m.page_of(
                &shop,
                &market,
                1,
                "minecraft:nether_star",
                &Default::default(),
                &Default::default()
            ),
            None
        );
    }

    #[test]
    fn demand_sort_ranks_by_24h_buyer_spend_and_keeps_popular_default() {
        let (shop, mut market) = small();
        market.config.orders.enabled = true;
        let mut m = Menus::default();
        assert_eq!(m.prefs_of(1).sort, Sort::Popular);

        m.views.insert(1, (Some(3), Page::Category(0, 0)));
        m.prefs.entry(1).or_default().sort = Sort::Demand;
        let mut prices = Prices::default();
        // banana: 10 bought * 30c = 300c; apple: 100 bought * 10c = 1000c; diamond: 2 * 200c = 400c; coal: 0
        prices.demand.insert("minecraft:banana".into(), 10);
        prices.demand.insert("minecraft:apple".into(), 100);
        prices.demand.insert("minecraft:diamond".into(), 2);
        let mut page = Page::Category(0, 0);
        let (cells, _) = m.snapshot(&shop, &market, 1, &Default::default(), &prices, &mut page);
        let order: Vec<&str> = cells
            .iter()
            .filter_map(|c| match c {
                Cell::Item(id) => Some(id.trim_start_matches("minecraft:")),
                _ => None,
            })
            .collect();
        assert_eq!(order, ["apple", "diamond", "banana", "coal"]);

        // Right-clicking Sell Offer on an item page opens the Quick Sell Offer quantity picker.
        let mut item_page = Page::Item("minecraft:diamond".into(), Origin::Category(0), 0);
        m.views.insert(1, (Some(4), item_page.clone()));
        let (item_cells, _) = m.snapshot(
            &shop,
            &market,
            1,
            &Default::default(),
            &prices,
            &mut item_page,
        );
        m.shown.insert(1, item_cells);
        assert_eq!(
            m.dispatch(1, 33, false, true),
            Click::Create(item_page, false)
        );
        assert_eq!(m.dispatch(1, 33, true, true), Click::Show);
        assert_eq!(m.views[&1].1, Page::QuickOffer("minecraft:diamond".into()));
        let mut quick_page = m.views[&1].1.clone();
        let quick_prices = Prices {
            held: 65,
            ..Default::default()
        };
        let (quick_cells, quick_title) = m.snapshot(
            &shop,
            &market,
            1,
            &Default::default(),
            &quick_prices,
            &mut quick_page,
        );
        assert_eq!(quick_title, "Quick Sell Offer");
        assert_eq!(quick_cells[4], Cell::Detail("minecraft:diamond".into()));
        assert_eq!(
            quick_cells[10],
            Cell::QuickOffer("minecraft:diamond".into(), 1)
        );
        assert_eq!(
            quick_cells[12],
            Cell::QuickOffer("minecraft:diamond".into(), 16)
        );
        assert_eq!(
            quick_cells[14],
            Cell::QuickOffer("minecraft:diamond".into(), 64)
        );
        assert_eq!(
            quick_cells[SELL_ALL],
            Cell::QuickOfferAll("minecraft:diamond".into())
        );
        m.shown.insert(1, quick_cells);
        assert_eq!(
            m.dispatch(1, 12, false, true),
            Click::QuickOffer("minecraft:diamond".into(), 16)
        );
        assert_eq!(
            m.dispatch(1, SELL_ALL, false, true),
            Click::QuickOfferAll("minecraft:diamond".into())
        );
    }
}
