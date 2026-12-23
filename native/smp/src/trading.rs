//! Shared navigation, private replies and chrome for the three trading menus.
use super::{Game, Smp, open_ah, open_market_page, orders, tell};
use crate::{
    smp_auction,
    smp_economy::{Economy, Out},
    smp_market::title_name,
    smp_market_menu::{self as menu, Page, Prefs},
    smp_store::uuid_string,
    smp_style::{self as style, icons},
};
use mod_api::ItemStack;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Frame {
    Market(Page, Prefs),
    MarketCommand(Page, Prefs),
    Orders(orders::Location),
    Auction(smp_auction::Page),
    // Apply saved sorting only on entry from a command.
    AuctionCommand(smp_auction::Page),
    Bid {
        page: smp_auction::Page,
        minimum: i64,
        amount: Option<i64>,
    },
    Listing(super::listing::Form),
}

impl Frame {
    fn input_value(&self) -> Option<i64> {
        match self {
            Self::Orders(location) => location.input_value(),
            Self::Listing(form) => form.input_value(),
            Self::Bid { amount, .. } => *amount,
            Self::Market(Page::ConfirmInstant(_, _, qty), _) => Some(i64::from(*qty)),
            _ => None,
        }
    }

    fn is_auction(&self) -> bool {
        matches!(
            self,
            Self::Auction(_) | Self::AuctionCommand(_) | Self::Bid { .. } | Self::Listing(_)
        )
    }

    pub fn label(&self, smp: &Smp) -> String {
        match self {
            Self::Market(page, prefs) | Self::MarketCommand(page, prefs) => match page {
                Page::Categories(_) => "Categories".into(),
                Page::Search(0) if prefs.query.is_empty() && prefs.filter == menu::Filter::All => {
                    "Market".into()
                }
                Page::Favorites(i) => format!("Favorites · page {}", i + 1),
                Page::Category(i, p) => format!(
                    "{} · page {}",
                    menu::categories(
                        &smp.shop_config,
                        &smp.market.config,
                        super::loaders::enabled(smp)
                    )
                    .get(*i)
                    .map_or("Market", |c| &c.1),
                    p + 1
                ),
                Page::Search(p) if prefs.query.is_empty() => {
                    format!("{} · page {}", prefs.filter.name(), p + 1)
                }
                Page::Search(p) => format!("Search · {} · page {}", prefs.query, p + 1),
                Page::Item(id, ..)
                | Page::Quantity(id, _)
                | Page::QuickOffer(id)
                | Page::ConfirmInstant(id, ..) => title_name(id),
                Page::Options => "Filter & Sort".into(),
            },
            Self::Orders(location) => location.label(),
            Self::Auction(page) | Self::AuctionCommand(page) | Self::Bid { page, .. } => {
                page.label()
            }
            Self::Listing(form) => form.label().into(),
        }
    }

    pub fn search_command(
        mut self,
        g: &mut Game<'_>,
        smp: &mut Smp,
        who: u128,
        raw: &str,
    ) -> Vec<Out> {
        let text = menu::sanitize(raw);
        if text.is_empty() {
            let what = match self {
                Self::Market(..) | Self::MarketCommand(..) => "Search Market",
                Self::Orders(_) => "Search orders",
                _ => "Search auctions",
            };
            prompt(g, smp, who, self, what);
            return vec![];
        }
        match self.input(g, smp, who, raw, text) {
            Ok(()) => self.open(g, smp, who),
            Err(message) => vec![style::error(message)],
        }
    }

    fn input(
        &mut self,
        g: &mut Game<'_>,
        smp: &mut Smp,
        who: u128,
        raw: &str,
        text: String,
    ) -> Result<(), String> {
        match self {
            Frame::MarketCommand(page, prefs) => {
                prefs.query = text;
                *page = Page::Search(0);
                Ok(())
            }
            Frame::Market(page, prefs)
                if matches!(
                    page,
                    Page::Quantity(..) | Page::QuickOffer(_) | Page::ConfirmInstant(..)
                ) =>
            {
                let qty = raw
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| "Enter a positive whole quantity.".to_string())?;
                let (id, kind, push_from) = match page {
                    Page::Quantity(id, buy) => (
                        id.clone(),
                        if *buy {
                            menu::InstantKind::Buy
                        } else {
                            menu::InstantKind::Sell
                        },
                        true,
                    ),
                    Page::QuickOffer(id) => (id.clone(), menu::InstantKind::QuickOffer, true),
                    Page::ConfirmInstant(id, kind, _) => (id.clone(), *kind, false),
                    _ => unreachable!(),
                };
                orders::validate_custom_instant(g, smp, who, &id, kind, qty)?;
                if push_from {
                    smp.navigation
                        .push(who, Frame::Market(page.clone(), prefs.clone()));
                }
                *page = Page::ConfirmInstant(id, kind, qty);
                Ok(())
            }
            Frame::Market(page, prefs) => {
                if prefs.query != text || !matches!(page, Page::Search(0)) {
                    smp.navigation
                        .push(who, Frame::Market(page.clone(), prefs.clone()));
                }
                prefs.query = text;
                *page = Page::Search(0);
                Ok(())
            }
            Frame::Orders(location) => {
                g.acting = Some(who);
                location.input(g, raw, &mut smp.navigation, who)
            }
            Frame::Listing(form) => form.input(raw.trim()),
            Frame::Bid {
                minimum, amount, ..
            } => {
                let bid = crate::smp_economy::parse_amount(raw.trim())
                    .filter(|value| *value >= *minimum)
                    .ok_or_else(|| {
                        format!(
                            "Enter a bid of at least {} coins.",
                            Economy::number(*minimum)
                        )
                    })?;
                *amount = Some(bid);
                Ok(())
            }
            Frame::AuctionCommand(page) => {
                *page = smp_auction::Page::command_search(text);
                Ok(())
            }
            Frame::Auction(page) => {
                page.search(text);
                Ok(())
            }
        }
    }

    pub fn open(self, g: &mut Game<'_>, smp: &mut Smp, who: u128) -> Vec<Out> {
        match self {
            Self::Market(page, prefs) | Self::MarketCommand(page, prefs) => {
                smp.market_menus.prefs.insert(who, prefs);
                open_market_page(g, smp, who, page, crate::now_ms())
            }
            Self::Orders(location) => orders::open(g, smp, who, location)
                .err()
                .map(style::error)
                .into_iter()
                .collect(),
            Self::Auction(page) => open_ah(g, smp, who, page),
            Self::Listing(form) => super::listing::open(g, smp, who, form),
            Self::Bid {
                page,
                minimum,
                amount,
            } => super::open_ah_bid(g, smp, who, page, amount.map(|amount| (minimum, amount))),
            Self::AuctionCommand(mut page) => {
                if let Some(profile) = smp.market_menus.profiles.get(&who) {
                    page.restore_preferences(profile, crate::now_ms() as u64 ^ who as u64);
                }
                open_ah(g, smp, who, page)
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Navigation {
    pub history: HashMap<u128, Vec<Frame>>,
    pub listing_forms: HashMap<u128, super::listing::View>,
    pub prompts: HashMap<u128, Prompt>,
    pub late_replies: HashMap<u128, i64>,
    next_token: u64,
}
pub(super) struct Prompt {
    pub token: u64,
    pub expires: i64,
    pub from: Frame,
    pub pending: Option<String>,
    pub sign: Option<super::sign_input::Sign>,
    what: &'static str,
}

impl Navigation {
    pub fn push(&mut self, who: u128, from: Frame) {
        let history = self.history.entry(who).or_default();
        // A player can switch categories indefinitely without closing the menu.
        if history.len() >= 64 {
            history.remove(1);
        }
        history.push(from);
    }
    pub fn parent(&self, who: u128) -> Option<&Frame> {
        self.history.get(&who)?.last()
    }
    pub fn pop(&mut self, who: u128) -> Option<Frame> {
        self.history.get_mut(&who)?.pop()
    }
    pub fn clear_search(&mut self, who: u128) -> Option<Frame> {
        let mut frame = self.pop(who)?;
        while matches!(&frame, Frame::Market(Page::Search(_), prefs) if !prefs.query.is_empty())
            || matches!(&frame, Frame::Orders(location) if location.is_search())
        {
            frame = self.pop(who)?;
        }
        Some(frame)
    }
    pub fn clear(&mut self, who: u128) {
        self.late_replies.remove(&who);
        self.history.remove(&who);
        self.prompts.remove(&who);
    }
}

const SETTINGS_FILE: &str = "trading_preferences.json";

pub(super) fn load_menus(dir: &std::path::Path) -> menu::Menus {
    match crate::smp_store::read_json(&dir.join(SETTINGS_FILE)) {
        Ok(mut profiles) => {
            read_high_demand(&mut profiles);
            menu::Menus {
                profiles,
                ..Default::default()
            }
        }
        Err(error) => {
            log::error!("[smp] Trading preferences unavailable: {error}");
            menu::Menus {
                read_only: true,
                ..Default::default()
            }
        }
    }
}

fn read_high_demand(profiles: &mut std::collections::HashMap<u128, menu::Profile>) {
    for profile in profiles.values_mut() {
        if std::mem::take(&mut profile.high_demand) {
            profile.sort = menu::Sort::Demand;
        }
    }
}

pub(super) fn save_menus(dir: &std::path::Path, menus: &mut menu::Menus) {
    if !menus.dirty || menus.read_only {
        return;
    }
    let mut saved = menus.profiles.clone();
    for profile in saved.values_mut() {
        if profile.sort == menu::Sort::Demand {
            profile.sort = menu::Sort::Popular;
            profile.high_demand = true;
        }
    }
    match crate::smp_store::save_json(&dir.join(SETTINGS_FILE), &saved) {
        Ok(()) => menus.dirty = false,
        Err(error) => log::error!("[smp] Saving trading preferences: {error}"),
    }
}

pub(super) fn retire(smp: &mut Smp, who: u128) {
    smp.navigation.listing_forms.remove(&who);
    smp.quotes.remove(&who);
    smp.market_menus.views.remove(&who);
    smp.market_menus.shown.remove(&who);
    smp.order_menus.remove(&who);
    if let Some(a) = &mut smp.auction {
        a.close(who);
    }
}

pub(super) fn restore_sign(g: &mut Game<'_>, smp: &mut Smp, who: u128) -> bool {
    let Some(sign) = smp
        .navigation
        .prompts
        .get_mut(&who)
        .and_then(|p| p.sign.take())
    else {
        return false;
    };
    sign.restore(g, who);
    true
}

pub(super) fn reset(smp: &mut Smp, who: u128) {
    retire(smp, who);
    smp.navigation.clear(who);
    smp.market_menus.opened(who);
}

pub(super) fn prompt(g: &mut Game<'_>, smp: &mut Smp, who: u128, from: Frame, what: &'static str) {
    retire(smp, who);
    smp.navigation.late_replies.remove(&who);
    smp.navigation.next_token = smp.navigation.next_token.wrapping_add(1);
    let token = smp.navigation.next_token;
    g.native_close_menu(who);
    let sign =
        super::sign_input::Sign::open(g, who, token, what, "Blank to go back", from.input_value());
    let fallback = sign.is_none();
    smp.navigation.prompts.insert(
        who,
        Prompt {
            token,
            expires: crate::now_ms() + menu::SEARCH_MS,
            from,
            what,
            pending: None,
            sign,
        },
    );
    if fallback {
        tell(g, who, vec![instructions(&smp.navigation.prompts[&who])]);
    }
}

fn instructions(prompt: &Prompt) -> Out {
    let root = if prompt.from.is_auction() {
        "ah"
    } else {
        "market"
    };
    style::rich(vec![
        style::Span::new(
            format!("{} · Reply privately in chat · 60s ", prompt.what),
            style::AQUA,
        ),
        style::button(
            "Cancel",
            format!("/{root} input {} cancel", prompt.token),
            "Return to the menu",
        ),
    ])
}

pub(super) fn reply(g: &mut Game<'_>, smp: &mut Smp, who: u128, line: &str) -> Vec<Out> {
    let mut args = line.split_whitespace();
    let root = args.next();
    args.next();
    let token = args.next().and_then(|v| v.parse::<u64>().ok());
    let Some(prompt) = smp.navigation.prompts.get(&who) else {
        return vec![style::warn("This prompt has expired.")];
    };
    if token != Some(prompt.token) || (root == Some("ah")) != prompt.from.is_auction() {
        return vec![style::warn("Use the most recent prompt.")];
    }
    answer(g, smp, who, &args.collect::<Vec<_>>().join(" "))
}

// Chat can arrive on a host without inventory/menu access. Consume it immediately,
// then apply the first line once on the player's owning region.
pub(super) fn drain(g: &mut Game<'_>, smp: &mut Smp, level: Option<mod_api::LevelRef>) {
    let ready: Vec<_> = smp
        .navigation
        .prompts
        .iter()
        .filter_map(|(&who, p)| {
            (p.pending.is_some() && g.is_local_in_level(who, level)).then_some(who)
        })
        .collect();
    let acting = g.acting;
    for who in ready {
        g.acting = Some(who);
        let raw = smp
            .navigation
            .prompts
            .get_mut(&who)
            .unwrap()
            .pending
            .take()
            .unwrap();
        let out = answer(g, smp, who, &raw);
        tell(g, who, out);
    }
    g.acting = acting;
}

fn answer(g: &mut Game<'_>, smp: &mut Smp, who: u128, raw: &str) -> Vec<Out> {
    let was_sign = restore_sign(g, smp, who);
    let mut prompt = smp.navigation.prompts.remove(&who).unwrap();
    let enabled = if prompt.from.is_auction() {
        smp.switches.on(super::Part::Auction)
            && smp.auction.as_ref().is_some_and(|a| a.config.enabled)
    } else {
        smp.switches.on(super::Part::Market) && smp.market.config.enabled
    };
    if !enabled
        || crate::now_ms() >= prompt.expires
        || smp.in_trade(who)
        || smp.sell_boxes.contains_key(&who)
    {
        smp.navigation.clear(who);
        return vec![style::warn(
            "Trading input expired. Your message stayed private.",
        )];
    }
    let text = menu::sanitize(raw);
    if raw.trim().eq_ignore_ascii_case("cancel") {
        return prompt.from.open(g, smp, who);
    }
    let result = if text.is_empty() {
        Err("Enter a value or click Cancel.".into())
    } else {
        prompt.from.input(g, smp, who, raw, text)
    };
    if let Err(message) = result {
        prompt.expires = crate::now_ms() + menu::SEARCH_MS;
        prompt.pending = None;
        if was_sign {
            smp.navigation.next_token = smp.navigation.next_token.wrapping_add(1);
            prompt.token = smp.navigation.next_token;
            let hint = match &prompt.from {
                Frame::Bid { minimum, .. } => format!("Min {minimum}c"),
                Frame::Orders(location) => location.input_hint(g),
                Frame::Listing(_) => "Whole coins only".into(),
                Frame::Market(
                    Page::Quantity(..) | Page::QuickOffer(_) | Page::ConfirmInstant(..),
                    _,
                ) => "Whole number".into(),
                _ => "Enter an item".into(),
            };
            prompt.sign = super::sign_input::Sign::open(
                g,
                who,
                prompt.token,
                prompt.what,
                &hint,
                prompt.from.input_value(),
            );
        }
        let mut out = vec![style::error(message)];
        if prompt.sign.is_none() {
            out.push(instructions(&prompt));
        }
        smp.navigation.prompts.insert(who, prompt);
        return out;
    }
    prompt.from.open(g, smp, who)
}

pub(super) fn feedback(g: &mut Game<'_>, who: u128, message: &str) {
    tell(g, who, vec![style::info(message)]);
}

pub(super) fn catalog(g: &Game<'_>, tab: menu::Catalog, all: &str) -> ItemStack {
    use menu::Catalog;
    match tab {
        Catalog::Picker => g.button("minecraft:bookshelf", "Categories", "white"),
        Catalog::All => g.button("minecraft:compass", all, "white"),
        Catalog::Category(icon, name, _) => g.button(&icon, &name, "white"),
    }
}

pub(super) fn cycle(g: &Game<'_>, name: &str, options: &[&str], selected: usize) -> ItemStack {
    let icon = match name {
        "Sort" => "minecraft:comparator",
        "Type" => "minecraft:bell",
        _ => "minecraft:hopper",
    };
    let lore: Vec<_> = options
        .iter()
        .enumerate()
        .map(|(i, name)| {
            if i == selected {
                (format!("▶ {name}"), "aqua")
            } else {
                (format!("  {name}"), "gray")
            }
        })
        .collect();
    g.with_lore(g.button(icon, name, "white"), &lore)
}

pub(super) fn back(g: &Game<'_>, label: &str) -> ItemStack {
    g.button(icons::NAV, &format!("Back to {label}"), "white")
}
pub(super) fn arrow(g: &Game<'_>, slot: usize, target: usize) -> ItemStack {
    let direction = if slot == menu::PREV {
        "Previous"
    } else {
        "Next"
    };
    let name = format!("{direction} page · {}", target + 1);
    g.button("minecraft:spectral_arrow", &name, "aqua")
}
pub(super) fn search(g: &Game<'_>, query: &str) -> ItemStack {
    let (title, clear) = if query.is_empty() {
        ("Search".to_owned(), "dark_gray")
    } else {
        (format!("Search · {query}"), "aqua")
    };
    g.with_lore(
        g.button("minecraft:spyglass", &title, "white"),
        &[
            ("Left-click to search".into(), "aqua"),
            ("Right-click to clear".into(), clear),
        ],
    )
}
pub(super) fn mine(g: &Game<'_>, name: &str, n: usize) -> ItemStack {
    let title = if n > 0 {
        format!("{name} · {n} active")
    } else {
        name.to_owned()
    };
    g.button_count(icons::MINE, n.clamp(1, 64) as u32, &title, "white")
}
pub(super) fn auctions(smp: &Smp) -> Option<&smp_auction::AuctionHouse> {
    smp.auction
        .as_ref()
        .filter(|a| a.config.enabled && smp.switches.on(crate::smp_switch::Part::Auction))
}

pub(super) fn mine_orders(
    g: &Game<'_>,
    e: &Economy,
    who: u128,
    auctions: Option<&smp_auction::AuctionHouse>,
) -> ItemStack {
    let owner = uuid_string(who);
    let orders = e
        .orders
        .entries(e.now)
        .filter(|(_, o)| o.owner == owner)
        .count();
    let auction_trades =
        auctions.map_or(0, |a| orders::my_auction_trades(a, &owner, e.now).count());
    mine(g, "My Trades", orders + auction_trades)
}

/// Reserve room in delivery order so two parcels cannot both count the last slot.
fn preview_parcel(
    g: &Game<'_>,
    slots: &mut [Option<ItemStack>],
    selected: usize,
    item: &str,
    count: u64,
    data: Option<&str>,
) -> u32 {
    let Some(data) = data else {
        let amount = count.min(u64::from(g.room_in(slots, item))) as u32;
        return g
            .stack_of(item, amount)
            .map_or(0, |stack| g.plan_insert(slots, &stack, selected, true));
    };
    let Some(stack) = super::decode_stack(g, data) else {
        return 0;
    };
    if super::tracked_listing(g, &stack) {
        let Some(index) = super::tracked_slot_in(g, slots, &stack) else {
            return 0;
        };
        let n = stack.count();
        slots[index] = Some(stack);
        return n;
    }
    let max = g.max_stack_size(&g.item_id(&stack)).unwrap_or(64).max(1);
    if !super::fits_in(slots, &stack, max) {
        return 0;
    }
    g.plan_insert(slots, &stack, selected, false)
}

/// How many items of a single parcel currently fit in `who`'s inventory.
pub(super) fn parcel_fits(
    g: &Game<'_>,
    who: u128,
    item: &str,
    count: u64,
    data: Option<&str>,
) -> u32 {
    let Some((selected, mut slots)) = g
        .player_ref(who)
        .and_then(|p| p.selected_slot(&*g.h))
        .zip(g.native_player_stacks(who))
    else {
        return 0;
    };
    preview_parcel(g, &mut slots, selected, item, count, data)
}

pub(super) fn claim<'a>(
    g: &Game<'_>,
    who: u128,
    items: impl Iterator<Item = (&'a str, u64, Option<&'a str>)>,
    mailbox: bool,
) -> ItemStack {
    let mut n = 0u64;
    let mut fits_now = 0u64;
    let mut lines = Vec::new();
    let mut items = items.peekable();
    let mut inventory = if items.peek().is_some() {
        g.player_ref(who)
            .and_then(|p| p.selected_slot(&*g.h))
            .zip(g.native_player_stacks(who))
    } else {
        None
    };
    for (id, count, data) in items {
        if let Some((selected, slots)) = &mut inventory {
            fits_now += u64::from(preview_parcel(g, slots, *selected, id, count, data));
        }
        n = n.saturating_add(count);
        if lines.len() < 3 {
            lines.push((format!("{count}× {}", title_name(id)), "white"));
        } else if lines.len() == 3 {
            lines.push(("More in mailbox…".into(), "gray"));
        }
    }
    let title = if n == 0 {
        "Mailbox · Empty".into()
    } else {
        if fits_now == 0 {
            lines.push(("Free inventory space first".into(), "yellow"));
        } else if fits_now < n {
            lines.push((format!("Fits now · {fits_now} of {n}"), "yellow"));
        }
        format!("Mailbox · {n} waiting")
    };
    lines.push((
        "Left-click to claim".into(),
        if fits_now > 0 { "green" } else { "dark_gray" },
    ));
    lines.push((
        if mailbox {
            "Right-click to go back"
        } else {
            "Right-click to view mailbox"
        }
        .into(),
        "aqua",
    ));
    g.with_lore(
        g.button_count(
            icons::CLAIM,
            n.clamp(1, 64) as u32,
            &title,
            if fits_now > 0 { "green" } else { "gray" },
        ),
        &lines,
    )
}
pub(super) fn has_mail(
    e: &Economy,
    auctions: Option<&smp_auction::AuctionHouse>,
    who: u128,
) -> bool {
    !e.orders.mail_of(who).is_empty() || auctions.is_some_and(|a| !a.mail_of(who).is_empty())
}

pub(super) fn order_claim(
    g: &Game<'_>,
    e: &Economy,
    auctions: Option<&smp_auction::AuctionHouse>,
    who: u128,
    mailbox: bool,
) -> ItemStack {
    let orders = e
        .orders
        .mail_of(who)
        .iter()
        .map(|m| (m.item.as_str(), m.qty, None));
    let parcels = auctions
        .into_iter()
        .flat_map(|a| a.mail_of(who))
        .map(|p| (p.item.as_str(), u64::from(p.count), p.stack.as_deref()));
    claim(g, who, orders.chain(parcels), mailbox)
}

pub(super) fn claim_all(
    g: &mut Game<'_>,
    e: &mut Economy,
    auctions: Option<&mut smp_auction::AuctionHouse>,
    who: u128,
) -> Vec<Out> {
    let mut out = vec![];
    let mut bag = super::GameBag::new(g);
    if e.orders.waiting(who) > 0 {
        out.push(e.claim_orders_out(who, &mut bag));
    }
    if let Some(a) = auctions.filter(|a| !a.mail_of(who).is_empty()) {
        out.extend(a.claim(who, &mut bag, None));
    }
    if out.is_empty() {
        out.push(style::info("Nothing waiting to claim."));
    }
    out
}

pub(super) fn divider(g: &Game<'_>) -> ItemStack {
    g.button("minecraft:orange_stained_glass_pane", " ", "gray")
}

pub(super) fn pane(g: &Game<'_>) -> ItemStack {
    g.button(icons::FILLER, " ", "gray")
}
