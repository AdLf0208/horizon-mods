// The SMP in the server's game: its state for the open world, and the edges
// between the game's types and the rules (smp_economy, smp_market, smp_shop,
// smp_trade, smp_games, smp_lottery, smp_places, smp_claims). Added to
// the game as `game::smp_glue`; the helpers (register.rs, command.rs,
// tick.rs, level_tick.rs, lifecycle.rs, menu_clicked.rs, menu_closed.rs, destroy_block.rs,
// right_click_block.rs, block_spread.rs, piston_move.rs,
// explosion_detonate.rs, fill_bucket.rs, attack_entity.rs) call it from the
// hook points.

use crate::border_glue;
use crate::smp_orderbook::BestOffers;
use crate::{
    casino_glue as smp_casino_glue,
    command_line::Usage,
    host::{Game, MAIN, NativeServerPlayer, native_menu_inventory_slot, plain},
    perm_glue, smp_admin,
    smp_auction::{self, AuctionHouse},
    smp_board::{self, Board, Line},
    smp_casino::{self, Casino},
    smp_claim_settings::{self, Toggle},
    smp_claims::{self, Claims},
    smp_economy::{self, Economy, Out, Player},
    smp_games::{self, Games},
    smp_guide, smp_ledger,
    smp_lottery::Lottery,
    smp_market::{self, Bag, Market},
    smp_market_chart, smp_market_menu, smp_market_prices,
    smp_nick::{self, Names as _, Nicks},
    smp_perm::{Grants, May},
    smp_places::{self, Body, Place, Places},
    smp_presence::{self, Presence},
    smp_proximity,
    smp_report::{self, Report},
    smp_shop::{self, Shop},
    smp_store, smp_style,
    smp_switch::{self, Part, Switches},
    smp_teams::{self, Teams},
    smp_trade::{self, Act, Cell, Trades},
    text::{self, Text, TextExt},
    trade_escrow::{EscrowSide, EscrowStep, MailOut, TradeEscrow},
};
use mod_api::ItemStack;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
};

/// The mod's id, name and version.
pub const NAME: &str = "SMP";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `config.json` in `world/horizon-smp/`, written with its defaults the
/// first time, and again with the keys a newer version adds (values kept).
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(flatten)]
    pub economy: smp_economy::Config,
    pub market: smp_market::Config,
    pub shop: smp_shop::Config,
    pub gambling: smp_games::Config,
    pub casino: smp_casino::Config,
    pub places: smp_places::Config,
    pub claims: smp_claims::Config,
    pub chunk_loaders: loaders::Config,
    pub board: smp_board::Config,
    pub presence: smp_presence::Config,
    pub nicks: smp_nick::Config,
    pub teams: smp_teams::Config,
    pub auction: smp_auction::Config,
    pub report: smp_report::Config,
    pub web: WebPush,
}

/// `config.json`'s `web`: where the web pages (`web/market.json`,
/// `web/economy.json`) are sent for the website, `url` + `/<name>`, with
/// `token` as the bearer (off while empty). Only what changed is sent, at
/// most once a minute, gzipped, by the thread that writes the market page.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WebPush {
    pub url: String,
    pub token: String,
}

impl Default for WebPush {
    fn default() -> Self {
        Self {
            url: "https://mcp.playhorizon.dev/smp/ingest".into(),
            token: String::new(),
        }
    }
}

/// The SMP of the open world.
pub struct Smp {
    dir: PathBuf,
    /// An error when `economy.json` can't be read: the commands say so.
    economy: Result<Economy, String>,
    /// The auction house (None with the economy off).
    auction: Option<AuctionHouse>,
    /// `/eco stats`, the daily report, `web/economy.json`.
    report: Option<Report>,
    market: Market,
    shop_config: smp_shop::Config,
    /// The `/shop` menus open.
    shop: Shop,
    /// The `/market` menus open.
    navigation: trading::Navigation,
    market_menus: smp_market_menu::Menus,
    /// The `/rtp` menus open: the window of each player's.
    rtp_menus: std::collections::HashMap<u128, i32>,
    /// The `/claim settings` menus open: the window of each player's.
    claim_menus: std::collections::HashMap<u128, i32>,
    loaders: loaders::Loaders,
    /// The `/guide` menus open: each player's window and the topic they are reading (None: the home page).
    guide_menus: std::collections::HashMap<u128, (i32, Option<usize>)>,
    order_menus: HashMap<u128, orders::View>,
    quotes: HashMap<u128, HashMap<usize, orders::Button>>,
    /// When `web/market.json` was last written (ms).
    market_web: i64,
    /// The book's best offers while open market menus are redrawn, read once
    /// for all their viewers.
    best_offers: Option<BestOffers>,
    /// Where the web pages are sent.
    web: WebPush,
    trades: Trades<ItemStack>,
    games: Games,
    lottery: Lottery,
    /// The casino's menus and rounds.
    casino: Casino,
    /// An error when `places.json` can't be read: the commands say so.
    places: Result<Places, String>,
    /// An error when `claims.json` can't be read: nothing is guarded then,
    /// and the commands say so.
    claims: Result<Claims, String>,
    /// An error when `board.json` can't be read: no sidebar then.
    board: Result<Board, String>,
    /// An error when `presence.json` can't be read: no welcome, reward or
    /// AFK then.
    presence: Result<Presence, String>,
    /// An error when `nicks.json` can't be read: nicknames are off then.
    nicks: Result<Nicks, String>,
    /// An error when `teams.json` can't be read: teams are off then.
    teams: Result<Teams, String>,
    /// The word rules a team's name passes (`config.json`'s `nicks`: its reserved and blocked words).
    name_rules: smp_nick::Config,
    /// Whether the claims were given the teams' trust: it is off while teams are.
    team_trust_on: bool,
    /// The players on whose nickname the game shows (this run).
    nicks_shown: std::collections::HashSet<u128>,
    /// `/claim show`: the players who have their chunk border drawn, until they toggle it off.
    shows: std::collections::HashSet<u128>,
    /// The parts operators turned off (`/smp off`).
    switches: Switches,
    /// Whether the nicknames were checked against today's rules: done at
    /// the first tick, where the permission handler can be asked.
    nicks_checked: bool,
    /// Number of recipes loaded from the host when the market was validated
    /// (excluding the built-in container-emptying rules).
    host_recipes_loaded: usize,
    /// The `/sell` menus open, and the items put in them.
    sell_boxes: std::collections::HashMap<u128, sell::SellBox>,
    /// Per-region work queues drained by each player's / chunk's owning region in `level_tick_post`.
    region: RegionQueue,
}

/// Cross-region work queued for players/chunks owned by another region thread.
#[derive(Default)]
struct RegionQueue {
    /// AFK disconnects bound to the entity seen in the last sample.
    afk_kicks: HashMap<u128, i32>,
    /// Trade menus waiting to open or refresh in each player's owning region.
    trade_shows: HashSet<u128>,
    /// Native menus waiting to close in each player's owning region (trade end, `/smp off`).
    menu_closes: HashSet<u128>,
    /// Open `/market` menus waiting to refresh in each player's owning region after a market minute.
    market_refreshes: HashSet<u128>,
    /// Open `/sell` menus waiting to refresh their live payout preview in each player's owning region.
    sell_refreshes: HashSet<u128>,
    /// Far players whose carried market chart maps need a refresh after a market minute.
    chart_refreshes: HashSet<u128>,
    /// Incremented every market minute so each region refreshes carried chart maps once per minute.
    market_chart_epoch: u64,
    market_chart_now: i64,
    player_chart_epoch: HashMap<u128, u64>,
    /// Casino menus waiting to update (`false`) or open (`true`) in each player's owning region.
    casino_menus: HashMap<u128, bool>,
    /// `/claim show` border updates waiting to render in each player's owning region.
    borders: HashMap<u128, (Vec<border_glue::Wall>, i64)>,
    /// `/claim show` border clears waiting to run in each player's owning region.
    border_clears: HashSet<u128>,
    /// `/sell` returns waiting to be handed/dropped in each player's owning region.
    sell_returns: HashMap<u128, Vec<smp_auction::Whole>>,
    /// Active two-phase cross-region `/trade` escrows.
    trade_escrows: Vec<TradeEscrow<ItemStack>>,
    next_escrow_id: u64,
    /// Last global tick on which each searching `/rtp` player advanced a chunk read (gates to <= 1 per 4 ticks).
    rtp_last_read_tick: HashMap<u128, u64>,
}

impl RegionQueue {
    fn in_trade_escrow(&self, uuid: u128) -> bool {
        self.trade_escrows.iter().any(|e| e.involves(uuid))
    }

    fn has_pending_work(&self, has_open_trades: bool) -> bool {
        has_open_trades
            || !self.afk_kicks.is_empty()
            || !self.trade_shows.is_empty()
            || !self.menu_closes.is_empty()
            || !self.market_refreshes.is_empty()
            || !self.sell_refreshes.is_empty()
            || !self.casino_menus.is_empty()
            || !self.borders.is_empty()
            || !self.border_clears.is_empty()
            || !self.sell_returns.is_empty()
            || !self.trade_escrows.is_empty()
            || !self.chart_refreshes.is_empty()
    }
}

impl Smp {
    pub(super) fn in_trade(&self, uuid: u128) -> bool {
        self.trades.trade_of(uuid).is_some() || self.region.in_trade_escrow(uuid)
    }

    pub(super) fn queue_sell_return(&mut self, uuid: u128, wholes: Vec<smp_auction::Whole>) {
        self.region
            .sell_returns
            .entry(uuid)
            .or_default()
            .extend(wholes);
        REGION_WORK.store(true, std::sync::atomic::Ordering::Release);
        BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    fn sync_region_work(&self) {
        REGION_WORK.store(
            self.region.has_pending_work(!self.trades.open.is_empty())
                || self.loaders.pending()
                || self
                    .navigation
                    .prompts
                    .values()
                    .any(|p| p.pending.is_some()),
            std::sync::atomic::Ordering::Release,
        );
    }
}

/// Fast-path atomic indicating `level_tick_post` has region-local player work to inspect.
static REGION_WORK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[path = "afk_glue.rs"]
pub(crate) mod afk;
#[cfg(test)]
#[path = "bazaar_snapshot.rs"]
mod bazaar_snapshot;
#[path = "listing_glue.rs"]
mod listing;
#[path = "loaders.rs"]
pub(crate) mod loaders;
#[path = "order_glue.rs"]
mod orders;
#[path = "sell_glue.rs"]
mod sell;
#[path = "sign_input.rs"]
mod sign_input;
#[path = "teams_glue.rs"]
pub(crate) mod teams;
#[path = "trading.rs"]
mod trading;

static STATE: StateLock = StateLock(Mutex::new(None));

/// The SMP's state. Its guard publishes the claims in `LAND` when it goes.
struct StateLock(Mutex<Option<Smp>>);
pub(crate) struct StateGuard(std::sync::MutexGuard<'static, Option<Smp>>);

impl StateLock {
    fn lock(&'static self) -> std::sync::LockResult<StateGuard> {
        self.0
            .lock()
            .map(StateGuard)
            .map_err(|e| std::sync::PoisonError::new(StateGuard(e.into_inner())))
    }
}

impl std::ops::Deref for StateGuard {
    type Target = Option<Smp>;
    fn deref(&self) -> &Option<Smp> {
        &self.0
    }
}

impl std::ops::DerefMut for StateGuard {
    fn deref_mut(&mut self) -> &mut Option<Smp> {
        &mut self.0
    }
}

impl Drop for StateGuard {
    fn drop(&mut self) {
        let now = match self.0.as_ref().filter(|s| s.switches.on(Part::Claims)) {
            None => SharedLand::Off,
            Some(smp) => match &smp.claims {
                Ok(claims) => SharedLand::Open(claims.land().clone()),
                Err(_) => SharedLand::Unreadable,
            },
        };
        let same = match (&*LAND.read().unwrap_or_else(|e| e.into_inner()), &now) {
            (SharedLand::Off, SharedLand::Off)
            | (SharedLand::Unreadable, SharedLand::Unreadable) => true,
            (SharedLand::Open(a), SharedLand::Open(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if !same {
            *LAND.write().unwrap_or_else(|e| e.into_inner()) = now;
        }
    }
}

/// The claims as the last holder of `STATE` left them. The world's hooks run on several region threads at
/// once and read this one: one that found `STATE` busy could only guess, and took claimed land for free.
static LAND: RwLock<SharedLand> = RwLock::new(SharedLand::Off);

#[derive(Clone)]
enum SharedLand {
    /// Before the SMP opened, or with claims off.
    Off,
    /// `claims.json` can't be read.
    Unreadable,
    Open(Arc<smp_claims::Land>),
}

fn shared_land() -> SharedLand {
    LAND.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The players who left (`player_left`): an open `/sell` menu of theirs is
/// settled at the next tick.
static LEFT: Mutex<Vec<u128>> = Mutex::new(Vec::new());
static TICKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Whether the next tick has work (a teleport warming up, a trade open, a
/// command's changes to write): otherwise only one tick a second does any.
static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Sleep-count changes decided inside a player's command, for the next
/// second's tick.
/// `/co record trade` lines for the Block Log mod, queued where a trade settles (inside `STATE`) and
/// run at the start of the next region work, since a console command reaches this mod's own
/// `run_mod_command`, which takes `STATE`.
static TRADE_LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static PENDING_SLEEP: Mutex<Vec<smp_presence::Act>> = Mutex::new(Vec::new());
/// Hooks may run while STATE is locked. Coalesce interactions until the next presence sample.
static INTERACTIONS: Mutex<BTreeSet<u128>> = Mutex::new(BTreeSet::new());
/// Uses of a block, item or entity, which a held button repeats.
static USES: Mutex<BTreeSet<u128>> = Mutex::new(BTreeSet::new());
/// Whether an `/rtp` waits for its land: the Overworld's tick reads it then.
static RTP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The owner of the chunk tickets `/rtp` holds while it looks for land.
const RTP_TICKET: &str = "smp:rtp";
/// Spawn news for `Places`, from the hooks: a join, a respawn, or a spawn point set (the cause).
static SPAWNS: Mutex<Vec<(u128, &'static str)>> = Mutex::new(Vec::new());
/// Deaths from the game's death hook, with where each player died, for `/back` (`Places::died`).
static DEATHS: Mutex<Vec<(u128, Place)>> = Mutex::new(Vec::new());
/// What each `/rtp`'s reads cost the Overworld's tick, by player: reads,
/// total and longest (µs), for the line logged when they land.
static RTP_COST: Mutex<Vec<(u128, u32, u64, u64)>> = Mutex::new(Vec::new());

/// Entity ids of players still waiting for their random start (a newcomer the join hook placed, whose chunk
/// is not checked yet, or one being sent to a sound spot after theirs spoiled): rebuilt at each tick from the
/// players on. Suffocation does not hurt them meanwhile (`settling_hurt`).
static SETTLING_IDS: Mutex<Vec<i32>> = Mutex::new(Vec::new());

fn open(dir: PathBuf, host: &dyn mod_api::Host) -> Smp {
    let config_path = dir.join("config.json");
    let (config, write) = match smp_store::read_json::<Option<serde_json::Value>>(&config_path) {
        // No file yet: the defaults, written for the owner to edit.
        Ok(None) => (Config::default(), true),
        Ok(Some(v)) => match serde_json::from_value::<Config>(v.clone()) {
            // Written again only when a newer version adds keys; values kept.
            Ok(c) => {
                let keys = |v: &serde_json::Value| v.as_object().map(|o| o.len());
                let full = serde_json::to_value(&c).unwrap_or_default();
                let added = keys(&full) != keys(&v);
                (c, added)
            }
            Err(e) => {
                log::error!(
                    "[smp] {}: {e}: the defaults are used",
                    config_path.display()
                );
                (Config::default(), false)
            }
        },
        // A damaged file stays as it is for the owner to mend.
        Err(e) => {
            log::error!("[smp] {e}: the defaults are used");
            (Config::default(), false)
        }
    };
    let old_minimum = smp_store::read_json::<Option<serde_json::Value>>(&config_path)
        .ok()
        .flatten()
        .is_some_and(|v| v["market"]["orders"].get("min_order_coins").is_some());
    if old_minimum {
        log::warn!(
            "[smp] market.orders.min_order_coins is no longer used: orders from 1 coin are taken"
        );
    }
    let mut config = config;
    // Prices never edited: today's defaults (the balances are untouched).
    let write = smp_market::migrate(&mut config.market) | write;
    // 0.13's sidebar title, never edited: today's.
    let write = smp_board::migrate(&mut config.board) | write;
    let write = config.auction.migrate_duration() | write;
    let write = config.chunk_loaders.migrate_defaults() | write;
    if write && let Err(e) = smp_store::write_json(&config_path, &config) {
        log::error!("[smp] {e}");
    }
    // Recipe-linked selling can create coins (rounding, and recipes that share
    // ingredients), so it stays off until that is fixed. After the write: the
    // owner's file keeps what they set.
    if std::mem::take(&mut config.market.recipe_sell) {
        log::error!(
            "[smp] market.recipe_sell is switched off: recipe-linked selling can create coins"
        );
    }
    log::info!("[smp] {NAME} {VERSION} on {}", dir.display());
    let (recipes, host_recipes_loaded) = crate::recipes_glue::load(host);
    if host_recipes_loaded == 0 {
        log::warn!(
            "[smp] host returned no recipes at startup; market loop validation saw only container-emptying rules"
        );
    } else {
        log::info!(
            "[smp] loaded {host_recipes_loaded} recipes from host for market guards ({} unique conversions)",
            recipes.len()
        );
    }
    let (market, problems) = Market::open(&dir, config.market, &recipes);
    for p in problems {
        log::warn!("[smp] {p}");
    }
    let mut economy = Economy::open(&dir, config.economy);
    if let Err(e) = &economy {
        log::error!("[smp] the economy is off: {e}");
    }
    let auction = economy
        .as_ref()
        .ok()
        .map(|e| AuctionHouse::open(e, config.auction));
    let report = economy
        .as_ref()
        .ok()
        .map(|e| Report::open(e, config.report));
    let places = Places::open(&dir, config.places);
    if let Err(e) = &places {
        log::error!("[smp] homes and warps are off: {e}");
    }
    let mut claims = Claims::open(&dir, config.claims);
    match &mut claims {
        Ok(c) => {
            for line in c.clear_free_zone() {
                log::warn!("[smp] {line}");
            }
        }
        Err(e) => log::error!("[smp] claims are off: {e}"),
    }
    let board = Board::open(&dir, config.board);
    if let Err(e) = &board {
        log::error!("[smp] the sidebar is off: {e}");
    }
    // Players the economy knows were here before: no first-join welcome.
    let known = economy
        .as_ref()
        .map(|e| e.accounts().into_iter().map(|a| a.0).collect())
        .unwrap_or_else(|_| Vec::new());
    let presence = Presence::open(&dir, config.presence, known);
    let name_rules = config.nicks.clone();
    let nicks = Nicks::open(&dir, config.nicks);
    let teams = Teams::open(&dir, config.teams);
    if let Err(e) = &teams {
        log::error!("[smp] teams are off: {e}");
    }
    if let Err(e) = &nicks {
        log::error!("[smp] nicknames are off: {e}");
    }
    if let Err(e) = &presence {
        log::error!("[smp] welcomes, daily rewards and AFK are off: {e}");
    }
    let (switches, problem) = Switches::open(&dir);
    if let Some(e) = problem {
        log::error!("[smp] {e}: every part is on");
    }
    for p in Part::ALL.into_iter().filter(|&p| !switches.on(p)) {
        log::warn!(
            "[smp] {} is turned off (/smp on {} turns it on)",
            p.name(),
            p.name()
        );
    }
    let (casino, problem) = Casino::open(&dir, config.casino, config.gambling.enabled);
    if let Some(e) = problem {
        log::error!(
            "[smp] casino.json can't be read, the day's ledger starts again (kept apart): {e}"
        );
    }
    let shows = load_shows(&dir);
    let mut loaders = loaders::Loaders::open(config.chunk_loaders, economy.as_mut().ok());
    if loaders.config.enabled
        && let Ok(places) = &places
    {
        loaders.reconcile_slots(|who| places.active_seconds(who));
    }
    let mut smp = Smp {
        market_menus: trading::load_menus(&dir),
        dir,
        economy,
        auction,
        report,
        market,
        shop_config: config.shop,
        shop: Shop::default(),
        navigation: Default::default(),
        rtp_menus: Default::default(),
        claim_menus: Default::default(),
        loaders,
        guide_menus: Default::default(),
        order_menus: Default::default(),
        quotes: Default::default(),
        market_web: 0,
        best_offers: None,
        web: config.web.clone(),
        trades: Trades::default(),
        games: Games::new(config.gambling),
        lottery: Lottery::default(),
        casino,
        places,
        claims,
        board,
        presence,
        nicks,
        teams,
        name_rules,
        team_trust_on: false,
        nicks_shown: Default::default(),
        shows,
        switches,
        nicks_checked: false,
        host_recipes_loaded,
        sell_boxes: Default::default(),
        region: RegionQueue::default(),
    };
    teams::sync_trust(&mut smp);
    smp
}

/// The SMP's state, opened for the world in `dir` on first use (the files
/// of another world it held are written first).
fn state(dir: PathBuf, host: &dyn mod_api::Host) -> StateGuard {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if state.as_ref().is_none_or(|s| s.dir != dir) {
        if let Some(old) = state.as_mut() {
            save_now(old);
        }
        *state = Some(open(dir, host));
    }
    if let Some(Ok(e)) = state.as_mut().map(|s| &mut s.economy) {
        e.now = crate::now_ms();
    }
    state
}

/// The server finished opening its world: ensure SMP is initialized and that
/// the market's recipe guards ran against populated host recipes.
pub(crate) fn server_started(game: &mut Game<'_>) {
    let Some(dir) = game.native_world_dir() else {
        return;
    };
    let mut guard = state(dir.join(smp_store::DIR), &*game.h);
    if let Some(smp) = guard.as_mut()
        && smp.host_recipes_loaded == 0
    {
        refresh_market_recipes(smp, &*game.h);
    }
}

/// Server data tables loaded or reloaded (`/reload`): re-run the market's
/// recipe guards against the host's active recipe table (including world
/// data packs, even if an earlier hook opened SMP before data tables bound).
pub(crate) fn recipes_reloaded(host: &dyn mod_api::Host) {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(smp) = guard.as_mut() else {
        return;
    };
    refresh_market_recipes(smp, host);
}

fn refresh_market_recipes(smp: &mut Smp, host: &dyn mod_api::Host) {
    let (recipes, host_count) = crate::recipes_glue::load(host);
    if host_count == 0 {
        log::warn!("[smp] host returned no recipes on reload; keeping existing market guards");
        return;
    }
    log::info!(
        "[smp] reloaded {host_count} recipes from host for market guards ({} unique conversions)",
        recipes.len()
    );
    for p in smp.market.apply_recipes(&recipes) {
        log::warn!("[smp] {p}");
    }
    smp.host_recipes_loaded = host_count;
}

/// The players who keep their chunk border drawn (`claim_borders.json`).
fn load_shows(dir: &std::path::Path) -> HashSet<u128> {
    std::fs::read_to_string(dir.join("claim_borders.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .map(|ids| {
            ids.iter()
                .filter_map(|id| smp_store::parse_uuid(id))
                .collect()
        })
        .unwrap_or_default()
}

fn save_shows(dir: &std::path::Path, shows: &HashSet<u128>) {
    let mut ids: Vec<String> = shows.iter().map(|u| smp_store::uuid_string(*u)).collect();
    ids.sort();
    let saved = serde_json::to_string(&ids)
        .map_err(|e| e.to_string())
        .and_then(|text| {
            std::fs::write(dir.join("claim_borders.json"), text).map_err(|e| e.to_string())
        });
    if let Err(e) = saved {
        log::error!("[smp] claim_borders.json: {e}");
    }
}

fn save(smp: &mut Smp) {
    use crate::spans::guard;
    let _span = guard("smp_save");
    trading::save_menus(&smp.dir, &mut smp.market_menus);
    // The report's state is written with the balances, in the same file.
    {
        let _s = guard("smp_save_report_store");
        if let (Some(r), Ok(e)) = (&mut smp.report, &mut smp.economy) {
            r.store(e);
        }
    }
    // So are the auction house's listings, bids and mail.
    {
        let _s = guard("smp_save_auction_store");
        if let (Some(a), Ok(e)) = (&mut smp.auction, &mut smp.economy) {
            a.store(e);
            for p in a.problems.drain(..) {
                log::error!("[smp] {p}");
            }
        }
    }
    {
        let _s = guard("smp_save_economy");
        if let Ok(e) = &mut smp.economy {
            smp.loaders.save(e);
            if let Err(err) = e.save() {
                log::error!("[smp] {err}");
            }
        }
    }
    {
        let _s = guard("smp_save_places");
        if let Ok(p) = &mut smp.places
            && let Err(err) = p.save(crate::now_ms())
        {
            log::error!("[smp] {err}");
        }
    }
    {
        let _s = guard("smp_save_claims");
        if let Ok(c) = &mut smp.claims
            && let Err(err) = c.save()
        {
            log::error!("[smp] {err}");
        }
    }
    if let Ok(b) = &mut smp.board
        && let Err(err) = b.save()
    {
        log::error!("[smp] {err}");
    }
    {
        let _s = guard("smp_save_presence");
        if let Ok(p) = &mut smp.presence
            && let Err(err) = p.save()
        {
            log::error!("[smp] {err}");
        }
    }
    if let Ok(n) = &mut smp.nicks
        && let Err(err) = n.save()
    {
        log::error!("[smp] {err}");
    }
    if let Ok(t) = &mut smp.teams
        && let Err(err) = t.save()
    {
        log::error!("[smp] {err}");
    }
    if let Err(err) = smp.casino.save() {
        log::error!("[smp] {err}");
    }
    if let Err(err) = smp.switches.save() {
        log::error!("[smp] {err}");
    }
    // The files above are written by the SMP's writer thread.
    for err in smp_store::take_errors(&smp.dir) {
        log::error!("[smp] {err}");
    }
}

/// Every file of `smp` on disk now (the world closes, another opens).
fn save_now(smp: &mut Smp) {
    sell::mail_open(smp);
    flush_region_escrows_to_mail(smp);
    flush_book(smp);
    if let Ok(places) = &mut smp.places {
        places.finish_session();
    }
    save(smp);
    for err in smp_store::flush_dir(&smp.dir) {
        log::error!("[smp] {err}");
    }
}

/// Flushes every held cross-region trade escrow and queued `/sell` return to `/ah claim` mail
/// before world shutdown so no item can ever be lost or duplicated.
fn flush_region_escrows_to_mail(smp: &mut Smp) {
    let escrows = std::mem::take(&mut smp.region.trade_escrows);
    for escrow in escrows {
        for m in escrow.flush_to_mail() {
            mail_escrow_out(smp, m);
        }
    }
    let returns = std::mem::take(&mut smp.region.sell_returns);
    for (uuid, wholes) in returns {
        sell::mail_wholes(smp, uuid, wholes);
    }
}

fn mail_escrow_out(smp: &mut Smp, mail: MailOut) {
    match &mut smp.auction {
        Some(a) => {
            for w in mail.wholes {
                a.mail_whole(mail.uuid, w, mail.why);
            }
        }
        None => {
            for w in mail.wholes {
                log::error!(
                    "[smp] {} lost {} {} of {}: no auction house to mail them to",
                    mail.why,
                    w.count,
                    w.item,
                    smp_store::uuid_string(mail.uuid)
                );
            }
        }
    }
}

/// The commands, for every player's command tree.
pub fn commands(commands: &mut Vec<Usage>) {
    for usage in [
        "chunkloader",
        "balance [player:player_name]",
        "balance help",
        "bal [player:player_name]",
        "bal help",
        "pay",
        "pay help",
        "pay <player:player_name> <amount:integer>",
        "baltop [page:integer]",
        "baltop help",
        "worth [item:item]",
        "worth help",
        "sell",
        "sell help",
        "buy",
        "buy help",
        "buy <item:item> [count:integer]",
        "shop",
        "shop help",
        "shop <item:item>",
        "shop mine",
        "shop mail",
        "shop search",
        "shop search <words:text>",
        "market",
        "market <item:item>",
        "market help",
        "market mine",
        "market mail",
        "market search",
        "market search <words:text>",
        "market input <token:word> <reply:text>",
        "ah input <token:word> <reply:text>",
        "orders",
        "orders help",
        "orders search",
        "orders search <words:text>",
        "orders mine",
        "orders mail",
        "order",
        "order help",
        "order search",
        "order search <words:text>",
        "order mine",
        "order mail",
        "order buy",
        "order buy help",
        "order buy hand <count:integer> <price:integer>",
        "order buy <item:item> <count:integer> <price:integer>",
        "order sell",
        "order sell help",
        "order sell hand <count:integer> <price:integer>",
        "order sell <item:item> <count:integer> <price:integer>",
        "order cancel",
        "order cancel <id:word>",
        "order claim",
        "trade",
        "trade help",
        "trade <player:player_name>",
        "trade accept [player:player_name]",
        "trade deny [player:player_name]",
        "trade cancel",
        "trade money <amount:integer>",
        "coinflip",
        "coinflip help",
        "coinflip <amount:integer> [player:player_name]",
        "coinflip accept <player:player_name>",
        "coinflip cancel",
        "coinflip list",
        "lottery",
        "lottery help",
        "lottery buy <tickets:integer>",
        "casino",
        "casino help",
        "casino top",
        "casino stats",
        "casino roulette",
        "casino slots",
        "casino crash",
        "casino blackjack",
        "spawn",
        "home [name:word]",
        "home help",
        "sethome [name:word]",
        "sethome help",
        "delhome [name:word]",
        "delhome help",
        "homes",
        "homes help",
        "homes search <name:word>",
        "homes <filter:word>",
        "warp",
        "warp help",
        "warp <name:word>",
        "warps",
        "warps help",
        "warps search <name:word>",
        "warps <filter:word>",
        "tpa",
        "tpa help",
        "tpa <player:player_name>",
        "tpahere",
        "tpahere help",
        "tpahere <player:player_name>",
        "tpaccept [player:player_name]",
        "tpaccept help",
        "tpdeny [player:player_name]",
        "tpdeny help",
        "rules",
        "guide",
        "back",
        "rtp",
        "rtp help",
        "rtp near",
        "rtp spread",
        "wild",
        "wild help",
        "wild near",
        "wild spread",
        "playtime [player:player_name]",
        "playtime help",
        "claim",
        "claim help",
        "claim info",
        "claim show",
        "claim settings",
        "unclaim",
        "unclaim help",
        "claim map",
        "claims",
        "claims help",
        "claims info",
        "claims show",
        "claims map",
        "trust",
        "trust help",
        "trust <player:player_name>",
        "untrust",
        "untrust help",
        "untrust <player:player_name>",
        "sidebar",
        "sidebar help",
        "sidebar on",
        "sidebar off",
        "nick",
        "nick help",
        "nick off",
        "nick <name:word>",
        "realname",
        "realname help",
        "realname <nick:word>",
        "pc",
        "pc <message:text>",
        "ah",
        "ah help",
        "ah search",
        "ah search <words:text>",
        "ah sell <price:integer> [count:integer]",
        "ah auction <start:integer> [hours:integer]",
        "ah bid <listing:integer> <amount:integer>",
        "ah buy <listing:integer>",
        "ah cancel <listing:integer>",
        "ah claim",
        "ah mine",
        "ah mail",
        "eco",
        "eco help",
        "eco stats",
        "money",
        "money help",
        "money stats",
    ] {
        commands.push(Usage::new(usage));
    }
    for (usage, may) in [
        ("setspawn", May::SetSpawn),
        ("setwarp", May::WarpManage),
        ("setwarp help", May::WarpManage),
        ("setwarp <name:word>", May::WarpManage),
        ("delwarp", May::WarpManage),
        ("delwarp help", May::WarpManage),
        ("delwarp <name:word>", May::WarpManage),
        ("nick <player:player_name> <nick:word>", May::NickOthers),
        ("ledger", May::Ledger),
        ("ledger help", May::Ledger),
        ("ledger minted", May::Ledger),
        ("ledger <player:player_name> [page:integer]", May::Ledger),
        ("smp", May::Switch),
        ("smp help", May::Switch),
        ("smp status", May::Switch),
        ("smp on", May::Switch),
        ("smp on all", May::Switch),
        ("smp off", May::Switch),
        ("smp off all [reason:text]", May::Switch),
    ]
    .into_iter()
    .chain(smp_admin::USAGES)
    {
        commands.push(Usage::node(usage, may));
    }
    teams::usages(commands);
    for part in Part::ALL {
        let name = part.name();
        commands.push(Usage::node(&format!("smp on {name}"), May::Switch));
        commands.push(Usage::node(
            &format!("smp off {name} [reason:text]"),
            May::Switch,
        ));
    }
    // Staff make money (an event prize, a bug refund: with a reason
    // everyone reads) and take a cheat's gains away.
    for name in ["eco", "money"] {
        for usage in [
            "give <player:player_name> <amount:integer> <reason:text>",
            "take <player:player_name> <amount:integer> [reason:text]",
        ] {
            commands.push(Usage::node(&format!("{name} {usage}"), May::Eco));
        }
    }
}

/// The acting player's items (inside `native_perform_command`).
struct GameBag<'a, 'g>(&'a mut Game<'g>, Option<usize>);

impl<'a, 'g> GameBag<'a, 'g> {
    fn new(game: &'a mut Game<'g>) -> Self {
        Self(game, None)
    }

    fn listing_slot(&self, who: u128) -> Option<usize> {
        self.1
            .or_else(|| self.0.player_ref(who)?.selected_slot(&*self.0.h))
    }
}

impl Bag for GameBag<'_, '_> {
    fn stackable(&self, item: &str) -> bool {
        self.0.max_stack_size(item).is_some_and(|max| max > 1)
    }
    fn held(&self) -> Option<(String, u32, bool)> {
        self.0.native_held()
    }
    fn carried(&self) -> Vec<(String, u32)> {
        self.0.native_carried_items()
    }
    fn count(&mut self, item: &str) -> u32 {
        let Some(slot) = self.1 else {
            return self.0.native_count_items(item);
        };
        self.0
            .acting
            .and_then(|who| self.0.native_player_stacks(who)?.get_mut(slot)?.take())
            .filter(|s| self.0.item_id(s) == item && listing::offer_eligible(self.0, s))
            .map_or(0, |s| s.count())
    }
    fn take(&mut self, item: &str, count: u32) -> u32 {
        let Some(slot) = self.1 else {
            return self.0.native_take_items(item, count);
        };
        // A graphical Sell Offer is for the selected stack, even if another
        // stack of the same item is in the player's hand.
        let Some(who) = self.0.acting else { return 0 };
        let Some(stacks) = self.0.native_player_stacks(who) else {
            return 0;
        };
        let Some(stack) = stacks.get(slot).and_then(Option::as_ref) else {
            return 0;
        };
        if self.0.item_id(stack) != item || !listing::offer_eligible(self.0, stack) {
            return 0;
        }
        let Some(rest) = left_in_slot(stack, count) else {
            return 0;
        };
        if self.0.set_slot(who, slot, rest).is_err() {
            return 0;
        }
        count
    }
    fn room(&mut self, item: &str) -> u32 {
        self.0.native_room_for(item)
    }
    fn give(&mut self, item: &str, count: u32) -> u32 {
        self.0.native_give_items(item, count)
    }
}

/// What stays in a slot after `count` of its stack are sold; `None` if it
/// holds fewer.
fn left_in_slot(stack: &ItemStack, count: u32) -> Option<Option<ItemStack>> {
    let left = stack.count().checked_sub(count)?;
    Some((left > 0).then(|| {
        let mut rest = stack.clone();
        let _ = rest.set_count(left);
        rest
    }))
}

/// The most encoded data one listed stack may carry (a shulker box of
/// written books can hold megabytes; economy.json is written whole).
const MAX_STACK_DATA: usize = 32 * 1024;

/// The anti-dupe ledger's stack identity, where the engine has it (the
/// `ledger` feature: the Season 3 engine's `to_saved_nbt`,
/// `from_saved_nbt` and `provenance_flagged`). Without it stacks are kept
/// as vanilla NBT and nothing is ever quarantined; a saved
/// `horizon:provenance` key is read past.
trait Provenance: Sized {
    fn saved_nbt(&self, h: &dyn mod_api::Host) -> Option<mod_api::Compound>;
    fn from_saved(h: &dyn mod_api::Host, tag: &mod_api::Compound) -> Option<Self>;
    fn held_in_quarantine(&self) -> bool;
}

impl Provenance for ItemStack {
    #[cfg(feature = "ledger")]
    fn saved_nbt(&self, h: &dyn mod_api::Host) -> Option<mod_api::Compound> {
        ItemStack::to_saved_nbt(self, h)
    }
    #[cfg(not(feature = "ledger"))]
    fn saved_nbt(&self, h: &dyn mod_api::Host) -> Option<mod_api::Compound> {
        self.to_nbt(h)
    }
    #[cfg(feature = "ledger")]
    fn from_saved(h: &dyn mod_api::Host, tag: &mod_api::Compound) -> Option<Self> {
        ItemStack::from_saved_nbt(h, tag)
    }
    #[cfg(not(feature = "ledger"))]
    fn from_saved(h: &dyn mod_api::Host, tag: &mod_api::Compound) -> Option<Self> {
        ItemStack::from_nbt(h, tag)
    }
    fn held_in_quarantine(&self) -> bool {
        crate::host::held_in_quarantine(self)
    }
}

/// A stack as the auction house keeps it: `ItemStack.CODEC`'s NBT (id,
/// count, components), as the game saves it in player files, in hex.
fn encode_stack(game: &Game<'_>, stack: &ItemStack) -> Option<String> {
    let tag = stack.saved_nbt(&*game.h)?;
    let bytes = crate::nbt_codec::write_network(&mod_api::Tag::Compound(tag))?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn decode_stack(game: &Game<'_>, data: &str) -> Option<ItemStack> {
    if !data.len().is_multiple_of(2) || data.len() > 2 * MAX_STACK_DATA {
        return None;
    }
    let bytes: Vec<u8> = (0..data.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(data.get(i..i + 2)?, 16).ok())
        .collect::<Option<_>>()?;
    let mod_api::Tag::Compound(tag) = crate::nbt_codec::read_network(&bytes)? else {
        return None;
    };
    ItemStack::from_saved(&*game.h, &tag)
}

// Preserve the physical stack in escrow. Use its product identity for
// auction search, review and receipts so named lodestones stay distinct.
fn listing_id(game: &Game<'_>, stack: &ItemStack) -> String {
    if loaders::marked(stack) {
        smp_market::LOADER.into()
    } else {
        game.item_id(stack)
    }
}

fn whole_of(game: &Game<'_>, stack: &ItemStack) -> Option<smp_auction::Whole> {
    Some(smp_auction::Whole {
        item: listing_id(game, stack),
        count: stack.count(),
        data: encode_stack(game, stack)?,
    })
}

/// Why `stack` can't be listed whole, if it can't: only what comes back
/// exactly as it went (every component read back the same) is taken.
fn unsellable(game: &Game<'_>, stack: &ItemStack) -> Option<String> {
    if stack.held_in_quarantine() {
        return Some("That stack is quarantined and can't be listed.".into());
    }
    if game.item_id(stack) == "minecraft:filled_map"
        && game.map_id(stack).is_some_and(|m| m >= CHART_MAPS)
    {
        return Some("Market charts are free at /market: they can't be sold.".into());
    }
    let Some(data) = encode_stack(game, stack) else {
        return Some("That stack can't be listed: its data can't be written.".into());
    };
    if data.len() > 2 * MAX_STACK_DATA {
        return Some("That stack holds too much (books, contents...) to be listed.".into());
    }
    if decode_stack(game, &data)
        .and_then(|stack| encode_stack(game, &stack))
        .as_deref()
        != Some(data.as_str())
    {
        return Some(
            "That stack can't be listed whole: some of its data wouldn't come back the same."
                .into(),
        );
    }
    None
}

/// The same stack but for the count.
fn same_kind(a: &ItemStack, b: &ItemStack) -> bool {
    a.same_item(b) && a.damage() == b.damage() && a.same_components(b)
}

/// Whether `stack` fits whole in `slots` (the 36 main slots), as
/// `Inventory.add` places it: onto equal stacks, then into empty slots.
fn fits_in(slots: &[Option<ItemStack>], stack: &ItemStack, max: u32) -> bool {
    let room: u32 = slots
        .iter()
        .take(36)
        .map(|s| match s {
            None => max,
            Some(s) if same_kind(s, stack) => max.saturating_sub(s.count()),
            Some(_) => 0,
        })
        .sum();
    room >= stack.count()
}

fn tracked_listing(game: &Game<'_>, stack: &ItemStack) -> bool {
    stack.saved_nbt(&*game.h).is_some_and(|tag| {
        matches!(
            mod_api::Tag::Compound(tag).get("horizon:provenance"),
            Some(mod_api::Tag::LongArray(_))
        )
    })
}

fn check_listing_removal(
    held: bool,
    available: u32,
    requested: u32,
    tracked: impl FnOnce() -> bool,
) -> Result<(), String> {
    if held {
        return Err("That stack is quarantined and can't be listed.".into());
    }
    if requested < available && tracked() {
        return Err("List the whole tracked stack to keep its identity.".into());
    }
    Ok(())
}

fn empty_delivery_slot<T>(slots: &[Option<T>]) -> Option<usize> {
    slots.iter().take(36).position(Option::is_none)
}

fn delivery_stack_limit(
    patch: Option<&mod_api::Tag>,
    prototype: impl FnOnce() -> Option<u32>,
) -> Option<u32> {
    use mod_api::Tag;
    if patch.is_some_and(|patch| patch.get("!minecraft:max_stack_size").is_some()) {
        return Some(1);
    }
    let size = match patch.and_then(|patch| patch.get("minecraft:max_stack_size")) {
        Some(Tag::Byte(n)) => i32::from(*n),
        Some(Tag::Short(n)) => i32::from(*n),
        Some(Tag::Int(n)) => *n,
        Some(Tag::Long(n)) => *n as i32,
        Some(Tag::Float(n)) => f32::from_bits(*n) as i32,
        Some(Tag::Double(n)) => f64::from_bits(*n) as i32,
        _ => return prototype(),
    };
    (1..=99).contains(&size).then_some(size as u32)
}

/// A tracked delivery must land intact with its identity in one empty slot.
fn tracked_delivery_slot(game: &Game<'_>, uuid: u128, stack: &ItemStack) -> Option<usize> {
    if game
        .h
        .players()
        .acting_player()
        .is_some_and(|actor| actor.uuid() != uuid)
    {
        return None;
    }
    tracked_slot_in(game, &game.native_player_stacks(uuid)?, stack)
}

fn tracked_slot_in(
    game: &Game<'_>,
    slots: &[Option<ItemStack>],
    stack: &ItemStack,
) -> Option<usize> {
    let patch = stack
        .components()
        .map(|patch| mod_api::Tag::Compound(patch.as_nbt().clone()));
    let maximum = delivery_stack_limit(patch.as_ref(), || game.h.max_stack_size(stack.item()))?;
    if stack.count() > maximum {
        return None;
    }
    empty_delivery_slot(slots)
}

/// `native_give_stack` for the auction house: what didn't fit, encoded
/// again (all of it when the data can't be read: it waits in the mail).
fn give_whole_to(
    game: &mut Game<'_>,
    uuid: u128,
    w: &smp_auction::Whole,
) -> Option<smp_auction::Whole> {
    let Some(stack) = decode_stack(game, &w.data) else {
        log::error!("[smp] auction house: a stack's data can't be read; it stays in the mail");
        return Some(w.clone());
    };
    if tracked_listing(game, &stack) {
        return match tracked_delivery_slot(game, uuid, &stack) {
            Some(slot) if game.set_slot(uuid, slot, Some(stack)).is_ok() => None,
            _ => Some(w.clone()),
        };
    }
    let rest = game.native_give_stack(uuid, stack)?;
    Some(whole_of(game, &rest).unwrap_or_else(|| w.clone()))
}

impl smp_auction::Hand for GameBag<'_, '_> {
    /// The selected listing slot, or the acting player's main hand for commands.
    fn held_whole(&self) -> Option<Result<smp_auction::Whole, String>> {
        let me = self.0.acting?;
        let slot = self.listing_slot(me)?;
        let stacks = self.0.native_player_stacks(me)?;
        let s = stacks.get(slot)?.as_ref()?;
        if let Some(why) = unsellable(self.0, s) {
            return Some(Err(why));
        }
        whole_of(self.0, s).map(Ok)
    }
    fn take_held(
        &mut self,
        held: &smp_auction::Whole,
        count: u32,
    ) -> Result<smp_auction::Whole, String> {
        let changed = || "Those items couldn't be taken.".to_owned();
        let me = self.0.acting.ok_or_else(changed)?;
        let slot = self.listing_slot(me).ok_or_else(changed)?;
        let stacks = self.0.native_player_stacks(me).ok_or_else(changed)?;
        let s = stacks
            .get(slot)
            .and_then(Option::as_ref)
            .ok_or_else(changed)?;
        check_listing_removal(s.held_in_quarantine(), s.count(), count, || {
            tracked_listing(self.0, s)
        })?;
        if count == 0
            || count > s.count()
            || encode_stack(self.0, s).as_deref() != Some(held.data.as_str())
        {
            return Err(changed());
        }
        let mut taken = s.clone();
        taken.set_count(count).map_err(|_| changed())?;
        let encoded = whole_of(self.0, &taken).ok_or_else(changed)?;
        let rest = (count < s.count()).then(|| {
            let mut r = s.clone();
            let _ = r.set_count(s.count() - count);
            r
        });
        self.0.set_slot(me, slot, rest).map_err(|_| changed())?;
        Ok(encoded)
    }
    fn fits(&mut self, w: &smp_auction::Whole) -> bool {
        let Some(stack) = decode_stack(self.0, &w.data) else {
            return false;
        };
        if tracked_listing(self.0, &stack) {
            return self
                .0
                .acting
                .is_some_and(|uuid| tracked_delivery_slot(self.0, uuid, &stack).is_some());
        }
        let max = self
            .0
            .max_stack_size(&self.0.item_id(&stack))
            .unwrap_or(64)
            .max(1);
        let slots = self
            .0
            .acting
            .and_then(|u| self.0.native_player_stacks(u))
            .unwrap_or_default();
        fits_in(&slots, &stack, max)
    }
    fn give_whole(&mut self, w: &smp_auction::Whole) -> Option<smp_auction::Whole> {
        let Some(me) = self.0.acting else {
            return Some(w.clone());
        };
        give_whole_to(self.0, me, w)
    }
}

const COMMANDS: [&str; 20] = [
    "chunkloader",
    "order",
    "orders",
    "balance",
    "bal",
    "pay",
    "baltop",
    "eco",
    "money",
    "worth",
    "sell",
    "buy",
    "shop",
    "market",
    "trade",
    "coinflip",
    "lottery",
    "ah",
    "casino",
    "guide",
];

/// The world border of the Overworld, as the game has it now; None without a level (the default border, 60
/// million blocks wide).
fn world_border(game: &Game<'_>) -> Option<smp_places::Bounds> {
    game.h.level(smp_places::OVERWORLD)?.world_border(&*game.h)
}

/// After a level's tick: in the Overworld, `/rtp` reads only chunks loaded in *this* region
/// (gated to <= 1 advance per 4 global ticks per player, outside `STATE`); in every dimension,
/// queued per-player region work (trades, escrow steps, borders, market/casino menus, sell returns)
/// runs for players held locally by this region.
pub(crate) fn level_ticked(game: &mut Game<'_>, level: mod_api::LevelRef, overworld: bool) {
    use std::sync::atomic::Ordering::{Acquire, Relaxed};
    loaders::inspect_region(game, level);
    let rtp_active = overworld && RTP.load(Relaxed);
    let region_work = REGION_WORK.load(Acquire);
    if !rtp_active && !region_work {
        return;
    }
    let Some(dir) = game.native_world_dir() else {
        return;
    };
    let smp_dir = dir.join(smp_store::DIR);
    if rtp_active {
        rtp_level_tick(game, &smp_dir);
    }
    if region_work {
        process_region_work(game, &smp_dir, Some(level));
    }
}

/// Checks whether player `uuid` is eligible to advance their `/rtp` chunk read on `global_tick`
/// (strictly at most once per 4 global ticks across all regions).
fn rtp_cadence_due(last_read: Option<u64>, global_tick: u64) -> bool {
    last_read.is_none_or(|prev| global_tick >= prev.saturating_add(4))
}

/// Reads locally-loaded Overworld chunks for `/rtp` and newcomer settling without holding `STATE`
/// across `read_columns`, preventing non-owning regions from wasting calls or advancing N×/tick.
fn rtp_level_tick(game: &mut Game<'_>, smp_dir: &std::path::Path) {
    use std::sync::atomic::Ordering::Relaxed;
    let global_tick = TICKS.load(Relaxed);
    let (rtp_candidates, settle_candidates) = {
        let mut guard = state(smp_dir.to_path_buf(), &*game.h);
        let Some(smp) = guard.as_mut() else {
            return;
        };
        let Ok(places) = &smp.places else {
            return;
        };
        let claims = &smp.claims;
        let is_claimed_by_other = |uuid: u128, (cx, cz): (i32, i32)| {
            claims
                .as_ref()
                .ok()
                .and_then(|c| c.owner(smp_places::OVERWORLD, cx * 16, cz * 16))
                .is_some_and(|owner| owner != uuid)
        };
        let rtp: Vec<(u128, (i32, i32), bool)> = places
            .rtp_needed_chunks()
            .into_iter()
            .filter(|(uuid, _)| {
                rtp_cadence_due(
                    smp.region.rtp_last_read_tick.get(uuid).copied(),
                    global_tick,
                )
            })
            .map(|(uuid, c)| (uuid, c, is_claimed_by_other(uuid, c)))
            .collect();
        let settle: Vec<(u128, (i32, i32), bool)> = places
            .settle_needed_chunks()
            .into_iter()
            .map(|(uuid, c)| (uuid, c, is_claimed_by_other(uuid, c)))
            .collect();
        (rtp, settle)
    };
    if rtp_candidates.is_empty() && settle_candidates.is_empty() {
        return;
    }
    let mut rtp_grounds: HashMap<(u128, (i32, i32)), smp_places::Ground> = HashMap::new();
    let mut rtp_read_uuids = Vec::new();
    for (uuid, chunk, claimed_by_other) in rtp_candidates {
        if !game.is_chunk_loaded(smp_places::OVERWORLD, chunk) {
            continue;
        }
        let started = std::time::Instant::now();
        let ground = read_chunk_unlocked(game, chunk, claimed_by_other);
        let us = started.elapsed().as_micros() as u64;
        if let Some(ground) = ground {
            let mut cost = RTP_COST.lock().unwrap_or_else(|e| e.into_inner());
            match cost.iter_mut().find(|c| c.0 == uuid) {
                Some(c) => *c = (uuid, c.1 + 1, c.2 + us, c.3.max(us)),
                None => cost.push((uuid, 1, us, us)),
            }
            rtp_grounds.insert((uuid, chunk), ground);
            rtp_read_uuids.push(uuid);
        }
    }
    let mut settle_grounds: HashMap<(u128, (i32, i32)), smp_places::Ground> = HashMap::new();
    for (uuid, chunk, claimed_by_other) in settle_candidates {
        if !game.is_chunk_loaded(smp_places::OVERWORLD, chunk) {
            continue;
        }
        if let Some(ground) = read_chunk_unlocked(game, chunk, claimed_by_other) {
            settle_grounds.insert((uuid, chunk), ground);
        }
    }
    if rtp_grounds.is_empty() && settle_grounds.is_empty() {
        return;
    }
    let mut guard = state(smp_dir.to_path_buf(), &*game.h);
    let Some(smp) = guard.as_mut() else {
        return;
    };
    if let Ok(places) = &mut smp.places {
        if !rtp_grounds.is_empty() {
            places.rtp_look(&mut |uuid, c| rtp_grounds.remove(&(uuid, c)));
            for uuid in rtp_read_uuids {
                smp.region.rtp_last_read_tick.insert(uuid, global_tick);
            }
        }
        if !settle_grounds.is_empty() {
            places.settle_look_loaded(&mut |uuid, c| settle_grounds.remove(&(uuid, c)));
        }
        RTP.store(places.rtp_searching(), Relaxed);
    }
}

/// Block Log's `/co record trade` line for what `giver` handed over in a settled trade (items as
/// `{"item", "count"}` objects, and coins); None for a side that gave nothing.
fn trade_log_line(
    giver: u128,
    name: &str,
    receiver: &str,
    items: &serde_json::Value,
    money: i64,
) -> Option<String> {
    let mut parts: Vec<String> = items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let id = i.get("item")?.as_str()?;
            let count = i.get("count")?.as_i64()?;
            Some(format!(
                "{count} {}",
                id.strip_prefix("minecraft:").unwrap_or(id)
            ))
        })
        .collect();
    if money > 0 {
        parts.push(format!("{money} coins"));
    }
    (!parts.is_empty()).then(|| {
        format!(
            "co record trade {giver:032x} {name} {receiver} {}",
            parts.join(", ")
        )
    })
}

/// Queues the line for `trade_log_line`, to run when no lock is held.
fn log_trade(giver: u128, name: &str, receiver: &str, items: &serde_json::Value, money: i64) {
    if let Some(line) = trade_log_line(giver, name, receiver, items, money) {
        TRADE_LOG
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(line);
    }
}

/// Runs all queued per-player region work for players local to `(game, level)` without holding
/// `STATE` across host inventory/menu/block operations.
fn process_region_work(
    game: &mut Game<'_>,
    smp_dir: &std::path::Path,
    level: Option<mod_api::LevelRef>,
) {
    let now = crate::now_ms();
    // 0. Settled trades, for the Block Log mod when it is installed (an unknown command does nothing).
    let logged = std::mem::take(&mut *TRADE_LOG.lock().unwrap_or_else(|e| e.into_inner()));
    for line in logged {
        game.native_run_command(&line);
    }
    loaders::labels(game, level, now);
    // 1. Queued native menu closes (outside lock).
    let closes = {
        let mut guard = state(smp_dir.to_path_buf(), &*game.h);
        let Some(smp) = guard.as_mut() else {
            return;
        };
        if !smp.region.afk_kicks.is_empty() {
            afk::disconnect_local(game, smp, level, now);
        }
        let local: Vec<u128> = smp
            .region
            .menu_closes
            .iter()
            .copied()
            .filter(|&u| game.is_local_in_level(u, level))
            .collect();
        for u in &local {
            smp.region.menu_closes.remove(u);
        }
        local
    };
    for u in closes {
        game.native_close_menu(u);
    }

    // 2. Refresh open trade offers for players local to this region (read inventory outside lock).
    let trade_sides = {
        let mut guard = state(smp_dir.to_path_buf(), &*game.h);
        let Some(smp) = guard.as_mut() else {
            return;
        };
        trading::drain(game, smp, level);
        smp.trades
            .open
            .iter()
            .flat_map(|t| t.sides.iter().map(|s| (s.uuid, s.name.clone())))
            .collect::<Vec<_>>()
    };
    let mut trade_snapshots = Vec::new();
    for (uuid, name) in trade_sides {
        if game.is_local_in_level(uuid, level)
            && let Some(stacks) = game.native_player_stacks(uuid)
        {
            trade_snapshots.push((uuid, name, stacks));
        }
    }
    if !trade_snapshots.is_empty() {
        let mut out = Vec::new();
        {
            let mut guard = state(smp_dir.to_path_buf(), &*game.h);
            if let Some(smp) = guard.as_mut() {
                for (uuid, name, stacks) in trade_snapshots {
                    if smp.trades.refresh(uuid, &stacks) {
                        let other = smp
                            .trades
                            .trade_of(uuid)
                            .and_then(|t| t.sides.iter().find(|s| s.uuid != uuid).map(|s| s.uuid));
                        smp.region.trade_shows.insert(uuid);
                        if let Some(o) = other {
                            smp.region.trade_shows.insert(o);
                            out.push(Out::Tell(o, format!("{name}'s offer changed.")));
                        }
                        out.push(Out::Tell(
                            uuid,
                            "A stack you offered changed: it left your offer.".into(),
                        ));
                    }
                }
            }
        }
        show(game, out);
    }

    // 3. Advance cross-region trade escrows (TakeA -> TakeB -> atomic coin commit -> Deliver/Refund)
    // strictly outside the `STATE` lock using per-side `in_flight_*` guards.
    process_trade_escrows(game, smp_dir, level);

    // 4. Open or update queued trade menus for local players (outside lock).
    let trade_menu_ops = {
        let mut guard = state(smp_dir.to_path_buf(), &*game.h);
        let Some(smp) = guard.as_mut() else {
            return;
        };
        let local: Vec<u128> = smp
            .region
            .trade_shows
            .iter()
            .copied()
            .filter(|&u| game.is_local_in_level(u, level))
            .collect();
        let mut ops = Vec::new();
        for uuid in local {
            smp.region.trade_shows.remove(&uuid);
            if let Some(t) = smp.trades.trade_of(uuid) {
                let me = t.side_of(uuid).expect("found");
                let existing_window = t.sides[me].window;
                let title = trade_title(&t.sides[1 - me].name, smp.economy.as_ref().ok(), uuid);
                let items = menu_items(game, smp, uuid);
                ops.push((uuid, existing_window, title, items));
            }
        }
        ops
    };
    for (uuid, existing_window, title, items) in trade_menu_ops {
        if existing_window.is_some() {
            game.native_set_menu_items(uuid, items);
        } else if let Some(window) = game.native_open_menu(uuid, smp_trade::ROWS, title, items) {
            let mut guard = state(smp_dir.to_path_buf(), &*game.h);
            if let Some(smp) = guard.as_mut()
                && let Some(t) = smp
                    .trades
                    .open
                    .iter_mut()
                    .find(|t| t.side_of(uuid).is_some())
            {
                let me = t.side_of(uuid).expect("found");
                t.sides[me].window = Some(window);
            }
        }
    }

    // 5. Refresh queued open `/market` menus for local players.
    let market_ops = {
        let mut guard = state(smp_dir.to_path_buf(), &*game.h);
        let Some(smp) = guard.as_mut() else {
            return;
        };
        let local: Vec<u128> = smp
            .region
            .market_refreshes
            .iter()
            .copied()
            .filter(|&u| game.is_local_in_level(u, level))
            .collect();
        let mut ops = Vec::new();
        if !local.is_empty() {
            smp.best_offers = smp
                .economy
                .as_ref()
                .ok()
                .map(|e| e.orders.best_offers(e.now));
        }
        for uuid in local {
            smp.region.market_refreshes.remove(&uuid);
            if smp
                .market_menus
                .views
                .get(&uuid)
                .is_some_and(|v| v.0.is_some())
            {
                refresh_market_items(game, smp, uuid, now);
            }
        }
        smp.best_offers = None;
        let local_sells: Vec<u128> = smp
            .region
            .sell_refreshes
            .iter()
            .copied()
            .filter(|&u| game.is_local_in_level(u, level))
            .collect();
        for uuid in local_sells {
            smp.region.sell_refreshes.remove(&uuid);
            // The time a change of offers is shown at.
            if let Ok(e) = &mut smp.economy {
                e.now = crate::now_ms();
            }
            if let Some(items) = sell::render_open(game, smp, uuid) {
                ops.push((uuid, items));
            }
        }
        ops
    };
    for (uuid, items) in market_ops {
        game.native_set_menu_items(uuid, items);
    }

    // 6. Refresh carried market chart maps for local players once per market minute.
    let chart_pending: Option<(u64, i64, Vec<u128>)> = {
        let mut guard = state(smp_dir.to_path_buf(), &*game.h);
        let Some(smp) = guard.as_mut() else {
            return;
        };
        if smp.region.chart_refreshes.is_empty() {
            None
        } else {
            Some((
                smp.region.market_chart_epoch,
                smp.region.market_chart_now,
                smp.region.chart_refreshes.iter().copied().collect(),
            ))
        }
    };
    if let Some((chart_epoch, chart_now, candidates)) = chart_pending {
        let local_players: Vec<u128> = candidates
            .into_iter()
            .filter(|&u| game.is_local_in_level(u, level))
            .collect();
        let mut need_maps = Vec::new();
        if !local_players.is_empty() {
            let mut guard = state(smp_dir.to_path_buf(), &*game.h);
            if let Some(smp) = guard.as_mut() {
                for u in local_players {
                    smp.region.chart_refreshes.remove(&u);
                    if smp.region.player_chart_epoch.get(&u) != Some(&chart_epoch) {
                        smp.region.player_chart_epoch.insert(u, chart_epoch);
                        need_maps.push(u);
                    }
                }
            }
        }
        let mut player_maps: Vec<(u128, Vec<i32>)> = Vec::new();
        for u in need_maps {
            if let Some(stacks) = game.native_player_stacks(u) {
                let maps: Vec<i32> = stacks
                    .iter()
                    .flatten()
                    .filter(|s| game.item_id(s) == "minecraft:filled_map")
                    .filter_map(|s| game.map_id(s))
                    .filter(|m| *m >= CHART_MAPS)
                    .collect();
                if !maps.is_empty() {
                    player_maps.push((u, maps));
                }
            }
        }
        if !player_maps.is_empty() {
            let rendered: Vec<(u128, i32, Vec<u8>)> = {
                let mut guard = state(smp_dir.to_path_buf(), &*game.h);
                let Some(smp) = guard.as_mut() else {
                    return;
                };
                let mut cache = HashMap::new();
                let mut out = Vec::new();
                for (u, maps) in player_maps {
                    for m in maps {
                        let Some((id, chart)) = chart_of(smp, m) else {
                            continue;
                        };
                        let pic = cache
                            .entry((u, m))
                            .or_insert_with(|| chart_picture(smp, u, &id, chart, chart_now));
                        out.push((u, m, pic.clone()));
                    }
                }
                out
            };
            for (u, m, pic) in rendered {
                game.native_send_map(u, m, &pic);
            }
        }
    }

    // 7. Update queued `/casino` menus for local players.
    let casino_ops = {
        let mut guard = state(smp_dir.to_path_buf(), &*game.h);
        let Some(smp) = guard.as_mut() else {
            return;
        };
        let local: Vec<u128> = smp
            .region
            .casino_menus
            .keys()
            .copied()
            .filter(|&u| game.is_local_in_level(u, level))
            .collect();
        let mut ops = Vec::new();
        for u in local {
            if let Some(reopen) = smp.region.casino_menus.remove(&u) {
                ops.push((u, reopen));
            }
        }
        ops
    };
    if !casino_ops.is_empty() {
        let mut guard = state(smp_dir.to_path_buf(), &*game.h);
        if let Some(smp) = guard.as_mut()
            && let Ok(e) = &smp.economy
        {
            for (u, reopen) in casino_ops {
                if reopen {
                    smp_casino_glue::open_menu(game, &mut smp.casino, e, u, now);
                } else {
                    smp_casino_glue::show_menu(game, &mut smp.casino, e, u, now);
                }
            }
        }
    }

    // 8. Deliver queued `/sell` item returns locally (give -> drop -> mail fallback).
    let sell_ops = {
        let mut guard = state(smp_dir.to_path_buf(), &*game.h);
        let Some(smp) = guard.as_mut() else {
            return;
        };
        let local: Vec<u128> = smp
            .region
            .sell_returns
            .keys()
            .copied()
            .filter(|&u| game.is_local_in_level(u, level))
            .collect();
        let mut ops = Vec::new();
        for u in local {
            if let Some(wholes) = smp.region.sell_returns.remove(&u) {
                ops.push((u, wholes, smp.market.config.orders.enabled));
            }
        }
        ops
    };
    for (uuid, wholes, orders) in sell_ops {
        let (to_mail, out) = sell::deliver_queued(game, uuid, wholes, orders);
        if !to_mail.is_empty() {
            let mut guard = state(smp_dir.to_path_buf(), &*game.h);
            if let Some(smp) = guard.as_mut() {
                sell::mail_wholes(smp, uuid, to_mail);
            }
        }
        tell(game, uuid, out);
    }

    // 9. Render and clear `/claim show` borders locally in each player's owning region (outside lock).
    let (border_clears, border_updates) = {
        let mut guard = state(smp_dir.to_path_buf(), &*game.h);
        let Some(smp) = guard.as_mut() else {
            return;
        };
        let clears: Vec<u128> = smp
            .region
            .border_clears
            .iter()
            .copied()
            .filter(|&u| game.is_local_in_level(u, level))
            .collect();
        for u in &clears {
            smp.region.border_clears.remove(u);
        }
        let updates_uuids: Vec<u128> = smp
            .region
            .borders
            .keys()
            .copied()
            .filter(|&u| game.is_local_in_level(u, level))
            .collect();
        let mut updates = Vec::new();
        for u in updates_uuids {
            if let Some(entry) = smp.region.borders.remove(&u) {
                updates.push((u, entry));
            }
        }
        smp.sync_region_work();
        (clears, updates)
    };
    for u in border_clears {
        border_glue::clear(game.h, u);
    }
    for (u, (walls, at)) in border_updates {
        border_glue::update(game.h, u, &walls, at);
    }
}

/// Runs all locally-eligible steps of active cross-region `TradeEscrow`s outside `STATE`.
fn process_trade_escrows(
    game: &mut Game<'_>,
    smp_dir: &std::path::Path,
    level: Option<mod_api::LevelRef>,
) {
    loop {
        let claimed = {
            let mut guard = state(smp_dir.to_path_buf(), &*game.h);
            let Some(smp) = guard.as_mut() else {
                return;
            };
            let mut found = None;
            for escrow in &mut smp.region.trade_escrows {
                if let Some(step) = escrow.claim_step(|u| game.is_local_in_level(u, level)) {
                    found = Some((escrow.id, step, escrow.a.clone(), escrow.b.clone()));
                    break;
                }
            }
            found
        };
        let Some((id, step, a, b)) = claimed else {
            return;
        };
        match step {
            EscrowStep::TakeA => {
                let b_stacks: Vec<ItemStack> = b.offer.iter().map(|(_, s)| s.clone()).collect();
                let res = game.native_take_trade_offer(a.uuid, &a.offer, &b_stacks, &a.name);
                let out = {
                    let mut guard = state(smp_dir.to_path_buf(), &*game.h);
                    let Some(smp) = guard.as_mut() else {
                        return;
                    };
                    let mut out = Vec::new();
                    if let Some(idx) = smp.region.trade_escrows.iter().position(|e| e.id == id)
                        && let Err(why) = smp.region.trade_escrows[idx].finish_take_a(res)
                    {
                        let e = smp.region.trade_escrows.remove(idx);
                        out.push(Out::Tell(
                            e.a.uuid,
                            format!("The trade didn't go through: {why}."),
                        ));
                        out.push(Out::Tell(
                            e.b.uuid,
                            format!("The trade didn't go through: {why}."),
                        ));
                    }
                    smp.sync_region_work();
                    out
                };
                show(game, out);
            }
            EscrowStep::TakeB => {
                let a_stacks: Vec<ItemStack> = a.offer.iter().map(|(_, s)| s.clone()).collect();
                let res = game.native_take_trade_offer(b.uuid, &b.offer, &a_stacks, &b.name);
                let stacks_json = |side: &EscrowSide<ItemStack>| -> serde_json::Value {
                    side.offer
                        .iter()
                        .map(|(_, s)| serde_json::json!({ "item": game.item_id(s), "count": s.count(), "plain": plain(s) }))
                        .collect()
                };
                let (a_items, b_items) = (stacks_json(&a), stacks_json(&b));
                let out = {
                    let mut guard = state(smp_dir.to_path_buf(), &*game.h);
                    let Some(smp) = guard.as_mut() else {
                        return;
                    };
                    let mut out = Vec::new();
                    if let Some(idx) = smp.region.trade_escrows.iter().position(|e| e.id == id) {
                        let economy = &mut smp.economy;
                        let escrow = &mut smp.region.trade_escrows[idx];
                        let committed = escrow.finish_take_b(res, || {
                            let Ok(e) = economy else {
                                return Err("the economy is off".into());
                            };
                            if e.balance(a.uuid) < a.money || e.balance(b.uuid) < b.money {
                                return Err("one of you no longer has the money offered".into());
                            }
                            e.record(serde_json::json!({
                                "kind": "trade",
                                "a": smp_store::uuid_string(a.uuid), "a_items": a_items, "a_money": a.money,
                                "b": smp_store::uuid_string(b.uuid), "b_items": b_items, "b_money": b.money,
                            }))?;
                            let net = a.money - b.money;
                            let paid = match net.signum() {
                                1 => e.transfer("trade_money", a.uuid, b.uuid, net),
                                -1 => e.transfer("trade_money", b.uuid, a.uuid, -net),
                                _ => Ok(()),
                            };
                            if let Err(err) = paid {
                                let _ = e.record(serde_json::json!({ "kind": "trade_failed", "why": &err }));
                                return Err(err);
                            }
                            Ok(())
                        });
                        if committed.is_ok() {
                            log_trade(a.uuid, &a.name, &b.name, &a_items, a.money);
                            log_trade(b.uuid, &b.name, &a.name, &b_items, b.money);
                            out.push(Out::Tell(
                                a.uuid,
                                format!(
                                    "Trade with {} done: you gave {} stack(s), got {}.",
                                    b.name,
                                    a.offer.len(),
                                    b.offer.len()
                                ),
                            ));
                            out.push(Out::Tell(
                                b.uuid,
                                format!(
                                    "Trade with {} done: you gave {} stack(s), got {}.",
                                    a.name,
                                    b.offer.len(),
                                    a.offer.len()
                                ),
                            ));
                        } else if let Err(why) = &committed
                            && let Ok(e) = economy
                        {
                            let _ =
                                e.record(serde_json::json!({ "kind": "trade_failed", "why": why }));
                        }
                    }
                    smp.sync_region_work();
                    out
                };
                show(game, out);
            }
            EscrowStep::DeliverToA | EscrowStep::DeliverToB => {
                let to_a = step == EscrowStep::DeliverToA;
                let (recipient, wholes) = if to_a {
                    (a.uuid, b.offer_wholes)
                } else {
                    (b.uuid, a.offer_wholes)
                };
                let mut leftovers = Vec::new();
                for w in &wholes {
                    if let Some(rest) = give_whole_to(game, recipient, w) {
                        leftovers.push(rest);
                    }
                }
                let out = {
                    let mut guard = state(smp_dir.to_path_buf(), &*game.h);
                    let Some(smp) = guard.as_mut() else {
                        return;
                    };
                    let mut out = Vec::new();
                    if !leftovers.is_empty() {
                        mail_escrow_out(
                            smp,
                            MailOut {
                                uuid: recipient,
                                wholes: leftovers,
                                why: "trade delivery",
                            },
                        );
                        out.push(Out::Tell(
                            recipient,
                            "Some traded items didn't fit in your inventory: claim them with /ah claim."
                                .into(),
                        ));
                    }
                    if let Some(idx) = smp.region.trade_escrows.iter().position(|e| e.id == id)
                        && smp.region.trade_escrows[idx].finish_deliver(to_a)
                    {
                        smp.region.trade_escrows.remove(idx);
                    }
                    smp.sync_region_work();
                    out
                };
                show(game, out);
            }
            EscrowStep::RefundA | EscrowStep::RefundB => {
                let to_a = step == EscrowStep::RefundA;
                let (recipient, wholes) = if to_a {
                    (a.uuid, a.offer_wholes)
                } else {
                    (b.uuid, b.offer_wholes)
                };
                let mut leftovers = Vec::new();
                for w in &wholes {
                    if let Some(rest) = give_whole_to(game, recipient, w) {
                        leftovers.push(rest);
                    }
                }
                let out = {
                    let mut guard = state(smp_dir.to_path_buf(), &*game.h);
                    let Some(smp) = guard.as_mut() else {
                        return;
                    };
                    let mut out = Vec::new();
                    if !leftovers.is_empty() {
                        mail_escrow_out(
                            smp,
                            MailOut {
                                uuid: recipient,
                                wholes: leftovers,
                                why: "trade refund",
                            },
                        );
                        out.push(Out::Tell(
                            recipient,
                            "Your refunded trade items wait in your mail (/ah claim).".into(),
                        ));
                    }
                    if let Some(idx) = smp.region.trade_escrows.iter().position(|e| e.id == id)
                        && let Some(why) = smp.region.trade_escrows[idx].finish_refund(to_a)
                    {
                        let e = smp.region.trade_escrows.remove(idx);
                        out.push(Out::Tell(
                            e.a.uuid,
                            format!("The trade didn't go through: {why}."),
                        ));
                        out.push(Out::Tell(
                            e.b.uuid,
                            format!("The trade didn't go through: {why}."),
                        ));
                    }
                    smp.sync_region_work();
                    out
                };
                show(game, out);
            }
        }
    }
}

/// What the generator makes at `columns` of the Overworld, None when the game cannot say.
fn terrain_of(game: &Game<'_>, columns: &[(i32, i32)]) -> Option<Vec<Option<smp_places::Terrain>>> {
    let seen = game
        .h
        .terrain_surface(smp_places::OVERWORLD, columns)
        .ok()?;
    Some(
        seen.into_iter()
            .map(|c| {
                c.map(|c| smp_places::Terrain {
                    height: c.height,
                    block: c.block,
                    water: c.water,
                    biome: c.biome,
                })
            })
            .collect(),
    )
}

/// A player who joined is about to be placed (`player_spawn_location`): a newcomer starts at a random spot, so
/// the game puts them there and they never appear at the world spawn. Nothing changes when the terrain cannot be
/// asked: the teleport after the join does it (`spawn_news`).
pub(crate) fn place_join(
    game: &mut Game<'_>,
    uuid: u128,
    level: &mut mod_api::LevelDimension,
    position: &mut [f64; 3],
) {
    let Some(dir) = game.native_world_dir() else {
        return;
    };
    let mut guard = state(dir.join(smp_store::DIR), &*game.h);
    let Some(smp) = guard.as_mut() else {
        return;
    };
    let (Ok(places), claims) = (&mut smp.places, &smp.claims) else {
        return;
    };
    places.border = world_border(game);
    let game = &*game;
    let now = crate::now_ms();
    // The terrain ask runs on the login path, holding the state: capped in `join_spot`, and timed here into
    // the same cost an `/rtp`'s reads are charged.
    let (mut asked, mut spent, mut longest) = (0u32, 0u64, 0u64);
    let spot = places.join_spot(
        uuid,
        now,
        &mut |columns| {
            let started = std::time::Instant::now();
            let seen = terrain_of(game, columns);
            let us = started.elapsed().as_micros() as u64;
            asked += columns.len() as u32;
            spent += us;
            longest = longest.max(us);
            seen
        },
        &|x, z| {
            claims
                .as_ref()
                .ok()
                .and_then(|c| c.owner(smp_places::OVERWORLD, x, z))
                .is_some_and(|owner| owner != uuid)
        },
    );
    if asked > 0 {
        let mut cost = RTP_COST.lock().unwrap_or_else(|e| e.into_inner());
        match cost.iter_mut().find(|c| c.0 == uuid) {
            Some(c) => {
                c.1 += asked;
                c.2 += spent;
                c.3 = c.3.max(longest);
            }
            None => cost.push((uuid, asked, spent, longest)),
        }
    }
    if let Some(spot) = spot {
        *level = mod_api::LevelDimension::Overworld;
        *position = [spot.x, spot.y, spot.z];
    }
    RTP.store(places.rtp_searching(), std::sync::atomic::Ordering::Relaxed);
    BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// A hit on an entity (`entity_invulnerability_check`): a player still waiting for their random start takes
/// no suffocation damage from the tree they were placed inside before their chunk was checked; `/kill` and
/// the void still do.
pub(crate) fn settling_hurt(event: &mut mod_api::EntityInvulnerabilityCheckEvent<'_>) {
    if event.source.damage_type == "minecraft:in_wall"
        && SETTLING_IDS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&event.entity)
    {
        event.invulnerable = true;
    }
}

/// Chunk `(cx, cz)` of the Overworld as `/rtp` reads it, None while it isn't
/// loaded; no columns when another player claimed it. Safe to call without holding `STATE`.
fn read_chunk_unlocked(
    game: &Game<'_>,
    (cx, cz): (i32, i32),
    claimed_by_other: bool,
) -> Option<smp_places::Ground> {
    let columns: Vec<(i32, i32)> = (0..256)
        .map(|i| (cx * 16 + i / 16, cz * 16 + i % 16))
        .collect();
    let read = game
        .h
        .read_columns(
            smp_places::OVERWORLD,
            &columns,
            mod_api::Heightmap::MotionBlockingNoLeaves,
            (1, 2),
        )
        .ok()?;
    if read.bases.iter().any(Option::is_none) {
        return None;
    }
    let palette = read
        .palette
        .iter()
        .map(|s| s.block().id(&*game.h))
        .collect();
    let mut ground = smp_places::Ground {
        palette,
        columns: Vec::new(),
    };
    if !claimed_by_other {
        for (i, (&(x, z), base)) in columns.iter().zip(&read.bases).enumerate() {
            let b = &read.blocks[i * 3..i * 3 + 3];
            ground
                .columns
                .push((x, z, base.unwrap_or_default(), [b[0], b[1], b[2]]));
        }
    }
    Some(ground)
}

/// Run only on a policy change. Never delete homes based on missing or temporarily suspended trust.
fn reconcile_homes(smp: &mut Smp) {
    let (Ok(claims), Ok(teams)) = (&mut smp.claims, &mut smp.teams) else {
        return;
    };
    if !smp.switches.on(Part::Claims) || !claims.config.enabled || !claims.take_homes_dirty() {
        return;
    }
    // The permission change reaches the disk first: a stop in between must
    // not bring back the trust without the home.
    for error in smp_store::flush_dir(&smp.dir) {
        log::error!("[smp] {error}");
    }
    if let Err(error) = claims.save_now().and_then(|()| teams.save_now()) {
        log::error!("[smp] homes kept until the change is saved: {error}");
        claims.mark_homes_dirty();
        return;
    }
    let suspended = (!smp.team_trust_on).then(|| teams.trust_pairs());
    let keep = |who, at: &Place| {
        claims.allows_home(who, at)
            || suspended.as_ref().is_some_and(|pairs| {
                claims
                    .owner(
                        &at.dimension,
                        at.landing().x.floor() as i32,
                        at.landing().z.floor() as i32,
                    )
                    .is_some_and(|owner| pairs.contains(&(owner, who)))
            })
    };
    let own = match &mut smp.places {
        Ok(places) => places.retain_homes(keep),
        Err(_) => Vec::new(),
    };
    let team = teams.retain_homes(keep);
    if let Ok(places) = &mut smp.places {
        let removed = own.into_iter().map(|h| (h, "Your home"));
        let removed = removed.chain(team.into_iter().map(|h| (h, "Your team home")));
        for ((who, name), what) in removed {
            places.notify(
                who,
                format!("{what} \"{name}\" was removed: that claim no longer lets you keep a home there."),
            );
        }
    }
}

fn home_refusal(smp: &Smp, players: &[NativeServerPlayer], who: u128, line: &str) -> Option<Out> {
    let mut words = line.split_whitespace();
    match (words.next(), words.next()) {
        (Some("sethome"), Some("help")) => return None,
        (Some("sethome"), _) | (Some("team"), Some("sethome")) => {}
        _ => return None,
    }
    // `/smp off claims` lifts the claim rules, also when claims can't be read.
    if !smp.switches.on(Part::Claims) {
        return None;
    }
    let Ok(claims) = &smp.claims else {
        return Some(Out::Error(
            "Claim permissions are unavailable. Try again later.".into(),
        ));
    };
    // Use the same roster snapshot as the home commands.
    let at = player_place(players.iter().find(|p| p.uuid == who)?);
    (!claims.allows_home(who, &at)).then(|| {
        Out::Error("Only the owner and trusted players can set homes in this claim.".into())
    })
}

fn player_place(p: &NativeServerPlayer) -> Place {
    Place {
        dimension: p.dimension.clone(),
        x: p.position[0],
        y: p.position[1],
        z: p.position[2],
    }
}

/// The players on, as the places see them.
fn bodies(players: &[NativeServerPlayer]) -> Vec<Body> {
    players
        .iter()
        .map(|p| Body {
            uuid: p.uuid,
            name: p.name.clone(),
            at: player_place(p),
            health: p.health,
        })
        .collect()
}

/// A random number below `n` (n > 0), never the world's random: a fresh
/// SipHash key (seeded from the system's randomness) over the time.
fn below(n: u64) -> u64 {
    use std::hash::BuildHasher;
    let time = std::time::SystemTime::now();
    std::collections::hash_map::RandomState::new().hash_one(time) % n.max(1)
}

/// A fair coin, never the world's random: a fresh SipHash key (seeded from
/// the system's randomness) over the time.
fn heads() -> bool {
    use std::hash::BuildHasher;
    let time = std::time::SystemTime::now();
    std::collections::hash_map::RandomState::new().hash_one(time) & 1 == 1
}

/// The command words that do nothing in this world: a part an operator switched off (`/smp off`),
/// or one `config.json` leaves off (gambling is off until the owner turns it on).
pub(crate) fn disabled_words(host: &mut dyn mod_api::ServerHost) -> Vec<&'static str> {
    const WORDS: [&str; 51] = [
        "chunkloader",
        "pc",
        "playtime",
        "rtp",
        "wild",
        "order",
        "orders",
        "balance",
        "bal",
        "pay",
        "baltop",
        "eco",
        "money",
        "worth",
        "sell",
        "buy",
        "shop",
        "market",
        "ah",
        "trade",
        "coinflip",
        "lottery",
        "casino",
        "claim",
        "unclaim",
        "claims",
        "trust",
        "untrust",
        "sidebar",
        "nick",
        "realname",
        "spawn",
        "setspawn",
        "home",
        "sethome",
        "delhome",
        "homes",
        "warp",
        "warps",
        "setwarp",
        "delwarp",
        "tpa",
        "tpahere",
        "tpaccept",
        "tpdeny",
        "rules",
        "back",
        "team",
        "tc",
        "th",
        "teamspy",
    ];
    let game = Game::new(host);
    let Some(dir) = game.native_world_dir() else {
        return Vec::new();
    };
    let guard = state(dir.join(smp_store::DIR), &*game.h);
    let Some(smp) = guard.as_ref() else {
        return Vec::new();
    };
    let gambling = smp.casino.gambling;
    let market = smp.market.config.enabled;
    let auction = smp.auction.as_ref().is_some_and(|a| a.config.enabled);
    let claims = smp.claims.as_ref().is_ok_and(|c| c.config.enabled);
    WORDS
        .into_iter()
        .filter(|&word| {
            let part_off = Part::of_command(word).is_some_and(|p| !smp.switches.on(p));
            part_off
                || match word {
                    "chunkloader" => !loaders::enabled(smp),
                    "coinflip" | "lottery" => !gambling,
                    "casino" => !gambling || !smp.casino.config.enabled,
                    "worth" | "sell" | "buy" | "shop" | "market" => !market,
                    "order" | "orders" => !market || !smp.market.config.orders.enabled,
                    "ah" => !auction,
                    "claim" | "unclaim" | "claims" | "trust" | "untrust" => !claims,
                    "team" | "tc" | "th" | "teamspy" => {
                        !smp.teams.as_ref().is_ok_and(|t| t.config.enabled)
                    }
                    _ => false,
                }
        })
        .collect()
}

/// A player's command.
pub(crate) fn perform(
    game: &mut Game<'_>,
    player: &NativeServerPlayer,
    may: Grants,
    line: &str,
    ran: &mut bool,
) {
    let word = line.split(' ').next().unwrap_or_default();
    let ours = [
        &COMMANDS[..],
        &smp_places::COMMANDS,
        &smp_claims::COMMANDS,
        &smp_board::COMMANDS,
        &smp_nick::COMMANDS,
        &smp_proximity::COMMANDS,
        &smp_switch::COMMANDS,
        &smp_ledger::COMMANDS,
        &smp_admin::COMMANDS,
        &smp_teams::COMMANDS,
    ];
    if !ours.iter().any(|c| c.contains(&word)) {
        return;
    }
    BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
    let Some(dir) = game.native_world_dir() else {
        return;
    };
    let me = Player {
        uuid: player.uuid,
        name: player.name.clone(),
        may,
    };
    // Survival and adventure: a creative player could sell what they made.
    let trades = matches!(player.game_mode, 0 | 2);
    let players = game.native_server_players();
    let now = crate::now_ms();
    // A vanished player is out of reach (trades, teleports, bets) of those
    // who don't see them.
    let hidden: Vec<u128> = players
        .iter()
        .filter(|p| game.native_unseen(me.uuid, p.uuid))
        .map(|p| p.uuid)
        .collect();
    let mut guard = state(dir.join(smp_store::DIR), &*game.h);
    let smp = guard.as_mut().expect("opened");
    let menu_input =
        matches!(word, "market" | "ah") && line.split_whitespace().nth(1) == Some("input");
    if !menu_input && smp.navigation.prompts.contains_key(&me.uuid) {
        trading::restore_sign(game, smp, me.uuid);
        smp.navigation.clear(me.uuid);
        trading::feedback(
            game,
            me.uuid,
            "Trading input cancelled. Normal chat resumed.",
        );
    }
    let online = |name: &str| {
        players
            .iter()
            .filter(|p| !hidden.contains(&p.uuid))
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .map(|p| (p.uuid, p.name.clone(), matches!(p.game_mode, 0 | 2)))
    };
    // The switches: `/smp` itself, then a part turned off answers alone.
    if let Some((out, changed)) = smp.switches.command(&me, now, line) {
        let out = switched(game, smp, &me, &players, changed, now, out);
        drop(guard);
        *ran = true;
        show(game, out);
        return;
    }
    if !line.split_whitespace().eq(["order", "claim"])
        && let Some(part) = smp_switch::Part::of_command(word).filter(|&p| !smp.switches.on(p))
    {
        let refusal = smp_switch::refusal(part);
        drop(guard);
        *ran = true;
        show(game, vec![refusal]);
        return;
    }
    if menu_input {
        let out = trading::reply(game, smp, me.uuid, line);
        drop(guard);
        *ran = true;
        tell(game, me.uuid, out);
        return;
    }
    let mut acts = Vec::new();
    // Any SMP command is activity (no longer AFK), and past the limit waits.
    let mut sleeps = Vec::new();
    let mut before = Vec::new();
    if let Ok(p) = &mut smp.presence
        && smp.switches.on(Part::Presence)
    {
        match p.allow(&me, now) {
            Ok((o, a)) => (before, sleeps) = (o, a),
            Err(o) => {
                drop(guard);
                *ran = true;
                show(game, vec![o]);
                return;
            }
        }
    }
    // A nickname where a command names a player: the player's name.
    let names_a_player = matches!(
        word,
        "pay" | "tpa" | "tpahere" | "trade" | "playtime" | "tpaccept" | "tpdeny" | "eco" | "money"
    );
    let resolved = smp
        .nicks
        .as_ref()
        .ok()
        .filter(|_| names_a_player)
        .and_then(|n| {
            let accounts = smp
                .economy
                .as_ref()
                .map(|e| e.accounts())
                .unwrap_or_default();
            let is_name = |w: &str| {
                players.iter().any(|p| p.name.eq_ignore_ascii_case(w))
                    || accounts.iter().any(|a| a.1.eq_ignore_ascii_case(w))
            };
            let name_of = |u: u128| {
                players
                    .iter()
                    .find(|p| p.uuid == u)
                    .map(|p| p.name.clone())
                    .or_else(|| accounts.iter().find(|a| a.0 == u).map(|a| a.1.clone()))
            };
            n.resolve(line, &is_name, &name_of)
        });
    let line = resolved.as_deref().unwrap_or(line);
    let mut admin = Vec::new();
    let out = if let Some(reason) = home_refusal(smp, &players, me.uuid, line) {
        vec![reason]
    } else if word == "chunkloader" {
        loaders::command(game, smp, me.uuid)
    } else if smp_teams::handles(line) {
        teams::command(game, smp, &me, &players, &hidden, now, line)
    } else if smp_admin::COMMANDS.contains(&word) {
        let economy = smp.economy.as_ref().ok();
        let names = ServerNames::read(&dir, economy);
        let find = |n: &str| {
            let on = players.iter().find(|p| p.name.eq_ignore_ascii_case(n));
            on.map(|p| (p.uuid, p.name.clone()))
                .or_else(|| names.find(n))
        };
        let name_of = |u: u128| {
            let on = players.iter().find(|p| p.uuid == u).map(|p| p.name.clone());
            on.or_else(|| names.name_of(u))
                .unwrap_or_else(|| smp_store::uuid_string(u))
        };
        let off = |what: &str| format!("{what} can't be read (see the server log)");
        let look = smp_admin::Lookup {
            claims: smp.claims.as_ref().map_err(|_| off("claims.json")),
            places: smp.places.as_ref().map_err(|_| off("places.json")),
            teams: smp.teams.as_ref().map_err(|_| off("teams.json")),
            find: &find,
            name_of: &name_of,
        };
        admin = smp_admin::command(&me, &look, line).unwrap_or_default();
        Vec::new()
    } else if smp_ledger::COMMANDS.contains(&word) {
        let economy = smp.economy.as_ref().ok();
        let find = |n: &str| {
            let on = players.iter().find(|p| p.name.eq_ignore_ascii_case(n));
            on.map(|p| (p.uuid, p.name.clone()))
                .or_else(|| economy?.find(n).map(|(u, a)| (u, a.name.clone())))
        };
        let name_of = |u: u128| economy?.name_of(u).map(str::to_owned);
        let money = |n: i64| economy.map_or_else(|| n.to_string(), |e| e.money(n));
        smp_ledger::command(
            &me,
            &smp.dir.join("audit.log"),
            &find,
            &name_of,
            &money,
            now,
            line,
        )
        .unwrap_or_default()
    } else if smp_nick::COMMANDS.contains(&word) {
        let names = ServerNames::read(&dir, smp.economy.as_ref().ok());
        match &mut smp.nicks {
            Ok(n) => {
                let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(me.uuid));
                n.command(&me, &names, played, now, line)
                    .unwrap_or_default()
            }
            Err(_) => vec![Out::Error(
                "Nicknames are off: nicks.json can't be read (see the server log).".into(),
            )],
        }
    } else if smp_proximity::COMMANDS.contains(&word) {
        let all = bodies(&players);
        let shown = smp
            .nicks
            .as_ref()
            .ok()
            .and_then(|n| n.nick_of(me.uuid))
            .map_or_else(|| me.name.clone(), |n| format!("~{n}"));
        match all.iter().find(|b| b.uuid == me.uuid) {
            Some(body) => {
                let out = smp_proximity::command(body, &shown, &all, line);
                if matches!(out.first(), Some(Out::Tell(..))) {
                    // For moderation: the console keeps what was said nearby.
                    log::info!("[smp] /pc {} ({}): {}", me.name, body.at.dimension, line);
                }
                out
            }
            None => vec![Out::Error("You are not in the world.".into())],
        }
    } else if smp_board::COMMANDS.contains(&word) {
        match &mut smp.board {
            Ok(b) => {
                let (out, show) = b.command(&me, line).unwrap_or_default();
                // Shown again at the next second's update; taken away now.
                if show == Some(false) {
                    game.native_sidebar(me.uuid, None);
                }
                out
            }
            Err(_) => vec![Out::Error(
                "The sidebar is off: its file can't be read (see the server log).".into(),
            )],
        }
    } else if matches!(word, "claim" | "claims") && line.split_whitespace().skip(1).eq(["show"]) {
        match bodies(&players).into_iter().find(|b| b.uuid == me.uuid) {
            Some(_) => {
                let on = smp.shows.insert(me.uuid);
                if !on {
                    smp.shows.remove(&me.uuid);
                    // A refresh queued by `tick` would draw the walls again after this clear.
                    smp.region.borders.remove(&me.uuid);
                    border_glue::clear(game.h, me.uuid);
                }
                save_shows(&smp.dir, &smp.shows);
                vec![if on {
                    smp_style::ok(
                        "Chunk borders on: green for your claims and trusted land, red for others.",
                    )
                } else {
                    smp_style::warn("Chunk borders off.")
                }]
            }
            None => vec![Out::Error("You are not in the world.".into())],
        }
    } else if line.split_whitespace().eq(["claim", "settings"]) {
        open_claim_settings(game, smp, &me)
    } else if smp_claims::COMMANDS.contains(&word) {
        let at = bodies(&players)
            .into_iter()
            .find(|b| b.uuid == me.uuid)
            .map(|b| b.at);
        let played = smp.places.as_ref().map_or(0, |p| p.active_seconds(me.uuid));
        let economy = smp.economy.as_ref().ok();
        let find = |n: &str| {
            let on = players.iter().find(|p| p.name.eq_ignore_ascii_case(n));
            on.map(|p| (p.uuid, p.name.clone()))
                .or_else(|| economy?.find(n).map(|(u, a)| (u, a.name.clone())))
        };
        let name_of = |u: u128| {
            let on = players.iter().find(|p| p.uuid == u).map(|p| p.name.clone());
            on.or_else(|| economy?.name_of(u).map(str::to_owned))
                .unwrap_or_else(|| smp_store::uuid_string(u))
        };
        match (&mut smp.claims, at) {
            (Ok(c), Some(at)) => c
                .command(&me, &at, played, &find, &name_of, now, line)
                .unwrap_or_default(),
            (Ok(_), None) => vec![Out::Error("You are not in the world.".into())],
            (Err(_), _) => vec![Out::Error(
                "Claims are off: their file can't be read (see the server log).".into(),
            )],
        }
    } else if word == "guide" {
        open_guide(game, smp, &me)
    } else if matches!(word, "rtp" | "wild")
        && line.split_whitespace().nth(1).is_none()
        && smp
            .places
            .as_ref()
            .is_ok_and(|p| p.config.rtp_near_distance > 0)
    {
        open_rtp(game, smp, &me, &players)
    } else if smp_places::COMMANDS.contains(&word) {
        match &mut smp.places {
            Ok(p) => {
                if matches!(word, "rtp" | "wild") {
                    p.border = world_border(game);
                    RTP_COST
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .retain(|c| c.0 != me.uuid);
                    BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                let seen: Vec<NativeServerPlayer> = players
                    .iter()
                    .filter(|p| !hidden.contains(&p.uuid))
                    .cloned()
                    .collect();
                p.command(&me, &bodies(&seen), now, line)
                    .unwrap_or_default()
            }
            Err(_) => vec![Out::Error(
                "Homes and warps are off: their file can't be read (see the server log).".into(),
            )],
        }
    } else if matches!(word, "market" | "shop") && line.split_whitespace().nth(1) == Some("help") {
        orders::help("market", smp.market.config.orders.enabled)
    } else if word == "sell" && line.split_whitespace().nth(1) == Some("help") {
        smp_style::help(
            "Sell Box",
            &[
                (
                    "/sell",
                    "Open the sell box and drop in plain items to sell.",
                ),
                ("/worth [item]", "Check an item's current sell price."),
            ],
            Some("Items are priced and paid when you click Confirm or close the box."),
        )
    } else if matches!(word, "order" | "orders")
        || (matches!(word, "market" | "shop")
            && matches!(line.split_whitespace().nth(1), Some("mine" | "mail")))
    {
        orders::command(game, smp, &me, trades, line).unwrap_or_else(|err| vec![Out::Error(err)])
    } else if word == "sell" {
        sell::open(game, smp, &me, trades, line)
    } else if word == "shop" || word == "market" {
        // One menu for both: the shop's prices are the market's.
        open_market(game, smp, &me, line, now)
    } else if word == "ah" {
        ah_command(game, smp, &me, trades, now, line)
    } else if word == "casino" {
        match &mut smp.economy {
            Ok(e) => {
                e.seen(me.uuid, &me.name);
                smp_casino_glue::command(game, &mut smp.casino, e, &me, now, line)
            }
            Err(_) => vec![Out::Error(
                "The economy is off: its file can't be read (see the server log).".into(),
            )],
        }
    } else {
        match &mut smp.economy {
            Ok(e) => {
                e.seen(me.uuid, &me.name);
                let on: Vec<(u128, String)> =
                    players.iter().map(|p| (p.uuid, p.name.clone())).collect();
                let mut bag = GameBag::new(game);
                let report = smp.report.as_ref();
                report
                    .and_then(|r| r.command(e, line))
                    .or_else(|| e.command(&me, &on, line))
                    .or_else(|| smp.market.command(e, &me, trades, &mut bag, line))
                    .or_else(|| {
                        if line.split_whitespace().next() == Some("trade")
                            && smp.region.in_trade_escrow(me.uuid)
                        {
                            return Some(vec![Out::Error(
                                "Your trade is still completing; please wait a moment.".into(),
                            )]);
                        }
                        let (out, a) = smp.trades.command(e, &me, trades, &online, now, line)?;
                        acts = a;
                        Some(out)
                    })
                    .or_else(|| {
                        let named = |n: &str| online(n).map(|(u, name, _)| (u, name));
                        smp.games.command(e, &me, &named, now, &mut heads, line)
                    })
                    .or_else(|| smp.lottery.command(&smp.games.config, e, &me, now, line))
                    .unwrap_or_default()
            }
            Err(_) => vec![Out::Error(
                "The economy is off: its file can't be read (see the server log).".into(),
            )],
        }
    };
    if matches!(word, "claim" | "untrust") {
        reconcile_homes(smp);
    }
    act(game, smp, acts);
    drop(guard);
    *ran = true;
    // Inside the player's command: the sleep count changes at the next
    // second's tick (`native_sleep_ignored` works outside a player's hook).
    if !sleeps.is_empty() {
        PENDING_SLEEP
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(sleeps);
    }
    before.extend(out);
    show(game, before);
    show_admin(game, admin);
}

/// An empty bag for non-player sources (console/RCON running `/worth <item>`).
struct EmptyBag;

impl Bag for EmptyBag {
    fn held(&self) -> Option<(String, u32, bool)> {
        None
    }
    fn carried(&self) -> Vec<(String, u32)> {
        Vec::new()
    }
    fn count(&mut self, _item: &str) -> u32 {
        0
    }
    fn take(&mut self, _item: &str, _count: u32) -> u32 {
        0
    }
    fn room(&mut self, _item: &str) -> u32 {
        0
    }
    fn give(&mut self, _item: &str, _count: u32) -> u32 {
        0
    }
}

fn is_smp_command(word: &str) -> bool {
    let ours = [
        &COMMANDS[..],
        &smp_places::COMMANDS,
        &smp_claims::COMMANDS,
        &smp_board::COMMANDS,
        &smp_nick::COMMANDS,
        &smp_switch::COMMANDS,
        &smp_ledger::COMMANDS,
        &smp_admin::COMMANDS,
        &["pingsound"],
    ];
    ours.iter().any(|c| c.contains(&word))
}

fn console_actor(source: &mod_api::CommandSource) -> Player {
    let name = match source {
        mod_api::CommandSource::Console { .. } => "console",
        mod_api::CommandSource::CommandBlock { .. } => "command block",
        mod_api::CommandSource::CommandBlockMinecart { .. } => "command block minecart",
        mod_api::CommandSource::Function { .. } => "function",
        _ => "server",
    };
    Player {
        uuid: 0,
        name: name.to_owned(),
        may: Grants::at_level(source.permission().level()),
    }
}

fn arg_str<'a>(inv: &'a mod_api::CommandInvocation, name: &str) -> Option<&'a str> {
    match inv.argument(name)? {
        mod_api::CommandArgumentValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn arg_int(inv: &mod_api::CommandInvocation, name: &str) -> Option<i32> {
    match inv.argument(name)? {
        mod_api::CommandArgumentValue::Integer(n) => Some(*n),
        _ => None,
    }
}

fn arg_item(game: &Game<'_>, inv: &mod_api::CommandInvocation, name: &str) -> Option<String> {
    match inv.argument(name)? {
        mod_api::CommandArgumentValue::Item(stack) => Some(game.item_id(stack)),
        mod_api::CommandArgumentValue::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// Text-only `/market [item]` summary for dedicated server console / RCON.
fn market_console(smp: &Smp, economy: &Economy, item: Option<&str>, now: i64) -> Vec<Out> {
    if !smp.market.config.enabled {
        return vec![Out::Error("The market is closed.".into())];
    }
    let Some(raw) = item else {
        let count = smp
            .market
            .config
            .items
            .values()
            .filter(|p| p.buy > 0 || p.sell > 0)
            .count();
        let mode = if smp.market.config.dynamic.enabled {
            "dynamic"
        } else {
            "fixed"
        };
        let mut out = vec![smp_style::header(format!(
            "Market: open ({count} items traded, {mode} prices)."
        ))];
        if smp.market.config.dynamic.enabled {
            let m = movers(smp, now);
            if !m.is_empty() {
                out.push(smp_style::info(format!(
                    "24 h movers: {}",
                    m.into_iter().map(|(s, _)| s).collect::<Vec<_>>().join(", ")
                )));
            }
        }
        out.push(smp_style::info(
            "Inspect an item with /market <item> or /worth <item>.",
        ));
        return out;
    };
    let id = smp_market::item_id(raw);
    let base = smp.market.base(&id);
    let mut p = smp.market.price(&id);
    if smp.market.config.orders.enabled
        && let Some(summary) = economy
            .orders
            .priced_summaries(&smp.market, now)
            .get(id.as_str())
    {
        summary.apply_to(&mut p, smp.market.config.orders.tax_percent);
    }
    let name = smp_market::item_name(&id);
    if base.buy <= 0 && base.sell <= 0 {
        return vec![smp_style::info(format!("The market doesn't trade {name}."))];
    }
    let ways = match (base.buy > 0, smp.market.can_npc_sell(&id)) {
        (true, true) => "to buy or sell",
        (true, false) => "to buy (the market doesn't buy it)",
        (false, true) => "to sell (the market doesn't sell it)",
        // A sell-only item whose recipe link closed the sell side.
        (false, false) => {
            return vec![smp_style::info(format!(
                "The market doesn't trade {name} right now."
            ))];
        }
    };
    if smp.market.config.dynamic.enabled {
        let mut sides = Vec::new();
        if p.buy > 0 {
            sides.push(format!("{} to buy", economy.money(p.buy)));
        }
        if p.sell > 0 {
            sides.push(format!("{} to sell", economy.money(p.sell)));
        }
        let price_str = if sides.is_empty() {
            "under 1 coin".to_owned()
        } else {
            sides.join(", ")
        };
        let base_price = base.buy.max(base.sell);
        vec![
            smp_style::header(format!(
                "{name}: {price_str} (mid {}, base {}).",
                smp_market::each_money(economy, smp.market.each(&id)),
                economy.money(base_price)
            )),
            smp_style::info(format!(
                "Moves: {}; traded in 24 h: {}.",
                smp.market.changes_line(&id, now),
                smp.market.volume(&id, now, 24)
            )),
        ]
    } else {
        let mut out = vec![smp_style::header(format!(
            "{name}: {} each, {ways}.",
            smp_market::each_money(economy, smp.market.each(&id))
        ))];
        // A recipe link pays its own price, not the one above.
        if smp.market.recipe_link(&id).is_some() && smp.market.can_npc_sell(&id) {
            let quote = if p.sell > 0 {
                economy.money(p.sell)
            } else {
                "under 1 coin".to_owned()
            };
            out.push(smp_style::info(format!(
                "Sells for {quote} each through its recipe."
            )));
        }
        out
    }
}

/// Non-player (console, RCON, command block, function) execution of SMP commands.
/// Read-only inspection and admin commands run directly; player-only commands return
/// a clean error via command feedback without panicking or creating a fake console account.
pub(crate) fn perform_console(
    game: &mut Game<'_>,
    source: &mod_api::CommandSource,
    inv: &mod_api::CommandInvocation,
    ran: &mut bool,
) {
    let Some(dir) = game.native_world_dir() else {
        return;
    };
    perform_console_in(game, dir, source, inv, ran);
}

fn perform_console_in(
    game: &mut Game<'_>,
    dir: PathBuf,
    source: &mod_api::CommandSource,
    inv: &mod_api::CommandInvocation,
    ran: &mut bool,
) {
    let literals: Vec<&str> = inv.literals.iter().map(String::as_str).collect();
    let Some(&root) = literals.first() else {
        return;
    };
    if !is_smp_command(root) {
        return;
    }
    BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
    let me = console_actor(source);
    let players = game.native_server_players();
    let now = crate::now_ms();
    // Resolve any `<item:item>` argument before locking state.
    let item_arg = arg_item(game, inv, "item");

    let mut guard = state(dir.join(smp_store::DIR), &*game.h);
    let smp = guard.as_mut().expect("opened");

    // Emergency switches (`/smp ...`) run even when other parts are off.
    if root == "smp" {
        let mut line = literals.join(" ");
        if let Some(part) = arg_str(inv, "part") {
            line.push(' ');
            line.push_str(part);
        }
        if let Some(reason) = arg_str(inv, "reason") {
            line.push(' ');
            line.push_str(reason);
        }
        let out = match smp.switches.command(&me, now, &line) {
            Some((out, changed)) => switched(game, smp, &me, &players, changed, now, out),
            None => Vec::new(),
        };
        drop(guard);
        *ran = true;
        show_console(game, out);
        return;
    }
    if let Some(part) = smp_switch::Part::of_command(root).filter(|&p| !smp.switches.on(p)) {
        let refusal = smp_switch::refusal(part);
        drop(guard);
        *ran = true;
        show_console(game, vec![refusal]);
        return;
    }

    let resolve_nick = |smp: &Smp, line: &str| -> String {
        smp.nicks
            .as_ref()
            .ok()
            .and_then(|n| {
                let accounts = smp
                    .economy
                    .as_ref()
                    .map(|e| e.accounts())
                    .unwrap_or_default();
                let is_name = |w: &str| {
                    players.iter().any(|p| p.name.eq_ignore_ascii_case(w))
                        || accounts.iter().any(|a| a.1.eq_ignore_ascii_case(w))
                };
                let name_of = |u: u128| {
                    players
                        .iter()
                        .find(|p| p.uuid == u)
                        .map(|p| p.name.clone())
                        .or_else(|| accounts.iter().find(|a| a.0 == u).map(|a| a.1.clone()))
                };
                n.resolve(line, &is_name, &name_of)
            })
            .unwrap_or_else(|| line.to_owned())
    };
    let on: Vec<(u128, String)> = players.iter().map(|p| (p.uuid, p.name.clone())).collect();
    let eco_off = || {
        vec![Out::Error(
            "The economy is off: its file can't be read (see the server log).".into(),
        )]
    };

    let mut admin = Vec::new();
    let out = match literals.as_slice() {
        ["balance" | "bal"] => match arg_str(inv, "player") {
            Some(who) => {
                let who = smp
                    .nicks
                    .as_ref()
                    .ok()
                    .and_then(|n| n.owner(who))
                    .and_then(|u| {
                        players
                            .iter()
                            .find(|p| p.uuid == u)
                            .map(|p| p.name.clone())
                            .or_else(|| {
                                smp.economy
                                    .as_ref()
                                    .ok()
                                    .and_then(|e| e.name_of(u).map(str::to_owned))
                            })
                    })
                    .unwrap_or_else(|| who.to_owned());
                let line = format!("balance {who}");
                match &mut smp.economy {
                    Ok(e) => e.command(&me, &on, &line).unwrap_or_default(),
                    Err(_) => eco_off(),
                }
            }
            None => vec![Out::Error("Usage: /balance <player>".into())],
        },
        ["baltop"] => {
            let line = match arg_int(inv, "page") {
                Some(p) => format!("baltop {p}"),
                None => "baltop".into(),
            };
            match &mut smp.economy {
                Ok(e) => e.command(&me, &on, &line).unwrap_or_default(),
                Err(_) => eco_off(),
            }
        }
        ["eco" | "money"] | ["eco" | "money", "help"] => match &mut smp.economy {
            Ok(e) => e.command(&me, &on, "eco help").unwrap_or_default(),
            Err(_) => eco_off(),
        },
        ["eco" | "money", "stats"] => match &mut smp.economy {
            Ok(e) => smp
                .report
                .as_ref()
                .and_then(|r| r.command(e, "eco stats"))
                .unwrap_or_default(),
            Err(_) => eco_off(),
        },
        ["eco" | "money", verb @ ("give" | "take")] => {
            let mut raw = format!("eco {verb}");
            if let Some(player) = arg_str(inv, "player") {
                raw.push(' ');
                raw.push_str(player);
            }
            if let Some(amount) = arg_int(inv, "amount") {
                raw.push(' ');
                raw.push_str(&amount.to_string());
            }
            if let Some(reason) = arg_str(inv, "reason") {
                raw.push(' ');
                raw.push_str(reason);
            }
            let line = resolve_nick(smp, &raw);
            match &mut smp.economy {
                Ok(e) => e.command(&me, &on, &line).unwrap_or_default(),
                Err(_) => eco_off(),
            }
        }
        ["worth"] => match item_arg.as_deref() {
            Some(item) => {
                let line = format!("worth {item}");
                match &mut smp.economy {
                    Ok(e) => smp
                        .market
                        .command(e, &me, false, &mut EmptyBag, &line)
                        .unwrap_or_default(),
                    Err(_) => eco_off(),
                }
            }
            None => vec![Out::Error("Usage: /worth <item>".into())],
        },
        ["market" | "shop", "help"] => orders::help("market", smp.market.config.orders.enabled),
        ["sell", "help"] => smp_style::help(
            "Sell Box",
            &[
                (
                    "/sell",
                    "Open the sell box and drop in plain items to sell.",
                ),
                ("/worth [item]", "Check an item's current sell price."),
            ],
            Some("Items are priced and paid when you click Confirm or close the box."),
        ),
        ["order" | "orders", "help"] | ["order"] if smp.market.config.orders.enabled => {
            orders::help("order", true)
        }
        ["order", side @ ("buy" | "sell" | "cancel")]
        | ["order", side @ ("buy" | "sell"), "help"]
            if smp.market.config.orders.enabled && inv.arguments.is_empty() =>
        {
            orders::help(side, true)
        }
        ["market"] => match &smp.economy {
            Ok(e) => market_console(smp, e, item_arg.as_deref(), now),
            Err(_) => eco_off(),
        },
        ["ledger"] | ["ledger", "minted" | "help"] => {
            let mut line = literals.join(" ");
            if let Some(player) = arg_str(inv, "player") {
                line.push(' ');
                line.push_str(player);
            }
            if let Some(page) = arg_int(inv, "page") {
                line.push(' ');
                line.push_str(&page.to_string());
            }
            let economy = smp.economy.as_ref().ok();
            let find = |n: &str| {
                let on = players.iter().find(|p| p.name.eq_ignore_ascii_case(n));
                on.map(|p| (p.uuid, p.name.clone()))
                    .or_else(|| economy?.find(n).map(|(u, a)| (u, a.name.clone())))
            };
            let name_of = |u: u128| economy?.name_of(u).map(str::to_owned);
            let money = |n: i64| economy.map_or_else(|| n.to_string(), |e| e.money(n));
            smp_ledger::command(
                &me,
                &smp.dir.join("audit.log"),
                &find,
                &name_of,
                &money,
                now,
                &line,
            )
            .unwrap_or_default()
        }
        ["smpadmin"] | ["smpadmin", "help" | "claims" | "homes" | "teamhomes"] => {
            let mut line = literals.join(" ");
            for arg in ["player", "team"] {
                if let Some(value) = arg_str(inv, arg) {
                    line.push(' ');
                    line.push_str(value);
                }
            }
            let economy = smp.economy.as_ref().ok();
            let names = ServerNames::read(&dir, economy);
            let find = |n: &str| {
                let on = players.iter().find(|p| p.name.eq_ignore_ascii_case(n));
                on.map(|p| (p.uuid, p.name.clone()))
                    .or_else(|| names.find(n))
            };
            let name_of = |u: u128| {
                let on = players.iter().find(|p| p.uuid == u).map(|p| p.name.clone());
                on.or_else(|| names.name_of(u))
                    .unwrap_or_else(|| smp_store::uuid_string(u))
            };
            let off = |what: &str| format!("{what} can't be read (see the server log)");
            let look = smp_admin::Lookup {
                claims: smp.claims.as_ref().map_err(|_| off("claims.json")),
                places: smp.places.as_ref().map_err(|_| off("places.json")),
                teams: smp.teams.as_ref().map_err(|_| off("teams.json")),
                find: &find,
                name_of: &name_of,
            };
            admin = smp_admin::command(&me, &look, &line).unwrap_or_default();
            Vec::new()
        }
        ["realname"] => {
            let line = match arg_str(inv, "nick") {
                Some(nick) => format!("realname {nick}"),
                None => "realname".into(),
            };
            let names = ServerNames::read(&dir, smp.economy.as_ref().ok());
            match &mut smp.nicks {
                Ok(n) => n.command(&me, &names, 0, now, &line).unwrap_or_default(),
                Err(_) => vec![Out::Error(
                    "Nicknames are off: nicks.json can't be read (see the server log).".into(),
                )],
            }
        }
        ["nick"] => match (
            arg_str(inv, "player").or_else(|| arg_str(inv, "name")),
            arg_str(inv, "nick"),
        ) {
            (Some(who), Some(new)) => {
                let line = format!("nick {who} {new}");
                let names = ServerNames::read(&dir, smp.economy.as_ref().ok());
                match &mut smp.nicks {
                    Ok(n) => {
                        let mut out = n.command(&me, &names, 0, now, &line).unwrap_or_default();
                        if out.is_empty() && !n.pending.is_empty() {
                            let pending = std::mem::take(&mut n.pending);
                            for change in pending {
                                let real = names.name_of(change.uuid).unwrap_or_default();
                                for line in n.apply(&change, &real, now) {
                                    match line {
                                        Out::Tell(0, text) => out.push(Out::Reply(text)),
                                        other => out.push(other),
                                    }
                                }
                                let shown = change.nick.as_ref().map(|s| format!("~{s}"));
                                if players.iter().any(|p| p.uuid == change.uuid)
                                    && game.native_set_nickname(change.uuid, shown.as_deref())
                                {
                                    smp.nicks_shown.insert(change.uuid);
                                } else {
                                    smp.nicks_shown.remove(&change.uuid);
                                }
                            }
                        }
                        out
                    }
                    Err(_) => vec![Out::Error(
                        "Nicknames are off: nicks.json can't be read (see the server log).".into(),
                    )],
                }
            }
            _ => vec![Out::Error("Only a player can run /nick.".into())],
        },
        ["rules"] | ["warps"] => match &mut smp.places {
            Ok(p) => p
                .command(&me, &bodies(&players), now, root)
                .unwrap_or_default(),
            Err(_) => vec![Out::Error(
                "Homes and warps are off: their file can't be read (see the server log).".into(),
            )],
        },
        ["playtime"] => match arg_str(inv, "player") {
            Some(who) => {
                let line = resolve_nick(smp, &format!("playtime {who}"));
                match &mut smp.places {
                    Ok(p) => p
                        .command(&me, &bodies(&players), now, &line)
                        .unwrap_or_default(),
                    Err(_) => vec![Out::Error(
                        "Homes and warps are off: their file can't be read (see the server log)."
                            .into(),
                    )],
                }
            }
            None => vec![Out::Error("Usage: /playtime <player>".into())],
        },
        ["delwarp"] => match arg_str(inv, "name") {
            Some(name) => match &mut smp.places {
                Ok(p) => p
                    .command(&me, &bodies(&players), now, &format!("delwarp {name}"))
                    .unwrap_or_default(),
                Err(_) => vec![Out::Error(
                    "Homes and warps are off: their file can't be read (see the server log)."
                        .into(),
                )],
            },
            None => vec![Out::Error("Usage: /delwarp <name>".into())],
        },
        ["casino", sub @ ("help" | "top")] => match &mut smp.economy {
            Ok(e) => smp
                .casino
                .command(e, &me, now, &format!("casino {sub}"))
                .map(|(out, _)| out)
                .unwrap_or_default(),
            Err(_) => eco_off(),
        },
        ["lottery"] => match &mut smp.economy {
            Ok(e) => smp
                .lottery
                .command(&smp.games.config, e, &me, now, "lottery")
                .unwrap_or_default(),
            Err(_) => eco_off(),
        },
        ["coinflip", "list"] => match &mut smp.economy {
            Ok(e) => {
                let online = |name: &str| {
                    players
                        .iter()
                        .find(|p| p.name.eq_ignore_ascii_case(name))
                        .map(|p| (p.uuid, p.name.clone()))
                };
                smp.games
                    .command(e, &me, &online, now, &mut heads, "coinflip list")
                    .unwrap_or_default()
            }
            Err(_) => eco_off(),
        },
        _ => vec![Out::Error(format!("Only a player can run /{root}."))],
    };
    drop(guard);
    *ran = true;
    show_console(game, out);
    show_admin(game, admin);
}

/// `/smpadmin`'s lines, each place a link: a click teleports the operator
/// there (or, for a claim, whose ground isn't known, puts the command in
/// their chat box).
fn show_admin(game: &mut Game<'_>, lines: Vec<smp_admin::Line>) {
    use mod_api::text::{TextClick, TextHover};
    for l in lines {
        if let Some(spans) = l.rich
            && l.go.is_none()
            && !l.error
        {
            game.native_feedback(render_rich(spans));
            continue;
        }
        let color = if l.error {
            text::RED
        } else if let Some(c) = l.color {
            c
        } else if l.go.is_some() {
            text::GREEN
        } else {
            text::GRAY
        };
        let mut t = Text::literal(l.text).with_color(color);
        if let Some(go) = l.go {
            let (click, hover) = match &go {
                smp_admin::Go::Exact(_) => (
                    TextClick::RunCommand(go.command()),
                    "Click to teleport there",
                ),
                smp_admin::Go::Column { .. } => (
                    TextClick::SuggestCommand(go.command()),
                    "Click to put the teleport in your chat box",
                ),
            };
            t.style.click = Some(click);
            t.style.hover = Some(TextHover::Text(Box::new(Text::literal(hover))));
        }
        game.native_feedback(t);
    }
}

/// A player left the game (`native_player_logged_out`): queued for the next
/// tick, as the hook may come while the SMP's state is held.
pub(crate) fn player_left(uuid: u128) {
    border_glue::forget(uuid);
    crate::loader_labels::forget(uuid);
    LEFT.lock().unwrap_or_else(|e| e.into_inner()).push(uuid);
    BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// A joining, respawning or spawn-setting player, for `/rtp`'s random start (`Places::arrived`, `respawned`,
/// `spawn_point`).
pub(crate) fn spawn_news(uuid: u128, kind: &'static str) {
    SPAWNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((uuid, kind));
    BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// A player died (`player_died`, before the game respawns them): where they died, for `/back`. Read here, as the
/// once-a-second look at the players can miss a death the respawn ends first.
pub(crate) fn player_died(game: &Game<'_>, uuid: u128) {
    let Some(p) = game.player_info(uuid) else {
        return;
    };
    let at = bodies(std::slice::from_ref(&p)).remove(0).at;
    DEATHS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((uuid, at));
    BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Hands the deaths and the spawn news to `Places`, deaths first: a respawn follows its death.
fn note_spawns(smp: &mut Smp) {
    let deaths = std::mem::take(&mut *DEATHS.lock().unwrap_or_else(|e| e.into_inner()));
    let news = std::mem::take(&mut *SPAWNS.lock().unwrap_or_else(|e| e.into_inner()));
    if let Ok(p) = &mut smp.places {
        for (uuid, at) in deaths {
            p.died(uuid, at);
        }
        for (uuid, kind) in news {
            match kind {
                "join" => p.arrived(uuid),
                "respawn" => p.respawned(uuid),
                cause => p.spawn_point(uuid, cause),
            }
        }
    }
}

/// What a claim's visitor needs to do at a block: the toggles of which any one on (for the land's owner) lets
/// them through.
pub(crate) enum Need<'a> {
    /// These toggles (none: the land stays closed to visitors).
    Toggles(&'a [Toggle]),
    /// Breaking the block there: its id says whether farming counts too.
    Break,
    /// Right clicking the block there holding this (its id says which category it is in, else the item's use).
    Click(Option<&'a ItemStack>),
}

/// The id of the block at `pos` in `dimension` (`minecraft:lever`), if it can be read.
fn block_id(game: &Game<'_>, dimension: &str, pos: [i32; 3]) -> Option<String> {
    let h: &dyn mod_api::ServerHost = &*game.h;
    let level = h.level(dimension)?;
    Some(level.block_state(h, pos)?.block().id(h))
}

/// What `stack` does when used on a block (`smp_claim_settings::item_toggle`).
pub(crate) fn item_use(game: &Game<'_>, stack: &ItemStack) -> Option<Toggle> {
    smp_claim_settings::item_toggle(
        &game.item_id(stack),
        game.h.item_block(stack.item()).is_some(),
    )
}

/// A player acts at `pos` (breaks or uses a block, hits something, places): canceled in a chunk claimed by
/// someone who doesn't trust them, unless the owner's settings let a visitor do what `need` names
/// (`native_destroy_block`, `native_right_click_block` and the claims' other hooks).
pub(crate) fn guard(game: &mut Game<'_>, pos: [i32; 3], need: Need<'_>, canceled: &mut bool) {
    if *canceled || !true {
        return;
    }
    let (Some(who), Some(dir)) = (game.native_acting_player(), game.native_world_dir()) else {
        return;
    };
    let mut guard = state(dir.join(smp_store::DIR), &*game.h);
    let smp = guard.as_mut().expect("opened");
    if !smp.switches.on(Part::Claims) {
        return;
    }
    let Ok(claims) = &mut smp.claims else {
        return;
    };
    // The handler is asked only where the claim would refuse: most blocks
    // are free land or one's own.
    if !claims.foreign(who.uuid, &who.dimension, pos, &[]) {
        return;
    }
    // What the visitor does is read only here, on someone else's land.
    let toggles = match need {
        Need::Toggles(t) => t.to_vec(),
        Need::Break => {
            smp_claim_settings::break_need(block_id(game, &who.dimension, pos).as_deref())
        }
        Need::Click(stack) => smp_claim_settings::click_need(
            block_id(game, &who.dimension, pos).as_deref(),
            stack.and_then(|s| item_use(game, s)),
        ),
    };
    let mut may = Grants::NONE;
    if claims.foreign(who.uuid, &who.dimension, pos, &toggles)
        && perm_glue::has(game.h, who.uuid, May::ClaimsOverride)
    {
        may = may.with(May::ClaimsOverride);
    }
    let me = Player {
        uuid: who.uuid,
        name: who.name.clone(),
        may,
    };
    let economy = smp.economy.as_ref().ok();
    let name_of = |u: u128| {
        economy
            .and_then(|e| e.name_of(u))
            .map_or_else(|| smp_store::uuid_string(u), str::to_owned)
    };
    let now = crate::now_ms();
    if let Err(line) = claims.check(&me, &who.dimension, pos, &toggles, &name_of, now) {
        *canceled = true;
        drop(guard);
        if let Some(line) = line {
            game.native_action_bar(who.uuid, Text::literal(line).with_color(text::RED));
        }
    }
}
/// Decide both policies against one snapshot. A concurrent state update must
/// not turn a missed claim lookup into permission to damage another player.
fn pvp_denial(
    dimension: &str,
    pos: [f64; 3],
    attacker: u128,
    victim: u128,
) -> Option<&'static str> {
    let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let smp = state.as_ref()?;
    if smp.switches.on(Part::Claims) {
        let Ok(claims) = &smp.claims else {
            return Some("Claim protection is unavailable.");
        };
        if claims.pvp_off(dimension, pos[0].floor() as i32, pos[2].floor() as i32) {
            return Some("PvP is off on this land.");
        }
    }
    if smp.switches.on(Part::Teams)
        && let Ok(teams) = &smp.teams
        && teams.config.enabled
        && teams.friendly_fire_blocked(attacker, victim)
    {
        return Some(
            "Your team's PvP is off: its owner or an admin turns it on with /team pvp on.",
        );
    }
    None
}

/// Check each target at its own feet, including bystanders across a claim boundary.
pub(crate) fn attack(
    game: &mut Game<'_>,
    dimension: &str,
    kind: &str,
    entity: i32,
    pos: [f64; 3],
    canceled: &mut bool,
) {
    if *canceled {
        return;
    }
    if kind == "minecraft:player" {
        let players = game.h.players();
        let Some(attacker) = players.acting_player() else {
            *canceled = true;
            return;
        };
        let Some(victim) = players
            .server_players()
            .into_iter()
            .find(|p| p.entity().id() as i32 == entity)
        else {
            *canceled = true;
            return;
        };
        if let Some(reason) = pvp_denial(dimension, pos, attacker.uuid(), victim.uuid()) {
            *canceled = true;
            game.native_action_bar(attacker.uuid(), Text::literal(reason).with_color(text::RED));
        }
        return;
    }
    let protected = STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|s| {
            s.switches.on(Part::Claims) && s.claims.as_ref().is_ok_and(|c| c.protects(kind))
        });
    if protected {
        let need: Vec<Toggle> = smp_claim_settings::entity_toggle(kind)
            .into_iter()
            .collect();
        guard(
            game,
            pos.map(|v| v.floor() as i32),
            Need::Toggles(&need),
            canceled,
        );
    }
}

#[cfg(test)]
pub(crate) fn interacted(uuid: u128) -> bool {
    INTERACTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&uuid)
}

pub(crate) fn interaction(uuid: u128) {
    INTERACTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(uuid);
}

pub(crate) fn used(uuid: u128) {
    USES.lock().unwrap_or_else(|e| e.into_inner()).insert(uuid);
}

pub(crate) fn sign_reply(game: &Game<'_>, uuid: u128, body: &[u8]) -> bool {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(smp) = state.as_mut() else {
        return false;
    };
    let Some(prompt) = smp.navigation.prompts.get_mut(&uuid) else {
        return false;
    };
    let Some(line) = prompt
        .sign
        .as_ref()
        .and_then(|sign| sign.read(game, uuid, body))
    else {
        return false;
    };
    if prompt.pending.is_none() {
        let text = line.trim();
        prompt.pending = Some(if text.is_empty() { "cancel" } else { text }.to_owned());
        smp.sync_region_work();
        BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    // Only an answered prompt is something the player did: a client can send
    // sign updates nobody asked for.
    interaction(uuid);
    true
}

/// Route private chat under one lock so a pending prompt cannot fall through to a team or ping.
pub(crate) fn private_chat_heard(uuid: u128, text: &str, replies: &mut Vec<Text>) -> bool {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(smp) = state.as_mut() else {
        return false;
    };
    if let Some(until) = smp.navigation.late_replies.remove(&uuid)
        && crate::now_ms() < until
    {
        replies.push(Text::literal(
            "Trading input expired. Your late reply stayed private. Normal chat resumed.",
        ));
        return true;
    }
    if let Some(prompt) = smp.navigation.prompts.get_mut(&uuid)
        && prompt.sign.is_none()
    {
        if prompt.pending.is_none() {
            prompt.pending = Some(text.to_owned());
            smp.sync_region_work();
            BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        return true;
    }
    teams::chat_heard(smp, uuid, text, replies)
}

/// The world's dimension id, as players' places name it.
pub(crate) fn dimension_id(dimension: mod_api::LevelDimension) -> String {
    match dimension {
        mod_api::LevelDimension::Overworld => "minecraft:overworld".into(),
        mod_api::LevelDimension::Nether => "minecraft:the_nether".into(),
        mod_api::LevelDimension::End => "minecraft:the_end".into(),
        other => format!("{other:?}"),
    }
}

/// Whether the world may change the blocks `to` from `from` (a fluid, fire,
/// a piston's blocks): not into a claim from land of another owner, unless
/// its owner turned `via` on. Asked on every flow: it only reads the claims
/// already open, and allows while the SMP's state is busy (a hook inside the
/// SMP's own call).
pub(crate) fn world_allows(
    dimension: &str,
    from: [i32; 3],
    to: &[[i32; 3]],
    via: Option<Toggle>,
) -> bool {
    match shared_land() {
        SharedLand::Open(land) => to
            .iter()
            .all(|&t| land.spread_allowed(dimension, from, t, via)),
        _ => true,
    }
}

/// Unknown claim state must never grant permission to destroy protected blocks.
pub(crate) fn explosion(dimension: &str, tnt_owner: Option<u128>, blocks: &mut Vec<[i32; 3]>) {
    match shared_land() {
        SharedLand::Open(land) => land.spare(dimension, tnt_owner, blocks),
        SharedLand::Unreadable => blocks.clear(),
        SharedLand::Off => {}
    }
}

/// `f` on the open claims, when claims are on: None before the SMP opened
/// or with claims off (`smp_claims_glue`).
pub(crate) fn with_claims<R>(f: impl FnOnce(&smp_claims::Land) -> R) -> Option<R> {
    match shared_land() {
        SharedLand::Open(land) => Some(f(&land)),
        _ => None,
    }
}

/// Whether the SMP runs in this world.
pub(crate) fn claims_live() -> bool {
    true
}

/// The server ticks counted so far: the same number all through one tick.
pub(crate) fn ticks() -> u64 {
    TICKS.load(std::sync::atomic::Ordering::Relaxed)
}

/// The trade menu's cells as items.
fn menu_items(g: &Game<'_>, smp: &Smp, uuid: u128) -> Vec<Option<ItemStack>> {
    let money = |n| match &smp.economy {
        Ok(e) => e.money(n),
        Err(_) => n.to_string(),
    };
    smp.trades
        .layout(uuid)
        .into_iter()
        .map(|cell| match cell {
            Cell::Empty => None,
            Cell::Stack(s) => Some(s),
            Cell::Divider => Some(g.button(smp_style::icons::FILLER, " ", "gray")),
            Cell::Money(true, n) => Some(g.button(
                smp_style::icons::MONEY,
                &format!("Your money: {} (/trade money <amount>)", money(n)),
                "gold",
            )),
            Cell::Money(false, n) => Some(g.button(
                smp_style::icons::MONEY,
                &format!("Their money: {}", money(n)),
                "gold",
            )),
            Cell::Confirm(false) => {
                Some(g.button(smp_style::icons::CONFIRM, "Confirm the trade", "green"))
            }
            Cell::Confirm(true) => Some(g.button(
                smp_style::icons::CONFIRM,
                "Confirmed (click to take it back)",
                "green",
            )),
            Cell::Cancel => Some(g.button(smp_style::icons::CLOSE, "Cancel the trade", "red")),
            Cell::Other(name, true) => Some(g.button(
                smp_style::icons::CONFIRM,
                &format!("{name} confirmed"),
                "green",
            )),
            Cell::Other(name, false) => Some(g.button(
                "minecraft:gray_concrete",
                &format!("{name} has not confirmed"),
                "gray",
            )),
        })
        .collect()
}

/// Carries out what the trade rules ask, routing far-player menu opens/refreshes/closes
/// into each player's owning region via `smp.region`.
fn act(game: &mut Game<'_>, smp: &mut Smp, acts: Vec<Act>) {
    for a in acts {
        match a {
            Act::Show(uuid) => {
                if !game.is_local_player(uuid) {
                    smp.region.trade_shows.insert(uuid);
                    smp.sync_region_work();
                    BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
                    continue;
                }
                show_trade_menu_local(game, smp, uuid);
            }
            Act::Close(uuid) => {
                if game.is_local_player(uuid) {
                    game.native_close_menu(uuid);
                } else {
                    smp.region.menu_closes.insert(uuid);
                    smp.sync_region_work();
                }
            }
            Act::Settle(uuid) => settle(game, smp, uuid),
        }
    }
}

fn trade_title(name: &str, economy: Option<&smp_economy::Economy>, uuid: u128) -> Text {
    let label = format!("Trade with {name}");
    Text::literal(match economy {
        Some(e) => smp_style::money_title(&label, e.balance(uuid)),
        None => label,
    })
}

fn show_trade_menu_local(game: &mut Game<'_>, smp: &mut Smp, uuid: u128) {
    let items = menu_items(game, smp, uuid);
    let Some(t) = smp
        .trades
        .open
        .iter_mut()
        .find(|t| t.side_of(uuid).is_some())
    else {
        return;
    };
    let me = t.side_of(uuid).expect("found");
    if t.sides[me].window.is_some() {
        game.native_set_menu_items(uuid, items);
    } else {
        let title = trade_title(&t.sides[1 - me].name, smp.economy.as_ref().ok(), uuid);
        t.sides[me].window = game.native_open_menu(uuid, smp_trade::ROWS, title, items);
    }
}

/// Both confirmed: if both players are local to this game, swaps both offers in one transaction
/// (fast path); if either player is in another region, starts a dupe-proof two-phase `TradeEscrow`
/// executing TakeA -> TakeB -> atomic coin commit -> Deliver/Refund in each player's owning region.
fn settle(game: &mut Game<'_>, smp: &mut Smp, uuid: u128) {
    let Some(t) = smp.trades.trade_of(uuid).cloned() else {
        return;
    };
    let [a, b] = &t.sides;
    let players = game.native_server_players();
    let may = |u: u128| {
        players
            .iter()
            .any(|p| p.uuid == u && p.health > 0.0 && matches!(p.game_mode, 0 | 2))
    };
    if smp.economy.is_err() {
        return;
    }
    let fail = |why: String| -> Vec<Out> {
        t.sides
            .iter()
            .map(|s| Out::Tell(s.uuid, format!("The trade didn't go through: {why}.")))
            .collect()
    };
    let both_local = game.is_local_player(a.uuid) && game.is_local_player(b.uuid);
    if !both_local {
        let out = if !may(a.uuid) || !may(b.uuid) {
            fail("both must be here, in survival or adventure mode".into())
        } else if smp.region.in_trade_escrow(a.uuid) || smp.region.in_trade_escrow(b.uuid) {
            fail("a trade is already completing".into())
        } else if smp
            .economy
            .as_ref()
            .is_ok_and(|e| e.balance(a.uuid) < a.money || e.balance(b.uuid) < b.money)
        {
            fail("one of you no longer has the money offered".into())
        } else {
            let encode_side = |offer: &[(usize, ItemStack)]| -> Option<Vec<smp_auction::Whole>> {
                offer
                    .iter()
                    .map(|(_, s)| {
                        let w = whole_of(game, s)?;
                        (decode_stack(game, &w.data).as_ref() == Some(s)).then_some(w)
                    })
                    .collect()
            };
            match (encode_side(&a.offer), encode_side(&b.offer)) {
                (Some(a_wholes), Some(b_wholes)) => {
                    // Remove the open trade so neither side can click/modify while escrow runs.
                    let (_, close_acts) = smp.trades.end(uuid, "");
                    for act_item in close_acts {
                        if let Act::Close(u) = act_item {
                            if game.is_local_player(u) {
                                game.native_close_menu(u);
                            } else {
                                smp.region.menu_closes.insert(u);
                            }
                        }
                    }
                    smp.region.next_escrow_id = smp.region.next_escrow_id.wrapping_add(1);
                    let id = smp.region.next_escrow_id;
                    smp.region.trade_escrows.push(TradeEscrow::new(
                        id,
                        EscrowSide {
                            uuid: a.uuid,
                            name: a.name.clone(),
                            offer: a.offer.clone(),
                            offer_wholes: a_wholes,
                            money: a.money,
                        },
                        EscrowSide {
                            uuid: b.uuid,
                            name: b.name.clone(),
                            offer: b.offer.clone(),
                            offer_wholes: b_wholes,
                            money: b.money,
                        },
                    ));
                    smp.sync_region_work();
                    BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
                    return;
                }
                _ => fail(
                    "an offered item couldn't be encoded safely for cross-region transfer".into(),
                ),
            }
        };
        if let Some(t) = smp
            .trades
            .open
            .iter_mut()
            .find(|t| t.side_of(uuid).is_some())
        {
            for s in &mut t.sides {
                s.confirmed = false;
            }
        }
        act(game, smp, vec![Act::Show(a.uuid), Act::Show(b.uuid)]);
        show(game, out);
        return;
    }
    let Ok(economy) = &mut smp.economy else {
        return;
    };
    let stacks = |g: &Game<'_>, side: &smp_trade::Side<ItemStack>| -> serde_json::Value {
        side.offer
            .iter()
            .map(|(_, s)| serde_json::json!({ "item": g.item_id(s), "count": s.count(), "plain": plain(s) }))
            .collect()
    };
    let (a_items, b_items) = (stacks(game, a), stacks(game, b));
    let out = if !may(a.uuid) || !may(b.uuid) {
        fail("both must be here, in survival or adventure mode".into())
    } else if economy.balance(a.uuid) < a.money || economy.balance(b.uuid) < b.money {
        fail("one of you no longer has the money offered".into())
    } else if let Err(e) = economy.record(serde_json::json!({
        "kind": "trade",
        "a": smp_store::uuid_string(a.uuid), "a_items": a_items, "a_money": a.money,
        "b": smp_store::uuid_string(b.uuid), "b_items": b_items, "b_money": b.money,
    })) {
        fail(e)
    } else {
        // Settle net coins before moving items; refund if the item swap fails.
        let net = a.money - b.money;
        let paid = match net.signum() {
            1 => economy.transfer("trade_money", a.uuid, b.uuid, net),
            -1 => economy.transfer("trade_money", b.uuid, a.uuid, -net),
            _ => Ok(()),
        };
        if let Err(e) = paid {
            let _ = economy.record(serde_json::json!({ "kind": "trade_failed", "why": &e }));
            fail(e)
        } else if let Err(e) = game.native_exchange_items(a.uuid, &a.offer, b.uuid, &b.offer) {
            let refund = match net.signum() {
                1 => economy.transfer("trade_money_refund", b.uuid, a.uuid, net),
                -1 => economy.transfer("trade_money_refund", a.uuid, b.uuid, -net),
                _ => Ok(()),
            };
            if let Err(re) = refund {
                log::error!("[smp] failed to refund trade money after item swap error: {re}");
            }
            let _ = economy.record(serde_json::json!({ "kind": "trade_failed", "why": &e }));
            fail(e)
        } else {
            log_trade(a.uuid, &a.name, &b.name, &a_items, a.money);
            log_trade(b.uuid, &b.name, &a.name, &b_items, b.money);
            let (_, acts) = smp.trades.end(uuid, "");
            // Ended as a success: the menus close, with their own line.
            for act in acts {
                if let Act::Close(u) = act {
                    game.native_close_menu(u);
                }
            }
            let line = |me: &smp_trade::Side<ItemStack>, them: &smp_trade::Side<ItemStack>| {
                Out::Tell(
                    me.uuid,
                    format!(
                        "Trade with {} done: you gave {} stack(s), got {}.",
                        them.name,
                        me.offer.len(),
                        them.offer.len()
                    ),
                )
            };
            show(game, vec![line(a, b), line(b, a)]);
            return;
        }
    };
    // Not settled: both must confirm again.
    if let Some(t) = smp
        .trades
        .open
        .iter_mut()
        .find(|t| t.side_of(uuid).is_some())
    {
        for s in &mut t.sides {
            s.confirmed = false;
        }
    }
    act(game, smp, vec![Act::Show(a.uuid), Act::Show(b.uuid)]);
    show(game, out);
}

/// A click in a native menu: a trade's, when it is one.
pub(crate) fn menu_clicked(
    game: &mut Game<'_>,
    uuid: u128,
    window: i32,
    slot: i32,
    button: i32,
    mode: i32,
) {
    // A plain click or a shift-click; drags and double clicks are ignored.
    if !matches!(mode, 0 | 1) {
        return;
    }
    let Some(dir) = game.native_world_dir() else {
        return;
    };
    let mut guard = state(dir.join(smp_store::DIR), &*game.h);
    let smp = guard.as_mut().expect("opened");
    if smp
        .loaders
        .menus
        .get(&uuid)
        .is_some_and(|v| v.window == window)
    {
        if mode == 0 && button == 0 {
            let result = loaders::clicked(game, smp, uuid, slot);
            drop(guard);
            if result != Ok(false) {
                game.native_close_menu(uuid);
            }
            if let Err(error) = result {
                tell(game, uuid, vec![Out::Error(error)]);
            }
        }
        return;
    }
    // A menu of a part turned off since it opened: closed, nothing done.
    if let Some(part) = menu_part(smp, uuid, window).filter(|&p| !smp.switches.on(p)) {
        let refusal = smp_switch::refusal(part);
        drop(guard);
        game.native_close_menu(uuid);
        tell(game, uuid, vec![refusal]);
        return;
    }
    if smp
        .order_menus
        .get(&uuid)
        .is_some_and(|v| v.window == window)
    {
        if mode == 0 && matches!(button, 0 | 1) {
            orders::clicked(game, smp, uuid, slot, button == 1);
        }
        return;
    }
    if listing::owns(smp, uuid, window) {
        if mode == 0 && matches!(button, 0 | 1) {
            listing::clicked(game, smp, uuid, slot, button == 1);
        }
        return;
    }
    if sell::owns(smp, uuid, window) {
        if let Some(location) = sell::back(game, smp, uuid, slot) {
            if let Err(err) = orders::open(game, smp, uuid, location) {
                game.native_close_menu(uuid);
                tell(game, uuid, vec![Out::Error(err)]);
            }
            return;
        }
        // Only the advertised left click lists offers.
        if slot == sell::LIST_OFFERS as i32 && (mode, button) != (0, 0) {
            return;
        }
        if let Ok(e) = &mut smp.economy {
            e.now = crate::now_ms();
        }
        sell::clicked(game, smp, uuid, slot);
        return;
    }
    if smp.claim_menus.get(&uuid) == Some(&window) {
        claim_settings_clicked(game, smp, uuid, slot);
        return;
    }
    if smp.guide_menus.get(&uuid).is_some_and(|m| m.0 == window) {
        guide_clicked(game, smp, uuid, slot);
        return;
    }
    if smp.rtp_menus.get(&uuid) == Some(&window) {
        let area = match usize::try_from(slot) {
            Ok(RTP_NEAR) => "near",
            Ok(RTP_SPREAD) => "spread",
            _ => return,
        };
        smp.rtp_menus.remove(&uuid);
        drop(guard);
        game.native_close_menu(uuid);
        if let Some(player) = game
            .native_server_players()
            .into_iter()
            .find(|p| p.uuid == uuid)
        {
            // No command hook is running here, so `show` would send the answer to the console.
            let _reply = ReplyTo::set(uuid);
            perform(
                game,
                &player,
                Grants::NONE,
                &format!("rtp {area}"),
                &mut false,
            );
        }
        return;
    }
    if smp
        .shop
        .views
        .get(&uuid)
        .is_some_and(|v| v.0 == Some(window))
    {
        shop_clicked(game, smp, uuid, slot, mode == 1);
        return;
    }
    if smp
        .market_menus
        .views
        .get(&uuid)
        .is_some_and(|v| v.0 == Some(window))
    {
        if mode == 0 && matches!(button, 0 | 1) {
            market_clicked(game, smp, uuid, slot, button == 1);
        }
        return;
    }
    if smp
        .auction
        .as_ref()
        .is_some_and(|a| a.views.get(&uuid).is_some_and(|v| v.0 == Some(window)))
    {
        if mode == 0 && matches!(button, 0 | 1) {
            ah_clicked(game, smp, uuid, slot, button == 1);
        }
        return;
    }
    if smp.casino.owns(uuid, window) {
        let Ok(economy) = &mut smp.economy else {
            return;
        };
        let commands =
            smp_casino_glue::clicked(game, &mut smp.casino, economy, uuid, slot, mode == 1);
        if smp.casino.animating() {
            BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        drop(guard);
        for line in commands {
            game.native_run_command(&line);
        }
        return;
    }
    let Some(t) = smp.trades.trade_of(uuid) else {
        return;
    };
    let me = t.side_of(uuid).expect("found");
    if t.sides[me].window != Some(window) {
        return;
    }
    let (out, acts) = match native_menu_inventory_slot(smp_trade::SIZE, slot) {
        Some(i) => match game
            .native_player_stacks(uuid)
            .and_then(|s| s.get(i).cloned().flatten())
        {
            Some(stack) => smp.trades.click(uuid, None, Some((i, stack))),
            None => (Vec::new(), Vec::new()),
        },
        None => match usize::try_from(slot).ok().filter(|&s| s < smp_trade::SIZE) {
            Some(s) => smp.trades.click(uuid, Some(s), None),
            None => (Vec::new(), Vec::new()),
        },
    };
    act(game, smp, acts);
    drop(guard);
    show(game, out);
}

/// The part whose menu `window` is, open for that player.
fn menu_part(smp: &Smp, uuid: u128, window: i32) -> Option<Part> {
    let open = |v: Option<i32>| v == Some(window);
    if smp.shop.views.get(&uuid).is_some_and(|v| open(v.0))
        || smp.market_menus.views.get(&uuid).is_some_and(|v| open(v.0))
        || smp
            .order_menus
            .get(&uuid)
            .is_some_and(|v| v.window == window)
        || sell::owns(smp, uuid, window)
    {
        return Some(Part::Market);
    }
    if smp.rtp_menus.get(&uuid) == Some(&window) {
        return Some(Part::Places);
    }
    if smp.claim_menus.get(&uuid) == Some(&window) {
        return Some(Part::Claims);
    }
    if listing::owns(smp, uuid, window)
        || smp
            .auction
            .as_ref()
            .is_some_and(|a| a.views.get(&uuid).is_some_and(|v| open(v.0)))
    {
        return Some(Part::Auction);
    }
    if smp.casino.owns(uuid, window) {
        return Some(Part::Gambling);
    }
    let trade = smp.trades.trade_of(uuid);
    trade
        .and_then(|t| t.side_of(uuid).map(|me| t.sides[me].window))
        .filter(|&w| open(w))
        .map(|_| Part::Trades)
}

/// Parts turned off or on by `/smp`: what was under way in those turned off
/// stops (trades end with nothing moved, menus close, teleports waiting are
/// called off, sidebars and nicknames are taken away), the other operators
/// on are told, and the change is in the server's log and `audit.log`.
fn switched(
    game: &mut Game<'_>,
    smp: &mut Smp,
    me: &Player,
    players: &[NativeServerPlayer],
    changed: smp_switch::Changed,
    now: i64,
    mut out: Vec<Out>,
) -> Vec<Out> {
    let names = |ps: &[Part]| ps.iter().map(|p| p.name()).collect::<Vec<_>>().join(", ");
    let reason = line_reason(&smp.switches, &changed);
    if !changed.off.is_empty() || !changed.on.is_empty() {
        // The chat box stops offering what is off, and offers what came back.
        game.h.commands().refresh_commands();
    }
    for (verb, parts) in [("off", &changed.off), ("on", &changed.on)] {
        if parts.is_empty() {
            continue;
        }
        log::warn!("[smp] {} turned {verb}: {}{reason}", me.name, names(parts));
        if let Ok(e) = &mut smp.economy
            && let Err(err) = e.record(serde_json::json!({
                "time": now,
                "kind": format!("switch_{verb}"),
                "by": if me.uuid == 0 { me.name.clone() } else { smp_store::uuid_string(me.uuid) },
                "parts": parts.iter().map(|p| p.name()).collect::<Vec<_>>(),
                "reason": reason.trim_start_matches(": "),
            }))
        {
            log::error!("[smp] {err}");
        }
        for p in players
            .iter()
            .filter(|p| p.uuid != me.uuid && perm_glue::has(game.h, p.uuid, May::Switch))
        {
            out.push(Out::Tell(
                p.uuid,
                format!("[SMP] {} turned {verb}: {}{reason}", me.name, names(parts)),
            ));
        }
    }
    for part in changed.off {
        match part {
            Part::Trades => {
                let sides: Vec<u128> = smp.trades.open.iter().map(|t| t.sides[0].uuid).collect();
                for uuid in sides {
                    let (o, acts) = smp.trades.end(uuid, "trading was turned off");
                    out.extend(o);
                    act(game, smp, acts);
                }
            }
            Part::Market => {
                let open: Vec<u128> = smp
                    .shop
                    .views
                    .keys()
                    .chain(smp.market_menus.views.keys())
                    .chain(smp.order_menus.keys())
                    .chain(smp.sell_boxes.keys())
                    .copied()
                    .collect();
                for u in open {
                    if game.is_local_player(u) {
                        game.native_close_menu(u);
                    } else {
                        smp.region.menu_closes.insert(u);
                    }
                }
                smp.sync_region_work();
            }
            Part::Auction => {
                let open: Vec<u128> = smp
                    .auction
                    .as_ref()
                    .map(|a| {
                        a.views
                            .keys()
                            .chain(smp.navigation.listing_forms.keys())
                            .copied()
                            .collect()
                    })
                    .unwrap_or_default();
                for u in open {
                    if game.is_local_player(u) {
                        game.native_close_menu(u);
                    } else {
                        smp.region.menu_closes.insert(u);
                    }
                }
                smp.sync_region_work();
            }
            // A round under way still ends and is paid when its menu closes
            // (`menu_clicked` closes it at the next click).
            Part::Gambling => {}
            Part::Places => {
                for (uuid, _) in smp.rtp_menus.drain() {
                    if game.is_local_player(uuid) {
                        game.native_close_menu(uuid);
                    } else {
                        smp.region.menu_closes.insert(uuid);
                    }
                }
                smp.sync_region_work();
                if let Ok(p) = &mut smp.places {
                    for t in std::mem::take(&mut p.pending) {
                        out.push(Out::Tell(
                            t.uuid,
                            "Teleport called off: teleporting was turned off.".into(),
                        ));
                    }
                }
            }
            Part::Claims => {
                // Homes can be set anywhere meanwhile: check them again once claims are back.
                if let Ok(c) = &mut smp.claims {
                    c.mark_homes_dirty();
                }
                for (uuid, _) in smp.claim_menus.drain() {
                    if game.is_local_player(uuid) {
                        game.native_close_menu(uuid);
                    } else {
                        smp.region.menu_closes.insert(uuid);
                    }
                }
                // `process_region_work` clears before it draws: a queued refresh would bring the walls back.
                smp.region.borders.clear();
                for uuid in smp.shows.iter().copied().collect::<Vec<_>>() {
                    if game.is_local_player(uuid) {
                        border_glue::clear(game.h, uuid);
                    } else {
                        smp.region.border_clears.insert(uuid);
                    }
                }
                smp.sync_region_work();
            }
            Part::Board => {
                if let Ok(b) = &mut smp.board {
                    b.forget();
                }
                let blank = Text::literal("");
                for p in players {
                    game.native_sidebar(p.uuid, None);
                    game.native_tab_list(p.uuid, &blank, &blank);
                }
            }
            Part::Nicks => {
                for uuid in std::mem::take(&mut smp.nicks_shown) {
                    game.native_set_nickname(uuid, None);
                }
            }
            Part::Presence => {
                smp.region.afk_kicks.clear();
                if let Ok(pr) = &mut smp.presence {
                    PENDING_SLEEP
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .extend(pr.pause());
                }
            }
            Part::Economy | Part::Chat | Part::Teams => {}
        }
    }
    // Team claim trust and friendly-fire follow the switch (the chat box too: `refresh_commands` above).
    teams::sync_trust(smp);
    reconcile_homes(smp);
    BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
    out
}

/// `: why` of the parts just turned off (as `switches.json` has it), or "".
fn line_reason(switches: &Switches, changed: &smp_switch::Changed) -> String {
    changed
        .off
        .first()
        .and_then(|&p| switches.why(p))
        .filter(|r| !r.is_empty())
        .map(|r| format!(": {r}"))
        .unwrap_or_default()
}

/// A native menu closed: a trade's ends, nothing moved.
pub(crate) fn menu_closed(game: &mut Game<'_>, uuid: u128, window: i32) {
    let Some(dir) = game.native_world_dir() else {
        return;
    };
    let mut guard = state(dir.join(smp_store::DIR), &*game.h);
    let smp = guard.as_mut().expect("opened");
    if smp
        .loaders
        .menus
        .get(&uuid)
        .is_some_and(|v| v.window == window)
    {
        smp.loaders.menus.remove(&uuid);
        return;
    }
    if smp
        .order_menus
        .get(&uuid)
        .is_some_and(|v| v.window == window)
    {
        trading::reset(smp, uuid);
        return;
    }
    if listing::owns(smp, uuid, window) {
        trading::reset(smp, uuid);
        return;
    }
    if sell::owns(smp, uuid, window) {
        sell::closed(game, smp, uuid);
        return;
    }
    if smp.guide_menus.get(&uuid).is_some_and(|m| m.0 == window) {
        smp.guide_menus.remove(&uuid);
        return;
    }
    if smp.rtp_menus.get(&uuid) == Some(&window) {
        smp.rtp_menus.remove(&uuid);
        return;
    }
    if smp.claim_menus.get(&uuid) == Some(&window) {
        smp.claim_menus.remove(&uuid);
        return;
    }
    if smp
        .shop
        .views
        .get(&uuid)
        .is_some_and(|v| v.0 == Some(window))
    {
        smp.shop.views.remove(&uuid);
        return;
    }
    if smp
        .market_menus
        .views
        .get(&uuid)
        .is_some_and(|v| v.0 == Some(window))
    {
        trading::reset(smp, uuid);
        return;
    }
    if let Some(a) = &mut smp.auction
        && a.views.get(&uuid).is_some_and(|v| v.0 == Some(window))
    {
        trading::reset(smp, uuid);
        return;
    }
    // A round under way carries on and is paid all the same.
    if smp.casino.closed(uuid, window, crate::now_ms()) {
        return;
    }
    let Some(t) = smp.trades.trade_of(uuid) else {
        return;
    };
    let me = t.side_of(uuid).expect("found");
    if t.sides[me].window != Some(window) {
        return;
    }
    let why = format!("{} closed the trade", t.sides[me].name);
    let (out, acts) = smp.trades.end(uuid, &why);
    act(game, smp, acts);
    drop(guard);
    show(game, out);
}

/// Plain, unquarantined items of `item` in `uuid`'s main inventory; 0 while any non-plain
/// or quarantined stack of `item` is carried (matching `MenuBag::count`, since `clear` could
/// take a named, damaged, or quarantined stack).
fn menu_bag_count(g: &Game<'_>, uuid: u128, item: &str) -> u32 {
    let all = g.native_player_stacks(uuid).unwrap_or_default();
    let main_rows: Vec<(String, u32, bool, bool)> = all
        .iter()
        .take(MAIN)
        .flatten()
        .map(|s| (g.item_id(s), s.count(), plain(s), s.held_in_quarantine()))
        .collect();
    let all_rows: Vec<(String, bool, bool)> = all
        .iter()
        .flatten()
        .map(|s| (g.item_id(s), plain(s), s.held_in_quarantine()))
        .collect();
    menu_sellable_count(
        main_rows
            .iter()
            .map(|(id, n, p, q)| (id.as_str(), *n, *p, *q)),
        all_rows.iter().map(|(id, p, q)| (id.as_str(), *p, *q)),
        item,
    )
}

/// A player's items outside their command (a click in a menu): read from
/// their inventory, moved by the console's `clear` and `give`, each move
/// measured on the inventory before and after.
struct MenuBag<'a, 'g> {
    game: &'a mut Game<'g>,
    uuid: u128,
    name: String,
}

/// Why a stack clicked in `/shop` cannot be sold to the market, if it cannot.
fn shop_stack_rejection(is_plain: bool, quarantined: bool) -> Option<&'static str> {
    if quarantined {
        Some("That stack is quarantined and can't be sold.")
    } else if !is_plain {
        Some("The market only takes plain items (not worn, named or enchanted).")
    } else {
        None
    }
}

/// Carried plain, unquarantined stacks aggregated by item id.
fn menu_carried<'a>(
    items: impl IntoIterator<Item = (&'a str, u32, bool, bool)>,
) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = Vec::new();
    for (id, count, is_plain, quarantined) in items {
        if !is_plain || quarantined {
            continue;
        }
        match out.iter_mut().find(|(i, _)| i == id) {
            Some((_, n)) => *n += count,
            None => out.push((id.to_owned(), count)),
        }
    }
    out
}

/// How many of `target` `MenuBag` may sell via `/clear`: 0 if any carried slot
/// (including armor/offhand) holds a non-plain or quarantined stack of `target`,
/// since `/clear` removes by item id only.
fn menu_sellable_count<'a>(
    main_items: impl IntoIterator<Item = (&'a str, u32, bool, bool)>,
    all_items: impl IntoIterator<Item = (&'a str, bool, bool)>,
    target: &str,
) -> u32 {
    if all_items
        .into_iter()
        .any(|(id, is_plain, quarantined)| id == target && (!is_plain || quarantined))
    {
        return 0;
    }
    main_items
        .into_iter()
        .filter(|(id, _, is_plain, quarantined)| *id == target && *is_plain && !*quarantined)
        .map(|(_, count, _, _)| count)
        .sum()
}

impl MenuBag<'_, '_> {
    fn all_stacks(&self) -> Vec<Option<ItemStack>> {
        self.game
            .native_player_stacks(self.uuid)
            .unwrap_or_default()
    }
    fn stacks(&self) -> Vec<Option<ItemStack>> {
        self.all_stacks().into_iter().take(MAIN).collect()
    }
    /// Every stack of `item`, plain or not (`clear` takes any).
    fn total(&self, item: &str) -> u32 {
        self.stacks()
            .iter()
            .flatten()
            .filter(|s| self.game.item_id(s) == item)
            .map(|s| s.count())
            .sum()
    }
}

impl Bag for MenuBag<'_, '_> {
    fn held(&self) -> Option<(String, u32, bool)> {
        None
    }
    fn carried(&self) -> Vec<(String, u32)> {
        let stacks = self.stacks();
        let rows: Vec<(String, u32, bool, bool)> = stacks
            .iter()
            .flatten()
            .map(|s| {
                (
                    self.game.item_id(s),
                    s.count(),
                    plain(s),
                    s.held_in_quarantine(),
                )
            })
            .collect();
        menu_carried(rows.iter().map(|(id, n, p, q)| (id.as_str(), *n, *p, *q)))
    }
    /// The plain, unquarantined ones; none while a named, worn or quarantined
    /// one is carried, which `clear` could take in their place.
    fn count(&mut self, item: &str) -> u32 {
        menu_bag_count(self.game, self.uuid, item)
    }
    fn take(&mut self, item: &str, count: u32) -> u32 {
        if !smp_market::valid_id(item) || count == 0 {
            return 0;
        }
        let before = self.total(item);
        self.game
            .native_run_command(&format!("clear {} {item} {count}", self.name));
        before.saturating_sub(self.total(item))
    }
    fn room(&mut self, item: &str) -> u32 {
        self.stacks()
            .iter()
            .map(|s| match s {
                None => smp_shop::STACK,
                Some(s) if self.game.item_id(s) == item && plain(s) && !s.held_in_quarantine() => {
                    smp_shop::STACK.saturating_sub(s.count())
                }
                Some(_) => 0,
            })
            .sum()
    }
    /// What doesn't fit (`room` counts 64 a stack) falls at the player's
    /// feet for them, as `give` does: given all the same.
    fn give(&mut self, item: &str, count: u32) -> u32 {
        if !smp_market::valid_id(item) || count == 0 {
            return 0;
        }
        let line = format!("give {} {item} {count}", self.name);
        if self.game.native_run_command(&line) {
            count
        } else {
            0
        }
    }
}

impl smp_auction::Hand for MenuBag<'_, '_> {
    fn held_whole(&self) -> Option<Result<smp_auction::Whole, String>> {
        None
    }
    fn take_held(
        &mut self,
        _held: &smp_auction::Whole,
        _count: u32,
    ) -> Result<smp_auction::Whole, String> {
        Err("Those items couldn't be taken.".into())
    }
    fn fits(&mut self, w: &smp_auction::Whole) -> bool {
        let Some(stack) = decode_stack(self.game, &w.data) else {
            return false;
        };
        if tracked_listing(self.game, &stack) {
            return tracked_delivery_slot(self.game, self.uuid, &stack).is_some();
        }
        let max = self
            .game
            .max_stack_size(&self.game.item_id(&stack))
            .unwrap_or(64)
            .max(1);
        fits_in(&self.stacks(), &stack, max)
    }
    fn give_whole(&mut self, w: &smp_auction::Whole) -> Option<smp_auction::Whole> {
        give_whole_to(self.game, self.uuid, w)
    }
}

/// The shop menu's cells as items.
fn shop_items(g: &Game<'_>, smp: &Smp, uuid: u128) -> Vec<Option<ItemStack>> {
    let economy = smp.economy.as_ref().ok();
    let money = |n: i64| economy.map_or_else(|| n.to_string(), |e| e.money(n));
    let config = &smp.market.config;
    smp.shop
        .layout(&smp.shop_config, config, uuid)
        .into_iter()
        .enumerate()
        .map(|(slot, cell)| {
            use smp_shop::Cell as C;
            Some(match cell {
                C::Empty => return None,
                C::Filler => g.button(smp_style::icons::FILLER, " ", "gray"),
                C::Category(icon, name, n) => {
                    g.button(&icon, &format!("{name} ({n} items)"), "yellow")
                }
                C::Item(id, price) => {
                    // The live quote, not the configured base price (the
                    // layout's copy), so a 1-coin item whose one-item
                    // quote rounds to 0 takes the "under a coin" label.
                    // The base price only stands in for an item the
                    // market does not trade at all: a sell-only item
                    // whose quote rounds to 0 must still take the live
                    // quote (both sides 0), not its stale base price.
                    let base = smp.market.base(&id);
                    let live = live_prices(smp, uuid, &id);
                    let shown = if base.buy > 0 || base.sell > 0 {
                        live
                    } else {
                        price
                    };
                    g.button(
                        &id,
                        &smp_shop::item_label(&id, shown, base.sell > 0, &money),
                        "white",
                    )
                }
                C::Back => trading::back(g, "Shop"),
                C::Page(target) => trading::arrow(g, slot, target),
                C::SellAll => g.button(
                    "minecraft:hopper",
                    "Sell everything the market buys",
                    "green",
                ),
                C::Help => g.button(smp_style::icons::HELP, smp_shop::HELP_TEXT, "white"),
            })
        })
        .collect()
}

/// A click in a player's shop menu: a page, a purchase or a sale, then the
/// menu shows the new balance and limits.
fn shop_clicked(game: &mut Game<'_>, smp: &mut Smp, uuid: u128, slot: i32, shift: bool) {
    use smp_shop::Click;
    let Some(p) = game
        .native_server_players()
        .into_iter()
        .find(|p| p.uuid == uuid)
    else {
        return;
    };
    let me = Player {
        uuid,
        name: p.name.clone(),
        may: Grants::NONE,
    };
    // A click on a stack of the player's own sells it; one on the menu is
    // the shop's.
    let (sale, click) = match native_menu_inventory_slot(smp_shop::SIZE, slot) {
        Some(i) => match game
            .native_player_stacks(uuid)
            .and_then(|s| s.get(i).cloned().flatten())
        {
            Some(s) => {
                if let Some(why) = shop_stack_rejection(plain(&s), s.held_in_quarantine()) {
                    tell(game, uuid, vec![Out::Error(why.into())]);
                    return;
                }
                (Some((game.item_id(&s), s.count())), Click::Nothing)
            }
            None => return,
        },
        None => match usize::try_from(slot) {
            Ok(s) => (
                None,
                smp.shop
                    .click(&smp.shop_config, &smp.market.config, uuid, s, shift),
            ),
            Err(_) => return,
        },
    };
    match (&sale, &click) {
        (None, Click::Nothing) => return,
        _ => {}
    }
    let mut out = Vec::new();
    let moves = sale.is_some() || matches!(click, Click::Buy(..) | Click::SellAll);
    if moves && !matches!(p.game_mode, 0 | 2) {
        out.push(Out::Error(
            "The market trades only with players in survival or adventure mode.".into(),
        ));
    } else if moves {
        let Ok(economy) = &mut smp.economy else {
            let why = "The economy is off: its file can't be read (see the server log).";
            tell(game, uuid, vec![Out::Error(why.into())]);
            return;
        };
        economy.now = crate::now_ms();
        economy.seen(uuid, &me.name);
        let mut bag = MenuBag {
            game: &mut *game,
            uuid,
            name: me.name.clone(),
        };
        let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
        let now = economy.now;
        out = match (sale, click) {
            (Some((id, n)), _) => {
                smp.market
                    .sell_guarded(economy, &me, &mut bag, &[&id, &n.to_string()], now, played)
            }
            (None, Click::Buy(id, n)) => {
                smp.market
                    .buy(economy, &me, &mut bag, &[&id, &n.to_string()])
            }
            _ => smp
                .market
                .sell_guarded(economy, &me, &mut bag, &["all"], now, played),
        };
        // The menu shows the balance.
        out.retain(|o| !o.plain().starts_with("Balance: "));
    }
    let items = shop_items(game, smp, uuid);
    game.native_set_menu_items(uuid, items);
    tell(game, uuid, out);
}

/// The first map id of the market's charts: two per item (24 h, 7 days),
/// far above any map a world makes.
const CHART_MAPS: i32 = 1_900_000_000;

/// Files the SMP writes from threads (the prices, the web page): one at a
/// time, as each goes through the same temporary name.
static WRITES: Mutex<()> = Mutex::new(());

/// `value` written as compact JSON by a thread, after the one before.
fn write_later<T: serde::Serialize + Send + 'static>(path: PathBuf, value: T) {
    std::thread::spawn(move || {
        let _one = WRITES.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = smp_store::write_json_compact(&path, &value) {
            log::warn!("[smp] {e}");
        }
    });
}

/// A change in percent as a coloured line part: `▲ 2.4%` green, `▼` red.
fn change_line(label: &str, change: Option<f64>) -> (String, &'static str) {
    match change {
        Some(c) if c >= 0.05 => (format!("{label} {}", smp_market_prices::arrow(c)), "green"),
        Some(c) if c <= -0.05 => (format!("{label} {}", smp_market_prices::arrow(c)), "red"),
        Some(_) => (format!("{label} unchanged"), "gray"),
        None => (format!("{label} –"), "gray"),
    }
}

fn live_prices(smp: &Smp, uuid: u128, id: &str) -> smp_market::Price {
    let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
    smp.market
        .unit_prices(smp.economy.as_ref().ok(), uuid, id, played)
}

fn refresh_popular(smp: &mut Smp, now: i64) {
    let Ok(e) = &smp.economy else { return };
    // Counted again each hour, and when a replay of the audit comes in.
    let seen = (now / 3_600_000, e.popular_generation());
    if smp.market_menus.popular_seen != Some(seen) {
        smp.market_menus.popular = e
            .popular_items()
            .map(|(item, count)| (item.to_owned(), count))
            .collect();
        smp.market_menus.popular_seen = Some(seen);
    }
}

fn active_items(smp: &Smp, now: i64) -> smp_market_menu::ActiveItems<'_> {
    smp.economy
        .as_ref()
        .ok()
        .filter(|_| smp.market.config.orders.enabled)
        .map(|e| e.orders.priced_summaries(&smp.market, now))
        .unwrap_or_default()
}

fn market_prices(
    g: &mut Game<'_>,
    smp: &Smp,
    who: u128,
    page: &smp_market_menu::Page,
) -> smp_market_menu::Prices {
    use smp_market_menu::{Filter, Page, Sort, categories};
    let prefs = smp.market_menus.prefs_of(who);
    let mut prices = smp_market_menu::Prices::default();
    if let Page::Quantity(id, false) | Page::QuickOffer(id) = page {
        prices.held = g.native_count_items(id);
    }
    if !page.browsing() {
        return prices;
    }
    if prefs.filter == Filter::Owned {
        g.acting = Some(who);
        prices.owned = g
            .native_carried_items()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
    }
    if loaders::enabled(smp) {
        let id = smp_market::LOADER;
        prices.live.insert(
            id.into(),
            smp_market::Price {
                buy: smp.loaders.config.purchase_price.into(),
                sell: 0,
            },
        );
        if prefs.filter == Filter::Owned
            && g.native_player_stacks(who)
                .is_some_and(|slots| slots.iter().flatten().any(loaders::marked))
        {
            prices.owned.insert(id.into());
        }
    }
    // Only price and demand sorts need data beyond this page's visible tiles.
    if !page.listing()
        || (prefs.filter.player_trades() && prefs.sort != Sort::Demand)
        || !matches!(prefs.sort, Sort::Lowest | Sort::Highest | Sort::Demand)
    {
        return prices;
    }
    let now = smp
        .economy
        .as_ref()
        .map_or_else(|_| crate::now_ms(), |e| e.now);
    let ids = match page {
        Page::Categories(_)
        | Page::Item(..)
        | Page::Options
        | Page::Quantity(..)
        | Page::QuickOffer(_)
        | Page::ConfirmInstant(..) => unreachable!(),
        Page::Favorites(_) => smp
            .market_menus
            .favorites(who)
            .filter(|id| smp.market.config.items.contains_key(*id))
            .cloned()
            .collect(),
        Page::Category(c, _) => categories(&smp.shop_config, &smp.market.config, false)
            .into_iter()
            .nth(*c)
            .map(|c| c.2)
            .unwrap_or_default(),
        Page::Search(_) => smp.market.config.items.keys().cloned().collect(),
    };
    if prefs.sort == Sort::Demand {
        prices.demand.extend(
            ids.iter()
                .filter(|id| prefs.filter != Filter::Owned || prices.owned.contains(*id))
                .filter(|id| {
                    !matches!(page, Page::Search(_)) || smp_market_menu::matches(id, &prefs.query)
                })
                .filter_map(|id| {
                    let bought = smp.market.bought_24h(id, now);
                    (bought > 0).then(|| (id.clone(), bought))
                }),
        );
    }
    if matches!(prefs.sort, Sort::Lowest | Sort::Highest) && !prefs.filter.player_trades() {
        let economy = smp.economy.as_ref().ok();
        let own;
        let best = match (&smp.best_offers, economy) {
            (Some(shared), _) => Some(shared),
            (None, Some(e)) => {
                own = e.orders.best_offers(e.now);
                Some(&own)
            }
            (None, None) => None,
        };
        let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
        prices.live.extend(
            ids.into_iter()
                .filter(|id| prefs.filter != Filter::Owned || prices.owned.contains(id))
                .filter(|id| {
                    !matches!(page, Page::Search(_)) || smp_market_menu::matches(id, &prefs.query)
                })
                .map(|id| {
                    let price = match economy.zip(best) {
                        Some((e, best)) => smp.market.unit_prices_over(e, best, who, &id, played),
                        None => live_prices(smp, who, &id),
                    };
                    (id, price)
                }),
        );
    }
    prices
}

/// A refresh that changes any action gets a new window generation.
fn refresh_market_items(game: &mut Game<'_>, smp: &mut Smp, who: u128, now: i64) {
    if let Some((Some(_), page)) = smp.market_menus.views.get(&who).cloned() {
        let out = open_market_page(game, smp, who, page, now);
        tell(game, who, out);
    }
}

fn market_auction_count(smp: &Smp, id: &str, now: i64) -> usize {
    trading::auctions(smp).map_or(0, |a| a.live_count(id, now))
}

fn market_items(
    g: &mut Game<'_>,
    smp: &mut Smp,
    who: u128,
    now: i64,
    page: &mut smp_market_menu::Page,
) -> (Vec<Option<ItemStack>>, String) {
    use smp_market_menu::{Cell as C, Filter, Page, Sort};
    use smp_style::Span;
    use trading as ui;
    let e = smp.economy.as_ref().unwrap();
    g.acting = Some(who);
    let mut prices = market_prices(g, smp, who, page);
    if let Page::Item(id, ..) = page {
        prices.live.insert(id.clone(), live_prices(smp, who, id));
    }
    let active = if page.listing() {
        active_items(smp, now)
    } else {
        Default::default()
    };
    let (mut cells, title) =
        smp.market_menus
            .snapshot(&smp.shop_config, &smp.market, who, &active, &prices, page);
    if let Page::Item(id, ..) = page {
        smp_market_menu::Menus::show_auctions(&mut cells, market_auction_count(smp, id, now));
    }
    let prefs = smp.market_menus.prefs_of(who);
    let parent = smp.navigation.parent(who).map(|p| p.label(smp));
    let mut quotes = HashMap::new();
    let mut items = vec![None; cells.len()];
    for (slot, cell) in cells.iter_mut().enumerate() {
        items[slot] = Some(match cell.clone() {
            C::Empty => continue,
            C::Filler if page.browsing() => ui::divider(g),
            C::Filler => ui::pane(g),
            C::Back => match &parent {
                Some(label) => ui::back(g, label),
                // Opened by command: Esc closes it, so there is no button.
                None => {
                    *cell = C::Filler;
                    if page.browsing() {
                        ui::divider(g)
                    } else {
                        ui::pane(g)
                    }
                }
            },
            C::Page(target) => ui::arrow(g, slot, target),
            C::Catalog(tab) => ui::catalog(g, tab, "All Items"),
            C::Auctions(count) => g.button(
                smp_style::icons::MONEY,
                &format!("Auctions · {count}"),
                "gold",
            ),
            C::Mine => ui::mine_orders(g, e, who, ui::auctions(smp)),
            C::Claim(_) => {
                let auctions = ui::auctions(smp);
                *cell = C::Claim(ui::has_mail(e, auctions, who));
                ui::order_claim(g, e, auctions, who, false)
            }
            C::Favorites => g.button("minecraft:nether_star", "Favorites", "yellow"),
            C::EmptyFavorites => g.with_lore(
                g.button("minecraft:nether_star", "No favorites yet", "yellow"),
                &[("Right-click an item to favorite it".into(), "gray")],
            ),
            C::Search(query) => ui::search(g, &query),
            C::Options => g.with_lore(
                g.button("minecraft:hopper", "Filter & Sort", "white"),
                &[
                    (prefs.filter.name().into(), "gray"),
                    (prefs.sort.name().into(), "gray"),
                ],
            ),
            C::Filter(filter) => {
                let options = Filter::choices(smp.market.config.orders.enabled);
                let names: Vec<_> = options.iter().map(|f| f.name()).collect();
                let selected = options
                    .iter()
                    .position(|f| *f == filter)
                    .unwrap_or_default();
                ui::cycle(g, "Filter", &names, selected)
            }
            C::Sort(sort) => {
                let choices = Sort::choices(smp.market.config.orders.enabled);
                let names: Vec<_> = choices.iter().map(|s| s.name()).collect();
                let selected = choices.iter().position(|s| *s == sort).unwrap_or_default();
                ui::cycle(g, "Sort", &names, selected)
            }
            C::NoResults => g.with_lore(
                g.button("minecraft:paper", "No matching items", "gray"),
                &[("Reset filters".into(), "aqua")],
            ),
            C::Item(id) if id == smp_market::LOADER => loaders::catalog_icon(g, smp, who),
            C::Item(id) | C::Detail(id) => {
                let pinned = smp
                    .market_menus
                    .profiles
                    .get(&who)
                    .is_some_and(|p| p.favorites.contains(&id));
                let name = smp_market::title_name(&id);
                let mut title = vec![Span::new(&name, "white")];
                if pinned {
                    title.push(Span::new(" ★", "gold"));
                }
                let mut lines = Vec::new();
                let each = |value| (value > 0).then(|| format!("{}c", Economy::number(value)));
                let mut quote = |label: &str, value: Option<String>, color| {
                    if let Some(value) = value {
                        lines.push(vec![
                            Span::new(format!("{label} "), "gray"),
                            Span::new(value, color),
                        ]);
                    }
                };
                if matches!(cell, C::Item(_)) && prefs.filter.player_trades() {
                    let book = &active[id.as_str()];
                    if prefs.filter != Filter::Buying {
                        quote("Players selling", each(book.asks.best), "red");
                    }
                    if prefs.filter != Filter::Selling {
                        quote("Players buying", each(book.bids.best), "green");
                    }
                } else {
                    let live = prices
                        .live
                        .get(&id)
                        .copied()
                        .unwrap_or_else(|| live_prices(smp, who, &id));
                    quote("Buy", each(live.buy), "red");
                    let sell = each(live.sell).or_else(|| smp.market.sell_fraction(&id));
                    quote("Sell", sell, "green");
                }
                if lines.is_empty() {
                    lines.push(vec![Span::new("No instant trades", "gray")]);
                }
                if matches!(cell, C::Item(_))
                    && prefs.sort == Sort::Demand
                    && smp.market.config.orders.enabled
                {
                    let bought = prices
                        .demand
                        .get(&id)
                        .copied()
                        .unwrap_or_else(|| smp.market.bought_24h(&id, now));
                    if bought > 0 {
                        let no_asks = active.get(id.as_str()).is_none_or(|s| s.asks.count == 0);
                        let mut demand_line = vec![Span::new(
                            format!("24h demand · {} bought", Economy::number(bought as i64)),
                            if no_asks { "gold" } else { "gray" },
                        )];
                        if no_asks {
                            demand_line.push(Span::new(" · No player offers", "yellow"));
                        }
                        lines.push(demand_line);
                    }
                }
                if matches!(page, Page::Item(..) | Page::Favorites(_)) {
                    lines.push(vec![Span::new(
                        if pinned {
                            "Right-click to unfavorite"
                        } else {
                            "Right-click to favorite"
                        },
                        "gray",
                    )]);
                }
                g.trade_tooltip(g.button(&id, &name, "white"), &title, &lines)
            }
            C::Instant(buy) => {
                let Page::Item(id, ..) = page else {
                    unreachable!()
                };
                let live = prices.live[id.as_str()];
                if buy {
                    let button = g.button(smp_style::icons::CONFIRM, "Buy Instantly", "green");
                    if live.buy > 0 {
                        g.with_lore(
                            button,
                            &[(format!("{}c each", Economy::number(live.buy)), "gray")],
                        )
                    } else {
                        button
                    }
                } else {
                    let have = g.native_count_items(id);
                    let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
                    match orders::sell_instant_status(smp, who, id, have, played) {
                        Ok((qty, total)) => {
                            let button =
                                g.button(smp_style::icons::REJECT, "Sell Instantly", "red");
                            let line = if live.sell > 0 {
                                format!("{}c each", Economy::number(live.sell))
                            } else {
                                format!(
                                    "Sell {} for {}c",
                                    Economy::number(qty.into()),
                                    Economy::number(total)
                                )
                            };
                            g.with_lore(button, &[(line, "gray")])
                        }
                        Err(reason) => {
                            *cell = C::Filler;
                            g.with_lore(
                                g.button("minecraft:gray_concrete", "Sell Instantly", "gray"),
                                &reason,
                            )
                        }
                    }
                }
            }
            C::Create(buy) => {
                let Page::Item(id, ..) = page else {
                    unreachable!()
                };
                let base = smp.market.base(id);
                let why = if base.buy <= 0 && base.sell <= 0 {
                    Some("No Market price for this item.")
                } else if !GameBag::new(g).stackable(id) {
                    Some("Use /ah for unique items.")
                } else if !buy && g.native_count_items(id) == 0 {
                    Some("You don't have any in your inventory.")
                } else {
                    None
                };
                let icon = orders::order_banner(buy);
                let (name, color) = if buy {
                    ("Buy Order", "green")
                } else {
                    ("Sell Offer", "red")
                };
                if let Some(reason) = why {
                    *cell = C::Filler;
                    g.with_lore(
                        g.button("minecraft:gray_banner", name, "gray"),
                        &[(reason.into(), "gray")],
                    )
                } else {
                    let best = e.orders.tiers(&smp.market, id, buy, who, now, 1);
                    let button = g.button(icon, name, color);
                    if !buy {
                        let have = g.native_count_items(id);
                        let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
                        if let Some(q) =
                            smp.market.quick_offer_quote(e, who, id, have, played, None)
                        {
                            let mut price = vec![Span::new(
                                format!("{}c each", Economy::number(q.unit_price)),
                                "gray",
                            )];
                            if q.gain_percent > 0 {
                                price.push(Span::new(format!(" (+{}%)", q.gain_percent), "green"));
                            }
                            let lines =
                                vec![price, vec![Span::new("Right-click: quick list", "gray")]];
                            g.trade_tooltip(button, &[Span::new(name, color)], &lines)
                        } else if let Some((price, _, _)) = best.first() {
                            g.with_lore(
                                button,
                                &[(
                                    format!("Lowest offer · {}c", Economy::number(*price)),
                                    "gray",
                                )],
                            )
                        } else {
                            button
                        }
                    } else if let Some((price, _, _)) = best.first() {
                        g.with_lore(
                            button,
                            &[(format!("Top bid · {}c", Economy::number(*price)), "gray")],
                        )
                    } else {
                        button
                    }
                }
            }
            C::Buy(..) | C::Sell(..) | C::SellAll(_) | C::QuickOffer(..) | C::QuickOfferAll(_) => {
                let (stack, quote) = orders::market_button(g, smp, who, cell);
                if let Some(button) = quote {
                    quotes.insert(slot, button);
                } else {
                    *cell = C::Filler;
                }
                stack
            }
            C::CustomQuantity => match page {
                Page::Quantity(_, true) => g.with_lore(
                    g.button("minecraft:oak_sign", "Custom Quantity", "white"),
                    &[("Enter any amount".into(), "gray")],
                ),
                Page::Quantity(id, false) | Page::QuickOffer(id) => {
                    let have = g.native_count_items(id);
                    if have == 0 {
                        *cell = C::Filler;
                        g.with_lore(
                            g.button("minecraft:gray_concrete", "Custom Quantity", "gray"),
                            &[("None in inventory".into(), "gray")],
                        )
                    } else {
                        g.with_lore(
                            g.button("minecraft:oak_sign", "Custom Quantity", "white"),
                            &[(
                                format!("{} available", Economy::number(have.into())),
                                "gray",
                            )],
                        )
                    }
                }
                Page::ConfirmInstant(_, _, qty) => g.with_lore(
                    g.button("minecraft:oak_sign", "Change Quantity", "white"),
                    &[(
                        format!("Current · {}", Economy::number((*qty).into())),
                        "aqua",
                    )],
                ),
                _ => unreachable!(),
            },
            C::Book => {
                let Page::Item(id, ..) = page else {
                    unreachable!()
                };
                if e.orders.entries(now).any(|(_, order)| order.item == *id) {
                    g.button("minecraft:book", "Order Book", "white")
                } else {
                    *cell = C::Filler;
                    g.with_lore(
                        g.button("minecraft:book", "Order Book", "gray"),
                        &[("No active player orders".into(), "gray")],
                    )
                }
            }
            C::Chart(id) => {
                let mut lines = vec![];
                for (label, minutes) in [("1h", 60), ("24h", 1440)] {
                    if let Some(delta) = smp.market.change(&id, now, minutes) {
                        lines.push(change_line(label, Some(delta)));
                    }
                }
                let volume = smp.market.volume(&id, now, 24);
                if volume > 0 {
                    lines.push((format!("{volume} traded in 24h"), "gray"));
                }
                let traders = e.popular(&id);
                if traders > 0 {
                    let noun = if traders == 1 { "trader" } else { "traders" };
                    lines.push((format!("{traders} {noun} this week"), "gray"));
                }
                lines.push(("Left-click 24H · Right-click 7D".into(), "aqua"));
                g.with_lore(
                    g.button("minecraft:filled_map", "Price Chart", "white"),
                    &lines,
                )
            }
        });
    }
    smp.market_menus.shown.insert(who, cells);
    smp.quotes.insert(who, quotes);
    (items, title)
}

/// The three biggest risers and fallers over 24 h (at least 1%).
fn movers(smp: &Smp, now: i64) -> Vec<(String, &'static str)> {
    let mut moves: Vec<(String, f64)> = smp
        .market
        .config
        .items
        .keys()
        .filter_map(|id| {
            Some((
                smp_market::title_name(id),
                smp.market.change(id, now, 24 * 60)?,
            ))
        })
        .filter(|(_, c)| c.abs() >= 1.0)
        .collect();
    moves.sort_by(|a, b| b.1.total_cmp(&a.1));
    let up = moves.iter().filter(|m| m.1 > 0.0).take(3);
    let down = moves.iter().rev().filter(|m| m.1 < 0.0).take(3);
    up.map(|(n, c)| (format!("{n} {}", smp_market_prices::arrow(*c)), "green"))
        .chain(down.map(|(n, c)| (format!("{n} {}", smp_market_prices::arrow(*c)), "red")))
        .collect()
}

/// `/market [item]`: the menu, on its first page or the item's.
fn open_market(game: &mut Game<'_>, smp: &mut Smp, me: &Player, line: &str, now: i64) -> Vec<Out> {
    if !smp.market.config.enabled {
        return vec![Out::Error("The market is closed.".into())];
    }
    if smp.in_trade(me.uuid) {
        return vec![Out::Error("Finish or cancel your trade first.".into())];
    }
    use smp_market_menu::Page;
    use trading::Frame;
    let who = me.uuid;
    trading::reset(smp, who);
    let Ok(e) = &mut smp.economy else {
        return vec![smp_style::error("Economy unavailable.")];
    };
    e.now = now;
    e.seen(who, &me.name);
    refresh_popular(smp, now);
    let mut page = Page::Search(0);
    let mut args = line.split_whitespace().skip(1);
    if let Some(item) = args.next() {
        if item == "search" {
            let from = Frame::MarketCommand(page, smp.market_menus.prefs_of(who));
            return from.search_command(game, smp, who, &args.collect::<Vec<_>>().join(" "));
        }
        if matches!(item, "chunk_loader" | smp_market::LOADER) {
            return match loaders::offer(game, smp, who, None) {
                Ok(()) => vec![],
                Err(error) => vec![Out::Error(error)],
            };
        }
        let id = smp_market::item_id(item);
        let prices = market_prices(game, smp, who, &Page::Search(0));
        let Some(item_page) = smp.market_menus.page_of(
            &smp.shop_config,
            &smp.market,
            who,
            &id,
            &active_items(smp, now),
            &prices,
        ) else {
            return vec![smp_style::error(format!(
                "The Market doesn't trade {}.",
                smp_market::title_name(&id)
            ))];
        };
        page = item_page;
    }
    open_market_page(game, smp, who, page, now)
}

fn open_market_page(
    game: &mut Game<'_>,
    smp: &mut Smp,
    who: u128,
    mut page: smp_market_menu::Page,
    now: i64,
) -> Vec<Out> {
    trading::retire(smp, who);
    let Ok(e) = &mut smp.economy else {
        return vec![smp_style::error("Economy unavailable.")];
    };
    e.now = now;
    let balance = e.balance(who);
    refresh_popular(smp, now);
    if loaders::enabled(smp)
        && !smp
            .market_menus
            .profiles
            .get(&who)
            .is_some_and(|p| p.loader_favorite_initialized)
    {
        let profile = smp.market_menus.change_profile(who);
        profile.favorites.insert(smp_market::LOADER.into());
        profile.loader_favorite_initialized = true;
    }
    let prefs = smp.market_menus.prefs.entry(who).or_default();
    if !smp.market.config.orders.enabled {
        if prefs.filter.player_trades() {
            prefs.filter = smp_market_menu::Filter::All;
        }
        if matches!(
            prefs.sort,
            smp_market_menu::Sort::Popular | smp_market_menu::Sort::Demand
        ) {
            prefs.sort = smp_market_menu::Sort::Catalog;
        }
    }
    let (items, title) = market_items(game, smp, who, now, &mut page);
    if let Some(window) = game.native_open_menu(
        who,
        page.rows(),
        Text::literal(smp_style::money_title(&title, balance)),
        items,
    ) {
        smp.market_menus.views.insert(who, (Some(window), page));
        vec![]
    } else {
        trading::reset(smp, who);
        vec![smp_style::error("The Market couldn't open.")]
    }
}

fn market_inventory_clicked(
    game: &mut Game<'_>,
    smp: &mut Smp,
    who: u128,
    page: &smp_market_menu::Page,
    from: trading::Frame,
    inv_slot: usize,
) {
    let Some(stack) = game
        .native_player_stacks(who)
        .and_then(|slots| slots.get(inv_slot).cloned().flatten())
    else {
        return;
    };
    if loaders::marked(&stack) {
        if let Err(error) = loaders::offer(game, smp, who, Some(from)) {
            tell(game, who, vec![smp_style::error(error)]);
        }
        return;
    }
    let id = game.item_id(&stack);
    if matches!(page, smp_market_menu::Page::Item(current, ..) if current == &id) {
        return;
    }
    let now = crate::now_ms();
    // An item that isn't traded needs no prices, and a traded one only its category's.
    let category = smp.market.config.items.contains_key(&id).then(|| {
        smp_market_menu::categories(&smp.shop_config, &smp.market.config, loaders::enabled(smp))
            .iter()
            .position(|c| c.2.iter().any(|i| *i == id))
            .unwrap_or(0)
    });
    let prices = category.map_or_else(Default::default, |c| {
        market_prices(game, smp, who, &smp_market_menu::Page::Category(c, 0))
    });
    let Some(item_page) = smp.market_menus.page_of(
        &smp.shop_config,
        &smp.market,
        who,
        &id,
        &active_items(smp, now),
        &prices,
    ) else {
        tell(
            game,
            who,
            vec![smp_style::error(format!(
                "The Market doesn't trade {}.",
                smp_market::title_name(&id)
            ))],
        );
        return;
    };
    smp.navigation.push(who, from);
    let out =
        trading::Frame::Market(item_page, smp.market_menus.prefs_of(who)).open(game, smp, who);
    tell(game, who, out);
}

fn market_clicked(game: &mut Game<'_>, smp: &mut Smp, who: u128, slot: i32, right: bool) {
    use smp_market_menu::{Cell, Click, Page};
    use trading::Frame;
    let Some(player) = game.player_info(who) else {
        return;
    };
    let Ok(slot) = usize::try_from(slot) else {
        return;
    };
    let me = Player {
        uuid: who,
        name: player.name,
        may: Grants::NONE,
    };
    let page = smp.market_menus.views[&who].1.clone();
    let from = Frame::Market(page.clone(), smp.market_menus.prefs_of(who));
    if !right
        && let Some(inv_slot) =
            native_menu_inventory_slot(usize::from(page.rows()) * 9, slot as i32)
    {
        market_inventory_clicked(game, smp, who, &page, from, inv_slot);
        return;
    }
    let cell = smp
        .market_menus
        .shown
        .get(&who)
        .and_then(|v| v.get(slot))
        .cloned();
    let enabled = smp.market.config.orders.enabled;
    if !right && matches!(&cell, Some(Cell::Item(id)) if id == smp_market::LOADER) {
        if let Err(error) = loaders::offer(game, smp, who, Some(from)) {
            trading::feedback(game, who, &error);
        }
        return;
    }
    let click = smp.market_menus.dispatch(who, slot, right, enabled);
    let now = crate::now_ms();
    let mut out = vec![];
    let mut destination = None;
    game.acting = Some(who);
    match click {
        Click::Nothing => return,
        Click::ToggleFavorite(id) => {
            if smp.market_menus.read_only {
                return trading::feedback(game, who, "Favorites are unavailable.");
            }
            let favorites = &mut smp.market_menus.change_profile(who).favorites;
            if !favorites.remove(&id) {
                favorites.insert(id);
            }
        }
        Click::Clear => {
            destination = smp.navigation.clear_search(who).or_else(|| {
                // A command search has no previous window. Clear its query in place.
                let mut prefs = smp.market_menus.prefs_of(who);
                prefs.query.clear();
                Some(Frame::Market(Page::Search(0), prefs))
            });
        }
        Click::Show if matches!(cell, Some(Cell::Back | Cell::EmptyFavorites)) => {
            destination = smp.navigation.pop(who);
            if page == Page::Options
                && let Some(Frame::Market(list, prior)) = &mut destination
            {
                let prefs = smp.market_menus.prefs_of(who);
                if prefs != *prior {
                    *list = smp_market_menu::first_page(list);
                    *prior = prefs;
                }
            }
            if destination.is_none() {
                trading::reset(smp, who);
                game.native_close_menu(who);
                return;
            }
        }
        Click::EmptySearch => return trading::feedback(game, who, "No active search to clear."),
        Click::Show => {
            let prefs = smp.market_menus.prefs_of(who);
            if matches!(cell, Some(Cell::Sort(_))) {
                smp.market_menus.change_profile(who).sort = prefs.sort;
            }
            if matches!(
                cell,
                Some(
                    Cell::Catalog(_)
                        | Cell::Item(_)
                        | Cell::Favorites
                        | Cell::Instant(_)
                        | Cell::Create(false)
                        | Cell::Options
                )
            ) {
                smp.navigation.push(who, from);
            }
        }
        Click::Search => {
            trading::prompt(game, smp, who, from, "Search Market");
            return;
        }
        Click::Chart(id, chart) => out = give_chart(game, smp, who, &id, chart, now),
        Click::Auctions(id) => {
            if game.is_local_player(who)
                && !smp.in_trade(who)
                && market_auction_count(smp, &id, now) > 0
            {
                smp.navigation.push(who, from);
                destination = Some(Frame::Auction(smp_auction::Page::List(
                    smp_auction::Filter::Item(id),
                    smp_auction::Sort::Cheapest,
                    0,
                )));
            } else {
                trading::feedback(game, who, "Auctions for this item are unavailable.");
            }
        }
        _ if !(matches!(player.game_mode, 0 | 2)
            || player.game_mode == 1 && matches!(click, Click::Book(_)))
            || !game.is_local_player(who)
            || smp.in_trade(who) =>
        {
            tell(
                game,
                who,
                vec![smp_style::error(
                    "Trade in survival or adventure after finishing your current trade.",
                )],
            );
            return;
        }
        Click::Mine | Click::Mail | Click::Create(..) | Click::Book(_) => {
            if !enabled {
                return;
            }
            let target = match click {
                Click::Book(id) => orders::Location::Book(id),
                Click::Create(Page::Item(id, ..), buy) => orders::Location::create(id, buy),
                Click::Mail => orders::Location::Mail(0),
                Click::Mine => orders::Location::list(&smp.market_menus, who),
                _ => return,
            };
            smp.navigation.push(who, from);
            destination = Some(Frame::Orders(target));
        }
        Click::Claim => {
            if !enabled
                || smp
                    .economy
                    .as_ref()
                    .is_ok_and(|e| !trading::has_mail(e, trading::auctions(smp), who))
            {
                return trading::feedback(game, who, "No items waiting in your mailbox.");
            }
            out = orders::command(game, smp, &me, true, "order claim")
                .unwrap_or_else(|err| vec![smp_style::error(err)]);
        }
        Click::CustomQuantity => {
            trading::prompt(game, smp, who, from, "Quantity");
            return;
        }
        Click::Buy(..)
        | Click::Sell(..)
        | Click::SellAll(_)
        | Click::QuickOffer(..)
        | Click::QuickOfferAll(_) => {
            let Some(button) = smp.quotes.get(&who).and_then(|v| v.get(&slot)) else {
                return;
            };
            let Ok(e) = &mut smp.economy else { return };
            e.now = now;
            e.seen(who, &me.name);
            let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
            out = button.execute(&mut smp.market, e, &me, &mut GameBag::new(game), played);
            if let Page::Quantity(id, _) | Page::QuickOffer(id) | Page::ConfirmInstant(id, ..) =
                &page
            {
                refresh_item_charts(game, smp, who, id, now);
            }
        }
    }
    let next = destination.unwrap_or_else(|| {
        Frame::Market(
            smp.market_menus.views[&who].1.clone(),
            smp.market_menus.prefs_of(who),
        )
    });
    out.extend(next.open(game, smp, who));
    tell(game, who, out);
}

/// The `/rtp` menu's slots: near the spawn, spread out.
const RTP_NEAR: usize = 11;
const RTP_SPREAD: usize = 15;

/// `/rtp` and `/wild` without an argument: the menu to choose where to go.
fn open_rtp(
    game: &mut Game<'_>,
    smp: &mut Smp,
    me: &Player,
    players: &[NativeServerPlayer],
) -> Vec<Out> {
    let Ok(places) = &smp.places else {
        return Vec::new();
    };
    if !players
        .iter()
        .any(|p| p.uuid == me.uuid && p.dimension == smp_places::OVERWORLD)
    {
        return vec![Out::Error("/rtp only works in the Overworld.".into())];
    }
    let cfg = &places.config;
    let mut near = vec![(
        format!("Within {} blocks of the spawn.", cfg.rtp_near_distance),
        "gray",
    )];
    // Said up front: near the spawn may be inside the ring where no new land can be claimed.
    if let Ok(claims) = &smp.claims
        && claims.config.no_new_claims_radius > 0
        && claims
            .config
            .no_new_claims_dimensions
            .iter()
            .any(|d| d == smp_places::OVERWORLD)
    {
        near.push((
            format!(
                "No new claims within {} blocks of 0 0.",
                claims.config.no_new_claims_radius
            ),
            "yellow",
        ));
    }
    let pane = || Some(game.button("minecraft:gray_stained_glass_pane", " ", "gray"));
    let mut items: Vec<Option<ItemStack>> = (0..27).map(|_| pane()).collect();
    items[RTP_NEAR] = Some(game.with_lore(
        game.button("minecraft:oak_sapling", "Near the spawn", "green"),
        &near,
    ));
    items[RTP_SPREAD] = Some(game.with_lore(
        game.button("minecraft:compass", "Spread out", "aqua"),
        &[
            (
                format!(
                    "{} to {} blocks from the spawn.",
                    cfg.rtp_min_distance, cfg.rtp_max_distance
                ),
                "gray",
            ),
            ("The default: /rtp spread".into(), "dark_gray"),
        ],
    ));
    match game.native_open_menu(me.uuid, 3, Text::literal("Random teleport"), items) {
        Some(w) => {
            smp.rtp_menus.insert(me.uuid, w);
            Vec::new()
        }
        None => vec![Out::Error(
            "The menu couldn't open: try /rtp spread.".into(),
        )],
    }
}

/// The `/guide` menu's items: the home page (`topic` None) or a topic's page.
fn guide_items(game: &Game<'_>, topic: Option<usize>, rules: &[String]) -> Vec<Option<ItemStack>> {
    // Tooltip lines are cut short at the spaces, so a long sentence stays narrow.
    const WIDTH: usize = 28;
    let lore = |lines: &[&str], color: &'static str| -> Vec<(String, &'static str)> {
        lines
            .iter()
            .flat_map(|l| smp_guide::wrap(l, WIDTH))
            .map(|l| (l, color))
            .collect()
    };
    let mut items: Vec<Option<ItemStack>> = (0..smp_guide::SIZE)
        .map(|_| Some(game.button("minecraft:gray_stained_glass_pane", " ", "gray")))
        .collect();
    match topic.and_then(|i| smp_guide::TOPICS.get(i)) {
        None => {
            items[smp_guide::HEAD] = Some(game.with_lore(
                game.button("minecraft:enchanted_book", "SMP Guide", "gold"),
                &lore(&["Click a topic to read its commands."], "gray"),
            ));
            for (cell, topic) in smp_guide::CELLS.iter().zip(&smp_guide::TOPICS) {
                let mut lines = lore(topic.blurb, "gray");
                if !lines.is_empty() {
                    lines.push((String::new(), "gray"));
                }
                lines.push(("Click to read.".into(), "yellow"));
                items[*cell] =
                    Some(game.with_lore(game.button(topic.icon, topic.name, topic.color), &lines));
            }
        }
        Some(topic) => {
            items[smp_guide::HEAD] = Some(game.with_lore(
                game.button(topic.icon, topic.name, topic.color),
                &lore(topic.blurb, "gray"),
            ));
            // The rules page opens with the server's own rules, a line each.
            let mut entries: Vec<(String, String, Vec<(String, &str)>)> = Vec::new();
            if topic.name == smp_guide::RULES_TOPIC {
                for (i, rule) in rules.iter().enumerate() {
                    entries.push((
                        "minecraft:paper".into(),
                        format!("Rule {}", i + 1),
                        lore(&[rule], "gray"),
                    ));
                }
            }
            for entry in topic.entries {
                entries.push((
                    entry.icon.into(),
                    entry.usage.into(),
                    lore(entry.lore, "gray"),
                ));
            }
            for (cell, (icon, name, lines)) in smp_guide::CELLS.iter().zip(&entries) {
                let color = if name.starts_with("Rule ") {
                    "gold"
                } else {
                    "yellow"
                };
                items[*cell] = Some(game.with_lore(game.button(icon, name, color), lines));
            }
            items[smp_guide::BACK] = Some(game.with_lore(
                game.button("minecraft:arrow", "Back to the guide", "green"),
                &[],
            ));
        }
    }
    items
}

/// The server's rules (`places.rules` in config.json), for the guide's rules page.
fn guide_rules(smp: &Smp) -> Vec<String> {
    smp.places
        .as_ref()
        .map(|p| p.config.rules.clone())
        .unwrap_or_default()
}

/// `/guide`: the chest menu that explains the SMP.
fn open_guide(game: &mut Game<'_>, smp: &mut Smp, me: &Player) -> Vec<Out> {
    let items = guide_items(game, None, &guide_rules(smp));
    match game.native_open_menu(me.uuid, smp_guide::ROWS, Text::literal("SMP Guide"), items) {
        Some(w) => {
            smp.guide_menus.insert(me.uuid, (w, None));
            Vec::new()
        }
        None => vec![Out::Error("The menu couldn't open.".into())],
    }
}

/// A click in the `/guide` menu: a topic opens its page, the arrow goes back home. Nothing else does anything.
fn guide_clicked(game: &mut Game<'_>, smp: &mut Smp, uuid: u128, slot: i32) {
    let Some(&(window, page)) = smp.guide_menus.get(&uuid) else {
        return;
    };
    let Ok(slot) = usize::try_from(slot) else {
        return;
    };
    let next = match page {
        None => smp_guide::topic_at(slot).map(Some),
        Some(_) => (slot == smp_guide::BACK).then_some(None),
    };
    let Some(next) = next else {
        return;
    };
    smp.guide_menus.insert(uuid, (window, next));
    let items = guide_items(game, next, &guide_rules(smp));
    game.native_set_menu_items(uuid, items);
}

/// The `/claim settings` menu's items: every toggle of `owner` as it stands.
fn claim_settings_items(game: &Game<'_>, claims: &Claims, owner: u128) -> Vec<Option<ItemStack>> {
    let mut items: Vec<Option<ItemStack>> = (0..smp_claim_settings::SIZE)
        .map(|_| Some(game.button(smp_claim_settings::filler(), " ", "gray")))
        .collect();
    let cells = smp_claim_settings::layout(&|t| claims.allows(owner, t));
    for cell in cells {
        items[cell.slot] =
            Some(game.with_lore(game.button(cell.item, &cell.name, cell.color), &cell.lore));
    }
    items
}

/// `/claim settings`: the chest menu of the toggles for all of `me`'s land.
fn open_claim_settings(game: &mut Game<'_>, smp: &mut Smp, me: &Player) -> Vec<Out> {
    let Ok(claims) = &smp.claims else {
        return vec![Out::Error(
            "Claims are off: their file can't be read (see the server log).".into(),
        )];
    };
    if !claims.config.enabled {
        return vec![Out::Error("Claims are off on this server.".into())];
    }
    if claims.held(me.uuid) == 0 {
        return vec![Out::Error(
            "You hold no land: /claim a chunk first, its settings cover all your chunks.".into(),
        )];
    }
    let items = claim_settings_items(game, claims, me.uuid);
    match game.native_open_menu(
        me.uuid,
        smp_claim_settings::ROWS,
        Text::literal("Claim settings"),
        items,
    ) {
        Some(w) => {
            smp.claim_menus.insert(me.uuid, w);
            Vec::new()
        }
        None => vec![Out::Error("The menu couldn't open.".into())],
    }
}

/// A click in the `/claim settings` menu: the toggle under it flips, is saved, and the menu is drawn again.
fn claim_settings_clicked(game: &mut Game<'_>, smp: &mut Smp, uuid: u128, slot: i32) {
    let Some(toggle) = usize::try_from(slot)
        .ok()
        .and_then(smp_claim_settings::at_slot)
    else {
        return;
    };
    let Ok(claims) = &mut smp.claims else {
        return;
    };
    claims.flip(uuid, toggle);
    if let Err(e) = claims.save() {
        claims.flip(uuid, toggle);
        log::error!("[smp] claims.json: {e}");
        tell(
            game,
            uuid,
            vec![Out::Error(
                "Could not save claim settings. Try again.".into(),
            )],
        );
    }
    let items = claim_settings_items(game, claims, uuid);
    reconcile_homes(smp);
    game.native_set_menu_items(uuid, items);
}

/// Which chart a map id is: the item and the span.
fn chart_of(smp: &Smp, map_id: i32) -> Option<(String, smp_market_menu::Chart)> {
    let n = usize::try_from(map_id.checked_sub(CHART_MAPS)?).ok()?;
    let id = smp.market.config.items.keys().nth(n / 2)?;
    let chart = if n % 2 == 0 {
        smp_market_menu::Chart::Day
    } else {
        smp_market_menu::Chart::Week
    };
    Some((id.clone(), chart))
}

/// Keep either chart already in the trader's inventory in sync with the refreshed menu.
fn refresh_item_charts(game: &mut Game<'_>, smp: &Smp, who: u128, item: &str, now: i64) {
    let Some(stacks) = game.native_player_stacks(who) else {
        return;
    };
    let mut sent = HashSet::new();
    for stack in stacks.iter().flatten() {
        if game.item_id(stack) == "minecraft:filled_map"
            && let Some(map_id) = game.map_id(stack)
            && sent.insert(map_id)
            && let Some((id, span)) = chart_of(smp, map_id)
            && id == item
        {
            game.native_send_map(who, map_id, &chart_picture(smp, who, item, span, now));
        }
    }
}

/// The picture of a chart now.
fn chart_picture(
    smp: &Smp,
    uuid: u128,
    id: &str,
    chart: smp_market_menu::Chart,
    now: i64,
) -> Vec<u8> {
    use smp_market_prices::{HOUR_MS, MINUTE_MS, Span};
    let (span, label, step, count) = match chart {
        smp_market_menu::Chart::Day => (Span::Minute, "24H", MINUTE_MS, 24 * 60),
        smp_market_menu::Chart::Week => (Span::Hour, "7D", HOUR_MS, 7 * 24),
    };
    let current = now.div_euclid(step);
    let history: Vec<_> = smp
        .market
        .book
        .chart_history(id, span)
        .filter_map(|(point, quote)| {
            let age = current - point.t.div_euclid(step);
            (1..=count)
                .contains(&age)
                .then_some(smp_market_chart::Sample {
                    age,
                    quote,
                    reference: point.price,
                })
        })
        .collect();
    let live = live_prices(smp, uuid, id);
    smp_market_chart::render(&smp_market::title_name(id), label, &history, live)
}

/// A chart's map to the player, and its picture.
fn give_chart(
    game: &mut Game<'_>,
    smp: &mut Smp,
    uuid: u128,
    id: &str,
    chart: smp_market_menu::Chart,
    now: i64,
) -> Vec<Out> {
    if let Ok(e) = &mut smp.economy {
        e.now = now;
    }
    let Some(index) = smp.market.config.items.keys().position(|k| k == id) else {
        return Vec::new();
    };
    let Some(map_id) =
        i32::try_from(index * 2 + usize::from(chart == smp_market_menu::Chart::Week))
            .ok()
            .and_then(|n| CHART_MAPS.checked_add(n))
    else {
        return Vec::new();
    };
    let span = if chart == smp_market_menu::Chart::Day {
        "24 hours"
    } else {
        "7 days"
    };
    let name = smp_market::title_name(id);
    let map = game.button(
        "minecraft:filled_map",
        &format!("{name}: price over {span}"),
        "aqua",
    );
    let map = game.with_map_id(map, map_id);
    let map = game.with_lore(
        map,
        &[("Updates each minute while you carry it".into(), "gray")],
    );
    if game.native_give_stack(uuid, map).is_some() {
        return vec![Out::Error(
            "No room in your inventory for the chart.".into(),
        )];
    }
    let picture = chart_picture(smp, uuid, id, chart, now);
    game.native_send_map(uuid, map_id, &picture);
    vec![smp_style::ok(format!(
        "Here is {name}'s chart. Hold it or put it in an item frame."
    ))]
}

/// Once a minute when prices moved: open `/market` menus show the new
/// prices (queued for far players' regions), carried charts are flagged for each region's
/// refresh, and the web page is written.
fn market_minute(game: &mut Game<'_>, smp: &mut Smp, players: &[NativeServerPlayer], now: i64) {
    let open: Vec<u128> = smp
        .market_menus
        .views
        .iter()
        .filter(|v| v.1.0.is_some())
        .map(|v| *v.0)
        .collect();
    smp.best_offers = smp
        .economy
        .as_ref()
        .ok()
        .map(|e| e.orders.best_offers(e.now));
    for uuid in open {
        if game.is_local_player(uuid) {
            refresh_market_items(game, smp, uuid, now);
        } else {
            smp.region.market_refreshes.insert(uuid);
        }
    }
    smp.best_offers = None;
    let open_sells: Vec<u128> = smp.sell_boxes.keys().copied().collect();
    for uuid in open_sells {
        if game.is_local_player(uuid) {
            if let Ok(e) = &mut smp.economy {
                e.now = now;
            }
            if let Some(items) = sell::render_open(game, smp, uuid) {
                game.native_set_menu_items(uuid, items);
            }
        } else {
            smp.region.sell_refreshes.insert(uuid);
        }
    }
    smp.region.market_chart_epoch = smp.region.market_chart_epoch.wrapping_add(1).max(1);
    smp.region.market_chart_now = now;
    smp.region.chart_refreshes.clear();
    let chart_epoch = smp.region.market_chart_epoch;
    // Charts carried by local players (single-threaded servers / players on global host);
    // far players' carried charts refresh in their owning region's `level_tick_post`.
    {
        let mut pictures = HashMap::new();
        for p in players {
            if !game.is_local_player(p.uuid) {
                smp.region.chart_refreshes.insert(p.uuid);
                continue;
            }
            smp.region.player_chart_epoch.insert(p.uuid, chart_epoch);
            let Some(stacks) = game.native_player_stacks(p.uuid) else {
                continue;
            };
            let maps: Vec<i32> = stacks
                .iter()
                .flatten()
                .filter(|s| game.item_id(s) == "minecraft:filled_map")
                .filter_map(|s| game.map_id(s))
                .filter(|m| *m >= CHART_MAPS)
                .collect();
            for m in maps {
                let Some((id, chart)) = chart_of(smp, m) else {
                    continue;
                };
                let picture = pictures
                    .entry((p.uuid, m))
                    .or_insert_with(|| chart_picture(smp, p.uuid, &id, chart, now));
                game.native_send_map(p.uuid, m, picture);
            }
        }
    }
    smp.sync_region_work();
    let currency = smp
        .economy
        .as_ref()
        .map_or_else(|_| String::new(), |e| e.config.currency.clone());
    let categories: Vec<(String, Vec<String>)> =
        smp_market_menu::categories(&smp.shop_config, &smp.market.config, false)
            .into_iter()
            .map(|(_, name, items)| (name, items))
            .collect();
    let view = smp.market.web_view();
    let path = smp.dir.join("web").join("market.json");
    let web = smp.web.clone();
    std::thread::spawn(move || {
        let doc = view.doc(&categories, &currency, now);
        {
            let _one = WRITES.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = smp_store::write_json_compact(&path, &doc) {
                log::warn!("[smp] web/market.json: {e}");
            }
        }
        if let Some(dir) = path.parent() {
            push_pages(dir, &web);
        }
    });
}

/// A send of the web pages under way (one at a time).
static PUSHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// What was last sent of each page (a hash of its bytes).
static PUSHED: Mutex<Vec<(&'static str, u64)>> = Mutex::new(Vec::new());

/// Each web page that changed since it was last sent, POSTed gzipped to
/// `web.url/<name>` with the token (never logged). Off the tick thread.
fn push_pages(dir: &std::path::Path, web: &WebPush) {
    use std::hash::{Hash, Hasher};
    use std::io::Write;
    use std::sync::atomic::Ordering::SeqCst;
    if web.token.trim().is_empty() || web.url.trim().is_empty() || PUSHING.swap(true, SeqCst) {
        return;
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(20))
        .build();
    for name in ["market.json", "economy.json"] {
        let bytes = {
            let _one = WRITES.lock().unwrap_or_else(|e| e.into_inner());
            match std::fs::read(dir.join(name)) {
                Ok(b) => b,
                Err(_) => continue,
            }
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut h);
        let hash = h.finish();
        let sent = |pushed: &Vec<(&'static str, u64)>| pushed.contains(&(name, hash));
        if sent(&PUSHED.lock().unwrap_or_else(|e| e.into_inner())) {
            continue;
        }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let Ok(body) = gz.write_all(&bytes).and_then(|()| gz.finish()) else {
            continue;
        };
        let url = format!("{}/{name}", web.url.trim().trim_end_matches('/'));
        let call = agent
            .post(&url)
            .set("Authorization", &format!("Bearer {}", web.token.trim()))
            .set("Content-Type", "application/json")
            .set("Content-Encoding", "gzip")
            .send_bytes(&body);
        match call {
            Ok(_) => {
                let mut pushed = PUSHED.lock().unwrap_or_else(|e| e.into_inner());
                pushed.retain(|p| p.0 != name);
                pushed.push((name, hash));
            }
            // The status and the address only, never the token.
            Err(ureq::Error::Status(code, _)) => {
                log::warn!("[smp] sending {name} to {url}: HTTP {code}")
            }
            Err(e) => log::warn!("[smp] sending {name} to {url}: {}", e.kind()),
        }
    }
    PUSHING.store(false, SeqCst);
}

/// `/ah ...`: the auction house's commands, or its menu.
fn shared_trades(smp: &Smp) -> bool {
    smp.switches.on(Part::Market) && smp.market.config.enabled && smp.market.config.orders.enabled
}

fn ah_command(
    game: &mut Game<'_>,
    smp: &mut Smp,
    me: &Player,
    trades: bool,
    now: i64,
    line: &str,
) -> Vec<Out> {
    let shared = trades && shared_trades(smp);
    if shared && trading::auctions(smp).is_some() && line.split_whitespace().eq(["ah", "claim"]) {
        return orders::command(game, smp, me, trades, "order claim")
            .unwrap_or_else(|why| vec![smp_style::error(why)]);
    }
    let (Ok(e), Some(a)) = (&mut smp.economy, &mut smp.auction) else {
        return vec![Out::Error(
            "The economy is off: its file can't be read (see the server log).".into(),
        )];
    };
    e.seen(me.uuid, &me.name);
    let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(me.uuid));
    if shared
        && a.config.enabled
        && let Some(location) = orders::Location::auction_offer(&smp.market, line, || {
            let slot = game.player_ref(me.uuid)?.selected_slot(&*game.h)?;
            let stacks = game.native_player_stacks(me.uuid)?;
            let stack = stacks.get(slot)?.as_ref()?;
            Some((
                game.item_id(stack),
                stack.count(),
                listing::offer_eligible(game, stack),
            ))
        })
        && a.check_listing_limit(me.uuid, played).is_ok()
    {
        return orders::open_auction_offer(game, smp, me, trades, location);
    }
    let reply = {
        let mut bag = GameBag::new(game);
        a.command(e, me, trades, &mut bag, played, now, line)
    };
    match reply {
        Some(smp_auction::Reply::Out(out)) => out,
        Some(smp_auction::Reply::SearchPrompt) if smp.in_trade(me.uuid) => {
            vec![smp_style::error("Finish or cancel your trade first.")]
        }
        Some(smp_auction::Reply::SearchPrompt) => {
            trading::reset(smp, me.uuid);
            trading::Frame::AuctionCommand(smp_auction::Page::home())
                .search_command(game, smp, me.uuid, "")
        }
        Some(smp_auction::Reply::Open(page)) => {
            trading::reset(smp, me.uuid);
            if shared
                && !smp.in_trade(me.uuid)
                && matches!(
                    page,
                    smp_auction::Page::Mine(..) | smp_auction::Page::Mail(..)
                )
            {
                let target = if matches!(page, smp_auction::Page::Mine(..)) {
                    orders::Location::auction_trades(&smp.market_menus, me.uuid, false)
                } else {
                    orders::Location::Mail(0)
                };
                return trading::Frame::Orders(target).open(game, smp, me.uuid);
            }
            trading::Frame::AuctionCommand(page).open(game, smp, me.uuid)
        }
        None => Vec::new(),
    }
}

/// An open window owns one rendered set of actions. Reopening consumes that
/// generation, including when a bid changed or a purchase was refused.
fn open_ah(g: &mut Game<'_>, smp: &mut Smp, who: u128, page: smp_auction::Page) -> Vec<Out> {
    open_ah_bid(g, smp, who, page, None)
}

// Keep the exact, potentially custom stack separate from the server's transaction terms.
fn auction_terms(
    a: &AuctionHouse,
    e: &Economy,
    l: &smp_auction::Listing,
    who: u128,
    now: i64,
) -> Vec<(String, &'static str)> {
    let viewer = smp_store::uuid_string(who);
    let own = l.seller == viewer;
    let price = l.amount();
    let mut item = format!("{} × {}", l.count, smp_market::title_name(&l.item));
    if !l.auction && l.count > 1 {
        let unit = crate::smp_orderbook::unit_amount(price, l.count);
        item.push_str(&format!(" · {unit}c each"));
    }
    let mut lines = vec![(item, "white")];
    let seller = if own { "Your listing" } else { &l.seller_name };
    let time = smp_auction::span(l.ends - now);
    lines.push((format!("{seller} · {time} left"), "gray"));
    if let Some(bid) = &l.bid {
        if bid.uuid != viewer {
            lines.push((
                format!("Top bid · {} by {}", e.money(price), bid.name),
                "gold",
            ));
        }
    } else if own {
        let kind = if l.auction {
            "Starting bid"
        } else {
            "Listed for"
        };
        lines.push((format!("{kind} · {}", e.money(price)), "gold"));
    }
    if own {
        let fee = a.sale_tax(price);
        if fee > 0 {
            lines.push((format!("Fee · −{}", e.money(fee)), "red"));
            lines.push((format!("If sold · {}", e.money(price - fee)), "green"));
        }
    }
    lines
}

fn open_ah_bid(
    g: &mut Game<'_>,
    smp: &mut Smp,
    who: u128,
    page: smp_auction::Page,
    bid: Option<(i64, i64)>,
) -> Vec<Out> {
    use smp_auction::{Cell as C, Deal, Page};
    use smp_style::icons;
    use trading as ui;
    if smp.in_trade(who) {
        return vec![smp_style::error("Finish or cancel your trade first.")];
    }
    ui::retire(smp, who);
    let shared = shared_trades(smp)
        && g.player_info(who)
            .is_some_and(|p| matches!(p.game_mode, 0 | 2));
    let previous = smp.navigation.parent(who).map(|p| p.label(smp));
    let (Some(a), Ok(e)) = (&mut smp.auction, &smp.economy) else {
        return vec![smp_style::error("Auctions unavailable.")];
    };
    let now = crate::now_ms();
    let admin = perm_glue::has(g.h, who, May::AdminAuction);
    a.views.insert(who, (None, page));
    let (mut cells, pages) = a.draw_page(who, now);
    let mut feedback = vec![];
    if let Some((reviewed, amount)) = bid {
        if let C::Confirm(Deal::Bid(id, minimum)) = cells[smp_auction::CONFIRM]
            && minimum == reviewed
            && amount >= minimum
        {
            cells[smp_auction::CONFIRM] = C::ReviewedBid(id, minimum, amount);
            a.shown.get_mut(&who).unwrap()[smp_auction::CONFIRM] =
                cells[smp_auction::CONFIRM].clone();
        } else {
            feedback.push(smp_style::warn("Auction changed. Review the current bid."));
        }
    }
    if shared && matches!(cells.get(smp_auction::MAIL), Some(C::Mail(_))) {
        cells[smp_auction::MAIL] = C::Mail(ui::has_mail(e, Some(a), who));
        a.shown.get_mut(&who).unwrap()[smp_auction::MAIL] = cells[smp_auction::MAIL].clone();
    }
    let page = &a.views[&who].1;
    let index = page.index();
    let review = matches!(page, Page::Confirm(..) | Page::Staff(..));
    let mut title = match page {
        Page::List(..) => page.market_item().map_or_else(
            || "Auction House".to_owned(),
            |id| format!("Auctions · {}", smp_market::title_name(id)),
        ),
        _ => page.label(),
    };
    if pages > 1 {
        title.push_str(&format!(" · {}/{}", index + 1, pages));
    }
    g.acting = Some(who);
    let rows = cells.len() / 9;
    let mut slots = vec![None; cells.len()];
    for (slot, cell) in cells.into_iter().enumerate() {
        let icon = match cell {
            C::Empty => continue,
            C::Filler if !review => ui::divider(g),
            C::Filler => ui::pane(g),
            C::TypeFilter(kind) => {
                ui::cycle(g, "Type", &smp_auction::ListingType::NAMES, kind as usize)
            }
            C::SortBy(sort) => ui::cycle(g, "Sort", &smp_auction::Sort::NAMES, sort.index()),
            C::Back => {
                if matches!(page.parent(), Some(Page::Mine(..)))
                    && let Some(ui::Frame::Orders(parent)) = smp.navigation.parent(who)
                {
                    ui::back(g, &parent.label())
                } else {
                    match page.parent().map(Page::label).or_else(|| previous.clone()) {
                        Some(label) => ui::back(g, &label),
                        None => {
                            a.shown.get_mut(&who).unwrap()[slot] = C::Filler;
                            if review { ui::pane(g) } else { ui::divider(g) }
                        }
                    }
                }
            }
            C::Page(target) => ui::arrow(g, slot, target),
            C::Mine(_) if shared => {
                let owner = smp_store::uuid_string(who);
                let bids = orders::my_auction_trades(a, &owner, now)
                    .filter(|l| l.seller != owner)
                    .count();
                g.with_lore(
                    ui::mine_orders(g, e, who, Some(a)),
                    &[
                        ("Left-click for all trades".into(), "aqua"),
                        (format!("Right-click for My Bids ({bids})"), "aqua"),
                    ],
                )
            }
            C::Mine(n) => ui::mine(g, "My Listings", n),
            C::Mail(_) if shared => ui::order_claim(g, e, Some(a), who, false),
            C::Mail(_) => ui::claim(
                g,
                who,
                a.mail_of(who)
                    .iter()
                    .map(|p| (p.item.as_str(), u64::from(p.count), p.stack.as_deref())),
                matches!(page, Page::Mail(..)),
            ),
            C::Search(query) => ui::search(g, &query),
            C::Cancel => g.button(icons::CLOSE, "Cancel", "red"),
            C::Unavailable => {
                let (name, hint) = match page {
                    Page::List(smp_auction::Filter::Item(_), ..) => {
                        ("No active listings", "Back to Market")
                    }
                    Page::List(..) if page.market_item().is_some() && page.parent().is_none() => {
                        ("No matching listings", "Reset listing type")
                    }
                    Page::List(..) if page.market_item().is_some() => {
                        ("No matching listings", "Clear search")
                    }
                    Page::List(smp_auction::Filter::All, ..) | Page::Mine(..) => {
                        ("No active listings", "")
                    }
                    Page::List(..) => ("No matching listings", "Reset filters"),
                    Page::Mail(..) => ("Mailbox is empty", ""),
                    _ => ("Listing ended", ""),
                };
                let paper = g.button("minecraft:paper", name, "gray");
                if hint.is_empty() {
                    paper
                } else {
                    g.with_lore(paper, &[(hint.into(), "aqua")])
                }
            }
            C::Create => g.with_lore(
                g.button("minecraft:writable_book", "Create Listing", "white"),
                &[("Or select a stack below".into(), "gray")],
            ),
            C::CustomBid(_, minimum) => g.with_lore(
                g.button("minecraft:oak_sign", "Custom Bid", "white"),
                &[(format!("Minimum · {}", e.money(minimum)), "red")],
            ),
            C::Listing(id) => {
                let l = a.listing(id).unwrap();
                let label = format!("{} × {}", l.count, smp_market::title_name(&l.item));
                let mut lines = vec![];
                if !review {
                    let viewer = smp_store::uuid_string(who);
                    let own = l.seller == viewer;
                    let leading = l.bid.as_ref().is_some_and(|b| b.uuid == viewer);
                    let kind = if leading {
                        "Your top bid"
                    } else if l.bid.is_some() {
                        "Top bid"
                    } else if l.auction {
                        "Starts at"
                    } else if own {
                        "Listed for"
                    } else {
                        "Buy now"
                    };
                    let price = l.amount();
                    let color = if leading {
                        "aqua"
                    } else if own {
                        "gold"
                    } else {
                        "red"
                    };
                    let mut amount = format!("{kind} {}c", Economy::number(price));
                    if l.count > 1 {
                        let unit = crate::smp_orderbook::unit_amount(price, l.count);
                        amount.push_str(&format!(" · {unit}c each"));
                    }
                    lines.push((amount, color));
                    if !own && l.bid.is_some() {
                        lines.push((format!("Next bid · {}", e.money(a.min_bid(l))), "red"));
                    }
                    let seller = if own { "Your listing" } else { &l.seller_name };
                    let time = smp_auction::span(l.ends - now);
                    lines.push((format!("{seller} · {time} left"), "gray"));
                }
                if let Some(stack) = l.stack.as_deref().and_then(|d| decode_stack(g, d)) {
                    g.append_lore(stack, &lines)
                } else {
                    g.with_lore(g.named_stack(&l.item, l.count, &label, "white"), &lines)
                }
            }
            C::AdminReview(id) if admin => g.button(
                "minecraft:tnt",
                &format!("Staff · Review cancellation #{id}"),
                "red",
            ),
            C::AdminReview(_) => ui::pane(g),
            C::Locked(reason) => g.with_lore(
                g.button("minecraft:gray_concrete", "Withdrawal unavailable", "gray"),
                &[(reason.into(), "gray")],
            ),
            C::Confirm(Deal::Buy(id, price))
                if e.balance(who) < price || !a.listing(id).unwrap().fits(&mut GameBag::new(g)) =>
            {
                let reason = if e.balance(who) < price {
                    "Not enough coins."
                } else {
                    "Make room for the whole listing."
                };
                a.shown.get_mut(&who).unwrap()[slot] = C::Locked(reason);
                g.with_lore(
                    g.button(
                        "minecraft:gray_concrete",
                        &format!("Buy for {}", e.money(price)),
                        "gray",
                    ),
                    &[(reason.into(), "red")],
                )
            }
            C::ReviewedBid(id, _, amount) | C::Confirm(Deal::Bid(id, amount)) => {
                let held = a
                    .listing(id)
                    .and_then(|l| l.bid.as_ref())
                    .filter(|b| b.uuid == smp_store::uuid_string(who))
                    .map_or(0, |b| b.amount);
                let extra = amount - held;
                let affordable = e.balance(who) >= extra && amount <= smp_economy::MAX_AMOUNT;
                let mut lines = vec![];
                if held > 0 {
                    lines.push((format!("Already held · {}", e.money(held)), "gray"));
                    lines.push((format!("Additional hold · {}", e.money(extra)), "red"));
                } else {
                    lines.push(("Held until outbid or settled.".into(), "gray"));
                }
                if !affordable {
                    let reason = if amount > smp_economy::MAX_AMOUNT {
                        "Bid limit reached."
                    } else {
                        "Not enough coins."
                    };
                    a.shown.get_mut(&who).unwrap()[slot] = C::Locked(reason);
                    lines.push((reason.into(), "red"));
                }
                g.trade_tooltip(
                    g.button(
                        if affordable {
                            icons::CONFIRM
                        } else {
                            "minecraft:gray_concrete"
                        },
                        "Bid",
                        "white",
                    ),
                    &[
                        smp_style::Span::new("Bid ", "white"),
                        smp_style::Span::new(e.money(amount), "red"),
                    ],
                    &lines
                        .into_iter()
                        .map(|(line, color)| vec![smp_style::Span::new(line, color)])
                        .collect::<Vec<_>>(),
                )
            }
            C::Confirm(Deal::Buy(_, price)) => g.trade_tooltip(
                g.button(icons::CONFIRM, "Buy", "white"),
                &[
                    smp_style::Span::new("Buy for ", "white"),
                    smp_style::Span::new(e.money(price), "red"),
                ],
                &[],
            ),
            C::Confirm(Deal::Withdraw(id)) => g.with_lore(
                g.button(icons::REJECT, &format!("Withdraw Listing #{id}"), "red"),
                &[("Extra items go to your mailbox.".into(), "gray")],
            ),
            C::Confirm(Deal::AdminCancel(id, amount, bid)) => {
                let mut lines = vec![("Items return to the seller’s mailbox.".into(), "gray")];
                if bid {
                    lines.push((format!("Bid refund · {}", e.money(amount)), "green"));
                }
                g.with_lore(
                    g.button(icons::REJECT, &format!("Staff · End Listing #{id}"), "red"),
                    &lines,
                )
            }
            C::Parcel(_, p) => {
                let stack = p
                    .stack
                    .as_deref()
                    .and_then(|d| decode_stack(g, d))
                    .unwrap_or_else(|| {
                        g.named_stack(
                            &p.item,
                            p.count,
                            &format!("{} × {}", p.count, smp_market::title_name(&p.item)),
                            "white",
                        )
                    });
                let fits = ui::parcel_fits(g, who, &p.item, u64::from(p.count), p.stack.as_deref());
                let mut lines = vec![(p.why, "gray")];
                if fits == 0 {
                    lines.push(("Inventory full".into(), "red"));
                } else if fits < p.count {
                    lines.push((format!("Fits now · {fits} of {}", p.count), "gray"));
                }
                g.append_lore(stack, &lines)
            }
        };
        slots[slot] = Some(
            if slot == smp_auction::CONFIRM
                && let Page::Confirm(id, _) | Page::Staff(id, _) = page
                && let Some(l) = a.listing(*id).filter(|l| l.ends > now)
            {
                g.append_lore(icon, &auction_terms(a, e, l, who, now))
            } else {
                icon
            },
        );
    }
    if let Some(window) = g.native_open_menu(
        who,
        rows as u8,
        Text::literal(smp_style::money_title(&title, e.balance(who))),
        slots,
    ) {
        a.views.get_mut(&who).unwrap().0 = Some(window);
        feedback
    } else {
        a.close(who);
        vec![smp_style::error("The Auction House couldn't open.")]
    }
}

fn ah_clicked(game: &mut Game<'_>, smp: &mut Smp, who: u128, slot: i32, right: bool) {
    use smp_auction::{Click, Deal, Page};
    let Some(player) = game.player_info(who) else {
        return;
    };
    let admin = perm_glue::has(game.h, who, May::AdminAuction);
    if slot == smp_auction::ADMIN_REVIEW as i32
        && !admin
        && smp
            .auction
            .as_ref()
            .is_some_and(|a| matches!(a.views[&who].1, Page::Confirm(..)))
    {
        return;
    }
    let me = Player {
        uuid: who,
        name: player.name,
        may: if admin {
            Grants::NONE.with(May::AdminAuction)
        } else {
            Grants::NONE
        },
    };
    let now = crate::now_ms();
    let shared = shared_trades(smp) && matches!(player.game_mode, 0 | 2);
    let (Some(a), Ok(e)) = (&mut smp.auction, &mut smp.economy) else {
        return;
    };
    if !a.config.enabled || !game.is_local_player(who) {
        return;
    }
    if !right
        && let Some(slot) = native_menu_inventory_slot(smp_auction::SIZE, slot)
        && let page @ Page::List(..) = &a.views[&who].1
    {
        let page = page.clone();
        return listing::start(game, smp, who, page, Some(slot));
    }
    let setting = a
        .shown
        .get(&who)
        .and_then(|cells| cells.get(slot as usize))
        .cloned();
    if shared {
        use smp_auction::Cell;
        let target = match setting {
            Some(Cell::Mine(_)) => Some(orders::Location::auction_trades(
                &smp.market_menus,
                who,
                right,
            )),
            Some(Cell::Mail(_)) if right => Some(orders::Location::Mail(0)),
            Some(Cell::Mail(true)) => {
                let page = a.views[&who].1.clone();
                game.acting = Some(who);
                e.now = now;
                let mut out = trading::claim_all(game, e, Some(a), who);
                out.extend(open_ah(game, smp, who, page));
                return tell(game, who, out);
            }
            _ => None,
        };
        if let Some(target) = target {
            smp.navigation
                .push(who, trading::Frame::Auction(a.views[&who].1.clone()));
            let out = trading::Frame::Orders(target).open(game, smp, who);
            return tell(game, who, out);
        }
    }
    if let Some(smp_auction::Cell::Locked(reason)) = setting {
        return trading::feedback(game, who, reason);
    }
    let action = a.click(who, slot as usize, right, now);
    let mut page = a.views[&who].1.clone();
    if let Some(setting) = setting {
        page.remember_preferences(&setting, &mut smp.market_menus, who);
    }
    game.acting = Some(who);
    e.now = now;
    let mut out = match action {
        Click::Nothing => return,
        Click::Exit => {
            if let Some(from) = smp.navigation.pop(who) {
                let out = from.open(game, smp, who);
                return tell(game, who, out);
            }
            trading::reset(smp, who);
            game.native_close_menu(who);
            return;
        }
        Click::Create => return listing::start(game, smp, who, page, None),
        Click::CustomBid(_, minimum) => {
            if !matches!(player.game_mode, 0 | 2) {
                return trading::feedback(game, who, "Bid in survival or adventure mode.");
            }
            let amount = match a.shown[&who][smp_auction::CONFIRM] {
                smp_auction::Cell::ReviewedBid(_, _, value) => Some(value),
                _ => None,
            };
            trading::prompt(
                game,
                smp,
                who,
                trading::Frame::Bid {
                    page,
                    minimum,
                    amount,
                },
                "Your bid",
            );
            return;
        }
        Click::Search => {
            trading::prompt(
                game,
                smp,
                who,
                trading::Frame::Auction(page),
                "Search auctions",
            );
            return;
        }
        Click::Market => {
            if !smp.switches.on(Part::Market) || !smp.market.config.enabled {
                return trading::feedback(game, who, "The market is closed.");
            }
            if let Some(from) = smp.navigation.pop(who) {
                let out = from.open(game, smp, who);
                tell(game, who, out);
            }
            return;
        }
        Click::Redraw => vec![],
        Click::EmptySearch => return trading::feedback(game, who, "No active search to clear."),
        Click::EmptyClaim => return trading::feedback(game, who, "No items to claim."),
        Click::Stale => vec![smp_style::error("Listing changed. Review the new terms.")],
        Click::MailChanged => vec![smp_style::warn(
            "Mailbox changed. Review the current parcels.",
        )],
        Click::Claim(i) => a.claim(who, &mut GameBag::new(game), Some(i)),
        Click::ClaimAll => a.claim(who, &mut GameBag::new(game), None),
        Click::Execute(deal) => {
            if matches!(deal, Deal::Buy(..) | Deal::Bid(..)) && !matches!(player.game_mode, 0 | 2) {
                tell(
                    game,
                    who,
                    vec![smp_style::error("Trade in survival or adventure mode.")],
                );
                return;
            }
            a.close(who);
            let result = match deal {
                Deal::Buy(id, _) => a.buy(e, &me, &mut GameBag::new(game), id, now),
                Deal::Bid(id, price) => a.bid(e, &me, id, Some(price), now),
                Deal::Withdraw(id) => {
                    let mut out = a.withdraw(&me, id);
                    if !matches!(out.first(), Some(Out::Error(_)))
                        && let Some(i) = a.mail_of(who).len().checked_sub(1)
                    {
                        out.extend(a.claim(who, &mut GameBag::new(game), Some(i)));
                    }
                    out
                }
                Deal::AdminCancel(id, ..) => a.admin_cancel(e, &me, id),
            };
            if !matches!(result.first(), Some(Out::Error(_))) {
                if matches!(page, Page::Staff(..)) {
                    page = page.parent().unwrap().clone();
                }
                page = page.parent().unwrap().clone();
            }
            result
        }
    };
    if matches!(page, Page::Mine(..))
        && matches!(smp.navigation.parent(who), Some(trading::Frame::Orders(_)))
    {
        let parent = smp.navigation.pop(who).unwrap();
        out.extend(parent.open(game, smp, who));
    } else {
        out.extend(open_ah(game, smp, who, page));
    }
    tell(game, who, out);
}

pub(crate) fn render_rich(spans: Vec<smp_style::Span>) -> Text {
    use mod_api::text::{TextClick, TextHover};
    let mut root = Text::literal("");
    for span in spans {
        let mut child = Text::literal(span.text).with_color(span.color);
        if span.bold {
            child = child.bold();
        }
        if let Some((click, hover)) = span.click {
            child.style.click = Some(match click {
                smp_style::SpanClick::Run(cmd) => TextClick::RunCommand(cmd),
                smp_style::SpanClick::Suggest(cmd) => TextClick::SuggestCommand(cmd),
            });
            child.style.hover = Some(TextHover::Text(Box::new(Text::literal(hover))));
        }
        root.children.push(child);
    }
    root
}

/// What a menu click answers, to the player who clicked (no command's
/// feedback there).
fn tell(game: &mut Game<'_>, uuid: u128, out: Vec<Out>) {
    for o in out {
        match o {
            Out::Styled(s, color) => {
                game.native_tell(uuid, Text::literal(s).with_color(color));
            }
            Out::Rich(spans) => {
                game.native_tell(uuid, render_rich(spans));
            }
            Out::Reply(s) => {
                game.native_tell(uuid, Text::literal(s).with_color(smp_style::GREEN));
            }
            Out::Error(s) => {
                game.native_tell(uuid, Text::literal(s).with_color(smp_style::RED));
            }
            o => show(game, vec![o]),
        }
    }
}

fn show_console(game: &mut Game<'_>, out: Vec<Out>) {
    for o in out {
        match o {
            Out::Reply(s) => game.native_feedback(Text::literal(s)),
            Out::Styled(s, color) => game.native_feedback(Text::literal(s).with_color(color)),
            Out::Rich(spans) => game.native_feedback(render_rich(spans)),
            Out::Error(s) => game.native_feedback(Text::literal(s).with_color(smp_style::RED)),
            Out::Tell(uuid, s) => {
                game.native_tell(uuid, Text::literal(s).with_color(smp_style::GOLD));
            }
            Out::TellRich(uuid, spans) => {
                game.native_tell(uuid, render_rich(spans));
                if let Some(target) = game.player_ref(uuid) {
                    let _ = target.play_sound(
                        game.h,
                        crate::smp_ping::SOUND,
                        mod_api::SoundSource::Players,
                        0.6,
                        1.15,
                    );
                }
            }
            Out::All(s) => {
                game.native_broadcast(Text::literal(s.clone()).with_color(smp_style::GOLD));
                game.native_feedback(Text::literal(s));
            }
            Out::Click(s, _) => game.native_feedback(Text::literal(s)),
        }
    }
}

thread_local! {
    /// The player a command run from a menu click answers to (`show`'s feedback has no command
    /// hook to bind to there).
    static REPLY_TO: std::cell::Cell<Option<u128>> = const { std::cell::Cell::new(None) };
}

/// Sends `show`'s `Reply`/`Error`/`Click` lines to one player until dropped.
struct ReplyTo;

impl ReplyTo {
    fn set(uuid: u128) -> Self {
        REPLY_TO.set(Some(uuid));
        Self
    }
}

impl Drop for ReplyTo {
    fn drop(&mut self) {
        REPLY_TO.set(None);
    }
}

fn show(game: &mut Game<'_>, out: Vec<Out>) {
    let reply_to = REPLY_TO.get();
    for o in out {
        match o {
            Out::Reply(s) => match reply_to {
                Some(uuid) => {
                    game.native_tell(uuid, Text::literal(s).with_color(smp_style::GREEN));
                }
                None => game.native_feedback(Text::literal(s)),
            },
            Out::Styled(s, color) => match reply_to {
                Some(uuid) => {
                    game.native_tell(uuid, Text::literal(s).with_color(color));
                }
                None => game.native_feedback(Text::literal(s).with_color(color)),
            },
            Out::Error(s) => match reply_to {
                Some(uuid) => {
                    game.native_tell(uuid, Text::literal(s).with_color(smp_style::RED));
                }
                None => game.native_feedback(Text::literal(s).with_color(smp_style::RED)),
            },
            Out::Rich(spans) => match reply_to {
                Some(uuid) => {
                    game.native_tell(uuid, render_rich(spans));
                }
                None => game.native_feedback(render_rich(spans)),
            },
            Out::Tell(uuid, s) => {
                game.native_tell(uuid, Text::literal(s).with_color(smp_style::GOLD));
            }
            Out::TellRich(uuid, spans) => {
                game.native_tell(uuid, render_rich(spans));
                if let Some(target) = game.player_ref(uuid) {
                    let _ = target.play_sound(
                        game.h,
                        crate::smp_ping::SOUND,
                        mod_api::SoundSource::Players,
                        0.6,
                        1.15,
                    );
                }
            }
            Out::All(s) => game.native_broadcast(Text::literal(s).with_color(smp_style::GOLD)),
            Out::Click(s, command) => {
                use mod_api::text::{TextClick, TextHover};
                let mut line = Text::literal(s).with_color(smp_style::GREEN);
                line.style.hover = Some(TextHover::Text(Box::new(Text::literal(format!(
                    "Click to run {command}"
                )))));
                line.style.click = Some(TextClick::RunCommand(command));
                match reply_to {
                    Some(uuid) => {
                        game.native_tell(uuid, line);
                    }
                    None => game.native_feedback(line),
                }
            }
        }
    }
}

fn clear_trading_sessions(game: &mut Game<'_>, smp: &mut Smp, now: i64) {
    // A player who left with a `/sell` menu open: its items are settled (mailed, as they can't be given).
    let gone = std::mem::take(&mut *LEFT.lock().unwrap_or_else(|e| e.into_inner()));
    for uuid in gone {
        smp.region.afk_kicks.remove(&uuid);
        if let Ok(pr) = &mut smp.presence
            && let Some(sleep) = pr.left(uuid)
        {
            PENDING_SLEEP
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(sleep);
        }
        smp.claim_menus.remove(&uuid);
        smp.loaders.menus.remove(&uuid);
        trading::reset(smp, uuid);
        smp.market.pending_orders.remove(&uuid);
        sell::disconnected(game, smp, uuid);
        if let Ok(t) = &mut smp.teams {
            t.forget(uuid);
        }
    }
    let expired: Vec<_> = smp
        .navigation
        .prompts
        .iter()
        .filter(|(_, p)| p.expires <= now)
        .map(|(&id, _)| id)
        .collect();
    smp.navigation.late_replies.retain(|_, until| *until > now);
    for who in expired {
        let prompt = smp.navigation.prompts.get_mut(&who).unwrap();
        // A region owns the real block behind the temporary sign. Let that
        // region restore it and reject the expired input when draining replies.
        if prompt.sign.is_some() && !game.is_local_in_level(who, None) {
            prompt.pending.get_or_insert_with(String::new);
            smp.sync_region_work();
            continue;
        }
        let answered = prompt.pending.is_some();
        let sign = trading::restore_sign(game, smp, who);
        smp.navigation.clear(who);
        let message = if sign {
            "Trading input timed out."
        } else if answered {
            "Trading input expired. Your reply stayed private. Normal chat resumed."
        } else {
            // A line already being typed can arrive just after the timeout notice.
            smp.navigation.late_replies.insert(who, now + 10_000);
            "Trading input timed out. One late reply stays private for 10s."
        };
        tell(game, who, vec![smp_style::warn(message)]);
    }
    trading::drain(game, smp, None);
}

/// The end of each server tick: accounts for the players on (once a second)
/// and the files that changed.
pub(crate) fn tick(game: &mut Game<'_>) {
    use std::sync::atomic::Ordering::Relaxed;
    let n = TICKS.fetch_add(1, Relaxed);
    // An idle tick costs a counter: the rest runs once a second, or each
    // tick while something waits on it.
    if !n.is_multiple_of(20) && !BUSY.load(Relaxed) {
        return;
    }
    let Some(dir) = game.native_world_dir() else {
        return;
    };
    let mut guard = state(dir.join(smp_store::DIR), &*game.h);
    let smp = guard.as_mut().expect("opened");
    let warming = smp
        .places
        .as_ref()
        .is_ok_and(|p| !p.pending.is_empty() || p.rtp_searching());
    let need_players = n.is_multiple_of(20)
        || warming
        || !smp.shows.is_empty()
        || !smp.trades.open.is_empty()
        || !smp.region.trade_escrows.is_empty();
    let players = if need_players {
        game.native_server_players()
    } else {
        Vec::new()
    };
    let now = crate::now_ms();
    let mut out = Vec::new();
    clear_trading_sessions(game, smp, now);
    note_spawns(smp);
    // Who is still waiting for their random start, by entity id, for `settling_hurt`: refreshed while anyone
    // waits (above) and once a second otherwise.
    if !players.is_empty()
        && let Ok(p) = &smp.places
    {
        *SETTLING_IDS.lock().unwrap_or_else(|e| e.into_inner()) = players
            .iter()
            .filter(|player| p.waiting_start(player.uuid))
            .map(|player| player.entity_id)
            .collect();
    }
    check_nicknames(game, smp, &dir);
    out.extend(teams::tick(game, smp, n.is_multiple_of(20), now));
    if n.is_multiple_of(20) {
        teams::sync_tags(game, smp, &players);
    }
    // Players a mod hides (a staff mod's vanish) are neither announced nor
    // counted.
    let vanished: HashSet<u128> = players
        .iter()
        .filter(|p| n.is_multiple_of(20) && game.native_hidden(p.uuid))
        .map(|p| p.uuid)
        .collect();
    if n.is_multiple_of(20)
        && let Ok(p) = &mut smp.presence
    {
        p.quiet = vanished.clone();
    }
    // Teleports: each tick while one warms up; requests expire once a second.
    // With places off only the playtime counts.
    let places_on = smp.switches.on(Part::Places);
    if let Ok(p) = &mut smp.places
        && (n.is_multiple_of(20) || warming)
    {
        let _span = crate::spans::guard("smp_places");
        for who in &players {
            let lines = p.take_notices(who.uuid);
            out.extend(lines.into_iter().map(|l| Out::Tell(who.uuid, l)));
        }
        let (o, go) = if places_on {
            p.check_home_trips(
                |who, at| {
                    !smp.switches.on(Part::Claims)
                        || smp.claims.as_ref().is_ok_and(|c| c.allows_home(who, at))
                },
                |who, serial, name, at| {
                    smp.team_trust_on
                        && smp
                            .teams
                            .as_ref()
                            .is_ok_and(|t| t.still_team_home(who, serial, name, at))
                },
                &mut out,
            );
            p.tick(&bodies(&players), now)
        } else {
            Default::default()
        };
        out.extend(o);
        for t in go {
            // `.3`: a whole number would be a block's centre to `tp`.
            let line = format!(
                "execute in {} run tp {} {:.3} {:.3} {:.3}",
                t.to.dimension, t.name, t.to.x, t.to.y, t.to.z
            );
            if !game.native_run_command(&line) {
                log::warn!("[smp] a teleport failed: {line}");
                p.call_off(&t);
                out.push(Out::Tell(t.uuid, "The teleport failed.".into()));
                continue;
            }
            // `/spawn`: on to a safe column within the radius, as vanilla's
            // respawn does. If none is found the player stays at the spawn.
            if let Some(spread) = t.spread_line()
                && !game.native_run_command(&spread)
            {
                log::warn!("[smp] no safe spot near the spawn: {spread}");
            }
            if t.what == "a random spot" {
                let mut cost = RTP_COST.lock().unwrap_or_else(|e| e.into_inner());
                let (_, n, total, max) = cost
                    .iter()
                    .find(|c| c.0 == t.uuid)
                    .copied()
                    .unwrap_or_default();
                cost.retain(|c| c.0 != t.uuid);
                log::info!(
                    "[smp] /rtp: {} to {:.1} {:.1} {:.1} ({n} chunk reads on the tick: {total} µs, longest {max} µs)",
                    t.name,
                    t.to.x,
                    t.to.y,
                    t.to.z
                );
            }
            out.push(Out::Tell(t.uuid, t.done.clone()));
        }
        // Screen newly drawn `/rtp` columns once globally (generator-only, region-safe) and expire
        // settling newcomers globally so non-owning regions never double-screen or false-expire.
        p.rtp_screen(&mut |columns| terrain_of(game, columns));
        p.settle_expire(now);
        // `/rtp`'s chunks: held loaded while it looks (a ticket, which never
        // waits for the chunk), let go after.
        let legacy = p.force(now, &mut |(x, z), hold| {
            game.native_force_chunk_in(RTP_TICKET, smp_places::OVERWORLD, [x, z], hold)
        });
        for line in legacy {
            game.native_run_command(&line);
        }
        RTP.store(p.rtp_searching(), Relaxed);
        let active_rtp: HashSet<u128> = p.rtp_needed_chunks().into_iter().map(|(u, _)| u).collect();
        smp.region
            .rtp_last_read_tick
            .retain(|u, _| active_rtp.contains(u));
    }
    if let Ok(e) = &mut smp.economy
        && n.is_multiple_of(20)
    {
        let _span = crate::spans::guard("smp_economy");
        for p in &players {
            e.seen(p.uuid, &p.name);
        }
        // Once a second: coinflips nobody took, and those of players gone.
        out.extend(smp.games.expire(e, crate::now_ms()));
        let gone: Vec<u128> = smp
            .games
            .offers
            .iter()
            .map(|o| o.from)
            .filter(|u| !players.iter().any(|p| p.uuid == *u))
            .collect();
        for uuid in gone {
            smp.games.left(e, uuid);
        }
        // A part turned off waits: its draws, endings, markings and payments
        // happen once it is on again (coinflips not taken still go back).
        let on = |p| smp.switches.on(p);
        if on(Part::Gambling) {
            out.extend(smp.lottery.tick(&smp.games.config, e, now, &mut below));
        }
        // Sync connected players for live/offline order-book fill notifications.
        let online_players: Vec<u128> = players.iter().map(|p| p.uuid).collect();
        if on(Part::Market) {
            out.extend(e.tick_orders(&online_players));
        }
        // The auction house: notes for who came on, listings that ended.
        if let Some(a) = &mut smp.auction
            && on(Part::Auction)
        {
            out.extend(a.tick(e, &online_players, now));
        }
        // The daily report and, once a minute, web/economy.json (written off
        // the tick thread).
        if let Some(r) = &mut smp.report
            && r.due(now)
        {
            let _span = crate::spans::guard("smp_report");
            let (o, web) = r.tick(e, now);
            out.extend(o);
            if web {
                let doc = r.web(e, now);
                let path = smp.dir.join("web").join("economy.json");
                std::thread::spawn(move || {
                    let made = path.parent().map_or(Ok(()), std::fs::create_dir_all);
                    if let Err(err) = made
                        .map_err(|e| e.to_string())
                        .and_then(|()| smp_store::write_json(&path, &doc))
                    {
                        log::warn!("[smp] web/economy.json: {err}");
                    }
                });
            }
        }
    }
    // The market's minute: prices move, open menus and carried charts
    // follow, the files are written by threads; once a day, the movers.
    if n.is_multiple_of(20) {
        loaders::tick(game, smp, &players, &mut out);
        let _span = crate::spans::guard("smp_market");
        for w in smp.market.warnings.drain(..) {
            log::warn!("[smp] market: {w}");
        }
        if let Ok(e) = &mut smp.economy {
            e.now = now;
        }
        if let Ok(e) = &mut smp.economy
            && let Err(err) = e.expire_orders()
        {
            log::error!("[smp] order expiry: {err}");
        }
        let moved = smp.market.tick_with_orders(now, smp.economy.as_ref().ok());
        if moved || now - smp.market_web >= 5 * 60_000 {
            let _span = crate::spans::guard("smp_market_minute");
            smp.market_web = now;
            market_minute(game, smp, &players, now);
        }
        if let Some((path, book)) = smp.market.book_to_write(now, false) {
            write_later(path, book);
        }
        if let Some(lines) = smp.market.summary_due(now) {
            for l in lines {
                log::info!("[smp] market: {l}");
                out.push(Out::All(l));
            }
        }
    }
    // Each trade's presence checked via the shared roster (never inventory readability, which
    // refuses for far players in other regions). Local players also refresh offers here as a
    // single-threaded fallback; far players refresh offers in their own region's `level_tick_post`.
    let sides: Vec<(u128, String)> = smp
        .trades
        .open
        .iter()
        .flat_map(|t| t.sides.iter().map(|s| (s.uuid, s.name.clone())))
        .collect();
    for (uuid, name) in sides {
        let alive_here = players
            .iter()
            .find(|p| p.uuid == uuid)
            .is_some_and(|p| p.health > 0.0);
        if !alive_here {
            let (o, acts) = smp.trades.end(uuid, &format!("{name} is gone"));
            out.extend(o);
            act(game, smp, acts);
            continue;
        }
        if game.is_local_player(uuid)
            && let Some(stacks) = game.native_player_stacks(uuid)
            && smp.trades.refresh(uuid, &stacks)
        {
            let other = smp
                .trades
                .trade_of(uuid)
                .and_then(|t| t.sides.iter().find(|s| s.uuid != uuid).map(|s| s.uuid));
            act(game, smp, vec![Act::Show(uuid)]);
            if let Some(o) = other {
                act(game, smp, vec![Act::Show(o)]);
                out.push(Out::Tell(o, format!("{name}'s offer changed.")));
            }
            out.push(Out::Tell(
                uuid,
                "A stack you offered changed: it left your offer.".into(),
            ));
        }
    }
    // Cross-region trade escrows: handle disconnects and timeouts cleanly with mail fallback.
    if !smp.region.trade_escrows.is_empty() {
        let mut escrows = std::mem::take(&mut smp.region.trade_escrows);
        let mut keep = Vec::new();
        for mut escrow in escrows.drain(..) {
            let (remove, abort_why, mailed) =
                escrow.tick_global(|u| players.iter().any(|p| p.uuid == u));
            for m in mailed {
                let recipient = m.uuid;
                let why = m.why;
                mail_escrow_out(smp, m);
                if players.iter().any(|p| p.uuid == recipient) {
                    out.push(Out::Tell(
                        recipient,
                        format!("Your {why} items wait in your mail (/ah claim)."),
                    ));
                }
            }
            if let Some(why) = abort_why {
                out.push(Out::Tell(
                    escrow.a.uuid,
                    format!("The trade didn't go through: {why}."),
                ));
                out.push(Out::Tell(
                    escrow.b.uuid,
                    format!("The trade didn't go through: {why}."),
                ));
            }
            if !remove {
                keep.push(escrow);
            }
        }
        smp.region.trade_escrows = keep;
    }
    // Once a second: prune offline players from region queues and mail any offline `/sell` returns.
    if n.is_multiple_of(20) {
        let online_set: HashSet<u128> = players.iter().map(|p| p.uuid).collect();
        smp.region.trade_shows.retain(|u| online_set.contains(u));
        smp.region.menu_closes.retain(|u| online_set.contains(u));
        smp.region
            .market_refreshes
            .retain(|u| online_set.contains(u));
        smp.region.sell_refreshes.retain(|u| online_set.contains(u));
        smp.region
            .chart_refreshes
            .retain(|u| online_set.contains(u));
        smp.region
            .casino_menus
            .retain(|u, _| online_set.contains(u));
        smp.region.borders.retain(|u, _| online_set.contains(u));
        smp.region.border_clears.retain(|u| online_set.contains(u));
        smp.region
            .player_chart_epoch
            .retain(|u, _| online_set.contains(u));
        let offline_sells: Vec<u128> = smp
            .region
            .sell_returns
            .keys()
            .copied()
            .filter(|u| !online_set.contains(u))
            .collect();
        for u in offline_sells {
            if let Some(wholes) = smp.region.sell_returns.remove(&u) {
                sell::mail_wholes(smp, u, wholes);
            }
        }
    }
    // Welcomes, daily rewards and AFK, once a second.
    let mut sleeps = std::mem::take(&mut *PENDING_SLEEP.lock().unwrap_or_else(|e| e.into_inner()));
    let economy_on = smp.switches.on(Part::Economy);
    let interactions = n
        .is_multiple_of(20)
        .then(|| std::mem::take(&mut *INTERACTIONS.lock().unwrap_or_else(|e| e.into_inner())));
    let uses = n
        .is_multiple_of(20)
        .then(|| std::mem::take(&mut *USES.lock().unwrap_or_else(|e| e.into_inner())))
        .unwrap_or_default();
    if let Some(interactions) = interactions
        && smp.switches.on(Part::Presence)
        && let Ok(pr) = &mut smp.presence
    {
        let _span = crate::spans::guard("smp_presence");
        let seen: Vec<smp_presence::Seen> = players
            .iter()
            .map(|p| smp_presence::Seen {
                uuid: p.uuid,
                name: p.name.clone(),
                interacted: interactions.contains(&p.uuid),
                used: uses.contains(&p.uuid),
                pose: [
                    p.position[0],
                    p.position[1],
                    p.position[2],
                    f64::from(p.yaw),
                    f64::from(p.pitch),
                ],
            })
            .collect();
        let today = crate::util::today();
        let rules = smp
            .places
            .as_ref()
            .map(|p| p.config.rules.clone())
            .unwrap_or_default();
        let (o, acts) = pr.tick(&seen, &today, now, &rules);
        out.extend(o);
        let reward = pr.config.daily_reward;
        for a in acts {
            match a {
                smp_presence::Act::Reward(uuid) => {
                    if let Ok(e) = &mut smp.economy
                        && economy_on
                    {
                        match e.adjust("daily_reward", uuid, reward, "") {
                            Ok(_) => out.push(Out::Tell(
                                uuid,
                                format!("Daily reward: {}.", e.money(reward)),
                            )),
                            Err(err) => log::warn!("[smp] daily reward: {err}"),
                        }
                    }
                }
                a => sleeps.push(a),
            }
        }
        afk::escalate(game, smp, &players, now, &mut out);
    }
    // Sample after presence so a player resumes earning time on the same tick.
    if n.is_multiple_of(20)
        && let Ok(places) = &mut smp.places
    {
        for player in &players {
            // A session earns nothing before its first input.
            let afk = smp
                .presence
                .as_ref()
                .is_ok_and(|p| p.is_afk(player.uuid) || p.unstarted(player.uuid));
            places.played(player.uuid, now, afk);
        }
    }
    // `/claim show`: the walls between the claims around the players who turned it on, drawn here for players on
    // this host and queued for the region that owns a far player.
    let mut borders = Vec::new();
    if smp.switches.on(Part::Claims) {
        for &uuid in &smp.shows {
            let Some(p) = players.iter().find(|p| p.uuid == uuid) else {
                continue;
            };
            let (cx, cz) = (
                (p.position[0].floor() as i32) >> 4,
                (p.position[2].floor() as i32) >> 4,
            );
            let claims = smp.claims.as_ref().ok();
            let holder = |x: i32, z: i32| {
                let claims = claims?;
                let owner = claims.owner(&p.dimension, x * 16, z * 16)?;
                let mine = claims.relation(&p.dimension, x * 16, z * 16, uuid)?;
                Some((owner, mine))
            };
            let walls = border_glue::walls(holder, cx, cz);
            if game.is_local_player(uuid) {
                borders.push((uuid, walls));
            } else {
                smp.region.borders.insert(uuid, (walls, now));
            }
        }
    }
    // The sidebars and the Tab list, once a second, sent only where they
    // changed.
    let mut sidebars = Vec::new();
    let mut tab = None;
    let (nicks, places) = (&smp.nicks, &smp.places);
    if n.is_multiple_of(20)
        && smp.switches.on(Part::Board)
        && let Ok(b) = &mut smp.board
    {
        let _span = crate::spans::guard("smp_board");
        let on: Vec<u128> = players.iter().map(|p| p.uuid).collect();
        if let Ok(e) = &smp.economy
            && b.due(now, e.revision())
        {
            b.rebuild(e.accounts(), now, e.revision());
        }
        // Asked only for the players whose sidebar is looked at.
        let me = |uuid: u128| smp_board::Me {
            name: nicks
                .as_ref()
                .ok()
                .and_then(|n| n.nick_of(uuid))
                .map(|n| format!("~{n}"))
                .or_else(|| {
                    players
                        .iter()
                        .find(|p| p.uuid == uuid)
                        .map(|p| p.name.clone())
                })
                .unwrap_or_default(),
            played_seconds: places.as_ref().map_or(0, |p| p.played_seconds(uuid)),
        };
        b.quiet = vanished.clone();
        sidebars = b.updates(now, &on, me);
        let to = b.tab_due(now, &on);
        if !to.is_empty() {
            let (rate, mspt) = game.native_tick_stats();
            let tps = f64::from(rate).min(1000.0 / mspt.max(0.001));
            // Vanished players aren't counted: the footer is everyone's.
            let shown = on.iter().filter(|u| !b.quiet.contains(u)).count();
            tab = Some((to, b.tab_lines(tps, mspt, shown)));
        }
    }
    // Nicknames: the changes asked for, then those of players who came on.
    if n.is_multiple_of(20)
        && smp.switches.on(Part::Nicks)
        && let Ok(nicks) = &mut smp.nicks
    {
        let _span = crate::spans::guard("smp_nicks");
        let pending = std::mem::take(&mut nicks.pending);
        // The files behind the real names are read only when a change waits.
        let names =
            (!pending.is_empty()).then(|| ServerNames::read(&dir, smp.economy.as_ref().ok()));
        for change in pending {
            let names = names.as_ref().expect("read above");
            let real = names.name_of(change.uuid).unwrap_or_default();
            out.extend(nicks.apply(&change, &real, now));
            let shown = change.nick.as_ref().map(|n| format!("~{n}"));
            if game.native_set_nickname(change.uuid, shown.as_deref()) {
                smp.nicks_shown.insert(change.uuid);
            } else {
                smp.nicks_shown.remove(&change.uuid);
            }
        }
        for p in &players {
            if !smp.nicks_shown.contains(&p.uuid)
                && let Some(nick) = nicks.nick_of(p.uuid)
                && game.native_set_nickname(p.uuid, Some(&format!("~{nick}")))
            {
                smp.nicks_shown.insert(p.uuid);
            }
        }
        smp.nicks_shown
            .retain(|u| players.iter().any(|p| p.uuid == *u) || nicks.nick_of(*u).is_none());
    }
    // The casino: its frames and rounds each tick while one moves (5
    // pictures a second at most), otherwise once a second for the sweep.
    let mut casino = Vec::new();
    let casino_span = crate::spans::guard("smp_casino");
    if let Ok(e) = &mut smp.economy
        && (n.is_multiple_of(20) || smp.casino.animating())
    {
        e.now = now;
        let on: Vec<u128> = players.iter().map(|p| p.uuid).collect();
        let online = (n.is_multiple_of(20)).then_some(&on[..]);
        let (cmds, far_menus) = smp_casino_glue::tick(game, &mut smp.casino, e, now, online);
        casino = cmds;
        for (u, reopen) in far_menus {
            smp.region
                .casino_menus
                .entry(u)
                .and_modify(|v| *v |= reopen)
                .or_insert(reopen);
        }
    }
    let _ = casino_span;
    let title = smp
        .board
        .as_ref()
        .map(|b| b.config.title.clone())
        .unwrap_or_default();
    let busy = smp
        .places
        .as_ref()
        .is_ok_and(|p| !p.pending.is_empty() || p.rtp_searching())
        || !smp.trades.open.is_empty()
        || !smp.region.trade_escrows.is_empty()
        || !smp.region.sell_returns.is_empty()
        || !smp.shows.is_empty()
        || smp.casino.animating();
    BUSY.store(busy, Relaxed);
    smp.sync_region_work();
    save(smp);
    drop(guard);
    for a in sleeps {
        // A vanished player back from AFK still doesn't hold the night up:
        // the mod that hid them said so.
        if let smp_presence::Act::Sleep(uuid, ignored) = a
            && (ignored || !game.native_hidden(uuid))
        {
            game.native_sleep_ignored(uuid, ignored);
        }
    }
    for (uuid, walls) in borders {
        border_glue::update(game.h, uuid, &walls, now);
    }
    for line in casino {
        game.native_run_command(&line);
    }
    for (uuid, lines) in sidebars {
        game.native_sidebar(uuid, Some(&sidebar(&title, &lines)));
    }
    if let Some((to, (header, footer))) = tab {
        let (header, footer) = (
            Text::literal(header).with_color(text::GOLD),
            Text::literal(footer).with_color(text::GRAY),
        );
        for uuid in to {
            game.native_tab_list(uuid, &header, &footer);
        }
    }
    show(game, out);
    // Single-threaded fallback for any region work whose player is local to the global host.
    if REGION_WORK.load(std::sync::atomic::Ordering::Acquire) {
        process_region_work(game, &dir.join(smp_store::DIR), None);
    }
}

/// Takes off the nicknames an older version let through that today's rules
/// refuse, once a world: at the first tick, where the permission handler
/// answers for players who are not on.
fn check_nicknames(game: &mut Game<'_>, smp: &mut Smp, dir: &std::path::Path) {
    if std::mem::replace(&mut smp.nicks_checked, true) {
        return;
    }
    let Ok(n) = &mut smp.nicks else {
        return;
    };
    // A failed answer keeps the nickname.
    let bypass: HashSet<u128> = n
        .all()
        .into_iter()
        .map(|(uuid, _)| uuid)
        .filter(|&uuid| perm_glue::ask(game.h, uuid, May::NickBypass) != Some(false))
        .collect();
    let names = ServerNames::read(dir, smp.economy.as_ref().ok());
    for (uuid, nick, why) in n.purge(&names, &|uuid| bypass.contains(&uuid)) {
        let real = names
            .name_of(uuid)
            .unwrap_or_else(|| smp_store::uuid_string(uuid));
        log::warn!("[smp] nickname {nick} of {real} taken off: {why}");
    }
    if let Err(e) = n.save() {
        log::error!("[smp] {e}");
    }
}

/// The names a nickname may not copy: the economy's accounts, the server's
/// `usercache.json` (everyone who has joined) and `ops.json`, beside the
/// world's folder. Read for each `/nick` and each second with changes.
struct ServerNames {
    /// (UUID, real name).
    names: Vec<(u128, String)>,
    /// The operators' names.
    ops: Vec<String>,
}

impl ServerNames {
    fn read(world: &std::path::Path, economy: Option<&Economy>) -> Self {
        let mut names: Vec<(u128, String)> = economy
            .map(|e| e.accounts().into_iter().map(|a| (a.0, a.1)).collect())
            .unwrap_or_default();
        let server = world.parent().unwrap_or(world);
        let list = |file: &str| -> Vec<serde_json::Value> {
            std::fs::read(server.join(file))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default()
        };
        for e in list("usercache.json") {
            if let (Some(name), Some(uuid)) = (
                e["name"].as_str(),
                e["uuid"].as_str().and_then(smp_store::parse_uuid),
            ) && !names.iter().any(|(u, _)| *u == uuid)
            {
                names.push((uuid, name.to_owned()));
            }
        }
        let ops = list("ops.json")
            .iter()
            .filter_map(|e| e["name"].as_str().map(str::to_owned))
            .collect();
        Self { names, ops }
    }
}

impl smp_nick::Names for ServerNames {
    fn known(&self) -> Vec<(Option<u128>, String)> {
        self.names
            .iter()
            .map(|(u, n)| (Some(*u), n.clone()))
            .chain(self.ops.iter().map(|n| (None, n.clone())))
            .collect()
    }
    fn find(&self, name: &str) -> Option<(u128, String)> {
        self.names
            .iter()
            .find(|(_, n)| n.eq_ignore_ascii_case(name))
            .cloned()
    }
    fn name_of(&self, uuid: u128) -> Option<String> {
        self.names
            .iter()
            .find(|(u, _)| *u == uuid)
            .map(|(_, n)| n.clone())
    }
}

/// A player's sidebar lines as the game shows them.
fn sidebar(title: &str, lines: &[Line]) -> crate::host::NativeSidebar {
    let lines = lines
        .iter()
        .map(|l| match l {
            Line::Name(name) => (
                Text::literal(name.clone()).with_color(text::GREEN).bold(),
                None,
            ),
            Line::Stat { label, value } => {
                let color = match *label {
                    "Balance" => text::GOLD,
                    "Online" => text::GREEN,
                    _ => text::WHITE,
                };
                (
                    Text::literal(*label).with_color(text::GRAY),
                    Some(Text::literal(value.clone()).with_color(color)),
                )
            }
            Line::Gap => (Text::literal(""), None),
            Line::Footer(address) => (Text::literal(address.clone()).with_color(text::AQUA), None),
        })
        .collect();
    crate::host::NativeSidebar {
        title: Text::literal(title).with_color(text::GOLD).bold(),
        lines,
    }
}

/// The market's prices written now, when they changed (the world closes).
fn flush_book(smp: &mut Smp) {
    if let Some((path, book)) = smp.market.book_to_write(crate::now_ms(), true) {
        let _one = WRITES.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = smp_store::write_json_compact(&path, &book) {
            log::error!("[smp] {e}");
        }
    }
}

/// The world closed: its files are written and its state let go.
pub fn closed() {
    REGION_WORK.store(false, std::sync::atomic::Ordering::Relaxed);
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    INTERACTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    if let Some(smp) = state.as_mut() {
        save_now(smp);
    }
    *state = None;
    teams::closed();
}

#[cfg(test)]
static STATE_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod trade_log_tests {
    use super::*;

    #[test]
    fn a_trade_is_told_to_block_log_one_giver_at_a_time() {
        let items = serde_json::json!([
            { "item": "minecraft:diamond", "count": 3, "plain": true },
            { "item": "minecraft:apple", "count": 12, "plain": true },
        ]);
        assert_eq!(
            trade_log_line(0xab, "Alex", "Steve", &items, 20).as_deref(),
            Some(
                "co record trade 000000000000000000000000000000ab Alex Steve 3 diamond, 12 apple, 20 coins"
            )
        );
        // Coins alone count; nothing at all is not a line.
        assert!(trade_log_line(1, "Alex", "Steve", &serde_json::json!([]), 5).is_some());
        assert_eq!(
            trade_log_line(1, "Alex", "Steve", &serde_json::json!([]), 0),
            None
        );
    }
}

#[cfg(test)]
mod auction_provenance_tests {
    use super::*;

    #[test]
    fn a_sale_from_a_slot_leaves_the_rest_there_and_never_takes_from_elsewhere() {
        use mod_api::prelude::ItemsHost;
        let mut host = mod_api::testing::FakeHost::new();
        let emerald = mod_api::Identifier::parse("minecraft:emerald").unwrap();
        host.registries.resolve_items([emerald.clone()]).unwrap();
        let ten = ItemStack::new(host.item_key(&emerald).unwrap(), 10).unwrap();
        let rest = |count| left_in_slot(&ten, count).map(|r| r.map_or(0, |r| r.count()));
        assert_eq!(rest(4), Some(6));
        assert_eq!(rest(10), Some(0));
        assert_eq!(rest(11), None);
    }

    #[test]
    fn removal_refuses_holds_and_partial_tracked_listings() {
        let err = check_listing_removal(true, 8, 8, || true).unwrap_err();
        assert!(err.contains("quarantined"));
        let err = check_listing_removal(false, 8, 7, || true).unwrap_err();
        assert!(err.contains("whole tracked stack"));
        assert_eq!(check_listing_removal(false, 8, 8, || true), Ok(()));
        assert_eq!(check_listing_removal(false, 8, 7, || false), Ok(()));
    }

    #[test]
    fn tracked_delivery_uses_the_component_stack_limit() {
        use mod_api::Tag;
        let raised = Tag::compound([("minecraft:max_stack_size", Tag::Byte(32))]);
        let removed = Tag::compound([(
            "!minecraft:max_stack_size",
            Tag::Compound(Default::default()),
        )]);
        assert_eq!(delivery_stack_limit(Some(&raised), || Some(16)), Some(32));
        assert_eq!(delivery_stack_limit(Some(&removed), || Some(16)), Some(1));
        assert_eq!(delivery_stack_limit(None, || Some(16)), Some(16));
    }

    #[test]
    fn tracked_delivery_requires_an_empty_player_slot() {
        let mut slots = vec![Some("matching stack"); 36];
        slots.push(None);
        assert_eq!(empty_delivery_slot(&slots), None);
        slots[7] = None;
        assert_eq!(empty_delivery_slot(&slots), Some(7));
    }

    #[test]
    fn menu_bag_refuses_quarantined_plain_stacks() {
        // Quarantined plain stacks are excluded from carried() and block count() for that item id
        // so /clear can never take a quarantined stack in place of a clean one.
        let main = [
            ("minecraft:diamond", 16, true, true),
            ("minecraft:iron_ingot", 32, true, false),
            ("minecraft:gold_ingot", 8, false, false),
        ];
        assert_eq!(
            menu_carried(main),
            vec![("minecraft:iron_ingot".to_owned(), 32)]
        );
        let all = [
            ("minecraft:diamond", true, true),
            ("minecraft:iron_ingot", true, false),
            ("minecraft:gold_ingot", false, false),
        ];
        assert_eq!(menu_sellable_count(main, all, "minecraft:diamond"), 0);
        assert_eq!(menu_sellable_count(main, all, "minecraft:iron_ingot"), 32);
        assert_eq!(menu_sellable_count(main, all, "minecraft:gold_ingot"), 0);

        // Even when a clean stack sits in main inventory, a quarantined same-id stack in offhand
        // zeroes sellable count so /clear cannot touch it.
        let main_clean = [("minecraft:diamond", 10, true, false)];
        let all_with_offhand_quarantine = [
            ("minecraft:diamond", true, false),
            ("minecraft:diamond", true, true),
        ];
        assert_eq!(
            menu_sellable_count(main_clean, all_with_offhand_quarantine, "minecraft:diamond"),
            0
        );

        assert_eq!(
            shop_stack_rejection(true, true),
            Some("That stack is quarantined and can't be sold.")
        );
        assert_eq!(
            shop_stack_rejection(false, true),
            Some("That stack is quarantined and can't be sold.")
        );
        assert_eq!(
            shop_stack_rejection(false, false),
            Some("The market only takes plain items (not worn, named or enchanted).")
        );
        assert_eq!(shop_stack_rejection(true, false), None);
    }

    #[test]
    fn rtp_cadence_caps_per_player_advances_to_once_per_four_global_ticks() {
        // First read is always eligible; subsequent reads within the same 4-tick window are gated
        // even if N regions fire level_tick_post on the same global tick.
        assert!(rtp_cadence_due(None, 0));
        assert!(rtp_cadence_due(None, 7));
        assert!(!rtp_cadence_due(Some(4), 4));
        assert!(!rtp_cadence_due(Some(4), 5));
        assert!(!rtp_cadence_due(Some(4), 7));
        assert!(rtp_cadence_due(Some(4), 8));
        assert!(rtp_cadence_due(Some(4), 100));
    }

    #[test]
    fn rtp_level_tick_skips_unowned_chunks_and_advances_once_per_four_ticks() {
        let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use mod_api::__private::game::{BackendMutRefOf, BackendRefOf};
        use mod_api::__private::parts_installation::{block_key, block_key_slot};
        use mod_api::prelude::{
            ConfigServerHost, EntitiesHost, KeysBackend, LevelsBackend, RecipesHost,
            WorldEditServerHost,
        };
        use mod_api::{
            Backend, BackendMut, BackendMutRef, BackendRef, BlockKey, BlockState, BlockStateRecord,
            ColumnBlocks, DimensionKey, Host, LevelRef, ServerHost, WorldEpoch,
        };
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

        struct RtpRegionHost {
            dir: PathBuf,
            level: LevelRef,
            loaded: HashSet<(i32, i32)>,
            read_calls: AtomicUsize,
        }

        impl Host for RtpRegionHost {
            fn backend(&self) -> Option<BackendRef<'_>> {
                Some(BackendRef::of(self))
            }
        }
        impl EntitiesHost for RtpRegionHost {
            fn level(&self, dimension: &str) -> Option<LevelRef> {
                (dimension == smp_places::OVERWORLD).then_some(self.level)
            }
        }
        impl RecipesHost for RtpRegionHost {
            fn recipe_types(&self) -> std::sync::Arc<[String]> {
                std::sync::Arc::from([])
            }
        }
        mod_api::impl_host_areas!(RtpRegionHost, except(entities, recipes));

        impl ServerHost for RtpRegionHost {
            fn backend_mut(&mut self) -> Option<BackendMutRef<'_>> {
                Some(BackendMutRef::of(self))
            }
        }
        impl ConfigServerHost for RtpRegionHost {
            fn world_dir(&self) -> Option<PathBuf> {
                Some(self.dir.clone())
            }
        }
        impl WorldEditServerHost for RtpRegionHost {
            fn read_columns(
                &self,
                _dimension: &str,
                columns: &[(i32, i32)],
                _heightmap: mod_api::Heightmap,
                _span: (u32, u32),
            ) -> Result<ColumnBlocks, String> {
                self.read_calls.fetch_add(1, Relaxed);
                // Return all lava so rtp_look rejects the chunk and advances to the next candidate.
                let lava = BlockState::from(BlockStateRecord::new(block_key(1), 0));
                let air = BlockState::from(BlockStateRecord::new(block_key(2), 0));
                let mut blocks = Vec::with_capacity(columns.len() * 3);
                for _ in 0..columns.len() {
                    blocks.extend_from_slice(&[0u16, 1, 1]);
                }
                Ok(ColumnBlocks {
                    palette: vec![lava, air],
                    bases: vec![Some(64); columns.len()],
                    blocks,
                    tints: vec![0; columns.len() * 3],
                })
            }
        }
        mod_api::impl_server_host_areas!(RtpRegionHost, except(config, world_edit));

        impl Backend for RtpRegionHost {}
        impl KeysBackend for RtpRegionHost {
            fn block_key_id(&self, key: BlockKey) -> String {
                match block_key_slot(key) {
                    1 => "minecraft:lava".into(),
                    2 => "minecraft:air".into(),
                    _ => "minecraft:grass_block".into(),
                }
            }
        }
        impl mod_api::prelude::LevelsClientBackend for RtpRegionHost {}
        impl LevelsBackend for RtpRegionHost {
            fn level_chunk_ref(&self, level: LevelRef, pos: [i32; 2]) -> Option<mod_api::ChunkRef> {
                (level == self.level).then(|| mod_api::ChunkRef::new(level, pos))
            }
            fn chunk_loaded(&self, chunk: mod_api::ChunkRef) -> bool {
                chunk.level() == self.level
                    && self.loaded.contains(&(chunk.pos()[0], chunk.pos()[1]))
            }
        }
        mod_api::impl_backend_areas!(RtpRegionHost, except(keys, levels));
        impl BackendMut for RtpRegionHost {}
        mod_api::impl_backend_mut_areas!(RtpRegionHost);

        let dir = std::env::temp_dir().join(format!("smp-rtp-region-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let smp_dir = dir.join(smp_store::DIR);
        let ow = LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD);

        let mut reg_empty = RtpRegionHost {
            dir: dir.clone(),
            level: ow,
            loaded: HashSet::new(),
            read_calls: AtomicUsize::new(0),
        };
        let uuid = 99u128;
        let me = Player {
            uuid,
            name: "Explorer".into(),
            may: Grants::NONE,
        };
        let body = Body {
            uuid,
            name: "Explorer".into(),
            at: Place {
                dimension: smp_places::OVERWORLD.into(),
                x: 0.0,
                y: 64.0,
                z: 0.0,
            },
            health: 20.0,
        };
        // Seed an `/rtp` search with screened candidate chunks.
        let (first_chunk, second_chunk) = {
            let mut guard = state(smp_dir.clone(), &reg_empty);
            let smp = guard.as_mut().unwrap();
            let places = smp.places.as_mut().unwrap();
            places.config.cooldown_seconds = 0;
            places.config.rtp_attempts = 4;
            let _ = places.command(&me, &[body], 1_000, "rtp");
            places.rtp_screen(&mut |_| None);
            let candidates = places.rtp_candidate_chunks(uuid);
            assert!(candidates.len() >= 2);
            let (c0, c1) = (candidates[0], candidates[1]);
            RTP.store(true, Relaxed);
            (c0, c1)
        };

        TICKS.store(100, Relaxed);

        // 1. Non-owning region ticks: chunk is NOT loaded here -> 0 read_columns calls!
        rtp_level_tick(&mut Game::new(&mut reg_empty), &smp_dir);
        assert_eq!(reg_empty.read_calls.load(Relaxed), 0);

        // 2. Owning region for first_chunk ticks at global tick 100 -> reads once, advances to second_chunk.
        let mut reg_a = RtpRegionHost {
            dir: dir.clone(),
            level: ow,
            loaded: [first_chunk].into_iter().collect(),
            read_calls: AtomicUsize::new(0),
        };
        rtp_level_tick(&mut Game::new(&mut reg_a), &smp_dir);
        assert_eq!(reg_a.read_calls.load(Relaxed), 1);

        // 3. Owning region for second_chunk ticks on the SAME global tick 100 -> gated by 4-tick cadence!
        let mut reg_b = RtpRegionHost {
            dir: dir.clone(),
            level: ow,
            loaded: [second_chunk].into_iter().collect(),
            read_calls: AtomicUsize::new(0),
        };
        rtp_level_tick(&mut Game::new(&mut reg_b), &smp_dir);
        assert_eq!(
            reg_b.read_calls.load(Relaxed),
            0,
            "second region must not advance the same player's /rtp in the same 4-tick window"
        );

        // 4. Advance global tick to 104 -> now Region B is allowed to read second_chunk!
        TICKS.store(104, Relaxed);
        rtp_level_tick(&mut Game::new(&mut reg_b), &smp_dir);
        assert_eq!(reg_b.read_calls.load(Relaxed), 1);

        closed();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn region_queue_tracks_pending_sell_refreshes() {
        let mut queue = RegionQueue::default();
        assert!(!queue.has_pending_work(false));
        queue.sell_refreshes.insert(7);
        assert!(queue.has_pending_work(false));
        queue.sell_refreshes.remove(&7);
        assert!(!queue.has_pending_work(false));
    }
}

#[cfg(test)]
mod console_tests {
    use super::*;
    use mod_api::prelude::ItemsHost;
    use mod_api::testing::FakeHost;
    use mod_api::{
        BackendMutRef, BackendRef, CommandArgument, CommandArgumentValue, CommandInvocation,
        CommandSource, Commands, DimensionKey, Host, Identifier, ItemStack, Messages,
        PermissionLevel, Players, ServerHost,
    };
    use std::sync::Arc;

    struct ConsoleTestHost {
        inner: FakeHost,
        world_dir: Option<PathBuf>,
    }

    impl ConsoleTestHost {
        fn new() -> Self {
            Self {
                inner: FakeHost::new(),
                world_dir: None,
            }
        }

        fn feedback_lines(&mut self) -> Vec<String> {
            fn render(t: &mod_api::Text, out: &mut String) {
                if let mod_api::text::TextContent::Literal(s) = &t.content {
                    out.push_str(s);
                }
                for child in &t.children {
                    render(child, out);
                }
            }
            std::mem::take(&mut self.inner.commands.feedback)
                .into_iter()
                .map(|t| {
                    let mut s = String::new();
                    render(&t, &mut s);
                    s
                })
                .collect()
        }
    }

    impl mod_api::prelude::RecipesHost for ConsoleTestHost {
        fn recipe_types(&self) -> Arc<[String]> {
            Arc::from([])
        }
        fn recipes_of_type(&self, _kind: &str) -> Arc<[mod_api::Recipe]> {
            Arc::from([])
        }
    }

    impl Host for ConsoleTestHost {
        fn backend(&self) -> Option<BackendRef<'_>> {
            self.inner.backend()
        }
    }

    impl ServerHost for ConsoleTestHost {
        fn backend_mut(&mut self) -> Option<BackendMutRef<'_>> {
            self.inner.backend_mut()
        }
    }

    impl mod_api::prelude::ServicesServerHost for ConsoleTestHost {
        fn commands(&mut self) -> &mut dyn Commands {
            &mut self.inner.commands
        }
        fn messages(&self) -> &dyn Messages {
            &self.inner.messages
        }
        fn players(&self) -> &dyn Players {
            &self.inner.players
        }
    }

    impl mod_api::prelude::PlayersHost for ConsoleTestHost {
        fn player(&self, uuid: u128) -> Option<mod_api::PlayerRef> {
            self.inner.player(uuid)
        }
    }

    mod_api::impl_host_areas!(ConsoleTestHost, except(recipes, players));
    impl mod_api::prelude::ConfigServerHost for ConsoleTestHost {
        fn world_dir(&self) -> Option<PathBuf> {
            self.world_dir.clone()
        }
    }
    mod_api::impl_server_host_areas!(ConsoleTestHost, except(services, config));

    pub(super) fn open_fixture(config: serde_json::Value, teams: serde_json::Value) -> Smp {
        let dir = scratch_world("teams");
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        std::fs::write(dir.join("teams.json"), teams.to_string()).unwrap();
        let smp = open(dir.clone(), &ConsoleTestHost::new());
        std::fs::remove_dir_all(dir).unwrap();
        smp
    }

    fn scratch_world(name: &str) -> PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch")
            .join(format!("console-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch world dir");
        dir
    }

    fn inv(literals: &[&str], args: Vec<(&str, CommandArgumentValue)>) -> CommandInvocation {
        CommandInvocation::new(
            literals.iter().map(|s| (*s).to_owned()).collect(),
            args.into_iter()
                .map(|(k, v)| CommandArgument::new(k.to_owned(), v))
                .collect(),
            DimensionKey::OVERWORLD,
            [0.0; 3],
        )
    }

    fn run(
        host: &mut ConsoleTestHost,
        world: &std::path::Path,
        source: &CommandSource,
        invocation: &CommandInvocation,
    ) -> (bool, Vec<String>) {
        let mut ran = false;
        {
            let mut game = Game::new(host);
            perform_console_in(&mut game, world.to_path_buf(), source, invocation, &mut ran);
        }
        (ran, host.feedback_lines())
    }

    #[test]
    fn a_config_cannot_switch_recipe_linked_selling_on() {
        let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let world = scratch_world("recipe-sell");
        let dir = world.join(smp_store::DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"market":{"enabled":true,"recipe_sell":true}}"#,
        )
        .unwrap();
        let mut host = ConsoleTestHost::new();
        host.world_dir = Some(world.clone());
        assert!(
            !state(dir, &host)
                .as_ref()
                .unwrap()
                .market
                .config
                .recipe_sell
        );
        closed();
        std::fs::remove_dir_all(world).unwrap();
    }

    #[test]
    fn legacy_config_hides_order_commands_until_enabled() {
        let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let world = scratch_world("order-commands");
        let dir = world.join(smp_store::DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), r#"{"market":{"enabled":true}}"#).unwrap();
        let mut host = ConsoleTestHost::new();
        host.world_dir = Some(world.clone());
        let disabled = disabled_words(&mut host);
        assert!(disabled.contains(&"order") && disabled.contains(&"orders"));
        assert!(!disabled.contains(&"market"));
        {
            let mut guard = state(dir, &host);
            let orders = &mut guard.as_mut().unwrap().market.config.orders;
            assert!(!orders.enabled);
            assert_eq!(orders.tax_percent, 3);
            orders.enabled = true;
        }
        let disabled = disabled_words(&mut host);
        assert!(!disabled.contains(&"order") && !disabled.contains(&"orders"));
        closed();
        std::fs::remove_dir_all(world).unwrap();
    }

    #[test]
    fn order_and_market_help_explain_the_actions_with_examples() {
        let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let world = scratch_world("exchange-help");
        let mut host = ConsoleTestHost::new();
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        {
            let mut guard = state(world.join(smp_store::DIR), &host);
            guard.as_mut().unwrap().market.config.orders.enabled = true;
        }
        for (command, example) in [
            ("market help", "/worth diamond"),
            ("order", "/order sell hand"),
            ("order help", "/order sell hand"),
            ("orders help", "/order sell hand"),
            ("order buy", "/order buy hand"),
            ("order buy help", "/order buy hand"),
            ("order sell", "/order sell hand"),
            ("order sell help", "/order sell hand"),
            ("order cancel", "/order cancel #5"),
        ] {
            let words: Vec<_> = command.split_whitespace().collect();
            let (ran, lines) = run(&mut host, &world, &console, &inv(&words, vec![]));
            assert!(ran && lines.len() >= 3, "{command}: {lines:?}");
            assert!(
                lines.iter().any(|line| line.contains(example)),
                "{command}: {lines:?}"
            );
            assert!(
                lines
                    .iter()
                    .all(|line| !line.is_empty() && !line.contains("Usage:"))
            );
        }
        closed();
        std::fs::remove_dir_all(world).unwrap();
    }

    #[test]
    fn console_shows_a_linked_sell_quote_with_fixed_prices() {
        use super::super::smp_recipes::{Recipe, normalize_inputs};
        let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let world = scratch_world("linked-quote");
        let host = ConsoleTestHost::new();
        let mut smp = open(world.join(smp_store::DIR), &host);
        let mut c = smp_market::Config {
            items: [("test:timber", 10, 10), ("test:board", 3, 3)]
                .map(|(id, buy, sell)| (id.to_string(), smp_market::Price { buy, sell }))
                .into(),
            recipe_sell: true,
            ..Default::default()
        };
        c.dynamic.enabled = false;
        smp.market = smp_market::Market::new(
            c,
            &[Recipe {
                result: "test:board".into(),
                count: 4,
                inputs: normalize_inputs(vec![(vec!["test:timber".into()], 1)]).unwrap(),
            }],
        );
        let economy = smp.economy.as_ref().unwrap();
        let lines: Vec<String> = market_console(&smp, economy, Some("test:board"), 0)
            .iter()
            .map(Out::plain)
            .collect();
        // 85% of a quarter of 10 coins, rounded down; not the base 3.
        assert!(
            lines.iter().any(|l| l.contains("Sells for 2 coins")),
            "{lines:?}"
        );
    }

    #[test]
    fn console_runs_economy_market_ledger_and_admin_commands_cleanly() {
        let _serial = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        closed();
        let world = scratch_world("eco-market");
        let smp_dir = world.join(smp_store::DIR);
        {
            let mut eco = Economy::open(&smp_dir, smp_economy::Config::default()).unwrap();
            eco.seen(1, "Alice");
            eco.seen(2, "Bob");
            eco.save().unwrap();
        }

        let mut host = ConsoleTestHost::new();
        let diamond_id = Identifier::parse("minecraft:diamond").unwrap();
        host.inner
            .registries
            .resolve_items([diamond_id.clone()])
            .unwrap();
        let diamond = ItemStack::new(host.inner.item_key(&diamond_id).unwrap(), 1).unwrap();

        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        let cmd_block = CommandSource::CommandBlock {
            position: [0, 64, 0],
            level: DimensionKey::OVERWORLD,
            permission: PermissionLevel::Gamemasters,
        };

        // /bal <player> and bare /bal
        let (ran, lines) = run(
            &mut host,
            &world,
            &console,
            &inv(
                &["bal"],
                vec![("player", CommandArgumentValue::String("Alice".into()))],
            ),
        );
        assert!(ran);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("Alice:"), "{lines:?}");

        let (ran, lines) = run(&mut host, &world, &console, &inv(&["bal"], vec![]));
        assert!(ran);
        assert!(lines[0].contains("Usage: /balance <player>"), "{lines:?}");

        // /baltop and /eco stats
        let (ran, lines) = run(&mut host, &world, &console, &inv(&["baltop"], vec![]));
        assert!(ran);
        assert!(lines[0].contains("Richest players"), "{lines:?}");

        let (ran, lines) = run(&mut host, &world, &console, &inv(&["eco", "stats"], vec![]));
        assert!(ran);
        assert!(lines[0].contains("Money supply:"), "{lines:?}");

        // /eco give from console: succeeds, returns feedback + broadcast, no fake console account
        let (ran, lines) = run(
            &mut host,
            &world,
            &console,
            &inv(
                &["eco", "give"],
                vec![
                    ("player", CommandArgumentValue::String("Alice".into())),
                    ("amount", CommandArgumentValue::Integer(250)),
                    ("reason", CommandArgumentValue::String("event prize".into())),
                ],
            ),
        );
        assert!(ran);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("console gave 250 coins to Alice: event prize.")),
            "{lines:?}"
        );
        assert!(
            !host.inner.messages.broadcast_lines().is_empty(),
            "eco give still broadcasts to players"
        );

        // /eco take from console
        let (ran, lines) = run(
            &mut host,
            &world,
            &console,
            &inv(
                &["eco", "take"],
                vec![
                    ("player", CommandArgumentValue::String("Alice".into())),
                    ("amount", CommandArgumentValue::Integer(50)),
                    ("reason", CommandArgumentValue::String("refund fix".into())),
                ],
            ),
        );
        assert!(ran);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Took 50 coins from Alice.")),
            "{lines:?}"
        );

        // Low-level command block (level 2 < 3) is refused /eco give
        let (ran, lines) = run(
            &mut host,
            &world,
            &cmd_block,
            &inv(
                &["eco", "give"],
                vec![
                    ("player", CommandArgumentValue::String("Alice".into())),
                    ("amount", CommandArgumentValue::Integer(10)),
                    ("reason", CommandArgumentValue::String("test".into())),
                ],
            ),
        );
        assert!(ran);
        assert!(lines[0].contains("Only operators of level 3"), "{lines:?}");

        // Audit log records "by": "console" and no fake UUID-0 account was created
        let audit = std::fs::read_to_string(smp_dir.join("audit.log")).unwrap();
        assert!(audit.contains("\"by\":\"console\""), "{audit}");
        {
            let guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
            let eco = guard.as_ref().unwrap().economy.as_ref().unwrap();
            assert_eq!(eco.find("console"), None, "console must not get an account");
        }

        // /worth <item> and bare /worth
        let (ran, lines) = run(
            &mut host,
            &world,
            &console,
            &inv(
                &["worth"],
                vec![("item", CommandArgumentValue::Item(diamond.clone()))],
            ),
        );
        assert!(ran);
        assert_eq!(lines[0], "Diamond", "{lines:?}");

        let (ran, lines) = run(&mut host, &world, &console, &inv(&["worth"], vec![]));
        assert!(ran);
        assert!(lines[0].contains("Usage: /worth <item>"), "{lines:?}");

        // /market and /market <item>
        let (ran, lines) = run(&mut host, &world, &console, &inv(&["market"], vec![]));
        assert!(ran);
        assert!(lines[0].contains("Market: open"), "{lines:?}");

        let (ran, lines) = run(
            &mut host,
            &world,
            &console,
            &inv(
                &["market"],
                vec![("item", CommandArgumentValue::Item(diamond))],
            ),
        );
        assert!(ran);
        assert!(lines[0].contains("diamond:"), "{lines:?}");
        assert!(lines[0].contains("base "), "{lines:?}");

        // /ledger, /smp status, /smpadmin claims, /rules, /warps
        let (ran, lines) = run(&mut host, &world, &console, &inv(&["ledger"], vec![]));
        assert!(ran);
        assert!(!lines.is_empty());

        let (ran, lines) = run(
            &mut host,
            &world,
            &console,
            &inv(&["smp", "status"], vec![]),
        );
        assert!(ran);
        assert!(!lines.is_empty());

        let (ran, lines) = run(
            &mut host,
            &world,
            &console,
            &inv(
                &["smpadmin", "claims"],
                vec![("player", CommandArgumentValue::String("Alice".into()))],
            ),
        );
        assert!(ran);
        assert!(!lines.is_empty());

        let (ran, lines) = run(&mut host, &world, &console, &inv(&["rules"], vec![]));
        assert!(ran);
        assert!(lines[0].contains("Rules of this server:"), "{lines:?}");

        let (ran, lines) = run(&mut host, &world, &console, &inv(&["warps"], vec![]));
        assert!(ran);
        assert!(!lines.is_empty());

        // /nick <player> <nick> uses the `player` arg name from the disambiguated usage
        let (ran, lines) = run(
            &mut host,
            &world,
            &console,
            &inv(
                &["nick"],
                vec![
                    ("player", CommandArgumentValue::String("Alice".into())),
                    ("nick", CommandArgumentValue::String("Sunny".into())),
                ],
            ),
        );
        assert!(ran);
        assert!(
            lines.iter().any(|l| l.contains("Sunny")),
            "expected console /nick to set Alice's nick to Sunny, got {lines:?}"
        );

        // Player-only SMP command returns a clean error without panicking
        let (ran, lines) = run(&mut host, &world, &console, &inv(&["sell"], vec![]));
        assert!(ran);
        assert_eq!(lines, vec!["Only a player can run /sell."]);

        // Non-SMP command is ignored (ran == false)
        let (ran, lines) = run(&mut host, &world, &console, &inv(&["reports"], vec![]));
        assert!(!ran);
        assert!(lines.is_empty());

        closed();
        let _ = std::fs::remove_dir_all(&world);
    }

    #[test]
    fn region_queue_clears_busy_once_chart_refreshes_drain() {
        let mut queue = RegionQueue {
            market_chart_epoch: 3,
            market_chart_now: 60_000,
            ..Default::default()
        };
        assert!(
            !queue.has_pending_work(false),
            "nonzero market_chart_epoch alone must not keep region work permanently busy"
        );

        queue.chart_refreshes.insert(42);
        assert!(queue.has_pending_work(false));

        queue.chart_refreshes.remove(&42);
        assert!(
            !queue.has_pending_work(false),
            "queue returns to idle once queued far players are drained"
        );
    }
}
