// `/market`: the moving market as a chest menu. The first page shows the
// categories (the shop's) and the day's movers; a category's page its items,
// each with its buy and sell price, its change over 1 h and 24 h (green ▲,
// red ▼) and its volume; an item's page buys or sells 1, 16 or 64, sells all
// the player carries, and gives the price chart of the last 24 h or 7 days
// as a map (smp_market_chart). The category pages and the search results can
// be filtered (all, buyable, sellable) and sorted (default, A-Z, Z-A, lowest
// or highest price); the player's choice is kept while the server runs. The
// search takes the next chat line the player types (the glue's to read).
// The menus follow the prices at each minute.
// Buying and selling go through the market's rules (smp_market). This file
// lays the pages out and says what a click means. No game types. Added to
// the game as `game::smp_market_menu`; also a module of this crate, for its
// tests.

use super::smp_market::{self, Market};
use super::smp_shop::Config as ShopConfig;
use std::collections::HashMap;

pub const ROWS: u8 = 6;
pub const SIZE: usize = 54;
const PER_PAGE: usize = 45;
const BACK: usize = 45;
const NEWS: usize = 46;
const PREV: usize = 47;
const BALANCE: usize = 48;
const FILTER: usize = 49;
const SORT: usize = 50;
/// Shares the sort slot: the lists show the sort there, the other pages the orders.
pub const EXCHANGE: usize = 50;
const NEXT: usize = 51;
const SEARCH: usize = 52;
const CLOSE: usize = 53;
const CATEGORY_SLOTS: [usize; 21] = [
    10, 11, 12, 13, 14, 15, 16, 19, 20, 21, 22, 23, 24, 25, 28, 29, 30, 31, 32, 33, 34,
];
/// An item's page.
const ICON: usize = 13;
const BUYS: [(usize, u32); 3] = [(19, 1), (20, 16), (21, 64)];
const SELLS: [(usize, u32); 3] = [(23, 1), (24, 16), (25, 64)];
const SELL_ALL: usize = 31;
const CHART_DAY: usize = 39;
const CHART_WEEK: usize = 41;

/// Which chart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Chart {
    Day,
    Week,
}

/// Which items a list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Buyable,
    Sellable,
}

impl Filter {
    pub const ALL: [Filter; 3] = [Filter::All, Filter::Buyable, Filter::Sellable];

    pub fn name(self) -> &'static str {
        match self {
            Filter::All => "All items",
            Filter::Buyable => "Buyable only",
            Filter::Sellable => "Sellable only",
        }
    }

    fn next(self) -> Self {
        match self {
            Filter::All => Filter::Buyable,
            Filter::Buyable => Filter::Sellable,
            Filter::Sellable => Filter::All,
        }
    }
}

/// How a list is ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Default,
    AtoZ,
    ZtoA,
    Lowest,
    Highest,
}

impl Sort {
    pub const ALL: [Sort; 5] = [
        Sort::Default,
        Sort::AtoZ,
        Sort::ZtoA,
        Sort::Lowest,
        Sort::Highest,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Sort::Default => "Default",
            Sort::AtoZ => "A-Z",
            Sort::ZtoA => "Z-A",
            Sort::Lowest => "Lowest price",
            Sort::Highest => "Highest price",
        }
    }

    fn next(self) -> Self {
        match self {
            Sort::Default => Sort::AtoZ,
            Sort::AtoZ => Sort::ZtoA,
            Sort::ZtoA => Sort::Lowest,
            Sort::Lowest => Sort::Highest,
            Sort::Highest => Sort::Default,
        }
    }
}

/// What a player chose for the lists, and the search they typed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefs {
    pub filter: Filter,
    pub sort: Sort,
    /// The words the search pages look for (empty: every item).
    pub query: String,
    /// Until when (ms) the player's next chat line is a search.
    pub searching: Option<i64>,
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
    Search,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    Main,
    /// A category (index, or the categories' count for "Other"), its page.
    Category(usize, usize),
    /// The items matching the search, its page.
    Search(usize),
    /// An item, and the list page to go back to.
    Item(String, Origin, usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Empty,
    Filler,
    /// Its icon, name, how many items.
    Category(String, String, usize),
    /// An item in a list (its prices and moves in the lore).
    Item(String),
    /// The item of the page, with every number.
    Detail(String),
    Buy(String, u32),
    Sell(String, u32),
    SellAll(String),
    Chart(String, Chart),
    News,
    Back,
    Prev,
    Next,
    /// The filter of the lists (its current value).
    Filter(Filter),
    /// The sort of the lists (its current value).
    Sort(Sort),
    /// The search button, with the search kept.
    Search(String),
    Balance,
    Orders,
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Click {
    Nothing,
    Orders(Page),
    /// The page changed: show it.
    Show,
    Buy(String, u32),
    Sell(String, u32),
    SellAll(String),
    Chart(String, Chart),
    /// Wait for the player's next chat line as the search.
    Search,
    Close,
}

/// The categories: the shop's, then "Other" for the market's items in none.
pub fn categories(
    shop: &ShopConfig,
    market: &super::smp_market::Config,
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
    let other: Vec<String> = market
        .items
        .keys()
        .filter(|i| !shop.categories.iter().any(|c| c.items.contains(i)))
        .cloned()
        .collect();
    if !other.is_empty() {
        out.push(("minecraft:chest".into(), "Other".into(), other));
    }
    out
}

/// The open `/market` menus: window and page, by player.
#[derive(Default)]
pub struct Menus {
    pub views: HashMap<u128, (Option<i32>, Page)>,
    /// Each player's filter, sort and search, kept after the menu closes.
    pub prefs: HashMap<u128, Prefs>,
}

/// Whether the name of `id` (`iron ingot`) has every word of `query`.
fn matches(id: &str, query: &str) -> bool {
    let name = smp_market::item_name(id).to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|w| name.contains(w))
}

impl Menus {
    pub fn prefs_of(&self, uuid: u128) -> Prefs {
        self.prefs.get(&uuid).cloned().unwrap_or_default()
    }

    /// The market opened fresh for the player: no search waits or is kept.
    pub fn opened(&mut self, uuid: u128) {
        if let Some(p) = self.prefs.get_mut(&uuid) {
            p.query.clear();
            p.searching = None;
        }
    }

    /// The player clicked the search: their next chat line is it.
    pub fn start_search(&mut self, uuid: u128, now: i64) {
        self.prefs.entry(uuid).or_default().searching = Some(now + SEARCH_MS);
    }

    /// Whether the player's chat line is the search they were asked for
    /// (once: it is no longer waited for).
    pub fn take_search(&mut self, uuid: u128, now: i64) -> bool {
        self.prefs
            .get_mut(&uuid)
            .and_then(|p| p.searching.take())
            .is_some_and(|until| now < until)
    }

    /// Whether any player is still to type a search.
    pub fn any_searching(&self, now: i64) -> bool {
        self.prefs
            .values()
            .any(|p| p.searching.is_some_and(|until| now < until))
    }

    /// The search they typed: the page of its results.
    pub fn set_query(&mut self, uuid: u128, text: &str) -> Page {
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
        self.prefs.entry(uuid).or_default().query = query.trim().chars().take(QUERY_MAX).collect();
        Page::Search(0)
    }

    /// The items of a list page, filtered and sorted as the player chose.
    fn listing(
        &self,
        shop: &ShopConfig,
        market: &Market,
        uuid: u128,
        origin: Origin,
    ) -> Vec<String> {
        let prefs = self.prefs_of(uuid);
        let mut items: Vec<String> = match origin {
            Origin::Category(c) => categories(shop, &market.config)
                .into_iter()
                .nth(c)
                .map(|c| c.2)
                .unwrap_or_default(),
            Origin::Search => {
                let mut all: Vec<String> = Vec::new();
                for (.., list) in categories(shop, &market.config) {
                    for id in list {
                        if !all.contains(&id) && matches(&id, &prefs.query) {
                            all.push(id);
                        }
                    }
                }
                all
            }
        };
        items.retain(|id| {
            let p = market.price(id);
            match prefs.filter {
                Filter::All => true,
                Filter::Buyable => p.buy > 0,
                Filter::Sellable => p.sell > 0,
            }
        });
        // What it costs to buy one; what it pays when only the sellable are
        // shown (or when the market doesn't sell it).
        let price = |id: &String| {
            let p = market.price(id);
            if prefs.filter != Filter::Sellable && p.buy > 0 {
                p.buy
            } else {
                p.sell
            }
        };
        let name = |id: &String| smp_market::item_name(id).to_lowercase();
        match prefs.sort {
            Sort::Default => {}
            Sort::AtoZ => items.sort_by_cached_key(name),
            Sort::ZtoA => {
                items.sort_by_cached_key(name);
                items.reverse();
            }
            Sort::Lowest => items.sort_by_cached_key(|id| (price(id), name(id))),
            Sort::Highest => {
                items.sort_by_cached_key(|id| (std::cmp::Reverse(price(id)), name(id)));
            }
        }
        items
    }

    pub fn layout(&self, shop: &ShopConfig, market: &Market, uuid: u128) -> Vec<Cell> {
        let Some((_, page)) = self.views.get(&uuid) else {
            return Vec::new();
        };
        let prefs = self.prefs_of(uuid);
        let mut cells = vec![Cell::Empty; SIZE];
        for c in cells.iter_mut().skip(PER_PAGE) {
            *c = Cell::Filler;
        }
        cells[BALANCE] = Cell::Balance;
        if market.config.orders.enabled {
            cells[EXCHANGE] = Cell::Orders;
        }
        cells[CLOSE] = Cell::Close;
        let list = match page {
            Page::Category(c, p) => Some((Origin::Category(*c), *p)),
            Page::Search(p) => Some((Origin::Search, *p)),
            _ => None,
        };
        if let Some((origin, p)) = list {
            let items = self.listing(shop, market, uuid, origin);
            for (i, id) in items.iter().skip(p * PER_PAGE).take(PER_PAGE).enumerate() {
                cells[i] = Cell::Item(id.clone());
            }
            cells[BACK] = Cell::Back;
            if p > 0 {
                cells[PREV] = Cell::Prev;
            }
            if (p + 1) * PER_PAGE < items.len() {
                cells[NEXT] = Cell::Next;
            }
            cells[FILTER] = Cell::Filter(prefs.filter);
            cells[SORT] = Cell::Sort(prefs.sort);
            cells[SEARCH] = Cell::Search(prefs.query.clone());
        }
        match page {
            Page::Main => {
                let cats = categories(shop, &market.config);
                for (slot, (icon, name, items)) in CATEGORY_SLOTS.iter().zip(&cats) {
                    cells[*slot] = Cell::Category(icon.clone(), name.clone(), items.len());
                }
                cells[NEWS] = Cell::News;
                cells[SEARCH] = Cell::Search(prefs.query);
            }
            Page::Category(..) | Page::Search(_) => {}
            Page::Item(id, ..) => {
                for c in cells.iter_mut().take(PER_PAGE) {
                    *c = Cell::Filler;
                }
                cells[ICON] = Cell::Detail(id.clone());
                let p = market.config.items.get(id).copied().unwrap_or_default();
                for (slot, n) in BUYS {
                    cells[slot] = if p.buy > 0 || market.config.orders.enabled {
                        Cell::Buy(id.clone(), n)
                    } else {
                        Cell::Filler
                    };
                }
                for (slot, n) in SELLS {
                    cells[slot] = if p.sell > 0 || market.config.orders.enabled {
                        Cell::Sell(id.clone(), n)
                    } else {
                        Cell::Filler
                    };
                }
                if p.sell > 0 || market.config.orders.enabled {
                    cells[SELL_ALL] = Cell::SellAll(id.clone());
                }
                cells[CHART_DAY] = Cell::Chart(id.clone(), Chart::Day);
                cells[CHART_WEEK] = Cell::Chart(id.clone(), Chart::Week);
                cells[BACK] = Cell::Back;
            }
        }
        cells
    }

    /// A click on the menu's `slot`: the page moves here; a trade is the
    /// glue's to make.
    pub fn click(&mut self, shop: &ShopConfig, market: &Market, uuid: u128, slot: usize) -> Click {
        let cells = self.layout(shop, market, uuid);
        let cats = categories(shop, &market.config).len();
        let Some((_, page)) = self.views.get_mut(&uuid) else {
            return Click::Nothing;
        };
        match (cells.get(slot), page.clone()) {
            (Some(Cell::Close), _) => Click::Close,
            (Some(Cell::Orders), from) => Click::Orders(from),
            (Some(Cell::Category(..)), Page::Main) => {
                match CATEGORY_SLOTS.iter().position(|s| *s == slot) {
                    Some(i) if i < cats => {
                        *page = Page::Category(i, 0);
                        Click::Show
                    }
                    _ => Click::Nothing,
                }
            }
            (Some(Cell::Search(_)), _) => Click::Search,
            (Some(Cell::Filter(f)), Page::Category(..) | Page::Search(_)) => {
                self.prefs.entry(uuid).or_default().filter = f.next();
                *page = first_page(&page.clone());
                Click::Show
            }
            (Some(Cell::Sort(s)), Page::Category(..) | Page::Search(_)) => {
                self.prefs.entry(uuid).or_default().sort = s.next();
                *page = first_page(&page.clone());
                Click::Show
            }
            (Some(Cell::Item(id)), Page::Category(c, p)) => {
                *page = Page::Item(id.clone(), Origin::Category(c), p);
                Click::Show
            }
            (Some(Cell::Item(id)), Page::Search(p)) => {
                *page = Page::Item(id.clone(), Origin::Search, p);
                Click::Show
            }
            (Some(Cell::Back), Page::Category(..) | Page::Search(_)) => {
                *page = Page::Main;
                Click::Show
            }
            (Some(Cell::Back), Page::Item(_, origin, p)) => {
                *page = match origin {
                    Origin::Category(c) => Page::Category(c, p),
                    Origin::Search => Page::Search(p),
                };
                Click::Show
            }
            (Some(Cell::Prev), Page::Category(c, p)) => {
                *page = Page::Category(c, p.saturating_sub(1));
                Click::Show
            }
            (Some(Cell::Prev), Page::Search(p)) => {
                *page = Page::Search(p.saturating_sub(1));
                Click::Show
            }
            (Some(Cell::Next), Page::Category(c, p)) => {
                *page = Page::Category(c, p + 1);
                Click::Show
            }
            (Some(Cell::Next), Page::Search(p)) => {
                *page = Page::Search(p + 1);
                Click::Show
            }
            (Some(Cell::Buy(id, n)), _) => Click::Buy(id.clone(), *n),
            (Some(Cell::Sell(id, n)), _) => Click::Sell(id.clone(), *n),
            (Some(Cell::SellAll(id)), _) => Click::SellAll(id.clone()),
            (Some(Cell::Chart(id, c)), _) => Click::Chart(id.clone(), *c),
            _ => Click::Nothing,
        }
    }

    /// `/market <item>`: straight to its page (back goes to its category,
    /// on the page the player's filter and sort put it).
    pub fn page_of(
        &self,
        shop: &ShopConfig,
        market: &Market,
        uuid: u128,
        id: &str,
    ) -> Option<Page> {
        if !market.config.items.contains_key(id) {
            return None;
        }
        let c = categories(shop, &market.config)
            .iter()
            .position(|c| c.2.iter().any(|i| i == id))
            .unwrap_or(0);
        let p = self
            .listing(shop, market, uuid, Origin::Category(c))
            .iter()
            .position(|i| i == id)
            .unwrap_or(0)
            / PER_PAGE;
        Some(Page::Item(id.to_owned(), Origin::Category(c), p))
    }
}

/// A list page's first page (after the filter or sort changed).
fn first_page(page: &Page) -> Page {
    match page {
        Page::Category(c, _) => Page::Category(*c, 0),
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
        m.layout(shop, market, 1)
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
                Filter::Buyable,
                Sort::Default,
                vec!["apple", "banana", "diamond"],
            ),
            (
                Filter::Sellable,
                Sort::Default,
                vec!["apple", "coal", "diamond"],
            ),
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
            // An item the market only buys is priced at what it pays.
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
            // Sellable only: by what the market pays.
            (
                Filter::Sellable,
                Sort::Lowest,
                vec!["apple", "coal", "diamond"],
            ),
            (
                Filter::Sellable,
                Sort::Highest,
                vec!["diamond", "coal", "apple"],
            ),
            (
                Filter::Buyable,
                Sort::Highest,
                vec!["diamond", "banana", "apple"],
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
        let (shop, market) = small();
        let mut m = Menus::default();
        m.views.insert(1, (Some(3), Page::Category(0, 0)));
        let mut filters = Vec::new();
        for _ in 0..3 {
            assert_eq!(m.click(&shop, &market, 1, FILTER), Click::Show);
            filters.push(m.prefs_of(1).filter);
        }
        assert_eq!(filters, [Filter::Buyable, Filter::Sellable, Filter::All]);
        let mut sorts = Vec::new();
        for _ in 0..5 {
            assert_eq!(m.click(&shop, &market, 1, SORT), Click::Show);
            sorts.push(m.prefs_of(1).sort);
        }
        assert_eq!(
            sorts,
            [
                Sort::AtoZ,
                Sort::ZtoA,
                Sort::Lowest,
                Sort::Highest,
                Sort::Default
            ]
        );
        // Each choice keeps the player on the first page of the list.
        assert_eq!(m.views[&1].1, Page::Category(0, 0));
    }

    #[test]
    fn a_search_lists_matches_from_every_category_and_back_returns_to_it() {
        let (shop, market) = configs();
        let mut m = Menus::default();
        m.views.insert(1, (Some(3), Page::Main));
        assert_eq!(m.click(&shop, &market, 1, SEARCH), Click::Search);
        m.start_search(1, 1_000);
        assert!(m.take_search(1, 2_000));
        assert!(!m.take_search(1, 2_000), "a search is asked for once");
        m.start_search(1, 1_000);
        assert!(!m.take_search(1, 1_000 + SEARCH_MS), "it times out");
        m.set_query(1, "§cdia§lmond");
        assert_eq!(m.prefs[&1].query, "diamond", "formatting codes are dropped");
        let page = m.set_query(1, "  DIAMOND  ");
        assert_eq!(page, Page::Search(0));
        m.views.insert(1, (Some(3), page));
        let found = shown(&m, &shop, &market);
        assert!(found.contains(&"diamond".to_owned()));
        assert!(found.iter().all(|i| i.contains("diamond")), "{found:?}");
        // The filter works on the results too.
        m.prefs.entry(1).or_default().filter = Filter::Sellable;
        assert!(shown(&m, &shop, &market).contains(&"diamond".to_owned()));
        // An item's page from the results goes back to them.
        let at = m
            .layout(&shop, &market, 1)
            .iter()
            .position(|c| *c == Cell::Item("minecraft:diamond".into()))
            .unwrap();
        assert_eq!(m.click(&shop, &market, 1, at), Click::Show);
        assert!(
            matches!(&m.views[&1].1, Page::Item(id, Origin::Search, 0) if id == "minecraft:diamond")
        );
        assert_eq!(m.click(&shop, &market, 1, BACK), Click::Show);
        assert_eq!(m.views[&1].1, Page::Search(0));
        assert_eq!(m.click(&shop, &market, 1, BACK), Click::Show);
        assert_eq!(m.views[&1].1, Page::Main);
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
    fn categories_then_items_then_an_items_page_and_back() {
        let (shop, market) = configs();
        let mut m = Menus::default();
        m.views.insert(1, (Some(3), Page::Main));
        let cells = m.layout(&shop, &market, 1);
        assert!(matches!(&cells[10], Cell::Category(_, name, _) if name == "Farming"));
        assert_eq!(cells[NEWS], Cell::News);
        // Mining is the second category.
        assert_eq!(m.click(&shop, &market, 1, 11), Click::Show);
        let cells = m.layout(&shop, &market, 1);
        let at = cells
            .iter()
            .position(|c| *c == Cell::Item("minecraft:diamond".into()))
            .unwrap();
        assert_eq!(m.click(&shop, &market, 1, at), Click::Show);
        let cells = m.layout(&shop, &market, 1);
        assert_eq!(cells[ICON], Cell::Detail("minecraft:diamond".into()));
        assert_eq!(
            m.click(&shop, &market, 1, 21),
            Click::Buy("minecraft:diamond".into(), 64)
        );
        assert_eq!(
            m.click(&shop, &market, 1, 23),
            Click::Sell("minecraft:diamond".into(), 1)
        );
        assert_eq!(
            m.click(&shop, &market, 1, SELL_ALL),
            Click::SellAll("minecraft:diamond".into())
        );
        assert_eq!(
            m.click(&shop, &market, 1, CHART_WEEK),
            Click::Chart("minecraft:diamond".into(), Chart::Week)
        );
        assert_eq!(m.click(&shop, &market, 1, BACK), Click::Show);
        assert_eq!(m.views[&1].1, Page::Category(1, 0));
        assert_eq!(m.click(&shop, &market, 1, BACK), Click::Show);
        assert_eq!(m.views[&1].1, Page::Main);
        assert_eq!(m.click(&shop, &market, 1, CLOSE), Click::Close);
        assert_eq!(m.click(&shop, &market, 1, 0), Click::Nothing);
    }

    #[test]
    fn a_side_the_market_doesnt_trade_has_no_buttons() {
        let (shop, market) = configs();
        let mut m = Menus::default();
        let page = m.page_of(&shop, &market, 1, "minecraft:bread").unwrap();
        m.views.insert(1, (Some(3), page));
        let cells = m.layout(&shop, &market, 1);
        assert_eq!(cells[19], Cell::Buy("minecraft:bread".into(), 1));
        assert_eq!(cells[23], Cell::Filler, "the market doesn't buy bread");
        assert_eq!(cells[SELL_ALL], Cell::Filler);
        assert_eq!(m.page_of(&shop, &market, 1, "minecraft:nether_star"), None);
    }
}
