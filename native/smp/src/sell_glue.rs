//! `/sell`: an empty chest menu to put items in. A click (or shift-click) on a stack of the player's inventory
//! moves it into the menu, a click on one in the menu gives it back. When the menu closes, the plain items the market
//! buys are sold (`Market::sell_box`) and everything else goes back to the inventory. What doesn't fit is thrown at
//! the player's feet; what can't reach them at all (they left, the world closed) waits in their auction-house mail
//! (`/ah claim`). Each stack is encoded as it goes in, so that mail never needs the game. `/sell` takes no arguments:
//! `/sell all` and the like do nothing.

use super::{Provenance, Smp, decode_stack, tell, whole_of};
use crate::{
    host::{Game, native_menu_inventory_slot, plain},
    smp_auction::Whole,
    smp_economy::{Out, Player},
    smp_market::{Bag, Counts},
    smp_switch::Part,
};
use mod_api::{ItemStack, Text};

/// A 6-row chest, all of it room for items.
pub(super) const ROWS: u8 = 6;
pub(super) const SIZE: usize = ROWS as usize * 9;
/// The mail's note on items the menu couldn't give back.
const WHY: &str = "sell menu";

/// One player's open `/sell` menu and the stacks in it, each with its encoding.
pub(super) struct SellBox {
    pub(super) window: i32,
    slots: Vec<Option<(ItemStack, Whole)>>,
}

impl SellBox {
    fn shown(&self) -> Vec<Option<ItemStack>> {
        self.slots
            .iter()
            .map(|s| s.as_ref().map(|(stack, _)| stack.clone()))
            .collect()
    }
}

/// Whether `window` is `uuid`'s open `/sell` menu.
pub(super) fn owns(smp: &Smp, uuid: u128, window: i32) -> bool {
    smp.sell_boxes
        .get(&uuid)
        .is_some_and(|b| b.window == window)
}

/// `/sell`: opens the empty menu. `trades` is false in creative and spectator mode.
pub(super) fn open(
    game: &mut Game<'_>,
    smp: &mut Smp,
    me: &Player,
    trades: bool,
    line: &str,
) -> Vec<Out> {
    if line.split_whitespace().count() > 1 {
        return Vec::new();
    }
    if !smp.market.config.enabled {
        return vec![Out::Error("The market is closed.".into())];
    }
    if smp.economy.is_err() {
        return vec![Out::Error(
            "The economy is off: its file can't be read (see the server log).".into(),
        )];
    }
    if !trades {
        return vec![Out::Error(
            "The market trades only with players in survival or adventure mode.".into(),
        )];
    }
    if smp.trades.trade_of(me.uuid).is_some() {
        return vec![Out::Error("Finish or cancel your trade first.".into())];
    }
    // A menu still open is settled first, as its closing would: the new one replaces it before that closing is heard.
    if let Some(old) = smp.sell_boxes.remove(&me.uuid) {
        finish(game, smp, me.uuid, old);
    }
    let window = game.native_open_menu(me.uuid, ROWS, Text::literal("Sell"), vec![None; SIZE]);
    match window {
        Some(window) => {
            let slots = vec![None; SIZE];
            smp.sell_boxes.insert(me.uuid, SellBox { window, slots });
            Vec::new()
        }
        None => vec![Out::Error("The sell menu couldn't open.".into())],
    }
}

/// A click in `uuid`'s `/sell` menu: a stack of the inventory goes in, one of the menu comes back out.
pub(super) fn clicked(game: &mut Game<'_>, smp: &mut Smp, uuid: u128, slot: i32) {
    let Some(b) = smp.sell_boxes.get_mut(&uuid) else {
        return;
    };
    let mut out = Vec::new();
    match native_menu_inventory_slot(SIZE, slot) {
        Some(i) => {
            let Some(stack) = game
                .native_player_stacks(uuid)
                .and_then(|s| s.get(i).cloned().flatten())
            else {
                return;
            };
            let whole = whole_of(game, &stack)
                .filter(|w| decode_stack(game, &w.data).as_ref() == Some(&stack));
            match (b.slots.iter().position(Option::is_none), whole) {
                // As the auction house: a stack the anti-dupe ledger holds isn't sold for coins.
                _ if stack.held_in_quarantine() => out.push(Out::Error(
                    "That stack is quarantined and can't be sold.".into(),
                )),
                (None, _) => out.push(Out::Error("The sell menu is full.".into())),
                (_, None) => out.push(Out::Error(
                    "That stack can't go in the sell menu: its data wouldn't come back the same."
                        .into(),
                )),
                (Some(free), Some(whole)) => match game.set_slot(uuid, i, None) {
                    Ok(()) => b.slots[free] = Some((stack, whole)),
                    Err(e) => out.push(Out::Error(format!("Nothing moved: {e}."))),
                },
            }
        }
        None => {
            if let Some(cell) = usize::try_from(slot).ok().and_then(|m| b.slots.get_mut(m))
                && let Some((stack, whole)) = cell.take()
            {
                let count = stack.count();
                *cell = game
                    .native_give_stack(uuid, stack)
                    .and_then(|rest| Some((rest_whole(game, whole, &rest, count)?, rest)))
                    .map(|(w, rest)| (rest, w));
                if cell.as_ref().is_some_and(|(rest, _)| rest.count() == count) {
                    out.push(Out::Error("Your inventory is full.".into()));
                }
            }
        }
    }
    let items = b.shown();
    game.native_set_menu_items(uuid, items);
    tell(game, uuid, out);
}

/// `uuid`'s `/sell` menu closed: sold, and the rest given back.
pub(super) fn closed(game: &mut Game<'_>, smp: &mut Smp, uuid: u128) {
    if let Some(b) = smp.sell_boxes.remove(&uuid) {
        finish(game, smp, uuid, b);
    }
}

/// Sells what the market buys of `b`'s items, when the player is here to be paid, then gives the rest back.
fn finish(game: &mut Game<'_>, smp: &mut Smp, uuid: u128, b: SellBox) {
    let stacks: Vec<(ItemStack, Whole)> = b.slots.into_iter().flatten().collect();
    if stacks.is_empty() {
        return;
    }
    let player = game.player_info(uuid);
    let sells = player
        .as_ref()
        .is_some_and(|p| matches!(p.game_mode, 0 | 2))
        && smp.market.config.enabled
        && smp.switches.on(Part::Market)
        && smp.economy.is_ok();
    let mut counts = Counts::default();
    let mut back = Vec::new();
    for (stack, whole) in stacks {
        if sells && plain(&stack) {
            *counts.0.entry(game.item_id(&stack)).or_default() += stack.count();
        } else {
            back.push((stack, whole));
        }
    }
    let mut out = Vec::new();
    if player.is_some() && !sells {
        out.push(Out::Error(
            "Nothing was sold: the market isn't trading with you now.".into(),
        ));
    }
    if let (Some(p), Ok(economy)) = (&player, &mut smp.economy)
        && !counts.0.is_empty()
    {
        let me = Player {
            uuid,
            name: p.name.clone(),
            may: crate::smp_perm::Grants::NONE,
        };
        // The guard's playtime rule counts as for the menus' sales.
        let played = smp.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
        let now = economy.now;
        out = smp.market.sell_box(economy, &me, &mut counts, now, played);
    }
    // The plain items not sold, as stacks again.
    for (id, mut left) in counts.carried() {
        let max = game.max_stack_size(&id).unwrap_or(64).max(1);
        while left > 0 {
            let n = left.min(max);
            left -= n;
            match game
                .stack_of(&id, n)
                .and_then(|s| Some((whole_of(game, &s)?, s)))
            {
                Some((whole, stack)) => back.push((stack, whole)),
                None => log::error!("[smp] the sell menu lost {n} {id}: it can't be made again"),
            }
        }
    }
    let (mut given, mut thrown, mut mailed) = (0u32, 0u32, 0u32);
    for (stack, whole) in back {
        let count = stack.count();
        let Some(rest) = game.native_give_stack(uuid, stack) else {
            given += count;
            continue;
        };
        given += count - rest.count();
        let Some(whole) = rest_whole(game, whole, &rest, count) else {
            continue;
        };
        let left = rest.count();
        let Some(rest) = game.native_drop_stack(uuid, rest) else {
            thrown += left;
            continue;
        };
        let Some(whole) = rest_whole(game, whole, &rest, left) else {
            continue;
        };
        mailed += rest.count();
        mail(smp, uuid, whole);
    }
    if given > 0 {
        out.push(Out::Reply(format!("{given} items given back.")));
    }
    if thrown > 0 {
        out.push(Out::Error(format!(
            "{thrown} items didn't fit in your inventory: they were dropped at your feet."
        )));
    }
    if mailed > 0 {
        out.push(Out::Error(format!(
            "{mailed} items couldn't be given back: they wait in your mail (/ah claim)."
        )));
    }
    if player.is_some() {
        tell(game, uuid, out);
    }
}

/// The whole of `rest`, what is left of a stack of `was` items after part of it was given: the old whole itself when
/// nothing left it, else `rebuilt` (the encoding of `rest`: `Whole.data` holds the count, so lowering `count` alone
/// would let the mail return the full stack). `None` when it can't be rebuilt: those items are logged as lost.
fn rest_whole_from(old: Whole, rest_count: u32, was: u32, rebuilt: Option<Whole>) -> Option<Whole> {
    if rest_count == was {
        return Some(old);
    }
    if rebuilt.is_none() {
        log::error!(
            "[smp] the sell menu lost {rest_count} {}: what was left can't be encoded",
            old.item
        );
    }
    rebuilt
}

fn rest_whole(game: &Game<'_>, old: Whole, rest: &ItemStack, was: u32) -> Option<Whole> {
    let rebuilt = (rest.count() != was)
        .then(|| whole_of(game, rest))
        .flatten();
    rest_whole_from(old, rest.count(), was, rebuilt)
}

/// A stack to `uuid`'s auction-house mail; logged as lost when there is no auction house to keep it.
fn mail(smp: &mut Smp, uuid: u128, whole: Whole) {
    match &mut smp.auction {
        Some(a) => a.mail_whole(uuid, whole, WHY),
        None => log::error!(
            "[smp] the sell menu lost {} {} of {}: no auction house to mail them to",
            whole.count,
            whole.item,
            crate::smp_store::uuid_string(uuid)
        ),
    }
}

/// The world closes with menus still open: their items go to their players' mail, before the economy is written.
pub(super) fn mail_open(smp: &mut Smp) {
    for (uuid, b) in std::mem::take(&mut smp.sell_boxes) {
        for (_, whole) in b.slots.into_iter().flatten() {
            mail(smp, uuid, whole);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(count: u32, data: &str) -> Whole {
        Whole {
            item: "minecraft:stone".into(),
            count,
            data: data.into(),
        }
    }

    #[test]
    fn a_partial_give_keeps_the_rebuilt_data_not_the_full_stack() {
        let kept = rest_whole_from(whole(64, "full"), 34, 64, Some(whole(34, "thirty-four")));
        let kept = kept.unwrap();
        assert_eq!((kept.count, kept.data.as_str()), (34, "thirty-four"));
    }

    #[test]
    fn nothing_given_keeps_the_whole_as_it_was() {
        let kept = rest_whole_from(whole(64, "full"), 64, 64, None).unwrap();
        assert_eq!((kept.count, kept.data.as_str()), (64, "full"));
    }

    #[test]
    fn a_rest_that_cannot_be_encoded_is_not_kept_with_the_full_data() {
        assert!(rest_whole_from(whole(64, "full"), 34, 64, None).is_none());
    }
}
