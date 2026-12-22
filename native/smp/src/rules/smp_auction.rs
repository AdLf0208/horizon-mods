// The auction house (`/ah`): players sell to players. A listing is a fixed
// price or a timed auction; listing is free, and a sale pays the seller the
// price less any configured `sale_tax_percent` (0 by default, burned as
// `auction_tax`). Listed items leave the seller's inventory at once; what
// doesn't sell (and what an auction's winner gets) waits in the player's mail
// (`/ah claim`, or the menu's mail page). Bids are held in the `auction`
// pool until the auction ends or someone bids more. A bid in the last
// `snipe_seconds` pushes the end back to that much. The seller may be
// offline: their money goes to their account and a note waits for them.
//
// Everything (listings, mail, notes, today's numbers) is written into
// `economy.json` with the balances and pools (`Economy::ext("auction")`), so
// a crash can never split the money from the items. The game runs every
// action on its one server thread, under the SMP's lock: of two players who
// buy the same listing at once, the second finds it gone.
//
// A listing carries the whole stack: its enchantments, name, damage,
// contents (a shulker box's, a bundle's) and every other component, kept as
// the glue encodes it (`Whole::data`) and given back exactly so
// (`native_give_stack`). Listings and mail from before 0.31 hold plain items
// by id and count (no `stack`) and are given back as they were. No game
// types: the glue lends the items (`Hand`) and draws the menu from `Cell`s.
// Added to the game as `game::smp_auction`; also a module of this crate, for
// its tests.

use super::smp_economy::{DAY_MS, Economy, MAX_AMOUNT, Out, Player, parse_amount};
use super::smp_market::{Bag, item_name, valid_id};
use super::smp_perm::May;
use super::smp_shop::title;
use super::smp_store::{parse_uuid, uuid_string};
use super::smp_style::{self, GOLD, GREEN, Span, trade_item};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The pool bids wait in.
pub const POOL: &str = "auction";
/// Maximum configurable completed-sale tax percent (clamped in use).
pub const MAX_SALE_TAX_PERCENT: i64 = 50;
/// Rows of the menu and its slots; listing slots a page.
pub const ROWS: u8 = 6;
pub const SIZE: usize = 54;
use super::smp_market_menu::{self as menu, PER_PAGE, SEARCH, SORT, TYPE, short, step};
/// Sales kept for the reports and `/hub`.
const SALES: usize = 100;

const BACK: usize = 45;
const REVIEW_BACK: usize = 18;
pub(crate) const ADMIN_REVIEW: usize = 25;
pub(crate) const CONFIRM: usize = 22;
pub(crate) use super::smp_market_menu::MAIL;
/// `config.json`'s `auction`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// Listings one player may have at once, to start with; one more for
    /// every `listing_every_hours` hours played here, up to `max_listings`.
    pub start_listings: usize,
    pub listing_every_hours: i64,
    pub max_listings: usize,
    /// How long a fixed-price listing stays.
    pub listing_hours: i64,
    /// An auction's length when not given, and the longest.
    pub auction_hours: i64,
    pub auction_hours_max: i64,
    /// The smallest raise, in percent of the current bid (at least 1 coin).
    pub bid_step_percent: i64,
    /// A bid this close to the end pushes the end back to this much.
    pub snipe_seconds: i64,
    /// Optional percentage fee on completed sales (0 = off, clamped to `0..=50`,
    /// integer floor, burned out of the economy; listing stays free).
    #[serde(default)]
    pub sale_tax_percent: i64,
}

impl Config {
    pub(crate) fn migrate_duration(&mut self) -> bool {
        if (self.auction_hours, self.auction_hours_max) != (12, 24) {
            return false;
        }
        let defaults = Self::default();
        self.auction_hours = defaults.auction_hours;
        self.auction_hours_max = defaults.auction_hours_max;
        true
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            start_listings: 5,
            listing_every_hours: 2,
            max_listings: 50,
            listing_hours: 48,
            auction_hours: 24,
            auction_hours_max: 48,
            bid_step_percent: 5,
            snipe_seconds: 60,
            sale_tax_percent: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bid {
    pub uuid: String,
    pub name: String,
    pub amount: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Listing {
    pub id: u64,
    pub seller: String,
    pub seller_name: String,
    pub item: String,
    pub count: u32,
    /// The whole stack as the glue encodes it; None: `count` plain `item`
    /// (a listing from before 0.31).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    /// The price (fixed), or the starting bid (auction).
    pub price: i64,
    pub auction: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bid: Option<Bid>,
    pub created: i64,
    pub ends: i64,
}

impl Listing {
    pub fn fits(&self, bag: &mut dyn Hand) -> bool {
        Goods::of(self).fit(bag)
    }

    /// What it costs now: the price, the bid, or the starting bid.
    pub fn amount(&self) -> i64 {
        self.bid.as_ref().map_or(self.price, |b| b.amount)
    }
}

/// Items waiting for a player.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Parcel {
    pub item: String,
    pub count: u32,
    /// The whole stack, as `Listing::stack`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    /// `expired`, `won`, `cancelled`...
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sale {
    pub time: i64,
    pub item: String,
    pub count: u32,
    pub price: i64,
    pub auction: bool,
}

/// Today's numbers (UTC day).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Today {
    pub day: i64,
    pub sales: u32,
    pub volume: i64,
}

/// What `economy.json`'s `ext.auction` holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Data {
    pub next_id: u64,
    pub listings: Vec<Listing>,
    pub mail: BTreeMap<String, Vec<Parcel>>,
    /// Lines for players who were offline, given when they are next on.
    pub notes: BTreeMap<String, Vec<String>>,
    pub sales: Vec<Sale>,
    pub today: Today,
}

/// A whole stack as the glue lends it: its id and count (what lines and
/// menus show) and the stack itself in the glue's encoding, every component
/// kept. The glue's encoding is the truth; `item` and `count` repeat it.
#[derive(Clone, Debug, PartialEq)]
pub struct Whole {
    pub item: String,
    pub count: u32,
    pub data: String,
}

/// The acting player's items, whole stacks too.
pub trait Hand: Bag {
    /// The main hand's stack (None: empty hand), or why it can't be sold.
    fn held_whole(&self) -> Option<Result<Whole, String>>;
    /// Takes `count` of the main hand's stack while it is still exactly
    /// The part removed from the hand, or a player-facing reason it could
    /// not be taken. The rest stays in the hand.
    fn take_held(&mut self, held: &Whole, count: u32) -> Result<Whole, String>;
    /// Whether `stack` fits whole in the inventory.
    fn fits(&mut self, stack: &Whole) -> bool;
    /// Gives `stack` where it fits: what didn't fit (None: all of it given).
    fn give_whole(&mut self, stack: &Whole) -> Option<Whole>;
}

/// Items on their way: plain (`stack` None) or one whole stack.
struct Goods {
    item: String,
    count: u32,
    stack: Option<String>,
}

impl Goods {
    fn of(l: &Listing) -> Self {
        Self {
            item: l.item.clone(),
            count: l.count,
            stack: l.stack.clone(),
        }
    }
    fn whole(&self) -> Option<Whole> {
        self.stack.as_ref().map(|data| Whole {
            item: self.item.clone(),
            count: self.count,
            data: data.clone(),
        })
    }
    /// Whether they fit in `bag` now.
    fn fit(&self, bag: &mut dyn Hand) -> bool {
        match self.whole() {
            Some(w) => bag.fits(&w),
            None => bag.room(&self.item) >= self.count,
        }
    }
    /// Gives them: how many went, and what is left (None: all went).
    fn give(&self, bag: &mut dyn Hand) -> (u32, Option<Goods>) {
        match self.whole() {
            Some(w) => match bag.give_whole(&w) {
                None => (self.count, None),
                Some(rest) => (
                    self.count.saturating_sub(rest.count),
                    Some(Goods {
                        item: rest.item,
                        count: rest.count,
                        stack: Some(rest.data),
                    }),
                ),
            },
            None => {
                let given = if self.count > 0 {
                    bag.give(&self.item, self.count)
                } else {
                    0
                };
                let left = self.count - given.min(self.count);
                let rest = (left > 0).then(|| Goods {
                    item: self.item.clone(),
                    count: left,
                    stack: None,
                });
                (given, rest)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ListingType {
    #[default]
    All,
    BuyNow,
    Auctions,
}

impl ListingType {
    pub const NAMES: [&'static str; 3] = ["All Listings", "Buy Now", "Auctions"];

    fn step(self, right: bool) -> Self {
        let choices = [Self::All, Self::BuyNow, Self::Auctions];
        choices[step(self as usize, choices.len(), right)]
    }

    fn matches(self, listing: &Listing) -> bool {
        match self {
            Self::All => true,
            Self::BuyNow => !listing.auction,
            Self::Auctions => listing.auction,
        }
    }
}

/// Which listings a list page shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    All,
    Item(String),
    /// Only the current page is narrowed. Search parents keep their own type.
    Typed(ListingType, Box<Filter>),
    Search {
        query: String,
        parent: Option<Box<Page>>,
    },
}

impl Filter {
    fn listing_type(&self) -> ListingType {
        match self {
            Self::Typed(kind, _) => *kind,
            _ => ListingType::All,
        }
    }

    fn scope(&self) -> &Self {
        match self {
            Self::Typed(_, scope) => scope,
            _ => self,
        }
    }

    fn scope_mut(&mut self) -> &mut Self {
        match self {
            Self::Typed(_, scope) => scope,
            _ => self,
        }
    }

    fn set_type(&mut self, kind: ListingType) {
        match self {
            Self::Typed(_, scope) if kind == ListingType::All => {
                *self = std::mem::replace(scope, Self::All);
            }
            Self::Typed(current, _) => *current = kind,
            _ if kind != ListingType::All => {
                let scope = std::mem::replace(self, Self::All);
                *self = Self::Typed(kind, Box::new(scope));
            }
            _ => {}
        }
    }

    fn query(&self) -> Option<&str> {
        match self.scope() {
            Self::Search { query, .. } => Some(query),
            _ => None,
        }
    }

    fn market_item(&self) -> Option<&str> {
        match self.scope() {
            Self::Item(id) => Some(id),
            Self::Search { parent, .. } => parent.as_deref()?.market_item(),
            _ => None,
        }
    }
}

/// How a list page orders its listings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    /// The lowest price for a unit first.
    Cheapest,
    Expensive,
    Newest,
    Oldest,
    EndingSoon,
    /// In an order that holds while the page is open: the seed it was shuffled with.
    Random(u64),
}

impl Sort {
    /// The names of the orders, in the order the sort button goes through them.
    pub const NAMES: [&'static str; 6] = [
        "Cheapest",
        "Most expensive",
        "Newest",
        "Oldest",
        "Ending Soon",
        "Random",
    ];

    pub fn index(self) -> usize {
        match self {
            Sort::Cheapest => 0,
            Sort::Expensive => 1,
            Sort::Newest => 2,
            Sort::Oldest => 3,
            Sort::EndingSoon => 4,
            Sort::Random(_) => 5,
        }
    }

    fn at(index: usize, seed: u64) -> Self {
        match index % Self::NAMES.len() {
            0 => Sort::Cheapest,
            1 => Sort::Expensive,
            2 => Sort::Newest,
            3 => Sort::Oldest,
            4 => Sort::EndingSoon,
            _ => Sort::Random(seed),
        }
    }

    /// The next order (`back`: the one before), the random one shuffled with `seed`.
    pub fn step(self, back: bool, seed: u64) -> Self {
        let i = self.index();
        Self::at(step(i, Self::NAMES.len(), back), seed)
    }

    // Random was saved as 4 before Ending Soon was inserted ahead of it.
    fn saved_index(self) -> usize {
        match self {
            Self::Random(_) => 4,
            Self::EndingSoon => 5,
            _ => self.index(),
        }
    }

    fn from_saved(index: usize, seed: u64) -> Self {
        match index {
            4 => Self::Random(seed),
            5 => Self::EndingSoon,
            _ => Self::at(index, seed),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    List(Filter, Sort, usize),
    Mine(usize, Option<Box<Page>>),
    Mail(usize, Option<Box<Page>>),
    Confirm(u64, Box<Page>),
    Staff(u64, Box<Page>),
}

impl Page {
    pub fn market_item(&self) -> Option<&str> {
        match self {
            Self::List(filter, ..) => filter.market_item(),
            _ => None,
        }
    }

    pub fn restore_preferences(&mut self, saved: &super::smp_market_menu::Profile, seed: u64) {
        if let Self::List(_, sort, _) = self {
            *sort = Sort::from_saved(saved.auction_sort, seed);
        }
    }

    pub fn remember_preferences(
        &self,
        cell: &Cell,
        menus: &mut super::smp_market_menu::Menus,
        who: u128,
    ) {
        if let (Self::List(_, sort, _), Cell::SortBy(_)) = (self, cell) {
            menus.change_profile(who).auction_sort = sort.saved_index();
        }
    }

    pub fn home() -> Self {
        Self::List(Filter::All, Sort::Cheapest, 0)
    }
    pub fn parent(&self) -> Option<&Page> {
        match self {
            Self::List(filter, ..) => match filter.scope() {
                Filter::Search { parent, .. } => parent.as_deref(),
                _ => None,
            },
            Self::Mine(_, parent) | Self::Mail(_, parent) => parent.as_deref(),
            Self::Confirm(_, parent) | Self::Staff(_, parent) => Some(parent),
        }
    }
    pub fn index(&self) -> usize {
        match self {
            Self::List(_, _, i) | Self::Mine(i, _) | Self::Mail(i, _) => *i,
            _ => 0,
        }
    }
    fn set_index(&mut self, n: usize) {
        match self {
            Self::List(_, _, i) | Self::Mine(i, _) | Self::Mail(i, _) => *i = n,
            _ => {}
        }
    }
    fn search_parent_mut(&mut self) -> Option<&mut Page> {
        let Self::List(filter, ..) = self else {
            return None;
        };
        match filter.scope_mut() {
            Filter::Search { parent, .. } => parent.as_deref_mut(),
            _ => None,
        }
    }

    fn clear_search(mut self) -> Self {
        while let Some(parent) = self.search_parent_mut() {
            self = std::mem::replace(parent, Self::home());
        }
        if let Self::List(filter, _, index) = &mut self
            && filter.query().is_some()
        {
            *filter.scope_mut() = Filter::All;
            *index = 0;
        }
        self
    }

    pub fn command_search(text: String) -> Self {
        Self::List(
            Filter::Search {
                query: text.to_lowercase(),
                parent: None,
            },
            Sort::Cheapest,
            0,
        )
    }

    pub fn search(&mut self, text: String) {
        let Page::List(filter, sort, index) = self else {
            return;
        };
        let text = text.to_lowercase();
        if *index == 0 && filter.query() == Some(text.as_str()) {
            return;
        }
        let kind = filter.listing_type();
        let sort = *sort;
        // Bound the recursive parent chain while retaining the original scope.
        let ancestor = (0..31).try_fold(&mut *self, |page, _| page.search_parent_mut());
        if let Some(ancestor) = ancestor
            && let Some(parent) = ancestor.search_parent_mut()
        {
            *ancestor = std::mem::replace(parent, Page::home());
        }
        let parent = Box::new(std::mem::replace(self, Page::home()));
        let mut filter = Filter::Search {
            query: text,
            parent: Some(parent),
        };
        filter.set_type(kind);
        *self = Self::List(filter, sort, 0);
    }
    pub fn label(&self) -> String {
        match self {
            Self::List(filter, ..) => match filter.scope() {
                Filter::Search { query, .. } => format!("Auctions · {}", short(query)),
                Filter::Item(id) => format!("Auctions · {}", item_name(id)),
                _ => "Auction House".into(),
            },
            Self::Mine(..) => "My Listings".into(),
            Self::Mail(..) => "Auction Mailbox".into(),
            Self::Confirm(id, _) => format!("Review Listing #{id}"),
            Self::Staff(id, _) => format!("Staff · Cancel #{id}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Empty,
    Filler,
    TypeFilter(ListingType),
    SortBy(Sort),
    Listing(u64),
    Parcel(usize, Parcel),
    Back,
    Page(usize),
    Mine(usize),
    Mail(bool),
    Cancel,
    Search(String),
    Unavailable,
    Create,
    CustomBid(u64, i64),
    ReviewedBid(u64, i64, i64),
    Confirm(Deal),
    AdminReview(u64),
    Locked(&'static str),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Deal {
    Buy(u64, i64),
    Bid(u64, i64),
    Withdraw(u64),
    AdminCancel(u64, i64, bool),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Click {
    Nothing,
    Redraw,
    Exit,
    Market,
    Search,
    Create,
    CustomBid(u64, i64),
    Stale,
    Execute(Deal),
    ClaimAll,
    EmptyClaim,
    EmptySearch,
    MailChanged,
    Claim(usize),
}

/// What a command asks for: lines, or the menu on a page.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Out(Vec<Out>),
    Open(Page),
    SearchPrompt,
}

/// The help button's lore, a line each.
pub const HELP_LINES: [&str; 5] = [
    "Select a listing to review the price",
    "/ah sell <price> [count]",
    "/ah auction <start> [hours]",
    "/ah search [words]",
    "/ah claim",
];

pub struct AuctionHouse {
    pub config: Config,
    pub data: Data,
    dirty: bool,
    /// The open menus: window and page.
    pub views: HashMap<u128, (Option<i32>, Page)>,
    /// The cells each open menu was last drawn with (`draw`): a click means
    /// what the player saw in that slot, not what is there now. Listings
    /// come and go, and a listing ends, while a menu stays open without
    /// being drawn again.
    pub(crate) shown: HashMap<u128, Vec<Cell>>,
    /// The players on (the glue sets it once a second): a line to one who
    /// isn't waits as a note.
    pub online: HashSet<u128>,
    /// Money moves that failed after the items moved (the audit log
    /// couldn't be written): the glue logs them.
    pub problems: Vec<String>,
}

/// `2d 5h`, `3h 05m`, `12m`: the time left on a listing.
pub fn span(ms: i64) -> String {
    let m = ms.max(0) / 60_000;
    let (d, h, m) = (m / 1440, m / 60 % 24, m % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m")
    }
}

/// A listing's place in a shuffle: a mix of the shuffle's seed and its id.
fn shuffle_key(seed: u64, id: u64) -> u64 {
    let mut x = seed ^ id.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// `price * percent / 100`, without overflow.
fn percent(price: i64, percent: i64) -> i64 {
    (i128::from(price) * i128::from(percent.clamp(0, 100)) / 100) as i64
}

impl AuctionHouse {
    /// The auction house as the economy keeps it.
    pub fn open(economy: &Economy, config: Config) -> Self {
        let data = economy
            .ext("auction")
            .and_then(|v| serde_json::from_value::<Data>(v.clone()).ok())
            .unwrap_or_default();
        Self {
            config,
            data,
            dirty: false,
            views: HashMap::new(),
            shown: HashMap::new(),
            online: HashSet::new(),
            problems: Vec::new(),
        }
    }

    /// Writes the state into the economy (saved with the money).
    pub fn store(&mut self, economy: &mut Economy) {
        if self.dirty {
            economy.set_ext(
                "auction",
                serde_json::to_value(&self.data).unwrap_or_default(),
            );
            self.dirty = false;
        }
    }

    pub fn live_count(&self, item: &str, now: i64) -> usize {
        if !self.config.enabled {
            return 0;
        }
        self.data
            .listings
            .iter()
            .filter(|l| l.ends > now && l.item == item)
            .count()
    }

    pub fn listing(&self, id: u64) -> Option<&Listing> {
        self.data.listings.iter().find(|l| l.id == id)
    }

    pub fn mail_of(&self, uuid: u128) -> &[Parcel] {
        self.data
            .mail
            .get(&uuid_string(uuid))
            .map_or(&[], Vec::as_slice)
    }

    /// Items to `uuid`'s mail.
    fn post(&mut self, uuid: &str, goods: Goods, why: &str) {
        if goods.count == 0 {
            return;
        }
        self.data
            .mail
            .entry(uuid.to_owned())
            .or_default()
            .push(Parcel {
                item: goods.item,
                count: goods.count,
                stack: goods.stack,
                why: why.to_owned(),
            });
        self.dirty = true;
    }

    /// A whole stack to `uuid`'s mail: what the `/sell` menu couldn't give
    /// back (the player had left, or had no room).
    pub fn mail_whole(&mut self, uuid: u128, w: Whole, why: &str) {
        let goods = Goods {
            item: w.item,
            count: w.count,
            stack: Some(w.data),
        };
        self.post(&uuid_string(uuid), goods, why);
    }

    /// A line to a player: now if they are on, else when they next are.
    fn notify(&mut self, out: &mut Vec<Out>, uuid: &str, line: String) {
        match parse_uuid(uuid) {
            Some(u) if self.online.contains(&u) => out.push(Out::Tell(u, line)),
            _ => {
                let notes = self.data.notes.entry(uuid.to_owned()).or_default();
                notes.push(line);
                if notes.len() > 20 {
                    notes.remove(0);
                }
                self.dirty = true;
            }
        }
    }

    fn count_today(&mut self, now: i64) -> &mut Today {
        let day = now.div_euclid(DAY_MS);
        if self.data.today.day != day {
            self.data.today = Today {
                day,
                ..Today::default()
            };
        }
        &mut self.data.today
    }

    fn record_sale(&mut self, l: &Listing, price: i64, now: i64) {
        let t = self.count_today(now);
        t.sales += 1;
        t.volume = t.volume.saturating_add(price);
        self.data.sales.push(Sale {
            time: now,
            item: l.item.clone(),
            count: l.count,
            price,
            auction: l.auction,
        });
        if self.data.sales.len() > SALES {
            self.data.sales.remove(0);
        }
    }

    /// `64 wheat`.
    fn what(l: &Listing) -> String {
        format!("{} {}", l.count, item_name(&l.item))
    }

    /// Effective completed-sale tax percentage, clamped to `0..=50`.
    pub fn sale_tax_percent(&self) -> i64 {
        self.config.sale_tax_percent.clamp(0, MAX_SALE_TAX_PERCENT)
    }

    /// Completed-sale tax for `price` (exact integer floor).
    pub fn sale_tax(&self, price: i64) -> i64 {
        let pct = self.sale_tax_percent();
        if pct <= 0 || price <= 0 {
            return 0;
        }
        percent(price, pct)
    }

    /// The help button's lore, appending the Fee note when `sale_tax_percent > 0`.
    pub fn help_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = HELP_LINES.iter().map(|l| (*l).to_owned()).collect();
        let pct = self.sale_tax_percent();
        if pct > 0 {
            lines.push(format!("{pct}% sale fee"));
        }
        lines
    }

    /// Pays the seller `price - fee` from the bids' pool and burns `fee` when > 0.
    fn pay_seller(
        economy: &mut Economy,
        id: u64,
        seller: u128,
        price: i64,
        fee: i64,
    ) -> Result<(), String> {
        let fee = fee.clamp(0, price.max(0));
        let seller_net = price - fee;
        if seller_net > 0 {
            economy.from_pool("ah_sale", POOL, seller, seller_net, "")?;
        }
        if fee > 0 {
            economy.burn_pool("auction_tax", POOL, fee, &format!("listing #{id}"))?;
        }
        Ok(())
    }

    /// How many listings a player may have at once after `played` seconds
    /// here.
    pub fn listing_limit(&self, played: i64) -> usize {
        let every = self.config.listing_every_hours.max(1);
        let more = (played.max(0) / 3600 / every) as usize;
        self.config
            .start_listings
            .saturating_add(more)
            .min(self.config.max_listings)
    }

    pub(crate) fn check_listing_limit(&self, who: u128, played: i64) -> Result<(), String> {
        let owner = uuid_string(who);
        let limit = self.listing_limit(played);
        let listed = self
            .data
            .listings
            .iter()
            .filter(|l| l.seller == owner)
            .count();
        if listed >= limit {
            return Err(format!(
                "You may have {limit} listings at once: play longer for more."
            ));
        }
        Ok(())
    }

    pub(crate) fn default_hours(&self) -> i64 {
        self.config
            .auction_hours
            .min(self.config.auction_hours_max)
            .max(1)
    }

    /// Runs `/ah ...`; None for another command. `bag`: the acting player's
    /// items; `trades`: survival or adventure.
    #[allow(clippy::too_many_arguments)]
    pub fn command(
        &mut self,
        economy: &mut Economy,
        me: &Player,
        trades: bool,
        bag: &mut dyn Hand,
        played: i64,
        now: i64,
        line: &str,
    ) -> Option<Reply> {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.first() != Some(&"ah") {
            return None;
        }
        if !self.config.enabled {
            return Some(Reply::Out(vec![Out::Error(
                "The auction house is closed.".into(),
            )]));
        }
        let out = |o: Vec<Out>| Some(Reply::Out(o));
        let err = |s: &str| Some(Reply::Out(vec![Out::Error(s.into())]));
        let moves = matches!(words.get(1), Some(&("sell" | "auction" | "bid" | "buy")));
        if moves && !trades {
            return err(
                "The auction house trades only with players in survival or adventure mode.",
            );
        }
        let ah_help = || {
            let pct = self.sale_tax_percent();
            let note = if pct > 0 {
                Some(format!("{pct}% sale fee."))
            } else {
                None
            };
            smp_style::help(
                "Auction House",
                &[
                    ("/ah", "Browse active listings."),
                    (
                        "/ah search [words]",
                        "Find items or sellers. Omit words for private input.",
                    ),
                    (
                        "/ah sell <price> [count]",
                        "Sell the held stack. Market items open an offer review.",
                    ),
                    (
                        "/ah auction <start> [hours]",
                        "Auction the held stack to the highest bidder.",
                    ),
                    ("/ah bid <listing> <amount>", "Place a bid on an auction."),
                    ("/ah buy <listing>", "Buy a fixed-price listing."),
                    ("/ah cancel <listing>", "Withdraw your listing."),
                    ("/ah mine", "View your active trades."),
                    ("/ah mail", "View items waiting to be claimed."),
                    ("/ah claim", "Collect waiting deliveries."),
                ],
                note.as_deref(),
            )
        };
        match words[1..] {
            ["help"] => out(ah_help()),
            [] => Some(Reply::Open(Page::home())),
            ["mine"] => Some(Reply::Open(Page::Mine(0, None))),
            ["mail"] => Some(Reply::Open(Page::Mail(0, None))),
            ["search", ref q @ ..] => {
                let query = super::smp_market_menu::sanitize(&q.join(" "));
                if query.is_empty() {
                    return Some(Reply::SearchPrompt);
                }
                Some(Reply::Open(Page::command_search(query)))
            }
            ["sell", price] => out(self.list(economy, me, bag, played, price, None, None, now)),
            ["sell", price, count] => match count.parse::<u32>() {
                Ok(c) => out(self.list(economy, me, bag, played, price, Some(c), None, now)),
                Err(_) => err("Usage: /ah sell <price> [count]"),
            },
            ["auction", start] => out(self.list(
                economy,
                me,
                bag,
                played,
                start,
                None,
                Some(self.default_hours()),
                now,
            )),
            ["auction", start, hours] => match hours.parse::<i64>() {
                Ok(h) if (1..=self.config.auction_hours_max).contains(&h) => {
                    out(self.list(economy, me, bag, played, start, None, Some(h), now))
                }
                _ => err(&format!(
                    "An auction lasts 1 to {} hours.",
                    self.config.auction_hours_max
                )),
            },
            ["bid", id, amount] => match (id.parse::<u64>(), parse_amount(amount)) {
                (Ok(id), Some(a)) => out(self.bid(economy, me, id, Some(a), now)),
                _ => err("Usage: /ah bid <listing> <amount>"),
            },
            ["buy", id] => match id.parse::<u64>() {
                Ok(id) => out(self.buy(economy, me, bag, id, now)),
                Err(_) => err("Usage: /ah buy <listing>"),
            },
            ["cancel", id] => match id.parse::<u64>() {
                Ok(id)
                    if me.may.has(May::AdminAuction)
                        && self
                            .listing(id)
                            .is_some_and(|l| l.seller != uuid_string(me.uuid)) =>
                {
                    out(self.admin_cancel(economy, me, id))
                }
                Ok(id) => {
                    let mut o = self.withdraw(me, id);
                    if !matches!(o.first(), Some(Out::Error(_))) {
                        o.extend(self.claim(
                            me.uuid,
                            bag,
                            self.mail_of(me.uuid).len().checked_sub(1),
                        ));
                    }
                    out(o)
                }
                Err(_) => err("Usage: /ah cancel <listing>"),
            },
            ["claim"] => out(self.claim(me.uuid, bag, None)),
            _ => out(ah_help()),
        }
    }

    /// Lists the stack in the player's hand (or `count` of it): a fixed
    /// price, or an auction of `hours` starting at `price`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn list(
        &mut self,
        economy: &mut Economy,
        me: &Player,
        bag: &mut dyn Hand,
        played: i64,
        price: &str,
        count: Option<u32>,
        hours: Option<i64>,
        now: i64,
    ) -> Vec<Out> {
        let err = |s: String| vec![Out::Error(s)];
        let Some(price) = parse_amount(price) else {
            return err("The price must be a positive whole number.".into());
        };
        if let Err(why) = self.check_listing_limit(me.uuid, played) {
            return err(why);
        }
        let mine = uuid_string(me.uuid);
        let held = match bag.held_whole() {
            None => return err("Hold the items you want to sell.".into()),
            Some(Err(why)) => return err(why),
            Some(Ok(h)) => h,
        };
        if !valid_id(&held.item) {
            return err("That item can't be sold here.".into());
        }
        let count = count.unwrap_or(held.count);
        if count == 0 || count > held.count {
            return err(format!(
                "You hold {} {}.",
                held.count,
                item_name(&held.item)
            ));
        }
        // The stack leaves the hand before anything is written: from here
        // on it is either listed or given back, never both.
        let taken = match bag.take_held(&held, count) {
            Ok(taken) => taken,
            Err(why) => return err(why),
        };
        self.data.next_id += 1;
        let id = self.data.next_id;
        let ends = now + hours.unwrap_or(self.config.listing_hours).max(1) * 3_600_000;
        let entry = serde_json::json!({
            "kind": "ah_list", "id": id, "seller": mine, "item": &taken.item, "count": taken.count,
            "stack": &taken.data, "price": price, "auction": hours.is_some(), "ends": ends,
        });
        if let Err(e) = economy.record(entry) {
            self.data.next_id -= 1;
            // Back whole; what doesn't fit (it came from the hand: nothing,
            // unless the hand filled meanwhile) waits in the mail.
            if let Some(rest) = bag.give_whole(&taken) {
                let goods = Goods {
                    item: rest.item,
                    count: rest.count,
                    stack: Some(rest.data),
                };
                self.post(&mine, goods, "not listed");
            }
            return err(e);
        }
        let l = Listing {
            id,
            seller: mine,
            seller_name: me.name.clone(),
            item: taken.item,
            count: taken.count,
            stack: Some(taken.data),
            price,
            auction: hours.is_some(),
            bid: None,
            created: now,
            ends,
        };
        let pct = self.sale_tax_percent();
        let mut receipt = vec![
            Span::new(
                if l.auction {
                    format!("Auction #{id} · ")
                } else {
                    format!("Listed #{id} · ")
                },
                smp_style::WHITE,
            ),
            trade_item(l.count, &l.item),
            Span::new(if l.auction { " from " } else { " for " }, smp_style::WHITE),
            Span::new(economy.money(price), GOLD),
        ];
        if l.count > 1 {
            let unit = super::smp_orderbook::unit_amount(price, l.count);
            receipt.push(Span::new(format!(" ({unit}c each)"), smp_style::GRAY));
        }
        receipt.push(Span::new(
            format!(" · {}h", hours.unwrap_or(self.config.listing_hours)),
            smp_style::GRAY,
        ));
        if l.auction && pct > 0 {
            receipt.push(Span::new(format!(" · {pct}% sale fee"), smp_style::RED));
        } else if !l.auction {
            let fee = self.sale_tax(price);
            if fee > 0 {
                receipt.push(Span::new(
                    format!(" · {} fee", economy.money(fee)),
                    smp_style::RED,
                ));
                receipt.push(Span::new(
                    format!(" · {} when sold", economy.money(price - fee)),
                    GREEN,
                ));
            }
        }
        self.data.listings.push(l);
        self.dirty = true;
        vec![smp_style::rich(receipt)]
    }

    /// The smallest bid `l` takes now.
    pub fn min_bid(&self, l: &Listing) -> i64 {
        match &l.bid {
            None => l.price,
            Some(b) => b
                .amount
                .saturating_add(percent(b.amount, self.config.bid_step_percent).max(1)),
        }
    }

    /// Buys a fixed-price listing whole.
    pub fn buy(
        &mut self,
        economy: &mut Economy,
        me: &Player,
        bag: &mut dyn Hand,
        id: u64,
        now: i64,
    ) -> Vec<Out> {
        let err = |s: String| vec![Out::Error(s)];
        let Some(i) = self
            .data
            .listings
            .iter()
            .position(|l| l.id == id && l.ends > now)
        else {
            return err("That listing is gone (sold, withdrawn or ended).".into());
        };
        let l = self.data.listings[i].clone();
        if l.auction {
            return err(format!("#{id} is an auction: bid on it."));
        }
        if l.seller == uuid_string(me.uuid) {
            return err("That's your own listing (/ah cancel to take it back).".into());
        }
        if economy.balance(me.uuid) < l.price {
            return err(format!(
                "You only have {}.",
                economy.money(economy.balance(me.uuid))
            ));
        }
        let Some(seller) = parse_uuid(&l.seller) else {
            return err("That listing is damaged.".into());
        };
        if !l.fits(bag) {
            return err(format!("Make room for {} first.", Self::what(&l)));
        }
        let entry = serde_json::json!({
            "kind": "ah_buy", "id": id, "buyer": uuid_string(me.uuid), "seller": &l.seller,
            "item": &l.item, "count": l.count, "stack": &l.stack, "price": l.price,
        });
        if let Err(e) = economy.record(entry) {
            return err(e);
        }
        // Hold the buyer's coins in escrow before removing the listing or giving items.
        if let Err(e) = economy.to_pool("ah_hold", me.uuid, POOL, l.price, "") {
            return err(e);
        }
        // The listing leaves next: nothing can sell it twice.
        self.data.listings.remove(i);
        self.dirty = true;
        let (given, rest) = Goods::of(&l).give(bag);
        if given == 0 {
            self.data.listings.insert(i, l.clone());
            if let Err(e) = economy.from_pool("ah_hold_refund", POOL, me.uuid, l.price, "") {
                self.problems.push(format!(
                    "auction house sale #{id}: {} coins not paid back to {}: {e}",
                    l.price,
                    uuid_string(me.uuid)
                ));
            }
            return err("The items couldn't be given: nothing was bought.".into());
        }
        if let Some(rest) = rest {
            self.post(&uuid_string(me.uuid), rest, "bought");
        }
        let fee = self.sale_tax(l.price);
        let seller_net = l.price - fee;
        if let Err(e) = Self::pay_seller(economy, id, seller, l.price, fee) {
            self.problems.push(format!(
                "auction house sale #{id}: {seller_net} coins not paid to {}: {e}",
                uuid_string(seller)
            ));
        }
        self.record_sale(&l, l.price, now);
        let mut out = vec![smp_style::rich(vec![
            Span::new("Bought ", GREEN),
            trade_item(l.count, &l.item),
            Span::new(format!(" from {} for ", l.seller_name), GREEN),
            Span::new(economy.money(l.price), smp_style::RED),
            Span::new(".", GREEN),
        ])];
        if given < l.count {
            out.push(self.mail_warning(me.uuid));
        }
        let line = if fee > 0 {
            format!(
                "{} bought your {} for {} ({} fee, {} net).",
                me.name,
                Self::what(&l),
                economy.money(l.price),
                economy.money(fee),
                economy.money(seller_net)
            )
        } else {
            format!(
                "{} bought your {} for {}.",
                me.name,
                Self::what(&l),
                economy.money(l.price)
            )
        };
        self.notify(&mut out, &l.seller, line);
        out
    }

    /// Bids `amount` (None: the smallest bid it takes) on an auction.
    pub fn bid(
        &mut self,
        economy: &mut Economy,
        me: &Player,
        id: u64,
        amount: Option<i64>,
        now: i64,
    ) -> Vec<Out> {
        let err = |s: String| vec![Out::Error(s)];
        let Some(i) = self
            .data
            .listings
            .iter()
            .position(|l| l.id == id && l.ends > now)
        else {
            return err("That auction is over.".into());
        };
        let l = self.data.listings[i].clone();
        if !l.auction {
            return err(format!("#{id} has a fixed price: buy it."));
        }
        let mine = uuid_string(me.uuid);
        if l.seller == mine {
            return err("You can't bid on your own auction.".into());
        }
        let min = self.min_bid(&l);
        let amount = amount.unwrap_or(min);
        if amount < min || amount > MAX_AMOUNT {
            return err(format!("The smallest bid now is {}.", economy.money(min)));
        }
        let mut out = Vec::new();
        match &l.bid {
            // Raising one's own bid: only the difference is held.
            Some(b) if b.uuid == mine => {
                if let Err(e) = economy.to_pool("ah_bid", me.uuid, POOL, amount - b.amount, "") {
                    return err(e);
                }
            }
            prev => {
                if let Err(e) = economy.to_pool("ah_bid", me.uuid, POOL, amount, "") {
                    return err(e);
                }
                if let Some(b) = prev
                    && let Some(u) = parse_uuid(&b.uuid)
                {
                    if let Err(e) = economy.from_pool("ah_bid_refund", POOL, u, b.amount, "") {
                        self.problems.push(format!(
                            "auction #{id}: {} coins not paid back to {}: {e}",
                            b.amount,
                            uuid_string(u)
                        ));
                    }
                    let line = format!(
                        "You were outbid on #{id} ({}): {} back. The bid is {}.",
                        Self::what(&l),
                        economy.money(b.amount),
                        economy.money(amount)
                    );
                    self.notify(&mut out, &b.uuid.clone(), line);
                }
            }
        }
        let snipe = self.config.snipe_seconds.max(0) * 1000;
        let l = &mut self.data.listings[i];
        l.bid = Some(Bid {
            uuid: mine,
            name: me.name.clone(),
            amount,
        });
        let extended = l.ends - now < snipe;
        if extended {
            l.ends = now + snipe;
        }
        let l = l.clone();
        self.dirty = true;
        out.insert(
            0,
            smp_style::rich(vec![
                Span::new("You bid ", GREEN),
                Span::new(economy.money(amount), smp_style::RED),
                Span::new(format!(" on #{id} ("), GREEN),
                trade_item(l.count, &l.item),
                Span::new(
                    format!(
                        "), ends in {}.{}",
                        span(l.ends - now),
                        if extended {
                            " A late bid: the end moved back."
                        } else {
                            ""
                        }
                    ),
                    GREEN,
                ),
            ]),
        );
        out
    }

    /// Takes back one's own listing (`smp.admin.auction`: anyone's) while
    /// no bid holds it; the items go to the seller's mail.
    pub fn withdraw(&mut self, me: &Player, id: u64) -> Vec<Out> {
        let Some(i) = self.data.listings.iter().position(|l| l.id == id) else {
            return vec![Out::Error(format!("No listing #{id}."))];
        };
        let l = &self.data.listings[i];
        if l.seller != uuid_string(me.uuid) && !me.may.has(May::AdminAuction) {
            return vec![Out::Error("That isn't your listing.".into())];
        }
        if l.bid.is_some() {
            return vec![Out::Error("Someone bid on it: it runs to its end.".into())];
        }
        let l = self.data.listings.remove(i);
        self.post(&l.seller, Goods::of(&l), "withdrawn");
        vec![smp_style::rich(vec![
            Span::new(format!("Took #{id} ("), GREEN),
            trade_item(l.count, &l.item),
            Span::new(") back.", GREEN),
        ])]
    }

    /// Staff (`smp.admin.auction`) ends a listing whatever it holds: the items go to the
    /// seller's mail, and a bid is paid back to the bidder.
    pub fn admin_cancel(&mut self, economy: &mut Economy, me: &Player, id: u64) -> Vec<Out> {
        if !me.may.has(May::AdminAuction) {
            return vec![Out::Error("You may not cancel others' listings.".into())];
        }
        let Some(i) = self.data.listings.iter().position(|l| l.id == id) else {
            return vec![Out::Error(format!("No listing #{id}."))];
        };
        let l = self.data.listings.remove(i);
        let mut out = Vec::new();
        if let Some(b) = &l.bid
            && let Some(bidder) = parse_uuid(&b.uuid)
        {
            if let Err(e) = economy.from_pool("ah_bid_refund", POOL, bidder, b.amount, "") {
                self.problems.push(format!(
                    "auction #{id}: {} coins not paid back to {}: {e}",
                    b.amount,
                    uuid_string(bidder)
                ));
            }
            let line = format!(
                "#{id} ({}) was cancelled by staff: your bid of {} is back.",
                Self::what(&l),
                economy.money(b.amount)
            );
            self.notify(&mut out, &b.uuid.clone(), line);
        }
        self.post(&l.seller, Goods::of(&l), "cancelled by staff");
        let line = format!(
            "#{id} ({}) was cancelled by staff: the items are in your mail (/ah claim).",
            Self::what(&l)
        );
        self.notify(&mut out, &l.seller.clone(), line);
        out.insert(
            0,
            smp_style::ok(format!("Cancelled #{id} ({}).", Self::what(&l))),
        );
        self.dirty = true;
        out
    }

    fn mail_warning(&self, uuid: u128) -> Out {
        let remaining: u64 = self.mail_of(uuid).iter().map(|p| u64::from(p.count)).sum();
        let subject = if remaining == 1 {
            "1 item remains".into()
        } else {
            format!("{remaining} items remain")
        };
        smp_style::line_with_button(
            format!("{subject} in Auction Mail. Free inventory space."),
            GOLD,
            "Claim",
            "/ah claim",
            "Collect auction mail",
        )
    }

    /// Gives `uuid` their mail (one parcel, or all of it), as much as fits;
    /// the rest stays.
    pub fn claim(&mut self, uuid: u128, bag: &mut dyn Hand, only: Option<usize>) -> Vec<Out> {
        let key = uuid_string(uuid);
        let Some(mut parcels) = self.data.mail.remove(&key) else {
            return vec![smp_style::info("Nothing waiting to claim.")];
        };
        let mut given_all = Vec::new();
        let mut full = false;
        for (i, p) in parcels.iter_mut().enumerate() {
            if only.is_some_and(|o| o != i) {
                continue;
            }
            let goods = Goods {
                item: p.item.clone(),
                count: p.count,
                stack: p.stack.clone(),
            };
            let given = match &goods.stack {
                // Plain: as much as there is room for.
                None => {
                    let n = p.count.min(bag.room(&p.item));
                    let given = if n > 0 { bag.give(&p.item, n) } else { 0 };
                    p.count -= given.min(p.count);
                    given
                }
                // A whole stack: once it fits whole; what didn't go stays.
                Some(_) if !goods.fit(bag) => 0,
                Some(_) => {
                    let (given, rest) = goods.give(bag);
                    match rest {
                        None => p.count = 0,
                        Some(r) => {
                            p.count = r.count;
                            p.stack = r.stack;
                        }
                    }
                    given
                }
            };
            full |= p.count > 0;
            if given > 0 {
                let prefix = if given_all.is_empty() {
                    "Claimed "
                } else {
                    ", "
                };
                given_all.push(Span::new(prefix, GREEN));
                given_all.push(trade_item(given, &p.item));
            }
        }
        parcels.retain(|p| p.count > 0);
        if !parcels.is_empty() {
            self.data.mail.insert(key, parcels);
        }
        self.dirty = true;
        let mut out = Vec::new();
        if !given_all.is_empty() {
            given_all.push(Span::new(".", GREEN));
            out.push(smp_style::rich(given_all));
        }
        if full {
            out.push(self.mail_warning(uuid));
        }
        if out.is_empty() {
            out.push(smp_style::info("Nothing to claim."));
        }
        out
    }

    /// Once a second: notes to the players who came on, and the listings
    /// that ended (fixed ones back to their seller, auctions to their
    /// winner). Only a comparison while nothing ended.
    pub fn tick(&mut self, economy: &mut Economy, online: &[u128], now: i64) -> Vec<Out> {
        self.online = online.iter().copied().collect();
        let mut out = Vec::new();
        if !self.data.notes.is_empty() {
            for &u in online {
                if let Some(notes) = self.data.notes.remove(&uuid_string(u)) {
                    out.extend(notes.into_iter().map(|n| Out::Tell(u, n)));
                    self.dirty = true;
                }
            }
        }
        if !self.data.listings.iter().any(|l| l.ends <= now) {
            return out;
        }
        let (ended, open): (Vec<Listing>, Vec<Listing>) = std::mem::take(&mut self.data.listings)
            .into_iter()
            .partition(|l| l.ends <= now);
        self.data.listings = open;
        self.dirty = true;
        for l in ended {
            let Some(b) = l.bid.clone() else {
                let why = if l.auction { "no bids" } else { "expired" };
                self.post(&l.seller, Goods::of(&l), why);
                let line = format!(
                    "#{} ({}) ended with {why}: the items are in your mail (/ah claim).",
                    l.id,
                    Self::what(&l)
                );
                self.notify(&mut out, &l.seller.clone(), line);
                continue;
            };
            let seller = parse_uuid(&l.seller).unwrap_or_default();
            let fee = self.sale_tax(b.amount);
            let seller_net = b.amount - fee;
            if let Err(e) = Self::pay_seller(economy, l.id, seller, b.amount, fee) {
                self.problems.push(format!(
                    "auction #{}: {seller_net} coins not paid to {}: {e}",
                    l.id,
                    uuid_string(seller)
                ));
            } else if let Err(error) = economy.record(serde_json::json!({
                "kind": "ah_award", "id": l.id, "item": l.item,
                "buyer": b.uuid, "seller": l.seller
            })) {
                self.problems
                    .push(format!("auction #{} award log: {error}", l.id));
            }
            self.post(&b.uuid, Goods::of(&l), "won");
            self.record_sale(&l, b.amount, now);
            let line = format!(
                "You won #{} ({}) for {}: the items are in your mail (/ah claim).",
                l.id,
                Self::what(&l),
                economy.money(b.amount)
            );
            self.notify(&mut out, &b.uuid, line);
            let line = if fee > 0 {
                format!(
                    "Auction #{} ({}) sold to {} for {} ({} fee, {} net).",
                    l.id,
                    Self::what(&l),
                    b.name,
                    economy.money(b.amount),
                    economy.money(fee),
                    economy.money(seller_net)
                )
            } else {
                format!(
                    "Auction #{} ({}) sold to {} for {}.",
                    l.id,
                    Self::what(&l),
                    b.name,
                    economy.money(b.amount)
                )
            };
            self.notify(&mut out, &l.seller.clone(), line);
        }
        out
    }

    /// The listings a filter shows, in the order `sort` gives.
    pub fn filtered(&self, filter: &Filter, sort: Sort, now: i64) -> Vec<&Listing> {
        let item = filter.market_item();
        let kind = filter.listing_type();
        let query = filter.query();
        let mut v: Vec<&Listing> = self
            .data
            .listings
            .iter()
            .filter(|l| l.ends > now && kind.matches(l))
            .filter(|l| item.is_none_or(|id| l.item == id))
            .filter(|l| {
                query.is_none_or(|query| {
                    let haystack = format!("{} {} {}", item_name(&l.item), l.item, l.seller_name)
                        .to_lowercase();
                    super::smp_market_menu::matches_query(&haystack, query)
                })
            })
            .collect();
        // The price of a unit, compared without dividing.
        let by_unit = |a: &Listing, b: &Listing| {
            (i128::from(self.min_bid(a)) * i128::from(b.count))
                .cmp(&(i128::from(self.min_bid(b)) * i128::from(a.count)))
        };
        v.sort_by(|a, b| match sort {
            Sort::Cheapest => by_unit(a, b).then(a.id.cmp(&b.id)),
            Sort::Expensive => by_unit(b, a).then(a.id.cmp(&b.id)),
            Sort::Newest => b.created.cmp(&a.created).then(b.id.cmp(&a.id)),
            Sort::Oldest => a.created.cmp(&b.created).then(a.id.cmp(&b.id)),
            Sort::EndingSoon => a.ends.cmp(&b.ends).then(a.id.cmp(&b.id)),
            Sort::Random(seed) => shuffle_key(seed, a.id).cmp(&shuffle_key(seed, b.id)),
        });
        v
    }

    pub(crate) fn mine(&self, who: u128, now: i64) -> impl Iterator<Item = &Listing> {
        let owner = uuid_string(who);
        self.data
            .listings
            .iter()
            .filter(move |l| l.seller == owner && l.ends > now)
    }
    fn deal(&self, who: u128, page: &Page, now: i64) -> Option<Deal> {
        let (Page::Confirm(id, _) | Page::Staff(id, _)) = page else {
            return None;
        };
        let l = self.listing(*id).filter(|l| l.ends > now)?;
        if matches!(page, Page::Staff(..)) {
            return Some(Deal::AdminCancel(*id, l.amount(), l.bid.is_some()));
        }
        if l.seller == uuid_string(who) {
            return l.bid.is_none().then_some(Deal::Withdraw(*id));
        }
        Some(if l.auction {
            Deal::Bid(*id, self.min_bid(l))
        } else {
            Deal::Buy(*id, l.price)
        })
    }
    // Use one filtered list for the visible slots, page count and click targets.
    fn snapshot(&self, who: u128, now: i64) -> (Vec<Cell>, usize) {
        let page = &self.views[&who].1;
        let review = matches!(page, Page::Confirm(..) | Page::Staff(..));
        let mut cells = vec![Cell::Filler; if review { 27 } else { SIZE }];
        cells[if review { REVIEW_BACK } else { BACK }] = Cell::Back;
        let listings = match page {
            Page::List(filter, sort, _) => self.filtered(filter, *sort, now),
            Page::Mine(..) => self.mine(who, now).collect(),
            _ => Vec::new(),
        };
        let pages = match page {
            Page::Mail(..) => self.mail_of(who).len().div_ceil(PER_PAGE),
            _ => listings.len().div_ceil(PER_PAGE),
        }
        .max(1);
        let index = page.index().min(pages - 1);
        if !review {
            for (slot, target) in super::smp_market_menu::page_turns(index, pages) {
                cells[slot] = Cell::Page(target);
            }
            for i in 0..PER_PAGE {
                cells[menu::product_slot(i)] = Cell::Empty;
            }
            cells[MAIL] = Cell::Mail(!self.mail_of(who).is_empty());
        }
        let start = index * PER_PAGE;
        match page {
            Page::List(filter, sort, _) => {
                cells[8] = Cell::Create;
                cells[TYPE] = Cell::TypeFilter(filter.listing_type());
                cells[SORT] = Cell::SortBy(*sort);
                cells[SEARCH] = Cell::Search(filter.query().unwrap_or_default().to_owned());
                cells[menu::MINE] = Cell::Mine(self.mine(who, now).count());
            }
            Page::Mine(..) => {}
            Page::Mail(..) => {
                for (i, parcel) in self
                    .mail_of(who)
                    .iter()
                    .skip(start)
                    .take(PER_PAGE)
                    .enumerate()
                {
                    cells[menu::product_slot(i)] = Cell::Parcel(i + start, parcel.clone());
                }
            }
            Page::Confirm(id, _) | Page::Staff(id, _) => {
                if self.listing(*id).is_some_and(|l| l.ends > now) {
                    cells[4] = Cell::Listing(*id);
                    if matches!(page, Page::Staff(..)) {
                        cells[26] = Cell::Cancel;
                    }
                    cells[CONFIRM] = self.deal(who, page, now).map_or(
                        Cell::Locked("This auction already has a bid."),
                        Cell::Confirm,
                    );
                    if let Cell::Confirm(Deal::Bid(id, minimum)) = cells[CONFIRM] {
                        cells[24] = Cell::CustomBid(id, minimum);
                    }
                    if matches!(page, Page::Confirm(..)) {
                        cells[ADMIN_REVIEW] = Cell::AdminReview(*id);
                    }
                } else {
                    cells[22] = Cell::Unavailable;
                }
            }
        }
        for (i, listing) in listings.into_iter().skip(start).take(PER_PAGE).enumerate() {
            cells[menu::product_slot(i)] = Cell::Listing(listing.id);
        }
        if cells[menu::product_slot(0)] == Cell::Empty {
            cells[menu::GRID_CENTER] = Cell::Unavailable;
        }
        (cells, pages)
    }
    pub fn draw_page(&mut self, who: u128, now: i64) -> (Vec<Cell>, usize) {
        let (cells, pages) = self.snapshot(who, now);
        let page = &mut self.views.get_mut(&who).unwrap().1;
        page.set_index(page.index().min(pages - 1));
        self.shown.insert(who, cells.clone());
        (cells, pages)
    }
    #[cfg(test)]
    fn draw(&mut self, who: u128, now: i64) -> Vec<Cell> {
        self.draw_page(who, now).0
    }
    pub fn close(&mut self, who: u128) {
        self.views.remove(&who);
        self.shown.remove(&who);
    }
    pub fn click(&mut self, who: u128, slot: usize, right: bool, now: i64) -> Click {
        let Some((_, page)) = self.views.get(&who) else {
            return Click::Nothing;
        };
        let page = page.clone();
        let Some(cell) = self.shown.get(&who).and_then(|cells| cells.get(slot)) else {
            return Click::Nothing;
        };
        if right
            && !matches!(
                cell,
                Cell::TypeFilter(_) | Cell::SortBy(_) | Cell::Search(_) | Cell::Mail(_)
            )
        {
            return Click::Nothing;
        }
        let mut next = page.clone();
        match (cell, &mut next) {
            (Cell::Cancel, Page::Staff(_, review)) => next = review.parent().unwrap().clone(),
            (Cell::Back, _) if page.market_item().is_some() && page.parent().is_none() => {
                return Click::Market;
            }
            (Cell::Unavailable, Page::List(Filter::Item(_), ..)) => {
                return Click::Market;
            }
            (Cell::Back, _) => match page.parent() {
                Some(parent) => next = parent.clone(),
                None => return Click::Exit,
            },
            (Cell::Search(query), _) if right && query.is_empty() => return Click::EmptySearch,
            (Cell::Search(_), _) if right => next = page.clear_search(),
            (Cell::Search(_), _) => return Click::Search,
            (Cell::Unavailable, Page::List(filter, _, index)) if page.market_item().is_some() => {
                if page.parent().is_some() {
                    next = page.clear_search();
                } else {
                    filter.set_type(ListingType::All);
                    *index = 0;
                }
            }
            (Cell::Unavailable, Page::List(filter, _, index)) => {
                *filter = Filter::All;
                *index = 0;
            }
            (Cell::TypeFilter(kind), Page::List(filter, _, index)) => {
                filter.set_type(kind.step(right));
                *index = 0;
            }
            (Cell::SortBy(sort), Page::List(_, s, p)) => {
                *s = sort.step(right, (now as u64) ^ who as u64);
                *p = 0;
            }
            (Cell::Mine(_), Page::List(..)) => next = Page::Mine(0, Some(Box::new(page))),
            (Cell::Mail(_), _) if right => {
                next = match page {
                    Page::Mail(_, Some(parent)) => *parent,
                    Page::Mail(_, None) => return Click::Exit,
                    _ => Page::Mail(0, Some(Box::new(page))),
                };
            }
            (Cell::Mail(true), _) if !self.mail_of(who).is_empty() => return Click::ClaimAll,
            (Cell::Mail(_), _) => return Click::EmptyClaim,
            (Cell::Page(target), _) => next.set_index(*target),
            (Cell::Listing(id), Page::List(..) | Page::Mine(..)) => {
                next = Page::Confirm(*id, Box::new(page))
            }
            (Cell::AdminReview(id), Page::Confirm(..)) => next = Page::Staff(*id, Box::new(page)),
            (Cell::Create, Page::List(..)) => return Click::Create,
            (Cell::CustomBid(id, minimum), Page::Confirm(..)) => {
                return if self.deal(who, &page, now) == Some(Deal::Bid(*id, *minimum)) {
                    Click::CustomBid(*id, *minimum)
                } else {
                    Click::Stale
                };
            }
            (Cell::ReviewedBid(id, minimum, amount), Page::Confirm(..)) => {
                return if self.deal(who, &page, now) == Some(Deal::Bid(*id, *minimum))
                    && amount >= minimum
                {
                    Click::Execute(Deal::Bid(*id, *amount))
                } else {
                    Click::Stale
                };
            }
            (Cell::Confirm(deal), _) => {
                return if self.deal(who, &page, now) == Some(*deal) {
                    Click::Execute(*deal)
                } else {
                    Click::Stale
                };
            }
            (Cell::Parcel(i, drawn), _) => {
                return if self.parcel(who, *i) == Some(drawn) {
                    Click::Claim(*i)
                } else {
                    Click::MailChanged
                };
            }
            _ => return Click::Nothing,
        }
        self.views.get_mut(&who).unwrap().1 = next;
        Click::Redraw
    }

    /// A listing's name on its button.
    pub fn label(&self, l: &Listing, now: i64, money: &dyn Fn(i64) -> String) -> String {
        let each = l.amount() as f64 / f64::from(l.count.max(1));
        let left = span(l.ends - now);
        let head = format!("#{} {} {}", l.id, l.count, title(&l.item));
        if l.auction {
            let bid = match &l.bid {
                Some(b) => format!("bid {} by {}", money(b.amount), b.name),
                None => format!("from {}", money(l.price)),
            };
            format!(
                "{head} · auction, {bid} ({each:.2} each) · {} · {left} left",
                l.seller_name
            )
        } else {
            format!(
                "{head} · {} ({each:.2} each) · {} · {left} left",
                money(l.price),
                l.seller_name
            )
        }
    }

    /// A parcel of `uuid`'s mail, by index.
    pub fn parcel(&self, uuid: u128, i: usize) -> Option<&Parcel> {
        self.mail_of(uuid).get(i)
    }

    /// The numbers for `/eco stats`, the report and `/hub`.
    #[allow(dead_code)] // the economy report (next)
    pub fn summary(&self, economy: &Economy, now: i64) -> serde_json::Value {
        let today = if self.data.today.day == now.div_euclid(DAY_MS) {
            self.data.today.clone()
        } else {
            Today::default()
        };
        serde_json::json!({
            "listings": self.data.listings.len(),
            "bids_held": economy.pool(POOL),
            "today": today,
            "recent_sales": self.data.sales.iter().rev().take(20).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::smp_perm::Grants;
    use super::*;
    use crate::smp_economy::Config as EcoConfig;
    use std::fs;

    const ALEX: u128 = 1;
    const STEVE: u128 = 2;
    const NOTCH: u128 = 3;
    const T0: i64 = 1_793_577_600_000;

    /// A player's inventory: plain stacks by id, 36 slots of 64, and whole
    /// stacks (`id|count|components`, the glue's encoding stands in), one a
    /// slot.
    #[derive(Default)]
    struct Inv {
        hand: Option<(String, u32)>,
        /// A whole stack in the hand (instead of `hand`).
        hand_whole: Option<String>,
        items: BTreeMap<String, u32>,
        wholes: Vec<String>,
        slots_free: u32,
        fail_give: bool,
    }

    /// `id|count|components` as a `Whole`.
    fn whole(data: &str) -> Whole {
        let mut parts = data.splitn(3, '|');
        let item = parts.next().unwrap().to_owned();
        let count = parts.next().unwrap().parse().unwrap();
        Whole {
            item,
            count,
            data: data.to_owned(),
        }
    }

    fn with_count(data: &str, n: u32) -> String {
        let p: Vec<&str> = data.splitn(3, '|').collect();
        format!("{}|{n}|{}", p[0], p[2])
    }

    fn is_plain(data: &str) -> bool {
        data.ends_with('|')
    }

    impl Hand for Inv {
        fn held_whole(&self) -> Option<Result<Whole, String>> {
            if let Some(d) = &self.hand_whole {
                return Some(Ok(whole(d)));
            }
            self.held()
                .map(|(item, n, _)| Ok(whole(&format!("{item}|{n}|"))))
        }
        fn take_held(&mut self, held: &Whole, count: u32) -> Result<Whole, String> {
            let changed = || "Those items couldn't be taken.".to_owned();
            if let Some(d) = self.hand_whole.clone() {
                if d != held.data || count > held.count {
                    return Err(changed());
                }
                let left = held.count - count;
                self.hand_whole = (left > 0).then(|| with_count(&d, left));
                return Ok(whole(&with_count(&d, count)));
            }
            let taken = self.take(&held.item, count);
            if taken != count {
                self.give(&held.item, taken);
                return Err(changed());
            }
            Ok(whole(&with_count(&held.data, count)))
        }
        fn fits(&mut self, stack: &Whole) -> bool {
            if is_plain(&stack.data) {
                self.room(&stack.item) >= stack.count
            } else {
                self.slots_free > 0
            }
        }
        fn give_whole(&mut self, stack: &Whole) -> Option<Whole> {
            if self.fail_give {
                return Some(stack.clone());
            }
            if is_plain(&stack.data) {
                let n = self.give(&stack.item, stack.count);
                return (n < stack.count).then(|| whole(&with_count(&stack.data, stack.count - n)));
            }
            if self.slots_free == 0 {
                return Some(stack.clone());
            }
            self.slots_free -= 1;
            self.wholes.push(stack.data.clone());
            None
        }
    }

    impl Bag for Inv {
        fn held(&self) -> Option<(String, u32, bool)> {
            self.hand
                .clone()
                .filter(|h| h.1 > 0)
                .map(|(i, n)| (i, n, true))
        }
        fn carried(&self) -> Vec<(String, u32)> {
            self.items.iter().map(|(k, v)| (k.clone(), *v)).collect()
        }
        fn count(&mut self, item: &str) -> u32 {
            self.items.get(item).copied().unwrap_or(0)
        }
        fn take(&mut self, item: &str, count: u32) -> u32 {
            let have = self.items.entry(item.into()).or_default();
            let n = count.min(*have);
            *have -= n;
            if let Some((i, h)) = &mut self.hand
                && i == item
            {
                *h -= n.min(*h);
            }
            n
        }
        fn room(&mut self, _item: &str) -> u32 {
            self.slots_free * 64
        }
        fn give(&mut self, item: &str, count: u32) -> u32 {
            if self.fail_give {
                return 0;
            }
            let n = count.min(self.slots_free * 64);
            *self.items.entry(item.into()).or_default() += n;
            n
        }
    }

    fn holding(item: &str, n: u32) -> Inv {
        Inv {
            hand: Some((format!("minecraft:{item}"), n)),
            items: BTreeMap::from([(format!("minecraft:{item}"), n)]),
            slots_free: 30,
            ..Inv::default()
        }
    }

    fn holding_whole(data: &str) -> Inv {
        Inv {
            hand_whole: Some(data.into()),
            slots_free: 30,
            ..Inv::default()
        }
    }

    /// An enchanted, named, worn sword (one stack).
    const SWORD: &str = "minecraft:diamond_sword|1|custom_name=Excalibur;enchantments={sharpness:5,unbreaking:3};damage=12";
    /// A shulker box with its contents.
    const SHULKER: &str = "minecraft:shulker_box|1|container=[{slot:0,id:diamond,count:64},{slot:1,id:bundle,count:1,bundle_contents=[{id:emerald,count:8}]}]";

    /// Where the copies of `data` are: in bags, listings and mail.
    fn copies(ah: &AuctionHouse, bags: &[&Inv], data: &str) -> usize {
        let listed = ah
            .data
            .listings
            .iter()
            .filter(|l| l.stack.as_deref() == Some(data))
            .count();
        let mailed = ah
            .data
            .mail
            .values()
            .flatten()
            .filter(|p| p.stack.as_deref() == Some(data))
            .count();
        let held = bags
            .iter()
            .map(|b| {
                b.wholes.iter().filter(|w| *w == data).count()
                    + usize::from(b.hand_whole.as_deref() == Some(data))
            })
            .sum::<usize>();
        listed + mailed + held
    }

    /// Saves everything and opens it again from disk, as a restart (or a
    /// crash right after the save) does.
    fn reopen(
        ah: &mut AuctionHouse,
        e: &mut Economy,
        dir: &std::path::Path,
    ) -> (Economy, AuctionHouse) {
        ah.store(e);
        e.save().unwrap();
        let mut e = Economy::open(dir, EcoConfig::default()).unwrap();
        e.now = T0;
        let ah = AuctionHouse::open(&e, Config::default());
        (e, ah)
    }

    fn empty() -> Inv {
        Inv {
            slots_free: 30,
            ..Inv::default()
        }
    }

    fn p(uuid: u128, name: &str) -> Player {
        Player {
            uuid,
            name: name.into(),
            may: Grants::NONE,
        }
    }

    fn setup(name: &str) -> (Economy, AuctionHouse, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("smp-ah-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut e = Economy::open(&dir, EcoConfig::default()).unwrap();
        e.now = T0;
        for (u, n) in [(ALEX, "Alex"), (STEVE, "Steve"), (NOTCH, "Notch")] {
            e.seen(u, n);
            e.adjust("sell", u, 1_000, "").unwrap();
        }
        let ah = AuctionHouse::open(&e, Config::default());
        (e, ah, dir)
    }

    #[test]
    fn successive_searches_back_up_one_step_or_clear_to_the_original_scope() {
        let (_, mut ah, dir) = setup("search-history");
        let initial = Page::List(Filter::All, Sort::Expensive, 0);
        let mut first = initial.clone();
        first.search("iron".into());
        let mut second = first.clone();
        second.search("gold".into());
        for (slot, right, expected) in [
            (BACK, false, first),
            (SEARCH, true, initial),
            (21, false, Page::List(Filter::All, Sort::Expensive, 0)),
        ] {
            ah.views.insert(STEVE, (Some(1), second.clone()));
            ah.draw(STEVE, T0);
            assert_eq!(ah.click(STEVE, slot, right, T0), Click::Redraw);
            assert_eq!(ah.views[&STEVE].1, expected);
        }
        let _ = fs::remove_dir_all(dir);
    }

    /// Every coin of the game: balances and pools.
    fn total(e: &Economy) -> i64 {
        e.balance(ALEX) + e.balance(STEVE) + e.balance(NOTCH) + e.pool(POOL)
    }

    fn run(
        ah: &mut AuctionHouse,
        e: &mut Economy,
        me: &Player,
        bag: &mut Inv,
        now: i64,
        line: &str,
    ) -> Vec<Out> {
        match ah.command(e, me, true, bag, 0, now, line) {
            Some(Reply::Out(o)) => o,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn a_fixed_sale_moves_items_once_and_pays_the_seller_the_whole_price() {
        let (mut e, mut ah, _dir) = setup("fixed");
        let mut alex = holding("diamond", 10);
        let out = run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut alex,
            T0,
            "ah sell 1000",
        );
        assert!(
            out[0]
                .plain()
                .starts_with("Listed #1 · 10 × Diamond for 1,000 coins (100c each)"),
            "{out:?}"
        );
        assert_eq!(
            alex.items["minecraft:diamond"], 0,
            "the items left the inventory"
        );
        assert_eq!(e.balance(ALEX), 1000, "listing is free");
        // Steve and Notch click "buy" in the same tick: one gets it.
        let mut steve = empty();
        let mut notch = empty();
        ah.online = [ALEX, STEVE, NOTCH].into();
        let a = ah.buy(&mut e, &p(STEVE, "Steve"), &mut steve, 1, T0 + 1);
        let b = ah.buy(&mut e, &p(NOTCH, "Notch"), &mut notch, 1, T0 + 1);
        assert!(
            a[0].plain().starts_with("Bought 10 × Diamond from Alex"),
            "{a:?}"
        );
        assert_eq!(
            b,
            [Out::Error(
                "That listing is gone (sold, withdrawn or ended).".into()
            )]
        );
        assert_eq!(
            (
                steve.items["minecraft:diamond"],
                notch.items.get("minecraft:diamond")
            ),
            (10, None)
        );
        // Alex gets the whole 1,000 Steve paid.
        assert_eq!(
            (e.balance(ALEX), e.balance(STEVE), e.balance(NOTCH)),
            (1000 + 1000, 0, 1000)
        );
        assert_eq!(total(&e), 3000, "nothing made, nothing lost");
        assert!(a.contains(&Out::Tell(
            ALEX,
            "Steve bought your 10 diamond for 1,000 coins.".into()
        )));
    }

    #[test]
    fn refusals_move_nothing() {
        let (mut e, mut ah, _dir) = setup("refuse");
        let alex = p(ALEX, "Alex");
        let mut bag = holding("diamond", 5);
        for (line, want) in [
            ("ah sell 0", "The price must be a positive whole number."),
            ("ah sell 10 6", "You hold 5 diamond."),
        ] {
            assert_eq!(
                run(&mut ah, &mut e, &alex, &mut bag, T0, line),
                [Out::Error(want.into())]
            );
        }
        let mut nothing = empty();
        assert_eq!(
            run(&mut ah, &mut e, &alex, &mut nothing, T0, "ah sell 10"),
            [Out::Error("Hold the items you want to sell.".into())]
        );
        // Creative players can't list or buy.
        assert!(matches!(
            ah.command(&mut e, &alex, false, &mut bag, 0, T0, "ah sell 10"),
            Some(Reply::Out(o)) if matches!(&o[0], Out::Error(_))
        ));
        run(&mut ah, &mut e, &alex, &mut bag, T0, "ah sell 5000 5");
        // Own listing, too poor, no room, a failed give: nothing moves.
        assert!(
            matches!(&ah.buy(&mut e, &alex, &mut empty(), 1, T0)[0], Out::Error(s) if s.starts_with("That's your own"))
        );
        assert!(
            matches!(&ah.buy(&mut e, &p(STEVE, "Steve"), &mut empty(), 1, T0)[0], Out::Error(s) if s.starts_with("You only have"))
        );
        e.adjust("sell", STEVE, 10_000, "").unwrap();
        let mut full = Inv {
            slots_free: 0,
            ..Inv::default()
        };
        assert!(
            matches!(&ah.buy(&mut e, &p(STEVE, "Steve"), &mut full, 1, T0)[0], Out::Error(s) if s.starts_with("Make room"))
        );
        let mut broken = Inv {
            slots_free: 5,
            fail_give: true,
            ..Inv::default()
        };
        assert!(matches!(
            &ah.buy(&mut e, &p(STEVE, "Steve"), &mut broken, 1, T0)[0],
            Out::Error(_)
        ));
        assert!(ah.listing(1).is_some(), "the listing stays for sale");
        assert_eq!(e.balance(STEVE), 11_000);
        // The listing limit.
        let mut many = holding("dirt", 64);
        for _ in 1..5 {
            run(&mut ah, &mut e, &alex, &mut many, T0, "ah sell 1 1");
        }
        assert_eq!(
            run(&mut ah, &mut e, &alex, &mut many, T0, "ah sell 1 1"),
            [Out::Error(
                "You may have 5 listings at once: play longer for more.".into()
            )]
        );
    }

    #[test]
    fn listing_limit_grows_one_per_two_hours_up_to_fifty() {
        let (_e, ah, _dir) = setup("limit");
        assert_eq!(ah.listing_limit(0), 5);
        assert_eq!(ah.listing_limit(2 * 3600 - 1), 5);
        assert_eq!(ah.listing_limit(2 * 3600), 6);
        assert_eq!(ah.listing_limit(90 * 3600), 50);
        assert_eq!(ah.listing_limit(1000 * 3600), 50);
    }

    #[test]
    fn an_auction_without_a_length_never_outlasts_the_longest_one() {
        let (mut e, mut ah, _dir) = setup("default-hours");
        // `auction_hours` (24 by default) is longer than the longest allowed.
        ah.config.auction_hours_max = 6;
        let mut alex = holding("emerald", 3);
        let out = run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut alex,
            T0,
            "ah auction 100",
        );
        assert!(out[0].plain().ends_with(" · 6h"), "{out:?}");
        assert_eq!(ah.listing(1).unwrap().ends, T0 + 6 * 3_600_000);
        // A given length is held to the same limit.
        let mut alex = holding("emerald", 3);
        let out = run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut alex,
            T0,
            "ah auction 100 7",
        );
        assert!(
            matches!(&out[0], Out::Error(s) if s.contains("1 to 6 hours")),
            "{out:?}"
        );
    }

    #[test]
    fn auctions_hold_bids_refund_the_outbid_extend_late_bids_and_pay_an_offline_seller() {
        let (mut e, mut ah, dir) = setup("auction");
        let mut alex = holding("emerald", 3);
        run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut alex,
            T0,
            "ah auction 100 2",
        );
        ah.online = [STEVE, NOTCH].into(); // Alex went offline.
        let steve = p(STEVE, "Steve");
        let notch = p(NOTCH, "Notch");
        assert!(
            matches!(&ah.bid(&mut e, &steve, 1, Some(99), T0)[0], Out::Error(s) if s.contains("100 coins"))
        );
        ah.bid(&mut e, &steve, 1, None, T0);
        assert_eq!((e.balance(STEVE), e.pool(POOL)), (900, 100));
        // 5% more at least: 105.
        assert!(matches!(
            &ah.bid(&mut e, &notch, 1, Some(104), T0)[0],
            Out::Error(_)
        ));
        let out = ah.bid(&mut e, &notch, 1, Some(200), T0);
        assert!(
            out.contains(&Out::Tell(
                STEVE,
                "You were outbid on #1 (3 emerald): 100 coins back. The bid is 200 coins.".into()
            )),
            "{out:?}"
        );
        assert_eq!(
            (e.balance(STEVE), e.balance(NOTCH), e.pool(POOL)),
            (1000, 800, 200)
        );
        // Notch raises his own bid: only the difference is held.
        ah.bid(&mut e, &notch, 1, Some(300), T0);
        assert_eq!((e.balance(NOTCH), e.pool(POOL)), (700, 300));
        // A bid 10 s before the end moves the end to 60 s from then.
        let late = T0 + 2 * 3_600_000 - 10_000;
        let out = ah.bid(&mut e, &steve, 1, Some(400), late);
        assert!(out[0].plain().contains("the end moved back"), "{out:?}");
        assert_eq!(ah.listing(1).unwrap().ends, late + 60_000);
        assert!(
            ah.tick(&mut e, &[STEVE, NOTCH], late + 59_000).is_empty(),
            "not over yet"
        );
        // A restart mid-auction: everything comes back from economy.json.
        ah.store(&mut e);
        e.save().unwrap();
        let mut e = Economy::open(&dir, EcoConfig::default()).unwrap();
        let mut ah = AuctionHouse::open(&e, Config::default());
        assert_eq!((e.pool(POOL), ah.listing(1).unwrap().amount()), (400, 400));
        let out = ah.tick(&mut e, &[STEVE, NOTCH], late + 60_000);
        assert!(out.contains(&Out::Tell(
            STEVE,
            "You won #1 (3 emerald) for 400 coins: the items are in your mail (/ah claim).".into()
        )));
        assert_eq!(e.pool(POOL), 0);
        assert_eq!(
            e.balance(ALEX),
            1000 + 400,
            "paid while offline, the whole bid"
        );
        assert_eq!(e.balance(STEVE) + e.balance(NOTCH) + e.balance(ALEX), 3000);
        // Alex reads the note when back.
        let out = ah.tick(&mut e, &[ALEX], late + 61_000);
        assert_eq!(
            out,
            [Out::Tell(
                ALEX,
                "Auction #1 (3 emerald) sold to Steve for 400 coins.".into()
            )]
        );
        // Steve claims: the items, once.
        let mut bag = empty();
        let out = ah.claim(STEVE, &mut bag, None);
        assert_eq!(
            out.iter().map(Out::plain).collect::<Vec<_>>(),
            ["Claimed 3 × Emerald."]
        );
        assert_eq!(
            ah.claim(STEVE, &mut bag, None),
            [Out::Styled("Nothing waiting to claim.".into(), "gray")]
        );
        assert_eq!(bag.items["minecraft:emerald"], 3);
    }

    #[test]
    fn unsold_listings_come_back_by_mail_and_a_full_inventory_keeps_the_rest() {
        let (mut e, mut ah, _dir) = setup("expire");
        let alex = p(ALEX, "Alex");
        let mut bag = holding("wheat", 64);
        run(&mut ah, &mut e, &alex, &mut bag, T0, "ah sell 100");
        assert_eq!(
            run(&mut ah, &mut e, &alex, &mut bag, T0, "ah sell 100"),
            [Out::Error("Hold the items you want to sell.".into())]
        );
        let mut more = holding("wheat", 64);
        run(&mut ah, &mut e, &alex, &mut more, T0, "ah auction 50 1");
        ah.online = [ALEX].into();
        // The auction (1 h) ends with no bid; the fixed one (48 h) later.
        let out = ah.tick(&mut e, &[ALEX], T0 + 3_600_000);
        assert_eq!(
            out,
            [Out::Tell(
                ALEX,
                "#2 (64 wheat) ended with no bids: the items are in your mail (/ah claim).".into()
            )]
        );
        ah.tick(&mut e, &[ALEX], T0 + 48 * 3_600_000);
        assert_eq!(ah.data.listings.len(), 0);
        assert_eq!(ah.mail_of(ALEX).len(), 2);
        // Room for one stack only: one parcel comes, the other waits.
        let mut bag = Inv {
            slots_free: 1,
            ..Inv::default()
        };
        let mut room_once = |ah: &mut AuctionHouse| ah.claim(ALEX, &mut bag, Some(0));
        assert_eq!(
            room_once(&mut ah)
                .iter()
                .map(Out::plain)
                .collect::<Vec<_>>(),
            ["Claimed 64 × Wheat."]
        );
        assert_eq!(ah.mail_of(ALEX).len(), 1);
        let mut full = Inv {
            slots_free: 0,
            ..Inv::default()
        };
        assert_eq!(
            ah.claim(ALEX, &mut full, None),
            [smp_style::line_with_button(
                "64 items remain in Auction Mail. Free inventory space.",
                "gold",
                "Claim",
                "/ah claim",
                "Collect auction mail"
            )]
        );
        assert_eq!(ah.mail_of(ALEX).len(), 1, "nothing lost");
        // Withdrawing: back by mail; an auction with a bid can't be withdrawn.
        let mut dirt = holding("dirt", 10);
        run(&mut ah, &mut e, &alex, &mut dirt, T0, "ah auction 10 1");
        ah.bid(&mut e, &p(STEVE, "Steve"), 3, None, T0);
        assert_eq!(
            ah.withdraw(&alex, 3),
            [Out::Error("Someone bid on it: it runs to its end.".into())]
        );
        assert_eq!(
            ah.withdraw(&p(STEVE, "Steve"), 3),
            [Out::Error("That isn't your listing.".into())]
        );
    }

    #[test]
    fn market_auctions_keep_the_exact_live_item_through_search_review_and_back() {
        let (mut e, mut ah, dir) = setup("market-auctions");
        let seller = p(ALEX, "Diamond");
        for item in ["diamond", "diamond_block", "wheat", "diamond"] {
            let mut bag = holding(item, 1);
            run(&mut ah, &mut e, &seller, &mut bag, T0, "ah sell 10");
        }
        ah.data.listings[3].ends = T0;
        let id = "minecraft:diamond";
        assert_eq!(ah.live_count(id, T0), 1);
        ah.config.enabled = false;
        assert_eq!(ah.live_count(id, T0), 0);
        ah.config.enabled = true;
        let item = Page::List(Filter::Item(id.into()), Sort::Cheapest, 0);
        ah.views.insert(42, (None, item.clone()));
        let cells = ah.draw(42, T0);
        assert_eq!(cells[0], Cell::Listing(1));
        assert_eq!(cells[1], Cell::Empty);
        assert_eq!(ah.click(42, SEARCH, false, T0), Click::Search);
        ah.views.get_mut(&42).unwrap().1.search("diamond".into());
        let search = ah.views[&42].1.clone();
        let cells = ah.draw(42, T0);
        assert_eq!(cells[1], Cell::Empty);
        assert_eq!(ah.click(42, 0, false, T0), Click::Redraw);
        assert!(matches!(ah.views[&42].1, Page::Confirm(1, _)));
        for (back, expected) in [(REVIEW_BACK, search), (BACK, item.clone())] {
            ah.draw(42, T0);
            assert_eq!(ah.click(42, back, false, T0), Click::Redraw);
            assert_eq!(ah.views[&42].1, expected);
        }
        ah.views.get_mut(&42).unwrap().1.search("missing".into());
        ah.draw(42, T0);
        assert_eq!(ah.click(42, 21, false, T0), Click::Redraw);
        assert_eq!(ah.views[&42].1, item);
        ah.data.listings[0].ends = T0;
        let cells = ah.draw(42, T0);
        assert_eq!(cells[21], Cell::Unavailable);
        assert_eq!(ah.click(42, BACK, false, T0), Click::Market);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn exit_review_without_executing_a_deal() {
        let (mut e, mut ah, dir) = setup("cancel-review");
        let mut bag = holding("diamond", 1);
        run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut bag,
            T0,
            "ah sell 10",
        );
        let mut origin = Page::home();
        origin.search("alex".into());
        ah.views.insert(STEVE, (None, origin.clone()));
        for staff in [false, true] {
            ah.draw(STEVE, T0);
            assert_eq!(ah.click(STEVE, 0, false, T0), Click::Redraw);
            if staff {
                ah.draw(STEVE, T0);
                assert_eq!(ah.click(STEVE, 25, false, T0), Click::Redraw);
            }
            ah.draw(STEVE, T0);
            let exit = if staff { 26 } else { REVIEW_BACK };
            assert_eq!(ah.click(STEVE, exit, true, T0), Click::Nothing);
            assert_eq!(ah.click(STEVE, exit, false, T0), Click::Redraw);
            assert_eq!(ah.views[&STEVE].1, origin);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_browser_sorts_by_unit_price_and_filters() {
        let (mut e, mut ah, _dir) = setup("menu");
        let alex = p(ALEX, "Alex");
        for (item, n, price) in [
            ("diamond", 2, 300),
            ("wheat", 64, 64),
            ("diamond", 1, 120),
            ("oak_log", 32, 16),
        ] {
            let mut bag = holding(item, n);
            run(
                &mut ah,
                &mut e,
                &alex,
                &mut bag,
                T0,
                &format!("ah sell {price}"),
            );
        }
        let all: Vec<u64> = ah
            .filtered(&Filter::All, Sort::Cheapest, T0)
            .iter()
            .map(|l| l.id)
            .collect();
        assert_eq!(all, [4, 2, 3, 1], "0.5, 1, 120, 150 each");
        let ids: Vec<u64> = ah
            .filtered(
                &Filter::Search {
                    query: "log".into(),
                    parent: None,
                },
                Sort::Cheapest,
                T0,
            )
            .iter()
            .map(|l| l.id)
            .collect();
        assert_eq!(ids, [4]);
        // The list opens on every listing: a listing → confirm → buy.
        ah.views.insert(STEVE, (Some(1), Page::home()));
        assert_eq!(ah.draw(STEVE, T0)[0], Cell::Listing(4));
        assert_eq!(ah.click(STEVE, 0, false, T0), Click::Redraw);
        ah.draw(STEVE, T0);
        assert_eq!(
            ah.click(STEVE, CONFIRM, false, T0),
            Click::Execute(Deal::Buy(4, ah.listing(4).unwrap().price))
        );
        assert_eq!(ah.click(STEVE, REVIEW_BACK, false, T0), Click::Redraw);
        assert!(
            matches!(
                ah.views[&STEVE].1,
                Page::List(Filter::All, Sort::Cheapest, 0)
            ),
            "cancel goes back to the list"
        );
        let money = |n: i64| format!("{n} coins");
        let l = ah.listing(4).unwrap();
        assert!(
            ah.label(l, T0, &money)
                .starts_with("#4 32 Oak Log · 16 coins (0.50 each) · Alex · 2d 0h left")
        );
    }

    #[test]
    fn listing_type_and_search_preserve_history() {
        let (mut e, mut ah, dir) = setup("listing-type");
        let seller = p(ALEX, "Alex");
        for (item, command) in [
            ("diamond", "ah sell 10"),
            ("diamond", "ah auction 20"),
            ("wheat", "ah auction 10"),
        ] {
            run(&mut ah, &mut e, &seller, &mut holding(item, 1), T0, command);
        }
        ah.views.insert(STEVE, (None, Page::home()));
        let cells = ah.draw(STEVE, T0);
        assert_eq!(cells[TYPE], Cell::TypeFilter(ListingType::All));
        assert_eq!(cells[8], Cell::Create);
        assert!(matches!(cells[17], Cell::Mine(_)));
        assert!(matches!(cells[MAIL], Cell::Mail(_)));
        assert_eq!(ah.click(STEVE, TYPE, false, T0), Click::Redraw);
        ah.draw(STEVE, T0);
        assert_eq!(ah.click(STEVE, TYPE, false, T0), Click::Redraw);
        let cells = ah.draw(STEVE, T0);
        assert_eq!(cells[menu::product_slot(0)], Cell::Listing(3));
        let parent = ah.views[&STEVE].1.clone();
        ah.views.get_mut(&STEVE).unwrap().1.search("diamond".into());
        let cells = ah.draw(STEVE, T0);
        assert_eq!(cells[menu::product_slot(0)], Cell::Listing(2));
        assert_eq!(ah.click(STEVE, BACK, false, T0), Click::Redraw);
        assert_eq!(ah.views[&STEVE].1, parent);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn browsing_pages_use_all_product_slots_without_overwriting_controls() {
        let (mut e, mut ah, dir) = setup("browse-pages");
        run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut holding("diamond", 1),
            T0,
            "ah sell 10",
        );
        for id in 2..=36 {
            let mut listing = ah.listing(1).unwrap().clone();
            listing.id = id;
            ah.data.listings.push(listing);
        }
        ah.views.insert(STEVE, (None, Page::home()));
        let cells = ah.draw(STEVE, T0);
        assert_eq!(cells[menu::product_slot(34)], Cell::Listing(35));
        assert_eq!(cells[menu::NEXT], Cell::Page(1));
        assert!(matches!(cells[8], Cell::Create));
        assert!(matches!(cells[17], Cell::Mine(_)));
        assert!(matches!(cells[MAIL], Cell::Mail(_)));
        assert!(matches!(cells[SEARCH], Cell::Search(_)));
        assert!(matches!(cells[TYPE], Cell::TypeFilter(_)));
        assert!(matches!(cells[SORT], Cell::SortBy(_)));
        assert_eq!(ah.click(STEVE, menu::NEXT, false, T0), Click::Redraw);
        let cells = ah.draw(STEVE, T0);
        assert_eq!(cells[menu::product_slot(0)], Cell::Listing(36));
        assert_eq!(cells[menu::PREV], Cell::Page(0));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn market_item_type_and_empty_reset_stay_within_the_exact_item() {
        let (mut e, mut ah, dir) = setup("market-item-type");
        for (item, command) in [
            ("diamond", "ah sell 10"),
            ("diamond_block", "ah auction 10"),
        ] {
            run(
                &mut ah,
                &mut e,
                &p(ALEX, "Alex"),
                &mut holding(item, 1),
                T0,
                command,
            );
        }
        let item = Page::List(Filter::Item("minecraft:diamond".into()), Sort::Cheapest, 0);
        ah.views.insert(STEVE, (None, item.clone()));
        ah.draw(STEVE, T0);
        assert_eq!(ah.click(STEVE, TYPE, true, T0), Click::Redraw);
        let typed = ah.views[&STEVE].1.clone();
        let page = &mut ah.views.get_mut(&STEVE).unwrap().1;
        for i in 0..40 {
            page.search(format!("diamond {i}"));
        }
        page.search("diamond".into());
        assert_eq!(page.market_item(), Some("minecraft:diamond"));
        let cells = ah.draw(STEVE, T0);
        assert_eq!(cells[0], Cell::Empty);
        assert_eq!(cells[21], Cell::Unavailable);
        assert_eq!(ah.click(STEVE, 21, false, T0), Click::Redraw);
        assert_eq!(ah.views[&STEVE].1, typed);
        ah.draw(STEVE, T0);
        assert_eq!(ah.click(STEVE, BACK, false, T0), Click::Market);
        assert_eq!(ah.click(STEVE, 21, false, T0), Click::Redraw);
        assert_eq!(ah.views[&STEVE].1, item);
        assert_eq!(ah.draw(STEVE, T0)[0], Cell::Listing(1));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn auction_preferences_restore_sort_and_start_each_visit_with_all_listings() {
        use super::super::smp_market_menu::{Menus, Profile};
        let (_, mut ah, dir) = setup("auction-prefs");
        let mut menus = Menus::default();
        let legacy: Profile = serde_json::from_str(
            r#"{"auction_category":"Mining","auction_type":"Auctions","auction_sort":4}"#,
        )
        .unwrap();
        let mut page = Page::home();
        page.restore_preferences(&legacy, 712);
        menus.profiles.insert(STEVE, legacy);
        assert_eq!(page, Page::List(Filter::All, Sort::Random(712), 0));
        ah.views.insert(STEVE, (None, page));
        for slot in [TYPE, SORT] {
            let cells = ah.draw(STEVE, T0);
            assert_eq!(ah.click(STEVE, slot, true, T0), Click::Redraw);
            ah.views[&STEVE]
                .1
                .remember_preferences(&cells[slot], &mut menus, STEVE);
        }
        let json = serde_json::to_string(&menus.profiles[&STEVE]).unwrap();
        let mut restored = Page::home();
        restored.restore_preferences(&serde_json::from_str(&json).unwrap(), 1);
        assert_eq!(restored, Page::List(Filter::All, Sort::EndingSoon, 0));
        let cells = ah.draw(STEVE, T0);
        assert_eq!(cells[TYPE], Cell::TypeFilter(ListingType::Auctions));
        assert_eq!(cells[SORT], Cell::SortBy(Sort::EndingSoon));
        assert_eq!(ah.click(STEVE, 21, false, T0), Click::Redraw);
        ah.views[&STEVE]
            .1
            .remember_preferences(&cells[21], &mut menus, STEVE);
        restored.restore_preferences(&menus.profiles[&STEVE], 2);
        assert_eq!(restored, Page::List(Filter::All, Sort::EndingSoon, 0));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_list_sorts_by_price_age_or_a_shuffle_and_the_buttons_go_round() {
        let (mut e, mut ah, _dir) = setup("sorts");
        let alex = p(ALEX, "Alex");
        for (n, (item, price, at)) in [
            ("diamond", 300, T0),
            ("wheat", 64, T0 + 1000),
            ("oak_log", 16, T0 + 2000),
        ]
        .into_iter()
        .enumerate()
        {
            run(
                &mut ah,
                &mut e,
                &alex,
                &mut holding(item, if n == 0 { 2 } else { 64 }),
                at,
                &format!("ah sell {price}"),
            );
        }
        let ids = |ah: &AuctionHouse, sort| -> Vec<u64> {
            ah.filtered(&Filter::All, sort, T0 + 3000)
                .iter()
                .map(|l| l.id)
                .collect()
        };
        // 150, 1 and 0.25 coins each; listed #1, #2, #3 in that order.
        assert_eq!(ids(&ah, Sort::Cheapest), [3, 2, 1]);
        assert_eq!(ids(&ah, Sort::Expensive), [1, 2, 3]);
        assert_eq!(ids(&ah, Sort::Newest), [3, 2, 1]);
        assert_eq!(ids(&ah, Sort::Oldest), [1, 2, 3]);
        ah.data.listings[2].ends = T0 + 5000;
        ah.data.listings[1].ends = T0 + 5000;
        ah.data.listings.reverse();
        assert_eq!(ids(&ah, Sort::EndingSoon), [2, 3, 1]);
        ah.data.listings[0].ends = T0 + 3000;
        assert_eq!(ids(&ah, Sort::EndingSoon), [2, 1]);
        ah.data.listings[0].ends = T0 + 5000;
        let shuffled = ids(&ah, Sort::Random(7));
        assert_eq!(
            shuffled,
            ids(&ah, Sort::Random(7)),
            "a seed keeps its order"
        );
        let mut sorted = shuffled.clone();
        sorted.sort();
        assert_eq!(sorted, [1, 2, 3]);
        // The header: the sort goes round, a right click goes back.
        ah.views.insert(STEVE, (Some(1), Page::home()));
        ah.draw(STEVE, T0 + 3000);
        assert_eq!(ah.click(STEVE, SORT, false, T0), Click::Redraw);
        assert!(matches!(
            ah.views[&STEVE].1,
            Page::List(Filter::All, Sort::Expensive, 0)
        ));
        ah.draw(STEVE, T0 + 3000);
        assert_eq!(ah.click(STEVE, SORT, true, T0), Click::Redraw);
        assert!(matches!(
            ah.views[&STEVE].1,
            Page::List(Filter::All, Sort::Cheapest, 0)
        ));
        ah.draw(STEVE, T0 + 3000);
        assert_eq!(ah.click(STEVE, SORT, true, T0), Click::Redraw);
        assert!(matches!(
            ah.views[&STEVE].1,
            Page::List(Filter::All, Sort::Random(_), 0)
        ));
    }

    #[test]
    fn staff_cancel_a_listing_with_a_bid_and_the_bidder_is_paid_back() {
        let (mut e, mut ah, _dir) = setup("staff");
        let start = e.balance(STEVE);
        let (alex, steve) = (p(ALEX, "Alex"), p(STEVE, "Steve"));
        run(
            &mut ah,
            &mut e,
            &alex,
            &mut holding("diamond", 1),
            T0,
            "ah auction 100 1",
        );
        ah.bid(&mut e, &steve, 1, Some(300), T0);
        assert_eq!(e.balance(STEVE), start - 300);
        // A player may not; staff may.
        assert_eq!(
            ah.admin_cancel(&mut e, &steve, 1),
            [Out::Error("You may not cancel others' listings.".into())]
        );
        let staff = Player {
            may: Grants::NONE.with(May::AdminAuction),
            ..p(99, "Staff")
        };
        let out = ah.admin_cancel(&mut e, &staff, 1);
        assert!(matches!(&out[0], Out::Styled(s, _) if s.starts_with("Cancelled #1")));
        assert_eq!(e.balance(STEVE), start, "the bid is back");
        assert!(ah.listing(1).is_none());
        assert_eq!(
            ah.mail_of(ALEX).len(),
            1,
            "the diamond waits in the seller's mail"
        );
    }

    #[test]
    fn a_click_buys_the_listing_drawn_in_its_slot_after_the_list_moved() {
        let (mut e, mut ah, _dir) = setup("moved");
        let alex = p(ALEX, "Alex");
        let sell = |ah: &mut AuctionHouse, e: &mut Economy, item: &str, n: u32, price: &str| {
            run(
                ah,
                e,
                &alex,
                &mut holding(item, n),
                T0,
                &format!("ah sell {price}"),
            );
        };
        sell(&mut ah, &mut e, "diamond", 1, "100");
        sell(&mut ah, &mut e, "wheat", 64, "640");
        // Steve's menu shows the wheat (#2, 10 each), then the diamond (#1).
        ah.views.insert(STEVE, (Some(1), Page::home()));
        let drawn = ah.draw(STEVE, T0);
        assert_eq!(drawn[0..2], [Cell::Listing(2), Cell::Listing(1)]);
        // Before he clicks, Alex lists cheaper oak logs (#3): they sort
        // first, and the wheat and the diamond move one slot along.
        sell(&mut ah, &mut e, "oak_log", 64, "1");
        assert_eq!(ah.snapshot(STEVE, T0).0[0], Cell::Listing(3));
        // Steve clicks the wheat he sees in slot 0: the wheat is what he buys.
        assert_eq!(ah.click(STEVE, 0, false, T0), Click::Redraw);
        assert!(matches!(ah.views[&STEVE].1, Page::Confirm(2, _)));
        ah.draw(STEVE, T0);
        assert_eq!(
            ah.click(STEVE, CONFIRM, false, T0),
            Click::Execute(Deal::Buy(2, 640))
        );
        // Back on the list; a listing sold meanwhile no longer shifts the
        // diamond under his cursor onto something else.
        ah.views.insert(STEVE, (Some(1), Page::home()));
        assert_eq!(
            ah.draw(STEVE, T0)[0..3],
            [Cell::Listing(3), Cell::Listing(2), Cell::Listing(1)]
        );
        ah.withdraw(&alex, 2);
        assert_eq!(ah.click(STEVE, 2, false, T0), Click::Redraw);
        assert!(matches!(ah.views[&STEVE].1, Page::Confirm(1, _)));
        // A listing that went before the click: no purchase, nothing else.
        ah.views.insert(STEVE, (Some(1), Page::home()));
        ah.draw(STEVE, T0);
        ah.withdraw(&alex, 3);
        assert_eq!(ah.click(STEVE, 0, false, T0), Click::Redraw);
        ah.draw(STEVE, T0);
        assert_eq!(ah.click(STEVE, CONFIRM, false, T0), Click::Nothing);
    }

    #[test]
    fn an_enchanted_named_sword_comes_back_identical_after_a_purchase_an_expiry_an_auction_and_a_claim()
     {
        let (mut e, mut ah, dir) = setup("whole");
        let (alex, steve, notch) = (p(ALEX, "Alex"), p(STEVE, "Steve"), p(NOTCH, "Notch"));
        ah.online = [ALEX, STEVE, NOTCH].into();
        // Listed whole: the stack leaves the hand, the listing keeps it all.
        let mut a = holding_whole(SWORD);
        let out = run(&mut ah, &mut e, &alex, &mut a, T0, "ah sell 500");
        assert!(
            out[0].plain().starts_with("Listed #1 · 1 × Diamond Sword"),
            "{out:?}"
        );
        assert_eq!(a.hand_whole, None);
        assert_eq!(ah.listing(1).unwrap().stack.as_deref(), Some(SWORD));
        // Bought: Steve gets the very stack.
        let mut s = empty();
        ah.buy(&mut e, &steve, &mut s, 1, T0 + 1);
        assert_eq!(s.wholes, [SWORD]);
        assert_eq!((e.balance(ALEX), e.balance(STEVE)), (1500, 500));
        // Steve lists it; nobody buys; a restart; it comes back by mail.
        let mut s = holding_whole(SWORD);
        run(&mut ah, &mut e, &steve, &mut s, T0, "ah sell 900");
        ah.tick(&mut e, &[STEVE], T0 + 48 * 3_600_000);
        let (mut e, mut ah) = reopen(&mut ah, &mut e, &dir);
        assert_eq!(ah.mail_of(STEVE)[0].stack.as_deref(), Some(SWORD));
        let mut s = empty();
        assert_eq!(
            ah.claim(STEVE, &mut s, None)
                .iter()
                .map(Out::plain)
                .collect::<Vec<_>>(),
            ["Claimed 1 × Diamond Sword."]
        );
        assert_eq!(s.wholes, [SWORD]);
        // Auctioned: Notch wins it, claims it after a restart.
        let mut s = holding_whole(SWORD);
        run(&mut ah, &mut e, &steve, &mut s, T0, "ah auction 100 1");
        ah.bid(&mut e, &notch, 3, None, T0);
        ah.tick(&mut e, &[STEVE, NOTCH], T0 + 3_600_000);
        let (_e, mut ah) = reopen(&mut ah, &mut e, &dir);
        let mut n = empty();
        ah.claim(NOTCH, &mut n, None);
        assert_eq!(n.wholes, [SWORD]);
        assert_eq!(copies(&ah, &[&a, &s, &n], SWORD), 1);
        // A shulker box keeps its contents (a bundle inside, with its own).
        let (mut e, mut ah, _dir) = setup("shulker");
        let mut a = holding_whole(SHULKER);
        run(&mut ah, &mut e, &alex, &mut a, T0, "ah sell 10");
        let mut s = empty();
        ah.buy(&mut e, &steve, &mut s, 1, T0);
        assert_eq!(s.wholes, [SHULKER]);
    }

    #[test]
    fn part_of_a_named_stack_is_listed_and_the_rest_stays_in_the_hand() {
        let (mut e, mut ah, _dir) = setup("part");
        let pearls = "minecraft:ender_pearl|16|custom_name=Warp";
        let mut a = holding_whole(pearls);
        run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut a,
            T0,
            "ah sell 60 6",
        );
        assert_eq!(
            a.hand_whole.as_deref(),
            Some("minecraft:ender_pearl|10|custom_name=Warp")
        );
        let l = ah.listing(1).unwrap();
        assert_eq!(
            (l.count, l.stack.as_deref()),
            (6, Some("minecraft:ender_pearl|6|custom_name=Warp"))
        );
        assert_eq!(
            run(
                &mut ah,
                &mut e,
                &p(ALEX, "Alex"),
                &mut a,
                T0,
                "ah sell 60 11"
            ),
            [Out::Error("You hold 10 ender pearl.".into())]
        );
    }

    #[test]
    fn a_failure_or_a_crash_between_steps_never_dupes_or_loses_the_stack() {
        // The audit log can't be written: the listing isn't made and the
        // sword is back in the inventory, once.
        let dir = std::env::temp_dir().join(format!("smp-ah-crash-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("audit.log")).unwrap();
        let mut e = Economy::open(&dir, EcoConfig::default()).unwrap();
        let mut ah = AuctionHouse::open(&e, Config::default());
        let mut a = holding_whole(SWORD);
        let out = run(&mut ah, &mut e, &p(ALEX, "Alex"), &mut a, T0, "ah sell 500");
        assert!(matches!(&out[0], Out::Error(_)), "{out:?}");
        assert!(ah.data.listings.is_empty() && ah.data.mail.is_empty());
        assert_eq!(
            (a.hand_whole, &a.wholes[..]),
            (None, &[SWORD.to_owned()][..])
        );

        // Each step saved and read back (a restart or a crash after the
        // save): the sword is in exactly one place each time.
        let (mut e, mut ah, dir) = setup("crash");
        let (alex, steve) = (p(ALEX, "Alex"), p(STEVE, "Steve"));
        let mut a = holding_whole(SWORD);
        let mut s = empty();
        run(&mut ah, &mut e, &alex, &mut a, T0, "ah sell 500");
        let (mut e, mut ah) = reopen(&mut ah, &mut e, &dir);
        assert_eq!(copies(&ah, &[&a, &s], SWORD), 1, "listed");
        // A give that fails: nothing bought, nothing moved.
        let mut broken = Inv {
            slots_free: 5,
            fail_give: true,
            ..Inv::default()
        };
        assert!(matches!(
            &ah.buy(&mut e, &steve, &mut broken, 1, T0)[0],
            Out::Error(_)
        ));
        assert_eq!((ah.listing(1).is_some(), e.balance(STEVE)), (true, 1000));
        // No room: refused before anything moves.
        let mut full = Inv::default();
        assert!(
            matches!(&ah.buy(&mut e, &steve, &mut full, 1, T0)[0], Out::Error(s) if s.starts_with("Make room"))
        );
        ah.buy(&mut e, &steve, &mut s, 1, T0);
        let (mut e, mut ah) = reopen(&mut ah, &mut e, &dir);
        assert_eq!(copies(&ah, &[&a, &s], SWORD), 1, "bought");
        let mut s = holding_whole(SWORD);
        run(&mut ah, &mut e, &steve, &mut s, T0, "ah sell 500");
        ah.tick(&mut e, &[STEVE], T0 + 48 * 3_600_000);
        let (mut e, mut ah) = reopen(&mut ah, &mut e, &dir);
        assert_eq!(copies(&ah, &[&a, &s], SWORD), 1, "expired to the mail");
        // A full inventory: the parcel waits, whole.
        let mut full = Inv::default();
        ah.claim(STEVE, &mut full, None);
        let (_e, mut ah) = reopen(&mut ah, &mut e, &dir);
        assert_eq!(copies(&ah, &[&a, &s, &full], SWORD), 1, "claim refused");
        ah.claim(STEVE, &mut s, None);
        assert_eq!(
            ah.claim(STEVE, &mut s, None),
            [Out::Styled("Nothing waiting to claim.".into(), "gray")]
        );
        assert_eq!(
            (copies(&ah, &[&a, &s], SWORD), &s.wholes[..]),
            (1, &[SWORD.to_owned()][..])
        );
    }

    #[test]
    fn listings_and_mail_from_0_30_load_unchanged_and_give_plain_items() {
        let (mut e, _ah, dir) = setup("old");
        let old = serde_json::json!({
            "next_id": 7,
            "listings": [{"id": 7, "seller": uuid_string(ALEX), "seller_name": "Alex", "item": "minecraft:wheat",
                          "count": 64, "price": 100, "auction": false, "created": T0, "ends": T0 + 3_600_000}],
            "mail": {uuid_string(STEVE): [{"item": "minecraft:diamond", "count": 3, "why": "won"}]},
            "notes": {}, "sales": [], "today": {"day": 0, "sales": 0, "volume": 0},
        });
        e.set_ext("auction", old.clone());
        e.save().unwrap();
        let e2 = Economy::open(&dir, EcoConfig::default()).unwrap();
        let mut ah = AuctionHouse::open(&e2, Config::default());
        assert_eq!(
            serde_json::to_value(&ah.data).unwrap(),
            old,
            "read and written back the same"
        );
        let mut e = e2;
        e.now = T0;
        let mut s = empty();
        assert_eq!(
            ah.claim(STEVE, &mut s, None)
                .iter()
                .map(Out::plain)
                .collect::<Vec<_>>(),
            ["Claimed 3 × Diamond."]
        );
        ah.buy(&mut e, &p(STEVE, "Steve"), &mut s, 7, T0);
        assert_eq!(
            (s.items["minecraft:diamond"], s.items["minecraft:wheat"]),
            (3, 64)
        );
        assert!(s.wholes.is_empty());
    }

    fn audit_lines(dir: &std::path::Path) -> Vec<serde_json::Value> {
        fs::read_to_string(dir.join("audit.log"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn default_sale_tax_zero_preserves_legacy_payout_and_messages() {
        // Older config.json without `sale_tax_percent` deserializes with 0%.
        let cfg: Config = serde_json::from_str(r#"{"enabled": true}"#).unwrap();
        assert_eq!(cfg.sale_tax_percent, 0);

        let (mut e, mut ah, dir) = setup("tax-default");
        assert_eq!(ah.sale_tax_percent(), 0);
        assert_eq!(ah.sale_tax(4500), 0);
        assert_eq!(
            ah.help_lines(),
            HELP_LINES
                .iter()
                .map(|l| (*l).to_owned())
                .collect::<Vec<_>>()
        );

        let mut alex = holding("diamond", 10);
        let listed = run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut alex,
            T0,
            "ah sell 1000",
        );
        assert_eq!(
            listed[0].plain(),
            "Listed #1 · 10 × Diamond for 1,000 coins (100c each) · 48h"
        );
        ah.online = [ALEX, STEVE].into();
        let mut steve = empty();
        let bought = ah.buy(&mut e, &p(STEVE, "Steve"), &mut steve, 1, T0 + 1);
        assert_eq!(
            (e.balance(ALEX), e.balance(STEVE), e.pool(POOL)),
            (2000, 0, 0)
        );
        assert_eq!(total(&e), 3000);
        assert!(bought.contains(&Out::Tell(
            ALEX,
            "Steve bought your 10 diamond for 1,000 coins.".into()
        )));
        assert!(
            !audit_lines(&dir)
                .iter()
                .any(|entry| entry["kind"].as_str() == Some("auction_tax"))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sale_tax_three_percent_on_fixed_price_and_below_threshold() {
        let (mut e, mut ah, dir) = setup("tax-fixed");
        ah.config.sale_tax_percent = 3;
        e.adjust("sell", STEVE, 5_000, "").unwrap(); // Steve has 6,000
        let supply_before = total(&e);

        let help = ah.help_lines();
        assert_eq!(help.len(), HELP_LINES.len() + 1);
        assert_eq!(help.last().unwrap(), "3% sale fee");

        // 4,500 at 3%: fee = 135, seller receives 4,365.
        let mut alex = holding("diamond", 10);
        let listed = run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut alex,
            T0,
            "ah sell 4500",
        );
        assert_eq!(
            listed[0].plain(),
            "Listed #1 · 10 × Diamond for 4,500 coins (450c each) · 48h · 135 coins fee · 4,365 coins when sold"
        );
        assert_eq!(e.balance(ALEX), 1000, "listing is free");

        ah.online = [ALEX, STEVE].into();
        let mut steve = empty();
        let bought = ah.buy(&mut e, &p(STEVE, "Steve"), &mut steve, 1, T0 + 1);
        assert_eq!(
            bought[0].plain(),
            "Bought 10 × Diamond from Alex for 4,500 coins."
        );
        assert!(bought.contains(&Out::Tell(
            ALEX,
            "Steve bought your 10 diamond for 4,500 coins (135 coins fee, 4,365 coins net).".into()
        )));
        assert_eq!(e.balance(STEVE), 6000 - 4500);
        assert_eq!(e.balance(ALEX), 1000 + 4365);
        assert_eq!(e.pool(POOL), 0);
        assert_eq!(total(&e), supply_before - 135);
        assert_eq!(e.flows().burned["auction_tax"], 135);

        let tax_entries: Vec<_> = audit_lines(&dir)
            .into_iter()
            .filter(|entry| entry["kind"].as_str() == Some("auction_tax"))
            .collect();
        assert_eq!(tax_entries.len(), 1);
        assert_eq!(tax_entries[0]["amount"].as_i64(), Some(135));
        assert_eq!(tax_entries[0]["flow"].as_str(), Some("burned"));
        assert_eq!(tax_entries[0]["from_pool"].as_str(), Some(POOL));

        // 33 at 3%: floor(99 / 100) == 0, seller receives all 33 and no tax is burned.
        let supply_mid = total(&e);
        let mut dirt = holding("dirt", 1);
        let listed_small = run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut dirt,
            T0 + 2,
            "ah sell 33",
        );
        assert_eq!(
            listed_small[0].plain(),
            "Listed #2 · 1 × Dirt for 33 coins · 48h"
        );
        let bought_small = ah.buy(&mut e, &p(STEVE, "Steve"), &mut steve, 2, T0 + 3);
        assert!(bought_small.contains(&Out::Tell(
            ALEX,
            "Steve bought your 1 dirt for 33 coins.".into()
        )));
        assert_eq!(e.balance(STEVE), 6000 - 4500 - 33);
        assert_eq!(e.balance(ALEX), 1000 + 4365 + 33);
        assert_eq!(e.pool(POOL), 0);
        assert_eq!(total(&e), supply_mid);
        let tax_count = audit_lines(&dir)
            .iter()
            .filter(|entry| entry["kind"].as_str() == Some("auction_tax"))
            .count();
        assert_eq!(tax_count, 1, "zero-fee sale writes no auction_tax entry");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sale_tax_three_percent_on_timed_auction_win_and_offline_note() {
        let (mut e, mut ah, dir) = setup("tax-auction");
        ah.config.sale_tax_percent = 3;
        let supply_before = total(&e);

        let mut alex = holding("emerald", 3);
        let listed = run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut alex,
            T0,
            "ah auction 1000 2",
        );
        assert_eq!(
            listed[0].plain(),
            "Auction #1 · 3 × Emerald from 1,000 coins (333.33c each) · 2h · 3% sale fee"
        );
        assert_eq!(e.balance(ALEX), 1000, "listing an auction is free");

        // Alex goes offline; Steve bids 1,000 and wins when the auction ends.
        ah.online = [STEVE].into();
        let bid_out = ah.bid(&mut e, &p(STEVE, "Steve"), 1, Some(1000), T0 + 1);
        assert!(
            matches!(&bid_out[0], Out::Rich(spans) if spans[0].color == GREEN
                && spans[1] == Span::new("1,000 coins", smp_style::RED)
                && spans[3] == Span::bold("3 × Emerald", "white")),
            "{bid_out:?}"
        );
        assert_eq!((e.balance(STEVE), e.pool(POOL)), (0, 1000));

        let end = T0 + 2 * 3_600_000;
        let settled = ah.tick(&mut e, &[STEVE], end);
        assert!(
            settled.contains(&Out::Tell(
                STEVE,
                "You won #1 (3 emerald) for 1,000 coins: the items are in your mail (/ah claim)."
                    .into()
            ))
        );
        assert_eq!(e.pool(POOL), 0, "escrow pool drains to 0");
        assert_eq!(e.balance(ALEX), 1000 + 970, "seller gets 1,000 - 30");
        assert_eq!(e.balance(STEVE), 0);
        assert_eq!(total(&e), supply_before - 30);
        assert_eq!(e.flows().burned["auction_tax"], 30);

        let tax_entries: Vec<_> = audit_lines(&dir)
            .into_iter()
            .filter(|entry| entry["kind"].as_str() == Some("auction_tax"))
            .collect();
        assert_eq!(tax_entries.len(), 1);
        assert_eq!(tax_entries[0]["amount"].as_i64(), Some(30));
        assert_eq!(tax_entries[0]["flow"].as_str(), Some("burned"));
        assert_eq!(tax_entries[0]["from_pool"].as_str(), Some(POOL));

        // Alex joins later and receives the offline sale note with gross, fee, and net.
        let join = ah.tick(&mut e, &[ALEX], end + 1_000);
        assert_eq!(
            join,
            [Out::Tell(
                ALEX,
                "Auction #1 (3 emerald) sold to Steve for 1,000 coins (30 coins fee, 970 coins net)."
                    .into()
            )]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sale_tax_clamps_out_of_range_config_values() {
        // Negative values clamp to 0%.
        let (mut e, mut ah, dir_neg) = setup("tax-clamp-neg");
        ah.config.sale_tax_percent = -5;
        assert_eq!(ah.sale_tax_percent(), 0);
        assert_eq!(ah.sale_tax(1000), 0);
        assert_eq!(ah.help_lines().len(), HELP_LINES.len());
        let mut alex = holding("diamond", 1);
        run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut alex,
            T0,
            "ah sell 1000",
        );
        let mut steve = empty();
        ah.buy(&mut e, &p(STEVE, "Steve"), &mut steve, 1, T0 + 1);
        assert_eq!(
            (e.balance(ALEX), e.balance(STEVE), e.pool(POOL)),
            (2000, 0, 0)
        );
        assert!(
            !audit_lines(&dir_neg)
                .iter()
                .any(|entry| entry["kind"].as_str() == Some("auction_tax"))
        );
        let _ = fs::remove_dir_all(&dir_neg);

        // Values above 50% clamp to 50%.
        let (mut e, mut ah, dir_hi) = setup("tax-clamp-hi");
        ah.config.sale_tax_percent = 90;
        assert_eq!(ah.sale_tax_percent(), 50);
        assert_eq!(ah.sale_tax(1000), 500);
        assert_eq!(ah.help_lines().last().unwrap(), "50% sale fee");
        let mut alex = holding("diamond", 1);
        run(
            &mut ah,
            &mut e,
            &p(ALEX, "Alex"),
            &mut alex,
            T0,
            "ah sell 1000",
        );
        let mut steve = empty();
        ah.buy(&mut e, &p(STEVE, "Steve"), &mut steve, 1, T0 + 1);
        assert_eq!(
            (e.balance(ALEX), e.balance(STEVE), e.pool(POOL)),
            (1500, 0, 0)
        );
        assert_eq!(total(&e), 2500);
        assert_eq!(e.flows().burned["auction_tax"], 500);
        let _ = fs::remove_dir_all(&dir_hi);
    }
}
