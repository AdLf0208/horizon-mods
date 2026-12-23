//! A listing keeps its original inventory slot and native stack until settlement.
use super::{
    GameBag, Provenance, Smp, orders, shared_trades, tell, tracked_listing,
    trading::{self as ui, Frame, Navigation},
    unsellable,
};
use crate::{
    host::{Game, MAIN, native_menu_inventory_slot, sellable_plain},
    smp_auction::{AuctionHouse, Page},
    smp_economy::{Economy, Out, Player, parse_amount},
    smp_market::{title_name, valid_id},
    smp_perm::Grants,
    smp_style::{self as style, icons},
};
use mod_api::{ItemStack, Text};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Form {
    Picker,
    Draft(Draft),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Draft {
    slot: usize,
    stack: ItemStack,
    auction: bool,
    hours: i64,
    price: Option<i64>,
    step: Step,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Edit,
    Chosen,
    Price,
    Review { hours: i64, percent: i64 },
}

pub(super) struct View {
    window: i32,
    form: Form,
    inventory: Vec<Option<ItemStack>>,
}

pub(super) fn owns(smp: &Smp, who: u128, window: i32) -> bool {
    smp.navigation
        .listing_forms
        .get(&who)
        .is_some_and(|v| v.window == window)
}

// Orders escrow fungible counts. Only the Auction House preserves tracked identities.
pub(super) fn offer_eligible(g: &Game<'_>, stack: &ItemStack) -> bool {
    sellable_plain(stack)
        && g.max_stack_size(&g.item_id(stack))
            .is_some_and(|max| max > 1)
        && !tracked_listing(g, stack)
        && unsellable(g, stack).is_none()
}

fn access<'a>(g: &Game<'_>, smp: &'a Smp, who: u128) -> Result<&'a AuctionHouse, String> {
    let a = ui::auctions(smp).ok_or("The Auction House is closed.")?;
    if !g.is_local_player(who) || smp.in_trade(who) || smp.sell_boxes.contains_key(&who) {
        return Err("Finish your trade or transfer first.".into());
    }
    if !g
        .player_info(who)
        .is_some_and(|p| matches!(p.game_mode, 0 | 2))
    {
        return Err("Create listings in survival or adventure mode.".into());
    }
    let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
    a.check_listing_limit(who, played)?;
    Ok(a)
}

const CHANGED: &str = "That stack changed. Choose it again.";

pub(super) fn selected(
    g: &Game<'_>,
    who: u128,
    slot: usize,
    expected: Option<&ItemStack>,
) -> Result<ItemStack, String> {
    let stack = g
        .native_player_stacks(who)
        .and_then(|mut items| items.get_mut(slot)?.take())
        .ok_or(if expected.is_some() {
            CHANGED
        } else {
            "Choose a stack in your inventory."
        })?;
    // ItemStack equality omits ledger provenance, including nested identities.
    if let Some(old) = expected
        && (stack != *old || stack.saved_nbt(g.h) != old.saved_nbt(g.h))
    {
        return Err(CHANGED.into());
    }
    if let Some(why) = unsellable(g, &stack) {
        return Err(why);
    }
    if !valid_id(&g.item_id(&stack)) {
        return Err("That item can't be sold here.".into());
    }
    Ok(stack)
}

impl Form {
    pub fn input_value(&self) -> Option<i64> {
        match self {
            Self::Draft(d) => d.price,
            Self::Picker => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Picker => "Choose an Item",
            Self::Draft(d) if d.price.is_none() => "Choose Sale Type",
            Self::Draft(d) if d.auction => "Create Auction",
            Self::Draft(_) => "Buy Now Listing",
        }
    }

    pub fn input(&mut self, raw: &str) -> Result<(), String> {
        let Self::Draft(d) = self else {
            return Err("Input is closed.".into());
        };
        if d.step != Step::Price {
            return Err("Input is closed.".into());
        }
        let price = parse_amount(raw).ok_or("Enter a positive whole price.")?;
        if d.price.is_none() {
            d.step = Step::Chosen;
        }
        d.price = Some(price);
        Ok(())
    }

    pub fn offer_slot(&self, g: &Game<'_>, smp: &Smp, who: u128) -> Result<usize, String> {
        let Self::Draft(d) = self else {
            return Err(CHANGED.into());
        };
        access(g, smp, who)?;
        selected(g, who, d.slot, Some(&d.stack))?;
        if d.auction || d.market_offer(g, smp, 1).is_none() {
            return Err("Sell Offer unavailable. Review the listing again.".into());
        }
        Ok(d.slot)
    }
}

// Include a server's custom default even if it is between the standard presets.
fn cycle_duration(a: &AuctionHouse, hours: i64, right: bool) -> i64 {
    let mut choices = vec![a.default_hours()];
    choices.extend(
        [2, 6, 12, 24, 48]
            .into_iter()
            .filter(|&h| h <= a.config.auction_hours_max),
    );
    choices.sort_unstable();
    choices.dedup();
    let current = choices.iter().position(|&h| h == hours).unwrap_or(0);
    choices[crate::smp_market_menu::step(current, choices.len(), right)]
}

impl Draft {
    fn market_offer(&self, g: &Game<'_>, smp: &Smp, price: i64) -> Option<orders::Location> {
        if !shared_trades(smp) || !offer_eligible(g, &self.stack) {
            return None;
        }
        let count = self.stack.count();
        orders::Location::stack_offer(&smp.market, g.item_id(&self.stack), count, count, price)
    }

    fn review(&self, a: &AuctionHouse) -> Step {
        Step::Review {
            hours: if self.auction {
                self.hours
            } else {
                a.config.listing_hours.max(1)
            },
            percent: a.sale_tax_percent(),
        }
    }

    fn draw(
        &self,
        g: &Game<'_>,
        smp: &Smp,
        a: &AuctionHouse,
        e: &Economy,
        slots: &mut [Option<ItemStack>],
    ) {
        slots[4] = Some(icon(g, &self.stack));
        let Step::Review { hours, percent } = self.step else {
            slots[20] = Some(g.with_lore(
                g.button("minecraft:bell", "Auction", "white"),
                &[(format!("Highest bid wins · {}h", self.hours), "gray")],
            ));
            let (label, hint) = if self.market_offer(g, smp, 1).is_some() {
                ("Sell Offer", "Market · Your price or higher")
            } else {
                ("Buy Now", "Fixed price for the stack")
            };
            slots[24] = Some(g.with_lore(
                g.button(icons::MONEY, label, "white"),
                &[(hint.into(), "gray")],
            ));
            return;
        };

        let price = self.price.expect("reviewed price");
        let price_label = if self.auction {
            "Starting bid"
        } else {
            "Price"
        };
        slots[if self.auction { 20 } else { 22 }] = Some(g.button(
            "minecraft:oak_sign",
            &format!("{price_label} · {}", e.money(price)),
            "white",
        ));
        if self.auction {
            let next = cycle_duration(a, hours, false);
            let prev = cycle_duration(a, hours, true);
            let clock = g.button_count(
                "minecraft:clock",
                hours.clamp(1, 64) as u32,
                &format!("Duration · {hours}h"),
                "white",
            );
            slots[24] = Some(if next != hours {
                g.with_lore(
                    clock,
                    &[
                        (format!("Left-click for {next}h"), "gray"),
                        (format!("Right-click for {prev}h"), "gray"),
                    ],
                )
            } else {
                clock
            });
        }

        let fee = a.sale_tax(price);
        let mut terms = vec![
            (
                format!(
                    "{} × {} · {hours}h",
                    self.stack.count(),
                    title_name(&super::listing_id(g, &self.stack))
                ),
                "white",
            ),
            (format!("{price_label} · {}", e.money(price)), "gray"),
        ];
        if fee > 0 {
            terms.push((format!("Fee ({percent}%) · −{}", e.money(fee)), "red"));
        } else if self.auction && percent > 0 {
            terms.push((format!("Sale fee · {percent}%"), "red"));
        }
        let (payout, action) = if self.auction {
            ("Minimum payout", "Start Auction")
        } else {
            ("You receive", "List for Sale")
        };
        terms.push((format!("{payout} · {}", e.money(price - fee)), "green"));
        slots[31] = Some(g.with_lore(g.button(icons::CONFIRM, action, "green"), &terms));
    }
}

fn icon(g: &Game<'_>, stack: &ItemStack) -> ItemStack {
    let mut display = stack.clone();
    if !stack
        .components()
        .is_some_and(|c| c.as_nbt().contains_key(&"minecraft:custom_name".into()))
    {
        let id = g.item_id(stack);
        let named = g.named_stack(&id, stack.count(), &title_name(&id), "white");
        if let Some(patch) = named.components() {
            let _ = display.apply_components(patch.as_nbt());
        }
    }
    display
}

pub(super) fn open(g: &mut Game<'_>, smp: &mut Smp, who: u128, mut form: Form) -> Vec<Out> {
    // Back from a Sell Offer consumes its parent. Retire that review even
    // when the new window cannot open, so it can never lose the slot guard.
    ui::retire(smp, who);
    let (Some(a), Ok(e)) = (ui::auctions(smp), &smp.economy) else {
        g.native_close_menu(who);
        return vec![style::error("Auctions unavailable.")];
    };
    let rows = if matches!(form, Form::Picker) { 1 } else { 4 };
    let mut slots = vec![Some(ui::pane(g)); rows * 9];
    let mut inventory = Vec::new();
    let mut previous = None;
    match &mut form {
        Form::Picker => {
            inventory = g.native_player_stacks(who).unwrap_or_default();
            inventory.truncate(MAIN);
        }
        Form::Draft(d) => {
            if let Some(price) = d.price {
                if let Err(why) = selected(g, who, d.slot, Some(&d.stack)) {
                    g.native_close_menu(who);
                    return vec![style::error(why)];
                }
                if matches!(d.step, Step::Chosen) {
                    // Both confirmation screens return to the same sale-type choice.
                    let mut choice = d.clone();
                    choice.price = None;
                    choice.step = Step::Edit;
                    let parent = Frame::Listing(Form::Draft(choice));
                    if !d.auction
                        && let Some(location) = d.market_offer(g, smp, price)
                    {
                        smp.navigation.push(who, parent);
                        let out = Frame::Orders(location).open(g, smp, who);
                        if !out.is_empty() {
                            smp.navigation.pop(who);
                        }
                        return out;
                    }
                    previous = Some(parent);
                }
                d.step = d.review(a);
            } else {
                d.step = Step::Edit;
            }
            d.draw(g, smp, a, e, &mut slots);
            if d.price.is_some() {
                slots[35] = Some(g.button(icons::CLOSE, "Discard Listing", "red"));
            }
        }
    }
    if let Some(parent) = previous.as_ref().or_else(|| smp.navigation.parent(who)) {
        slots[(rows - 1) * 9] = Some(ui::back(g, &parent.label(smp)));
    }
    let title = style::money_title(form.label(), e.balance(who));
    let Some(window) = g.native_open_menu(who, rows as u8, Text::literal(title), slots) else {
        g.native_close_menu(who);
        return vec![style::error("Could not open the listing menu.")];
    };
    if let Some(parent) = previous {
        smp.navigation.push(who, parent);
    }
    smp.navigation.listing_forms.insert(
        who,
        View {
            window,
            form,
            inventory,
        },
    );
    vec![]
}

pub(super) fn start(g: &mut Game<'_>, smp: &mut Smp, who: u128, page: Page, slot: Option<usize>) {
    smp.navigation.push(who, Frame::Auction(page));
    choose(g, smp, who, slot, None);
}

fn choose(
    g: &mut Game<'_>,
    smp: &mut Smp,
    who: u128,
    slot: Option<usize>,
    shown: Option<&ItemStack>,
) {
    let result = access(g, smp, who).and_then(|a| {
        let Some(slot) = slot else {
            return Ok(Form::Picker);
        };
        let stack = selected(g, who, slot, shown)?;
        Ok(Form::Draft(Draft {
            slot,
            stack,
            auction: true,
            hours: a.default_hours(),
            price: None,
            step: Step::Edit,
        }))
    });
    let out = match result {
        Ok(form) => open(g, smp, who, form),
        Err(why) => vec![style::error(why)],
    };
    if !out.is_empty() {
        smp.navigation.pop(who);
    }
    tell(g, who, out);
}

pub(super) fn pop_forms(nav: &mut Navigation, who: u128) {
    while matches!(nav.parent(who), Some(Frame::Listing(_))) {
        nav.pop(who);
    }
}

pub(super) fn cancel(g: &mut Game<'_>, smp: &mut Smp, who: u128) {
    pop_forms(&mut smp.navigation, who);
    back(g, smp, who);
}

fn back(g: &mut Game<'_>, smp: &mut Smp, who: u128) {
    if let Some(parent) = smp.navigation.pop(who)
        && ui::auctions(smp).is_some()
    {
        let out = parent.open(g, smp, who);
        tell(g, who, out);
    } else {
        ui::reset(smp, who);
        g.native_close_menu(who);
    }
}

pub(super) fn clicked(g: &mut Game<'_>, smp: &mut Smp, who: u128, slot: i32, right: bool) {
    let Some(view) = smp.navigation.listing_forms.get(&who) else {
        return;
    };
    let Form::Draft(mut d) = view.form.clone() else {
        if right {
            return;
        }
        if slot == 0 {
            return back(g, smp, who);
        }
        let Some(slot) = native_menu_inventory_slot(9, slot) else {
            return;
        };
        let Some(Some(stack)) = view.inventory.get(slot).cloned() else {
            return;
        };
        smp.navigation.push(who, Frame::Listing(Form::Picker));
        return choose(g, smp, who, Some(slot), Some(&stack));
    };
    if right && !(slot == 24 && d.auction && d.price.is_some()) {
        return;
    }
    match slot {
        27 => return back(g, smp, who),
        35 if d.price.is_some() => return cancel(g, smp, who),
        _ => {}
    }
    let a = match access(g, smp, who) {
        Ok(a) => a,
        Err(why) => return tell(g, who, vec![style::error(why)]),
    };
    if d.price.is_none() {
        match slot {
            20 => d.auction = true,
            24 => d.auction = false,
            _ => return,
        }
    } else {
        match slot {
            31 => return confirm(g, smp, who, d),
            24 if d.auction => {
                d.hours = cycle_duration(a, d.hours, right);
                let out = open(g, smp, who, Form::Draft(d));
                return tell(g, who, out);
            }
            20 if d.auction => {}
            22 if !d.auction => {}
            _ => return,
        }
    }
    d.step = Step::Price;
    let what = if d.auction {
        "Starting bid"
    } else if d.market_offer(g, smp, 1).is_some() {
        "Min. stack price"
    } else {
        "Stack price"
    };
    ui::prompt(g, smp, who, Frame::Listing(Form::Draft(d)), what);
}

fn confirm(g: &mut Game<'_>, smp: &mut Smp, who: u128, d: Draft) {
    let Some(player) = g.player_info(who) else {
        return;
    };
    let Some(a) = ui::auctions(smp) else { return };
    if d.step != d.review(a)
        || (!d.auction && d.market_offer(g, smp, 1).is_some())
        || (d.auction && !(1..=a.config.auction_hours_max.max(1)).contains(&d.hours))
    {
        return ui::feedback(g, who, "Terms changed. Go back and review the listing.");
    }
    if let Err(why) = selected(g, who, d.slot, Some(&d.stack)) {
        return tell(g, who, vec![style::error(why)]);
    }
    let (Some(a), Ok(e)) = (&mut smp.auction, &mut smp.economy) else {
        return;
    };
    let me = Player {
        uuid: who,
        name: player.name,
        may: Grants::NONE,
    };
    let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(who));
    g.acting = Some(who);
    e.now = crate::now_ms();
    e.seen(who, &me.name);
    let mut out = a.list(
        e,
        &me,
        &mut GameBag(g, Some(d.slot)),
        played,
        &d.price.expect("reviewed price").to_string(),
        None,
        d.auction.then_some(d.hours),
        e.now,
    );
    if !matches!(out.first(), Some(Out::Error(_))) {
        pop_forms(&mut smp.navigation, who);
        if let Some(parent) = smp.navigation.pop(who) {
            out.extend(parent.open(g, smp, who));
        }
    }
    tell(g, who, out);
}
