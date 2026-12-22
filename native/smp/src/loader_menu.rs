use super::*;

const MODE_HINT: &str = "Requires Survival or Adventure";

fn can_manage(game: &Game<'_>, who: u128) -> bool {
    matches!(
        game.player_ref(who).and_then(|p| p.game_mode(&*game.h)),
        Some(mod_api::GameMode::Survival | mod_api::GameMode::Adventure)
    )
}

pub(in crate::glue) struct View {
    pub(in crate::glue) window: i32,
    buttons: HashMap<usize, Action>,
}

#[derive(Clone)]
enum Action {
    Open(u64),
    List(usize),
    Toggle(u64, bool),
    Buy(u64, Deposit),
    Purchase(i64),
    Market(Box<trading::Frame>),
    Withdraw(u64),
}

struct Menu {
    title: String,
    items: Vec<Option<ItemStack>>,
    buttons: HashMap<usize, Action>,
}

impl Menu {
    fn new(title: &str, rows: usize) -> Self {
        Self {
            title: title.into(),
            items: vec![None; rows * 9],
            buttons: HashMap::new(),
        }
    }

    fn set(&mut self, slot: usize, item: ItemStack, action: Option<Action>) {
        self.items[slot] = Some(item);
        if let Some(action) = action {
            self.buttons.insert(slot, action);
        }
    }

    fn show(self, game: &mut Game<'_>, smp: &mut Smp, who: u128) -> Result<(), String> {
        let rows = (self.items.len() / 9) as u8;
        let window = game
            .native_open_menu(who, rows, Text::literal(self.title), self.items)
            .ok_or("Couldn't open the loader menu.")?;
        smp.loaders.menus.insert(
            who,
            View {
                window,
                buttons: self.buttons,
            },
        );
        Ok(())
    }
}

fn location(site: &Site) -> String {
    let [x, y, z] = site.pos;
    format!("{} {x}, {y}, {z}", smp_claims::heading(&site.dimension))
}

fn coverage(site: &Site) -> String {
    let [x, z] = site.chunk().map(|chunk| chunk * 16 - 16);
    format!("X {x} to {} · Z {z} to {}", x + 47, z + 47)
}

fn balance(loaders: &Loaders, e: &Economy, seconds: u64) -> String {
    let time = if seconds >= 60 && !seconds.is_multiple_of(60) {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        smp_style::time_left(seconds)
    };
    format!("{time} ({})", e.money(loaders.data.refund(seconds)))
}

fn summary(
    game: &Game<'_>,
    loaders: &Loaders,
    e: &Economy,
    id: u64,
    unit: &Unit,
) -> (String, ItemStack) {
    let mut status = loaders.status(id, unit);
    // The setup click can precede the first region sample.
    let players = std::cell::OnceCell::new();
    if status == "Starting"
        && let Some(level) = game.h.level(&unit.site.dimension)
        && unit.site.area().into_iter().all(|pos| {
            level
                .chunk_ref(&*game.h, pos)
                .and_then(|c| c.tickets(&*game.h))
                .is_some_and(|tickets| {
                    independently_ticking(game, level, &unit.site, pos, &tickets, &players)
                })
        })
    {
        status = "Ready";
    }
    let color = match status {
        "In use" => "green",
        "Ready" => "aqua",
        _ => "gold",
    };
    let title = if !unit.has_time() {
        "Chunk Loader · Empty".into()
    } else if let Some(n) = loaders
        .active_uncovered(id, unit)
        .filter(|&n| n < AREA_CHUNKS)
    {
        format!(
            "{status} ({n}/{AREA_CHUNKS}) · {}",
            balance(loaders, e, unit.seconds)
        )
    } else {
        format!("{status} · {}", balance(loaders, e, unit.seconds))
    };
    let item = game.with_lore(
        game.button("minecraft:lodestone", &title, color),
        &[
            (location(&unit.site), "gray"),
            (coverage(&unit.site), "aqua"),
            (
                "Billed per chunk not already ticking (free at 0/9).".into(),
                "white",
            ),
        ],
    );
    (title, item)
}

pub(in crate::glue) fn command(game: &mut Game<'_>, smp: &mut Smp, who: u128) -> Vec<Out> {
    match list(game, smp, who, 0) {
        Ok(()) => vec![],
        Err(message) => vec![Out::Error(message)],
    }
}

const PER_PAGE: usize = 27;

struct Slots {
    funded: usize,
    limit: usize,
    remaining: Option<u64>,
}

impl Slots {
    fn for_player(smp: &Smp, who: u128) -> Self {
        let seconds = smp.places.as_ref().map_or(0, |p| p.active_seconds(who));
        let (limit, remaining) = smp.loaders.config.slots(seconds);
        let funded = smp.loaders.data.funded(&smp_store::uuid_string(who));
        Self {
            funded,
            limit,
            remaining,
        }
    }

    fn label(&self) -> String {
        format!("Funded: {}/{}", self.funded, self.limit)
    }

    fn progress(&self) -> String {
        match self.remaining {
            Some(seconds) => format!(
                "Next slot in {} of non-AFK playtime",
                smp_style::time_left(seconds)
            ),
            None => "All slots unlocked".into(),
        }
    }
}

fn list(game: &mut Game<'_>, smp: &mut Smp, who: u128, page: usize) -> Result<(), String> {
    if !enabled(smp) {
        return Err("Chunk loaders are unavailable.".into());
    }
    let payer = smp_store::uuid_string(who);
    let loaders = &smp.loaders;
    let owned: Vec<_> = loaders
        .data
        .units
        .iter()
        .filter(|(_, u)| u.payer == payer || u.land == payer)
        .collect();
    if let &[(&id, _)] = owned.as_slice() {
        return panel(game, smp, who, id);
    }
    if owned.is_empty() {
        return offer(game, smp, who, None);
    }
    // A landowner may manage devices from several different payers.
    let pages = owned.len().div_ceil(PER_PAGE);
    let page = page.min(pages - 1);
    let mut menu = Menu::new("Chunk Loaders", 3 + owned.len().min(PER_PAGE).div_ceil(9));
    for (slot, target) in smp_market_menu::page_turns(page, pages) {
        menu.set(
            slot,
            trading::arrow(game, slot, target),
            Some(Action::List(target)),
        );
    }
    let slots = Slots::for_player(smp, who);
    menu.set(
        4,
        game.with_lore(
            game.button(BLOCK, &slots.label(), "gold"),
            &[(slots.progress(), "aqua")],
        ),
        None,
    );
    for (i, (&id, unit)) in owned
        .into_iter()
        .skip(page * PER_PAGE)
        .take(PER_PAGE)
        .enumerate()
    {
        let (_, item) = summary(game, loaders, smp.economy.as_ref().unwrap(), id, unit);
        menu.set(18 + i, item, Some(Action::Open(id)));
    }
    menu.show(game, smp, who)
}

pub(in crate::glue) fn catalog_icon(game: &Game<'_>, smp: &Smp, who: u128) -> ItemStack {
    use smp_style::Span;
    let price = smp
        .economy
        .as_ref()
        .unwrap()
        .money(smp.loaders.config.purchase_price.into());
    let favorite = smp
        .market_menus
        .favorites(who)
        .any(|s| s == smp_market::LOADER);
    let icon = item::device(game).unwrap_or_else(|_| game.button(BLOCK, "Chunk Loader", "gold"));
    let mut title = vec![Span::new("Chunk Loader", "gold")];
    if favorite {
        title.push(Span::new(" ★", "gold"));
    }
    let lines = [
        vec![Span::new(price, "green")],
        vec![Span::new("Left-click to view", "yellow")],
        vec![Span::new(
            if favorite {
                "Right-click to unfavorite"
            } else {
                "Right-click to favorite"
            },
            "gray",
        )],
    ];
    game.trade_tooltip(icon, &title, &lines)
}

pub(in crate::glue) fn offer(
    game: &mut Game<'_>,
    smp: &mut Smp,
    who: u128,
    from: Option<trading::Frame>,
) -> Result<(), String> {
    if !enabled(smp) || !smp.switches.on(Part::Market) || !smp.market.config.enabled {
        return Err("Chunk Loader sales are unavailable.".into());
    }
    let cfg = &smp.loaders.config;
    let price = i64::from(cfg.purchase_price);
    let e = smp.economy.as_ref().unwrap();
    let funds = e.balance(who);
    let mut menu = Menu::new("Chunk Loader", 3);
    menu.set(4, item::device(game)?, None);
    let slots = Slots::for_player(smp, who);
    let editable = can_manage(game, who);
    let available = editable && funds >= price && slots.limit > 0;
    let button = game.button(
        if available {
            "minecraft:lime_stained_glass"
        } else {
            "minecraft:gray_stained_glass"
        },
        &format!("Buy · {}", e.money(price)),
        if available { "green" } else { "gray" },
    );
    let mut lore = vec![
        ("3×3 chunks · Reusable".into(), "white"),
        (
            format!(
                "{}/hour · {}h max",
                e.money(cfg.coins_per_hour.into()),
                cfg.capacity_hours
            ),
            "gold",
        ),
        ("Mob spawning needs a player.".into(), "gray"),
        (format!("Balance: {}", e.money(funds)), "gray"),
    ];
    if slots.limit == 0 {
        lore.push((slots.progress(), "aqua"));
    } else if available {
        lore.push(("Click to buy".into(), "green"));
    } else if editable {
        lore.push(("Insufficient balance".into(), "red"));
    }
    menu.set(
        13,
        game.with_lore(button, &lore),
        available.then_some(Action::Purchase(price)),
    );
    if let Some(frame) = from {
        menu.set(
            18,
            trading::back(game, &frame.label(smp)),
            Some(Action::Market(Box::new(frame))),
        );
    }
    trading::retire(smp, who);
    menu.show(game, smp, who)
}

fn purchase(game: &mut Game<'_>, smp: &mut Smp, who: u128, price: i64) -> Result<(), String> {
    let slots = Slots::for_player(smp, who);
    if slots.limit == 0 {
        return Err(slots.progress());
    }
    if !smp.switches.on(Part::Market)
        || !smp.market.config.enabled
        || i64::from(smp.loaders.config.purchase_price) != price
        || smp.in_trade(who)
    {
        return Err("Reopen the Market to buy a loader.".into());
    }
    let stack = item::device(game)?;
    let e = smp.economy.as_mut().map_err(|_| "Economy unavailable.")?;
    e.now = crate::now_ms();
    e.to_pool("loader_purchase", who, KEY, price, "Chunk Loader")?;
    if game.native_give_stack(who, stack).is_some() {
        *smp.loaders
            .data
            .refunds
            .entry(smp_store::uuid_string(who))
            .or_default() += price;
        smp.loaders.dirty = true;
        smp.loaders.settle(e, &mut Vec::new());
        return Err("Make room in your inventory first.".into());
    }
    if let Err(error) = e.burn_pool("loader_purchase", KEY, price, "Chunk Loader") {
        log::warn!("[smp] Loader purchase settlement deferred: {error}");
    }
    game.native_action_bar(
        who,
        Text::literal("Chunk Loader purchased. Place it on claimed land."),
    );
    Ok(())
}

pub(super) fn panel(game: &mut Game<'_>, smp: &mut Smp, who: u128, id: u64) -> Result<(), String> {
    let loaders = &smp.loaders;
    let payer = smp_store::uuid_string(who);
    let cfg = &loaders.config;
    let e = smp.economy.as_ref().map_err(|_| "Economy unavailable.")?;
    let unit = loaders
        .data
        .units
        .get(&id)
        .filter(|u| !u.site.broken())
        .ok_or("That loader was removed.")?;
    let can_fuel = unit.payer == payer;
    if !can_fuel && unit.land != payer {
        return Err("Someone else owns this loader.".into());
    }
    let (stored, idle) = (unit.seconds, !unit.has_time());
    let editable = can_manage(game, who);
    let slots = Slots::for_player(smp, who);
    let (title, item) = summary(game, loaders, e, id, unit);
    let mut menu = Menu::new(&title, 3);
    menu.set(
        4,
        game.append_lore(item, &[(slots.label(), "gold"), (slots.progress(), "aqua")]),
        None,
    );
    if !idle && (can_fuel || unit.running) {
        let (icon, label, color) = if unit.running {
            ("minecraft:redstone_torch", "Pause loader", "gold")
        } else {
            ("minecraft:lime_dye", "Start loader", "green")
        };
        menu.set(
            11,
            game.button(icon, label, if editable { color } else { "gray" }),
            editable.then_some(Action::Toggle(id, !unit.running)),
        );
    }
    if !idle {
        let refund = e.money(loaders.data.refund(stored));
        let label = if can_fuel {
            format!("Withdraw · {refund}")
        } else {
            format!("Refund payer · {refund}")
        };
        menu.set(
            15,
            game.button(
                "minecraft:shears",
                &label,
                if editable { "red" } else { "gray" },
            ),
            editable.then_some(Action::Withdraw(id)),
        );
    }
    let gauge = format!("Capacity: {}h", cfg.capacity_hours);
    for (i, slot) in [1, 2, 3, 5, 6, 7].into_iter().enumerate() {
        let start = cfg.capacity() * i as u64 / 6;
        let end = cfg.capacity() * (i as u64 + 1) / 6;
        let pane = if stored >= end {
            "lime"
        } else if stored > start {
            "yellow"
        } else {
            "gray"
        };
        menu.set(
            slot,
            game.button(
                &format!("minecraft:{pane}_stained_glass_pane"),
                &gauge,
                "white",
            ),
            None,
        );
    }
    if !editable {
        menu.set(
            13,
            game.button("minecraft:iron_ingot", MODE_HINT, "gray"),
            None,
        );
    } else if can_fuel {
        let slot = 13;
        if idle && slots.funded >= slots.limit {
            let mut lines = vec![(slots.label(), "gray"), (slots.progress(), "aqua")];
            if slots.funded > 0 {
                lines.push(("Withdraw a deposit to free a slot.".into(), "white"));
            }
            menu.set(
                slot,
                game.with_lore(
                    game.button("minecraft:iron_ingot", "Loader limit reached", "gray"),
                    &lines,
                ),
                None,
            );
        } else if let Some(d) = cfg.quote(stored) {
            let affordable = e.balance(who) >= d.coins;
            let name = if d.seconds == TOP_UP {
                format!("+2h · {}", e.money(d.coins))
            } else {
                format!("Fill to {}h · {}", cfg.capacity_hours, e.money(d.coins))
            };
            let (icon, color, hint) = if !affordable {
                ("minecraft:iron_ingot", "gray", "Insufficient balance")
            } else if idle {
                ("minecraft:gold_ingot", "green", "Click to start")
            } else {
                ("minecraft:gold_ingot", "green", "Click to deposit")
            };
            menu.set(
                slot,
                game.with_lore(
                    game.button(icon, &name, color),
                    &[
                        (format!("Balance: {}", e.money(e.balance(who))), "gray"),
                        (hint.into(), color),
                    ],
                ),
                affordable.then_some(Action::Buy(id, d)),
            );
        } else {
            menu.set(
                slot,
                game.button("minecraft:iron_ingot", "Fully funded", "gray"),
                None,
            );
        }
    }
    let mut visible = loaders
        .data
        .units
        .iter()
        .filter(|(_, u)| u.payer == payer || u.land == payer);
    let index = visible.position(|(&key, _)| key == id).unwrap_or(0);
    if index > 0 || visible.next().is_some() {
        menu.set(
            18,
            trading::back(game, "Chunk Loaders"),
            Some(Action::List(index / PER_PAGE)),
        );
    }
    menu.show(game, smp, who)
}

fn deposit(smp: &mut Smp, who: u128, id: u64, fuel: Deposit) -> Result<u64, String> {
    let slots = Slots::for_player(smp, who);
    let payer = smp_store::uuid_string(who);
    let claims = smp.claims.as_ref().map_err(|_| "Claims unavailable.")?;
    let loaders = &mut smp.loaders;
    let cfg = &loaders.config;
    let data = &mut loaders.data;
    let unit = data
        .units
        .get(&id)
        .filter(|u| u.payer == payer && u.valid(claims) && !u.site.broken())
        .ok_or("That loader is no longer available.")?;
    let (stored, idle) = (unit.seconds, !unit.has_time());
    if idle && slots.funded >= slots.limit {
        return Err(format!("Loader limit reached. {}", slots.progress()));
    }
    if fuel.seconds == 0 || fuel.seconds > cfg.capacity().saturating_sub(stored) {
        return Err("Reopen the loader to check available time.".into());
    }
    if cfg.price(fuel.seconds) != Some(fuel) {
        return Err("The price changed.".into());
    }
    let e = smp.economy.as_mut().map_err(|_| "Economy unavailable.")?;
    e.now = crate::now_ms();
    e.to_pool(
        "loader_deposit",
        who,
        KEY,
        fuel.coins,
        &format!("loader {id}, {} seconds", fuel.seconds),
    )?;
    let unit = data.units.get_mut(&id).expect("validated loader");
    unit.running |= idle;
    unit.seconds += fuel.seconds;
    loaders.dirty = true;
    Ok(id)
}

fn handle(game: &mut Game<'_>, smp: &mut Smp, who: u128, action: Action) -> Result<(), String> {
    let payer = smp_store::uuid_string(who);
    let id = match action {
        Action::Market(frame) => {
            if smp.switches.on(Part::Economy)
                && smp.switches.on(Part::Market)
                && smp.market.config.enabled
            {
                let out = frame.open(game, smp, who);
                tell(game, who, out);
            }
            return Ok(());
        }
        Action::List(page) => return list(game, smp, who, page),
        _ if !enabled(smp) => return Err("Chunk loaders are unavailable.".into()),
        Action::Open(id) => id,
        // Check the current mode again if the player switched after opening the menu.
        _ if !can_manage(game, who) => return Err(MODE_HINT.into()),
        Action::Purchase(price) => return purchase(game, smp, who, price),
        Action::Buy(id, d) => deposit(smp, who, id, d)?,
        Action::Toggle(id, start) => {
            let loaders = &mut smp.loaders;
            let unit = loaders.data.units.get(&id).ok_or("Loader removed.")?;
            if unit.payer != payer && (start || unit.land != payer) {
                return Err("You don't own this loader.".into());
            }
            if start && (!unit.has_time() || !unit.valid(smp.claims.as_ref().unwrap())) {
                return Err("Check remaining time and claim access.".into());
            }
            loaders.data.units.get_mut(&id).unwrap().running = start;
            loaders.dirty = true;
            id
        }
        Action::Withdraw(id) => {
            let data = &mut smp.loaders.data;
            if !data
                .units
                .get(&id)
                .is_some_and(|u| u.payer == payer || u.land == payer)
            {
                return Err("That loader is no longer available.".into());
            }
            data.withdraw(id);
            smp.loaders.dirty = true;
            let mut out = Vec::new();
            smp.loaders.settle(smp.economy.as_mut().unwrap(), &mut out);
            tell(game, who, out);
            id
        }
    };
    panel(game, smp, who, id)
}

// Take the window before a mutation. A repeated click or a stale window cannot pay twice.
pub(in crate::glue) fn clicked(
    game: &mut Game<'_>,
    smp: &mut Smp,
    who: u128,
    slot: i32,
) -> Result<bool, String> {
    let Some(action) = smp
        .loaders
        .menus
        .get(&who)
        .and_then(|v| v.buttons.get(&(slot as usize)))
        .cloned()
    else {
        return Ok(false);
    };
    smp.loaders.menus.remove(&who);
    handle(game, smp, who, action)?;
    Ok(!smp.loaders.menus.contains_key(&who) && !smp.market_menus.views.contains_key(&who))
}
