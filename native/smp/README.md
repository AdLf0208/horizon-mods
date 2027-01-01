# SMP (Horizon native server mod)

> [!WARNING]
The official Horizon server's survival layer ([design](https://github.com/horizon-rust/horizon/blob/main/docs/smp.md)).
It is **not** part of Horizon's own server: only a server that builds this mod into its engine has it. It isn't listed
in the registry.

Players install nothing: it speaks only what a stock Horizon client already shows (commands with completions, chat
lines, vanilla chest menus the server fills with ordinary items (the trade menu); later sounds, titles, the action
bar, boss bars and the sidebar).

This version: the economy, the auction house, the server market and its `/shop` menu, player trades, the coinflip, the lottery, places (spawn, homes, warps,
teleport requests, the rules), land claims, and the scoreboard (a sidebar with your balance and playtime, the Tab list's
header and footer).

| Command | Does |
|---|---|
| `/balance [player]`, `/bal` | your balance, or another player's |
| `/pay <player> <amount>` | gives money to a player who has an account (anyone who has played since the mod was on) |
| `/baltop [page]` | the richest players, 10 a page |
| `/eco give <player> <amount> <reason>`, `/money give ...` | `smp.eco`: makes money for a player (an event prize, a bug refund); everyone reads it with the reason, and the audit log keeps it |
| `/eco take <player> <amount> [reason]`, `/money take ...` | `smp.eco`: takes a cheat's gains out of the game, logged with the reason |
| `/eco stats` | the money supply and where it sits, what the server made and destroyed today, how evenly money is spread |
| `/ah` | Search listings, filter by sale type and sort by price or time. Click a listing to review it or a stack in your inventory to list it. Create Listing opens the item picker. With Market orders enabled, My Trades and `/ah mine` show all active trades, including Sell Offers. Right-click My Trades for leading bids. |
| `/ah sell <price> [count]` | Set a fixed price for the whole lot. Eligible plain stacks open a Market Sell Offer for review, with the unit price rounded up to whole coins. Other stacks use Buy Now. |
| `/ah auction <start> [hours]` | auctions the stack in your hand from a starting bid, for 1 to 48 hours (24 by default) |
| `/ah bid <listing> <amount>`, `/ah buy <listing>` | bids (the money is held until someone bids more or it ends), buys a fixed-price listing |
| `/ah cancel <listing>`, `/ah claim`, `/ah search <words>`, `/ah mine`, `/ah mail` | takes back a listing nobody bid on (`smp.admin.auction`: anyone's); gives you your mail; the menu on a search, your listings, your mail |
| `/market [item]`, `/shop [item]` | Browse categories or open an item to trade, place orders and get price charts. Right-click an item to favorite it. Owned shows plain items in your inventory. |
| `/market search [words]`, `/shop search [words]` | Search across categories. Omit the words for a private prompt. |
| `/orders`, `/orders search [words]` | Open Market with Player Trades selected. Each item appears once. Filter by Players Buying or Players Selling for one side of the order book. |
| `/market mine`, `/orders mine`, `/shop mine` | Open My Trades to edit or cancel orders and review listings and bids. |
| `/market mail`, `/orders mail`, `/shop mail` | View your deliveries. In trading menus, left-click the chest to claim or right-click to open the mailbox. |
| `/worth [item]` | an item's price, the same to buy and to sell (the one in your hand without a name) |
| `/sell` | an empty chest menu: click stacks of your inventory to put them in (click one in the menu to take it back). When you close it, the plain items the market buys are sold and everything else comes back to your inventory (dropped at your feet if it no longer fits; in your `/ah` mail if you left or the server stopped). `/sell` takes no arguments: `/sell all`, `/sell hand` and `/sell <item>` are gone |
| `/buy <item> [count]` | buys from the market, only what fits in your inventory |
| `/trade <player>` | asks a player to trade (60 s to answer) |
| `/trade accept [player]`, `/trade deny [player]` | answers a request |
| `/trade money <amount>` | the money you add to your offer (0: none) |
| `/trade cancel` | ends your trade, or withdraws your request |
| `/coinflip <amount> [player]` | stakes an amount for anyone (or one player) to match; off unless `gambling.enabled` |
| `/lottery`, `/lottery buy <tickets>` | the pot, your tickets and the time to the draw; buys tickets (off unless `gambling.enabled`) |
| `/casino`, `/casino roulette\|slots\|crash\|blackjack` | the casino's lobby menu, or a game's table (needs `gambling.enabled` and `casino.enabled`) |
| `/casino help`, `/casino top`, `/casino stats` | every game's odds and house edge and the limits; today's biggest wins; what you bet, won and may still lose today |
| `/coinflip accept <player>`, `/coinflip cancel`, `/coinflip list` | takes an offer (a fair coin decides, the winner gets both stakes), withdraws yours, lists those waiting that you may see: yours, those open to anyone and those named for you |
| `/spawn` | warns that spawn is a free for all zone (griefing rules do not apply in unclaimed land); run `/spawn` a second time within 15 seconds to confirm, then to a safe spot within `places.spawn_radius` of the server's spawn; `/setspawn` (`smp.setspawn`) sets it where you stand |
| `/home [name]`, `/sethome [name]`, `/delhome [name]`, `/homes` | your homes (`home` when unnamed): go, set or move one where you stand, delete, list (a line each: click one to go there) |
| `/warp <name>`, `/warps` | to a warp, the list; `/setwarp <name>`, `/delwarp <name>` for `smp.warp.manage` |
| `/tpa <player>`, `/tpaccept [player]`, `/tpdeny [player]` | asks to go to a player (60 s to answer); answers a request |
| `/tpahere <player>` | asks a player to come to you (60 s to answer, `/tpaccept` or `/tpdeny` as for `/tpa`) |
| `/rtp [near\|spread]`, `/wild` | opens a menu: near the spawn (within 500 blocks) or spread out (500 to 10,000 blocks, the default). `/rtp near` and `/rtp spread` skip the menu. Random safe spot, in the Overworld only; once every 10 seconds |
| `/rules` | the server's rules |
| `/guide` | a chest menu that explains the SMP: a home page of topics (economy, market, auction house, land claims, homes, teleporting, teams, trading, chat, rules and reports, getting started); the rules page lists the server's own rules, one item each. Click a topic for a page with one item per command; the arrow goes back. Read-only: a click moves nothing |
| `/back` | back to where you died, or where your last teleport took you from (warmup and cooldown as any teleport) |
| `/playtime [player]` | how long you (or a player who is on) have played here; AFK time doesn't count |
| `/claim`, `/claim info`, `/unclaim` | claims the chunk you stand in (all its height), says whose it is, frees it (`smp.claims.override`: anyone's) |
| `/chunkloader` | buy a first Chunk Loader or manage placed loaders, prepaid time and refunds |
| `/claim settings` | opens a chest menu of 21 toggles for all your land: click a toggle (or its dye below it) to turn it on or off; saved at once. They apply to visitors only (anyone but you, those you `/trust`, your team when `/claim trust-team` is on, and holders of `smp.claims.override`); members keep full access. See *Claim settings* under Claims |
| `/claim show` | toggles walls for you only, until you toggle it off: full-height translucent walls (text displays only your client holds) on every border between claims within four chunks of you, seen from far away. Green is yours or a trusting owner's, red someone else's, free land is not drawn; the chunks of one claim share a single outer wall |
| `/claims` | your claim areas, one line each under a dimension heading, how many chunks you may hold, and who you trust |
| `/claims map` | the claimed chunks around you in the chat, 11 by 11 chunks with north up: `O` where you stand, `#` yours, `+` an owner who trusts you, `X` someone else's, `-` free |
| `/pc <message>` | proximity chat: only you and the players within 64 blocks of you, in your dimension, read it (as `[Nearby] name: message`, with your nickname if you have one); you're never told who heard it, and the console logs it. Muted players can't use it and chat-guard checks it by default; a server whose `punishments.toml` or chat-guard settings were written before should add `pc` to `muted-commands` and `commands.messages`. `/smp off chat` turns it off |
| `/pingsound`, `/pingsound on`, `/pingsound off` | whether you hear a ding when someone names you in chat or `/msg`s you; turns it on or off |
| `/trust <player>`, `/untrust <player>` | lets a player (or no longer) build and use things on all your land |
| `/claim trust-team true\|false` | whether everyone in your team may build and use things on all your land (off by default) |
| `/team create <name>`, `/team rename <name>` | founds a team and makes you its owner (free; you are in no other); renames yours (owner) |
| `/team invite <player>`, `/team accept [team]`, `/team deny [team]` | the owner or an admin asks a player on (60 s, a clickable chat line like `/tpa`); the invitee answers |
| `/team leave`, `/team kick <player>`, `/team transfer <player>`, `/team disband` | leave (the owner can't until they transfer or disband); the owner or an admin removes a member (offline ones too; only the owner removes an admin); the owner hands the team over, or removes it with its homes and claim trust (asks to confirm within 15 s) |
| `/team promote <player>`, `/team demote <player>` | owner: makes a member an admin of the team, or a plain member again (offline ones too); the team is told |
| `/team prefix on\|off` | owner: show or hide the team's prefix or tooltip for all members (on by default) |
| `/team info [team]`, `/team list [page]` | the owner, admins and members of a team; every team, the biggest first, 10 a page |
| `/team pvp on\|off` | owner or an admin: whether teammates' melee, arrow and trident hits hurt each other (off by default); applies at once, the team is told |
| `/team chat <message>`, `/tc`, `/tc <message>` | one message to your team; `/tc` switches your chat between your team and everyone |
| `/team home [name]` (`/th [name]`), `/team homes`, `/team sethome <name>`, `/team delhome <name>` | the team's homes: go (warmup, cooldown and `/back` as `/home`), list (click one, "used of cap"), set one where you stand (any member), delete one (the owner any; a member those they set) |
| `/teamspy` | `smp.teams.spy`: turns on or off reading every team's chat, shown `[TeamSpy] <team> name: message` (remembered) |
| `/smpadmin team <name> [transfer <player>\|disband]` | `smp.admin.teams`: shows a team, hands it to a member or disbands it, for when its owner is gone for good |
| `/nick <name>`, `/nick off`, `/nick` | holders of `smp.nick.bypass` (with `ops_only`, the default): another name for you in chat and the Tab list, shown as `~name` (hovering it gives your real one); `/nick off` (anyone with a nickname) takes it off; `/nick` alone says how |
| `/nick <player> <name\|off>` | `smp.nick.others`: sets or takes off a player's nickname |
| `/realname <nick>` | who goes by that nickname |
| `/sidebar off`, `/sidebar on`, `/sidebar` | hides the scoreboard sidebar for you (remembered), shows it again |
| `/smp status`, `/smp off [part\|all] [reason]`, `/smp on [part\|all]` | `smp.switch`: the emergency switches (below) |
| `/ledger [page]`, `/ledger <player> [page]`, `/ledger minted` | `smp.ledger`: the coin ledger (`audit.log`): the newest coin movements (who to whom, how much, why, when), one player's, or the coins the server made and destroyed in each of the last 6 hours and what made most of them. Reads the end of the file (1 MB) only when asked |
| `/smpadmin claims <player>`, `/smpadmin homes <player>`, `/smpadmin teamhomes <team>` | `smp.admin.claims`, `smp.admin.homes`: any player's claims (each area of touching chunks: dimension, corners, chunks and size; who they trust), or homes, or a team's homes. The player may be offline: found by the server's names (accounts, `usercache.json`) or the name they left with. A click on a home (a player's or a team's) teleports there; on a claim, puts the teleport (at your height) in the chat box. Others get vanilla's unknown command |

**Dedicated server console & RCON.** Read-only inspection and admin commands can also be run directly from the server console or RCON without a logged-in player account: `/bal <player>` / `/balance <player>`, `/baltop [page]`, `/eco stats`, `/eco give` / `/eco take` (and `/money ...`, recorded as `"by": "console"` in `audit.log` without creating a console account), `/worth <item>`, `/market [item]` (text status/movers or item price/base/moves/volume summary instead of a chest menu), `/ledger [player|minted]`, `/smp [status|on|off]`, `/smpadmin claims|homes <player>`, `/realname <nick>`, `/nick <player> <nick>`, `/rules`, `/warps`, `/delwarp <name>`, `/playtime <player>`, `/casino help|top`, `/lottery`, and `/coinflip list`. Player-only commands return a clear error without affecting in-game players.

The market trades only plain items (not worn, named or enchanted), and only with players in survival or adventure
mode. Items move first, then money, both logged; a sale the log refuses gives the items back, and a purchase checks the
money and the room before anything moves.

**No way to get rich from the market.** The market makes money only from what players gather:
- One price per item, to buy and to sell (since 0.29): a config that still has two (`buy` 400, `sell` 100) gets
  their geometric mean (200) at load, logged ("one price now"); `buy` or `sell` 0 still closes that side. A trade
  of N items is priced along the curve it moves the price on (below), so buying N and selling them back gives back
  exactly what was paid (less whole-coin rounding; below the buy floor the way back is priced at the floor and loses the drop): a round trip never earns (tested for 1, 64 and past the minute's band, and
  over thousands of random trades with the drift in between).
- No chain of recipes turns what the market sells into something it buys for more: the cheapest way to get each item
  from the market (bought, or crafted, smelted, cut or smithed from bought items, through any number of recipes,
  counting what a recipe leaves behind — a cake's returned buckets) is worked out at runtime over every active
  recipe the server loads (vanilla, content mods and data packs, via `host.recipe_types()` / `host.recipes_of_type()`),
  plus container-emptying mechanics, and an item the market would buy for more than that cost isn't bought. The guards
  re-run on `/reload` as well (a sell side closed by a recipe stays closed until restart if that recipe is later
  removed). Unit tests run on small synthetic recipes, and also walk local recipe files when pointed
  at them (`SMP_VANILLA_DATA="/path/to/data/minecraft" cargo test`, replacing the path with your local data folder).
- Items a single-ingredient conversion links (an ingot and its block, wheat and hay, ingots and the minecart or
  trapdoor made of them, including priced items connected through an unpriced single-input intermediate such as
  brick → bricks → brick slab) share one moving price, the block moving it as its 9 ingots do, so crafting never beats
  the market however prices move; recipes out of several ingredients (a pickaxe) don't link, but the check above
  still closes any sell side they would make profitable at base prices. The drift test checks every item
  at the worst drift (what makes it at 0.2 times its price, it at 1.6) too.
- There are no daily coin or per-item limits on market sales, or daily limits on `/pay` receipts.
  The former `daily_sell_coins` and `daily_sell_items` settings and `market.json` counts are ignored,
  including in existing server files.
- Amounts are checked: no price above 1,000,000,000,000, no sum that overflows. A typed amount or count is a whole number,
  `1250` or `1,250`: a comma only groups thousands, so `1,5` is refused instead of read as 15.
- The coinflip and the lottery give the winner all the stakes: they move money between players and never make any.

Default prices (coins; "buy only": the market sells it but doesn't buy it, "sell only" the other way):

| Category | Items |
|---|---|
| Farming | wheat 2, carrot 2, potato 2, beetroot 2, sugar cane 2, pumpkin 5, melon slice 1, cactus 2; buy only: wheat seeds 2, bone meal 3 |
| Mining | coal 4, copper ingot 3, iron ingot 15, gold ingot 20, redstone 2, lapis 4, quartz 4, emerald 40, diamond 200 |
| Wood | the eight logs 2 |
| Mob drops | bone 2, string 2, gunpowder 4, spider eye 2, slime ball 4, blaze rod 15, leather 3, feather 1; sell only: rotten flesh 1 |
| Building (buy only) | cobblestone 1, stone 2, dirt 1, sand 2, gravel 2, glass 3, bricks 4, stone bricks 3 |
| Food (buy only) | bread 5, cooked beef 6, cooked porkchop 6, cooked chicken 5, baked potato 4, apple 4, golden carrot 40 |
| Tools (buy only) | torch 1, ladder 2, crafting table 4, chest 6, furnace 6 |

A `config.json` still holding the 18 prices of versions 0.1 to 0.11, never edited, gets these at the first start of
0.12.0; edited prices are kept. Only items that stack to 64 belong in the market: a shift-click buys 64, and what
doesn't fit falls at the player's feet for them.

**Nicknames.** With `ops_only` (the default since 0.22) only holders of `smp.nick.bypass` set their own nickname; `smp.nick.others` sets a
player's with `/nick <player> <name>`; a player may take off the one given to them (`/nick off`). At the first tick of a world, a
nickname a player without `smp.nick.bypass` picked themselves is taken off and logged (`for operators only`). 3 to 16 letters, digits or `_`, shown with a `~` in front (`~Rocky`) so a nickname never passes for
a real name. Names are compared case-insensitively with `_` dropped and look-alikes folded (`0`→o, `1`/`i`→l, `3`→e,
`4`→a, `5`→s, `7`→t, `8`→b, `9`→g). Refused: a nickname equal to, or containing (from 4 letters), the name of anyone
who has played here (the economy's accounts and `usercache.json`), an operator (`ops.json`), the Team (`protected`)
or another player's nickname; one that reads as a reserved word (`reserved`: server, console, admin, mod, owner,
staff, op, horizon, kira, notch, mojang, herobrine...), or as a word the owner lists in `blocked_words` (empty by default: no list,
matched like `reserved`). The SMP checks nicknames itself: the server's chat filter doesn't. A player needs
`min_playtime_minutes` of play before their first nickname (holders of `smp.nick.bypass` don't). At each start, nicknames that break
these rules are taken off, each logged (`[smp] nickname X of <uuid> taken off: why`). The change is made at the next
second. The nickname shows in chat (messages, `/me`, `/msg`) and the Tab list, and hovering it gives the real name;
the real name stays everywhere else: the server's log, the anticheat, selectors, the Discord bridge. `/pay`, `/tpa`, `/tpahere`,
`/trade`, `/playtime`, `/tpaccept`, `/tpdeny` and `/eco` take a nickname (with or without `~`) wherever they take a
player's name. The player's profile (name, UUID) never changes.
`config.json`'s `nicks`: `enabled`, `ops_only` (true), `cooldown_seconds` (600), `min_playtime_minutes` (60), `protected` (the Team's
names), `reserved` and `blocked_words` (the words above).

**Moving prices** (`market.dynamic`, on by default since 0.26). Each item has one price: its base price (`items`)
times a factor that supply and demand move as each trade happens. Every item bought raises the log of the factor by
`1% / depth`, every item sold lowers it as much, where the depth follows the item's rarity (400 / its price, between
2 and 50: a diamond moves 25 times faster per item than cobblestone, and any item reaches the floor within 10,000
sold; `depth` overrides it per item). A trade of N is
worth the area under that curve (`price / step × (e^(N × step) - 1)`), rounded up to whole coins when buying and down
when selling: with no spread, one diamond at 200 costs 201 and sells for 199, and a sale walks back the
exact path of the purchase. Trading never stops: every item bought trades, and a sale takes the fewest items that pay its payout, handing back any trailing items that add no whole coin to it (the market is saturated; no trailing item adding no whole coin is ever taken, and a stack paying under a coin in all does not sell at all, so even 1-coin items sell in stacks that pool to a payout), and the price keeps moving until it reaches the floor or the ceiling. The market asks `spread_percent` (20) over the mid price and pays that much under it, so
what it asks is 50% more than what it pays. Buys are priced at the factor floored at `buy_min_factor` (1.0: a dumped item is still asked at its base price, never at the flooded sell price; it stays above what a sale brings, so a round trip still loses). The factor goes back to 1 with a half-life of `half_life_hours` (6) and stays within `min_factor` (0.2, down to 0.01)
and `max_factor` (1.6), where the rest of a trade goes at that price. With no daily sale caps (since 0.33), the floor
is what bounds a farm: selling one item without end takes its price down to a fifth of its base, where it stays while
the selling goes on (trailing items that add no whole coin are kept and handed back, above); a config with the old floor (0.6) gets 0.2 when it loads. There is no tax on trades (an older config's
`tax_percent` is ignored): the receipt is the price ("Sold 3 diamond at 159 coins each: 476 coins."). Market purchases can be sold back immediately;
the former `round_trip_hours` setting and saved purchase receipts are ignored. (`max_trade_impact_percent` and
`max_player_impact_percent` are no longer used: the curve and the
minute's band do their work.) History: one point a minute for 24 hours and one an hour for 30 days (the mid price, the
items traded and those sold), in `market_prices.json`, written by a thread every 5 minutes and when the world closes.
At the first minute of each UTC day, the day's three biggest risers and fallers (at least 1%) and news from real
activity ("Diamond supply up 40% today", sales against the day before's, at least `news_percent` and
`news_min_volume`) go to everyone's chat and to `web/market.json` for Kira to post. `enabled: false` keeps the
fixed prices of 0.23. For other mods: `Market::spot`, `volume(id, now, hours)`, `history(id, Span)`.

**`/market`.** Opens on All Items, 35 per page. The star opens Favorites
and the head opens My Trades. The mailbox stays visible on Market, My Trades and Auction House.
Left-click to claim what fits or right-click to view deliveries. Use the spyglass to search, the bookshelf to
choose a category and the hopper to filter or sort. In Categories, the compass goes back to
All Items. The gold arrows wrap between pages.
Back returns to the previous menu and page. A menu opened by command has no Back button: Esc closes it.
Market, My Trades and Auction House remember favorites and sorting. Filters and searches last for one visit.

**My Trades** shows orders, listings and leading bids together. The bell filters by trade
type. Market orders for the same item share one slot. Open a group to see green
buy orders (highest bid first) followed by red sell offers (lowest price first).
Each banner shows the quantity remaining. Equal prices go oldest first.
Posting a Market offer from the Auction House opens My Sell Offers. Back returns to the
auction page you came from. A fully filled sale has no open offer and gives you a receipt.

Market defaults to **Popular**, ranked by distinct traders over seven days, then by active
order owners. With no activity, the opening page mixes items from across the catalog.
Right-click an item to add or remove a favorite.

**Search, quantities, prices and bids** use a private sign. Type on the first line and
select Done within 60 seconds. Edits start with the current amount. Clear the first
line and select Done to go back. If a sign cannot open, the
menu asks for a private chat reply instead. Type `cancel` there to return.
Market searches across categories. Use `or` or `|` between alternatives.
Right-click Search to clear it.
Back from an item restores the list and page you opened it from.

**`/market <item>`** opens the item directly. Buy on the left and sell on the right.
Choose an instant trade, then click a quantity to trade at the displayed total.
Use the banners to place orders. While choosing a price, hover over the item for
other players' best bid and lowest offer. Click the item to show the order book,
then click again to return to the two prices. Click the map for 24 hours of price
history or right-click for seven days.

The **Order Book** under the map shows all active player orders for this item, including yours.
Each banner combines the remaining quantity at one price, with the highest bids first in green
and the lowest offers first in red. When more than 35 prices are active, the last banner on
each crowded side groups the remaining prices into a range. Hover for the total quantity.

**The shop.** `/shop` opens the same menu as `/market`, on the market's prices: the categories of `config.json`'s `shop` (an
item in none goes under "Other"). It goes through the market's own rules (survival or adventure only,
items then money, logged); the items move by the console's `clear` and `give`, measured on the
inventory before and after, so the money follows what really moved.

**Trades.** Once accepted, both players see a 6-row chest menu: their own offer on the left (16 stacks), the other's
on the right, each side's money, their confirm and cancel buttons, and whether the other has confirmed. A click on a
stack in your inventory, below the menu, adds it to your offer; a click on it in your offer takes it back. The menu
moves nothing: offered stacks stay in their owners' inventories, the menu shows copies, and a stack that changes
(used, dropped, grown by a pickup) leaves the offer. Any change clears both confirmations. When both have confirmed,
the server checks that each still holds exactly what they offer, has room for what they get and has the money, logs
the trade, and swaps everything in one step, or nothing (and both must confirm again). Closing the menu,
`/trade cancel`, leaving, dying or the other player leaving ends the trade with nothing moved. Survival and
adventure players only.

**Coinflips.** Off by default: the owner turns them on in `config.json` (`gambling`: `enabled`, `min_bet` 10,
`max_bet` 1000, `cooldown_seconds` 30, `offer_seconds` 60). A stake is held from the offer, in
`economy.json` with the balances, until the coin falls; an offer cancelled, not taken in time, or whose player
left gives it back, and so does the next start for one the server stopped with. The coin is a fresh random key from
the system, never the world's random. Only the in-game currency is staked and won.

**The lottery.** Part of `gambling` (`ticket_price` 10, `max_tickets` 100 a player a draw, `lottery_seconds` 3600
from a round's first ticket to its draw). Tickets are held like coinflip stakes; at the draw one ticket is picked at
random among all sold (more tickets, more chances), its owner gets the whole pot, and everyone hears
it. A round with a single player, or one the server stopped with, gives every ticket back.

**The casino.** On with `gambling.enabled` (and `casino.enabled`, true by default). Every game is a chest menu any
stock client can play, animated by changing its items at most 5 times a second for each open menu (and only while a
round moves), with note-block sounds, titles and the action bar for results, fireworks and a line for everyone on a
jackpot:

- European roulette: one zero, red/black, odd/even, 1-18/19-36 pay 1 to 1, dozens and columns 2 to 1, a number 35 to
  1; house edge 2.70% on every bet. The wheel turns and slows down on the drawn pocket.
- Slots: 3 reels of 32 stops with item symbols, one payline, a published paytable (three Nether Stars 500x down to
  three Berries 6x, two Berries 2x); 94.2% paid back (house edge 5.8%), one pull in 4.5 pays.
- Crash: one shared round; bet in the 10 s before take-off, then cash out (or set an automatic cash-out) before it
  crashes. P(crash at x or more) = 96% / x, capped at 100x: 96% paid back whatever you do. Each player in the round
  sees the multiplier in their own boss bar and the action bar.
- Blackjack: 6 decks shuffled each hand, the dealer stands on all 17s and peeks, blackjack pays 3 to 2, double on the
  first two cards, no split; about 1% house edge with basic strategy.

Every draw is made by the server (ChaCha20 keyed from the system) before the animation starts. Bets go from `min_bet`
10 to `max_bet` 1000; a player may lose at most `daily_loss_cap` (10,000) a day (UTC, all games together) and win at most
`daily_win_cap` (10,000) net (once reached, no new bet until 00:00 UTC; the round that crosses it is paid in full), and
`cooldown_ms` (2000) passes between the end of a round and their next bet. A bet is held like a coinflip stake;
closing the menu or leaving never loses a round: a spin or a pull ends and is paid, a blackjack hand stands, a crash
bet is cashed out when its player leaves in flight (or given back before take-off). Wins are paid from the casino's
pot (`economy.json`'s pool `casino`): a win larger than the pot is paid up to it. A new casino's pot gets `float`
(20,000) once, made for it (`casino_float`; an older pot only what it lacks of it), then keeps every lost bet: the
house edge stays in the pot, out of the players' hands. A win of `jackpot_multiple` (50) times the stake, or of `announce_profit` (5000) coins, is
told to everyone. Settings in `config.json`'s `casino`, also `crash_edge_percent` (4) and `crash_max` (100).

**Places.** A teleport waits `warmup_seconds` (3) in `config.json`'s `places`; a player who moves or is hurt meanwhile
stays where they are, and `cooldown_seconds` (10) passes between two of one player's teleports. Teleports are free (an older config's
`places.fees` is ignored). `/tpa` takes the
asker to where the other player is when the warmup ends; `/tpaccept` while the asker's cooldown still runs is refused with the
seconds left, and the request stays for a new `/tpaccept`. `/tpahere` takes the one who accepts to the asker, with the
accepter's own warmup and cooldown (refused, the request staying, while that cooldown runs). Homes grow with the time played on the server since the mod
was on (`homes`: `[hours, homes]`, by default 2 to start, one more every 10 hours played, up to 7). `rules` holds `/rules`'
lines. `/spawn` lands on a random safe column within `spawn_radius` (250) blocks of the spawn point, like vanilla's `respawn_radius` for a first join or a respawn: after the `tp`, vanilla's `spreadplayers` moves the player off fluid, fire and magma onto solid ground (0: exactly the spawn point; if no column is found the player stays at the spawn point). Teleports are vanilla's `tp`, run as the server (`execute in <level> run tp`), so they cross levels and land
as any teleport does.

`/rtp` (or `/wild`) opens a 3-row chest menu with two choices: **Near the spawn** (`/rtp near`: within `rtp_near_distance`,
500, blocks of the spawn; its button warns when the claims' `no_new_claims_radius` covers the Overworld) and **Spread
out** (`/rtp spread`, the default). With `rtp_near_distance` at 0, `/rtp near` is refused and `/rtp` goes straight to
spread out, with no menu. Closing the menu does nothing; a choice runs the
command, with the same Overworld check, cooldown and warmup. Spread out draws 96 columns at random between `rtp_min_distance` (500) and `rtp_max_distance`
(10000) blocks from the spawn (`/setspawn`'s point, 0 0 without one), uniform over the ring's area and at least 16 blocks
inside the world border (as last saved in `world_border.dat`), and asks the game's terrain generator about all of them at
once (`native_terrain_surface`: no chunk is loaded for it). It keeps the dry land: no water over the ground, solid ground
that is not a hazard, not an ocean or river biome; the chunks of up to `rtp_attempts` (6) of those are the ones it tries.
It holds the first with a chunk ticket while the warmup runs, never on the server tick, so an ocean costs no chunk load.
Trees, lava and cacti come with the chunk's decoration, so once it is loaded, the Overworld's tick reads its 256 columns
(`native_read_columns`, the top block below the `MOTION_BLOCKING_NO_LEAVES` height and the two above it) and the player
lands, still standing still, on a random one whose top block is solid ground (no fluid, fire, cactus, magma, powder snow,
berry bush or dripstone) with air or grass above it, outside another player's claim and still in the ring and the border;
with none the next chunk is tried. On a game that cannot say what the terrain is, every drawn column counts. With no dry
land among the 96, no spot after the six, or no land loaded `rtp_search_seconds` (30) after the warmup, it says so and
nothing is spent.
A teleport made starts `rtp_cooldown_seconds` (10) for that player, kept in `places.json` over restarts ("Wait 8 s
before your next /rtp."); a teleport called off (a move, a hit, the game failing it) doesn't. Elsewhere than the
Overworld it refuses. The chunks it forced are let go 10 s after the landing, or at the next start if the server
stopped first; a chunk an operator forced already is used and left forced. `/back` returns from it as from any teleport.

**Random start.** A player who joins for the first time, with no spawn point (bed, respawn anchor or command), starts at a random spot on `/rtp`'s ring, at once: no warmup, no cooldown, and moving doesn't call it off. The game's join hook (`player_spawn_location`) asks the terrain generator for dry land on the ring and places the player there, so they never appear at the world spawn and no teleport follows; once that chunk is loaded it is checked (trees, lava and cacti come with the decoration), and a spoiled spot is replaced by a regular `/rtp` search. Where the game cannot tell the terrain, the player is placed at the world spawn and sent when the land has loaded. Every death after that sends a player without a spawn point the SMP has seen set to a random spot, including veterans: a bed set before this feature isn't known to it, so it is overridden until the player sleeps in a bed again (or sets an anchor). Players with one it has seen are left where vanilla puts them. A random start happens only in the Overworld. It is not a teleport of the player's own: it leaves `/back` where it was (after a death, the place they died, which the SMP notes as the death happens, even when they respawn before its next look) and starts no teleport cooldown. A newcomer's first start starts no `/rtp` cooldown either; a respawn's does, so dying over and over is no free `/rtp`.

**Chunk loaders.** Buy a reusable Chunk Loader in Market → Special for 500 coins
by default. Place it in a chunk you own or are trusted on. It covers the centered
3×3 area (48×48 blocks). Unclaimed neighbors are allowed. Every claimed neighbor
requires ownership or trust. Losing access anywhere in the area stops the loader
and refunds the remaining deposit. Right-click it
with an empty hand and click the gold ingot to pay for two hours and start the loader.
Each further click adds up to two hours. The last click only buys the space left.
Use `/chunkloader` to pause, resume or withdraw the deposit. The landowner can also pause or withdraw.
Anyone the payer trusts (`/trust`, `/claim trust-team`) can click the loader to add money, pause it or change its
size. It still uses the payer's slot.
Withdrawing, breaking the loader, removing trust or changing owners refunds unused coins to everyone who paid in,
by their share of what is left.
After a price change, coins that no longer buy a whole second also go back to the people who paid.
Mining with a pickaxe drops the reusable Chunk Loader.

Its menu has an **Area** switch, which changes between 3×3 chunks and the loader's own chunk (1×1),
which costs `coins_per_hour_single` (100) an hour. The deposit keeps its value in coins, so the time left changes
with the price. Beside a claim the payer can't use, a loader starts at 1×1 and can't be set to 3×3.

In `config.json`, `chunk_loaders.enabled` enables loaders alongside claims and the economy.
`coins_per_hour` defaults to 250 and `capacity_hours` to 12. That is at 3×3: a 1×1 loader holds the same coins, so 30 hours. Charges round up to whole coins
and refunds round down from the exact remaining seconds. Deposits stay in the economy's
`chunk_loaders` pool until spent or refunded. Each entry in `chunk_loaders.slot_hours`
unlocks a personal slot after that many non-AFK hours. The menu shows the time to the next slot.
Each started loader with time left uses one of the payer's slots, including while ready. A paused one keeps its
time and uses none, and starting it again needs a free slot.
Claims also use non-AFK hours. Existing chunks stay protected when an owner exceeds their
allowance. They can claim again when their allowance exceeds the number they hold.
`label_range` defaults to 16 blocks (0 hides labels).
A loader marked **Ready** keeps its prepaid time while other sources already simulate all its chunks.
While **In use** a 3×3 loader pays, per 20 server ticks with the whole area verified, a ninth of a second for each
of its nine chunks that nothing else already simulates, and shows that count (`In use (3/9)`). A 1×1 loader pays
for its one chunk. Overlapping loaders share coverage in placement order, so a shared chunk is paid once. A second
is debited from the deposit as soon as part of it is used, and a refund covers whole unused seconds only. Natural
mob spawning needs a player.

**Claim settings.** `/claim settings` opens a chest menu of 21 toggles, one set for all of an owner's chunks, saved in
`claims.json`. They apply to visitors only; the owner, players they trust, their team (`/claim trust-team`) and holders of
`smp.claims.override` keep full access. A block, item or entity that is in no category below stays protected, so a gap
in the lists never opens land to visitors.

- *Visitors may*, each off by default except trading and homes: break blocks (crops also count for farming); place blocks (a crop also
  for farming); doors, trapdoors and fence gates; redstone (buttons, levers, pressure plates, repeaters, comparators, note
  blocks, daylight sensors, tripwire hooks); containers (chests, barrels, shulker boxes, hoppers, dispensers, droppers,
  furnaces, smokers, blast furnaces, brewing stands, crafters); crafting stations (crafting table, anvil, enchanting
  table, smithing table, grindstone, loom, stonecutter, cartography table); beds and respawn anchors; farming (harvest
  or plant crops, bone meal, hoes, seeds, composters, farmland); buckets (fill, empty); animals (hit, breed, feed,
  shear, milk, leash, name, saddle); item frames, armor stands and paintings; boats and minecarts (ride, place, break);
  trading with villagers and wandering traders (**on** by default; leading, naming and shearing a villager are the
  animals').
- *Set homes* (**on** by default) covers personal and team homes. Turning it off removes visitors’ existing homes
  in all your claims, including homes saved before you claimed the land. Losing the last source of trust removes them
  too. Team homes follow the player who set them. Each traveller also needs access. These permanent destinations
  require ownership or trust even for staff with a temporary claim override.
  A player whose home is removed is told which one and why, at their next login if they are offline.
- *The world may come in* (off by default: kept out): fluids flowing in from outside (and dispensed water or lava),
  fire spreading in, lava lighting it and dispensed fire, explosions breaking the claim's blocks (its animals and
  frames stay spared), projectiles from outside hitting its blocks (a shot at an animal, frame or vehicle follows that
  toggle instead), pistons pushing blocks in from outside (blocks leaving the claim or broken by a piston stay refused), and mobs that grief (creepers, endermen, ghasts, withers and the
  like) breaking, taking or placing blocks near it.
- *PvP* (**on** by default): off, melee hits, sweeps, spear strikes, mace shockwaves, arrows and thrown tridents are blocked where each victim stands, the owner included.

Pressure plates and tripwires stepped on by a visitor can't be told apart from anyone's by the mod API (its step hooks
fire for mod blocks only), so the redstone toggle covers clicking them, not stepping on them, which stays open as before.

**Claims.** In a claimed chunk, only its owner, the players they trust and holders of `smp.claims.override` (only while in creative) break blocks or right
click blocks: doors, chests, levers, buttons, placing a block, a bucket or flint on a block. Anyone else's click does
nothing, and the action bar says whose land it is. The chunks a player may hold grow with the time played here
(`claims.chunks`: `[hours, chunks]`, by default 10 to start, one more for every hour played, up to 200); `claims.enabled`
turns them off. `claims.free_radius` (0, none) keeps the land within that many blocks of 0 0, in every dimension, free
for all: no one claims a chunk that touches it, and claims already there are dropped at start (each logged).
`claims.free_axis_width` (0, none) does the same for the highways: no chunk touching |x| or |z| up to that many blocks
is claimed, in every dimension (48 frees chunks −3 to 3, as x 48 is chunk 3's first row; 47 frees −3 to 2).
`claims.no_new_claims_radius` (0, none) refuses new claims touching that many blocks of 0 0 in
`claims.no_new_claims_dimensions` (default `["minecraft:overworld"]`) without dropping existing claims at start;
`/unclaim` on your own chunk inside that ring asks you to run `/unclaim` again within 15 seconds to confirm. The world stays out too: no water or lava flows, no fire spreads or burns, and no piston pushes into
a claim from land that isn't its owner's (or a player's they trust). By default, only TNT attributed to the claim owner can
break blocks in a claim. This check applies to each block across borders. Unattributed TNT, including redstone
ignition, and other explosions spare claimed blocks unless the owner enables Explosions. All blasts spare protected animals, paintings and item
frames. Farmland in a claim is never trampled to dirt, whoever falls on it. Buckets are guarded where they fill or empty; nothing is placed against a claim's border from outside (a
block, fire, a spawn egg, an armour stand, a boat, a lily pad); a dispenser does nothing to the block in front of it in another's
claim; lava outside a claim lights none of its blocks (lava 4 or more blocks inside still lights its owner's). A
projectile of someone not trusted (an arrow, a trident, a snowball, a pearl, a potion, a fire charge) does nothing in
a claim but to monsters and players: no button pressed, target lit, chorus or pot broken, TNT lit, crystal set off,
pearl landed or animal hurt; a dispenser's counts as from the land it shot from, a mob's hurts animals only. Hitting
or right clicking the claim's item frames, armour stands, paintings, boats, minecarts and animals (leads, saddles,
shears, dyes, buckets, a frame's or a stand's items) does nothing for others (`claims.protected_entities`, entity
ids; monsters and players aren't in it; villagers and wandering traders still trade; end crystals are always guarded,
even when a world's list predates them). Not guarded yet, for want of a
Horizon hook: wind charges bursting outside a claim (they open doors inside), armour stands and vehicles in a blast,
a wither's or an enderman's own block changes. The server's `spawn-protection` (vanilla's) guards
the spawn.

**Teams.** `/team create <name>` founds a team for free. A player is in at most one; a team has one owner, any number
of members, some of them admins, a `pvp` flag and homes. A name is 3 to 16 letters, digits or `_`, unique among teams (any case), and passes
the nickname filter's word rules (`nicks.reserved`, `nicks.blocked_words`, look-alikes read as their letters). It
shows in team commands, in team chat and by members' names (below). The owner or an admin invites a player who is on
(`/team invite`): a chat line with **[Accept]** and **[Deny]**, valid for `invite_seconds`. Leaving or being kicked ends
the player's team claim trust and use of the team's homes at once; the homes they set stay with the team. The owner
can't leave: `/team transfer <player>` first, or `/team disband`, which asks to be run again within 15 seconds.
Team homes: the team holds `homes_per_member` times its members (2 by default); a home remembers who set it, and only
that member, the owner or an admin moves or deletes it. When a member leaves and the team holds more homes than its cap, they
stay, `/team sethome` is refused for a new name until it is back under, and `/team homes` shows "5 of 4". `/team home`
needs `places` on, like `/home`.

*Admins.* The owner makes members admins with `/team promote` and takes it back with `/team demote`. An admin invites,
kicks plain members (not the owner or another admin), switches PvP, and moves or deletes any team home. Renaming, the prefix,
promoting, transferring and disbanding stay the owner's. An admin who leaves, is kicked or becomes the owner is no
admin any more, and invitations they sent that wait for an answer lapse when they lose the role.

*Team names.* By default members appear as `[Team] name` in public chat, `/me`, `/msg`, join, leave and death lines
and the Tab list. Nicknames still work. A role prefix from the `permissions` mod goes first (`[Admin] [Team] name`).
Changing the prefix refreshes the Tab entry within a second and clears a list name set through `player_set_list_name`.

For hover only, set `"hover_only": true` inside `teams` in `config.json` and restart. Leave `prefixes` on.
Chat and join/leave lines look the same as for a player without a team. Hovering over `Alex` or Alex's nickname
`~Sunny` shows `Alex` on the first line and `Team: Reds` on the second. Clicking still suggests `/tell Alex `.
The Tab list is left alone. A custom hover from another mod takes precedence.

In either mode, `/team prefix off` hides the team for all its members. Set `"prefixes": false` to hide all teams.
The existing `nicks.reserved` and `nicks.blocked_words` rules still apply, including their substring matches.
A separate display rule hides staff titles when the whole name or an underscore-separated part reads as a title,
a rank plus title, or a title plus digits (for example `M0d`, `The_Staff`, `HeadMod` or `Admin1`). This rule allows
`NoMods` and `DevSquad`. It does not rename teams or affect team creation. Neither mode changes overhead names or
uses scoreboard teams.

*Claim trust.* `/claim trust-team true` (the claim owner's choice, off by default) makes all of the owner's land open
to every member of their team, as if they were each `/trust`ed: a second lookup beside `/trust`, rebuilt whenever
someone joins, leaves, is kicked, flips the switch or a team disbands. The switch is the owner's in that team only:
leaving it, being kicked or a disband turns it off, so a later team is trusted only when they turn it on again. `/claims map` shows `+` for teammates.
*Friendly fire.* While a team's PvP is off, teammates are protected from melee hits, sweeps, spear strikes, mace shockwaves, arrows and thrown tridents. `/team pvp on|off` applies on the next hit. *Team chat.* Goes to the members and to staff with
`/teamspy` on (`[TeamSpy] <team> name: message`), is written to the server log, and passes the server's word list
(`[chat_filter]`) like any chat: a line it holds back is not delivered, and its sender is told. A muted player can't
use it: the punishments mod refuses `/tc` and `/team chat` by default (add `tc` and `team chat` to `muted-commands` in
a `punishments.toml` written before), and a chat line switched to the team goes through the punishments mod and
chat-guard first. While Teams is off, a line switched to the team is not sent anywhere: the sender is told and their
chat is public again. `/smp off teams` and
`/smp on teams` suspend and restore it all (commands, team trust, prefixes and the friendly-fire block). `config.json`'s `teams`:

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | teams on or off |
| `invite_seconds` | `60` | how long an invitation lasts |
| `max_members` | `0` | most members a team has (0: no cap) |
| `homes_per_member` | `2` | the team's home cap is this times its members |
| `prefixes` | `true` | show team names, by default as `[Team]` in chat and the Tab list. `false` disables both modes |
| `hover_only` | `false` | with prefixes enabled, show the team only on hover. The text tooltip replaces the player entity hover, so advanced tooltips lose the player type and UUID and client mods no longer get that entity event |

Not part of teams: coloured name tags (vanilla scoreboard teams), a team bank,
team-owned land, and blocking friendly fire from arrows and potions.

**Chat pings.** A chat line that names an online player (a whole word, any case: `alex`, `@Alex`) plays the
experience orb pickup sound to that player alone, and so does a `/msg`, `/tell` or `/w` to them; never the sender, at
most once each 3 s per player. `/pingsound off` turns it off for oneself (`pings.json`), `/pingsound on` back.

**The scoreboard.** A sidebar on the right, titled `board.title` ("Horizon SMP"): your own block first (your name, or
your nickname; your balance, `125.4k`, `3.2M`; your playtime, `2h 05m`; the players online), then `board.footer`
(`play.playhorizon.dev`, empty for none). It lists no ranking: `/baltop` does (`board.top`, of 0.14 to 0.29, is
ignored). The balances are read once for everyone, only when one changed (at most every `board.min_seconds`, 5) or
every `board.refresh_seconds` (60); each player's own lines are looked at on the same `board.refresh_seconds`, and a
sidebar is sent only to the players whose lines changed and to newcomers: nothing runs per tick per player. The Tab
list shows `board.tab_header` and `board.tab_footer` (`{server}`, `{tps}`, `{players}` filled in, every
`board.tab_refresh_seconds`, 5). `board.sidebar` and `board.tab` turn either off; `board.server_name` names the Tab
list. A server that kept 0.13's title (`Richest players`) gets `Horizon SMP` at its first start. The
sidebar uses one scoreboard objective of its own (`horizon:native_sidebar`) and leaves the world's scoreboard alone.

**Presence.** A player's first join is announced to everyone (`presence.first_join`, empty for none) and they read
`presence.welcome` and the rules. Each player gets `presence.daily_reward` (50) once a day (UTC) after
`presence.reward_after_minutes` (10) of play that day, logged as `daily_reward` (0 turns it off). Only seconds
within a minute of joining or being active count. New positions or viewing angles, chat, SMP commands, menu clicks
and world interactions count as activity. Bobbing in water and repeating a short circuit stop earning time.
The count resets on restart. After `presence.afk_minutes` (5) without activity, a player is AFK and
doesn't count for sleeping (vanilla's `players_sleeping_percentage`) until active again or in bed.
`presence.afk_announce` tells everyone instead of only them. A private warning appears after
`presence.afk_warning_minutes` (15) of inactivity. The first disconnect follows at
`presence.afk_first_kick_minutes` (30) with immediate reconnection. Repeat disconnects follow at
`presence.afk_kick_minutes` (20, set to 0 to disable the policy). Staff, vanished players and
spectators are exempt. `presence.afk_cooldown_minutes` sets the waits after repeat kicks
(5, 10, 20, 40, 60). The last step repeats until `presence.afk_reset_hours` (24) have passed since
the last kick.
A player runs at most
`presence.spam_commands` (8) of the SMP's commands in `presence.spam_seconds` (5); holders of `smp.spam.bypass` aren't
limited. All of it is looked at once a second.

**The auction house.** Click the clock to cycle through 2, 6, 12, 24 and 48 hours. Right-click cycles backwards.
The clock count shows the selected hours. Back lets you change the sale type.
Discard Listing returns you to the Auction House with your stack.
For a Market Sell Offer, enter the minimum for the whole stack. The Market rounds
up to whole coins per item. Hover over the price sign to see the conversion.
If buyers already offer more, the confirmation shows the higher payout.
The old 12-hour default and 24-hour limit upgrade together to 24 and 48 hours.
Players sell to players: a listing is a fixed price or a timed auction. The listed items
leave the seller's inventory at once; what doesn't sell, what an auction's winner gets, and what didn't fit in a
buyer's inventory wait in the player's mail (`/ah claim`, or the menu's mail page; as much as fits, the rest stays).
A purchase takes the whole listing: the listing leaves first, the items move, then the money (the seller gets the
whole price, or the price minus `sale_tax_percent` when enabled); of two players who buy at once (the game runs every click on one
thread), the second finds it gone. Bids wait in the `auction` pool: a higher bid gives the last one back at once,
raising one's own only holds the difference, and a bid in the last `snipe_seconds` (60) moves the end back to
60 seconds away. When an auction ends, the seller is paid the winning bid (less any `sale_tax_percent`) and the items go to the winner's mail. Sellers
and outbid players who are offline find a note when they come back. Everything (listings, bids, mail, notes) is
written in `economy.json` with the balances, in one step: a crash can't keep the money and lose the items, or the
reverse. A listing carries the whole stack (since 0.31): its enchantments, name, damage, lore, a shulker box's
or a bundle's contents and every other component, written as the game writes it in player files, and given back
exactly so (Horizon's `native_give_stack`) to the buyer, the winner, or the seller when it comes back. `/ah sell
<price> <count>` lists part of the stack in hand; the rest stays in the hand, the same. The menu shows the stack
itself (its tooltip), with the listing's price, seller and time under it. A stack is taken only if it would come
back the same (its data written and read back equal); not market charts (free at `/market`), nor a stack holding
more than 32 KiB of data (a box of books). Listings and mail from before 0.31 hold plain items and are given back as
before. Survival and adventure players only. `config.json`'s `auction`:
`enabled`, `start_listings` (5 a player to start), `listing_every_hours` (2: one more listing per this many hours played), `max_listings` (50), `listing_hours` (48), `auction_hours` (24),
`auction_hours_max` (48), `bid_step_percent` (5: the smallest raise), `snipe_seconds` (60), `sale_tax_percent` (0: optional percentage fee on completed sales only, clamped `0..=50`, integer floor, burned as `auction_tax`; listing stays free and buyers always pay the exact listed/winning price). Ended listings are
looked at once a second (a pass over the open listings).

**Money in and out.** Money enters the game through what the market buys from players, the daily reward, the
casino's float (once) and operators' `/eco give` (with a reason everyone reads, logged as `eco_give`). It leaves
through what the market sells, operators' `/eco take`, and any opt-in `auction.sale_tax_percent` fee (off by default, burned as `auction_tax`). By default there are no fees, taxes, bank, contracts or futures: no
VAT, land or wealth tax, no tax on market trades, no teleport, auction or coinflip fee. A world from before 0.30 is
cleaned up at its first start: bank savings and the margins of open futures positions go back to their owners
(`bank_closed`, `futures_closed`), and the Treasury, its insurance fund, contracts and land tax owed are dropped.
`config.json`'s old `taxes`, `bank`, `jobs` and `futures` sections and the `fee_percent` and `listing_fee_percent`
keys are ignored.

**The report.** `/eco stats` (anyone) shows the money supply (wallets and money held, each pool, the casino's pot),
what the server made today (market sales, the daily reward, `/eco give`) and destroyed (market purchases, operators'
`/eco take`), and how evenly money is spread (Gini over players
with money, the richest ten's share). At 00:00 UTC everyone reads the day before in one line (`report.daily_report`).
A snapshot of each day is kept 60 days (`report.history_days`) in `economy.json` (`ext.report`). Once a minute
`world/horizon-smp/web/economy.json` (`report.web_json`) is written off the tick thread for the site's /hub:
`{"schema": 1, "generated": <ms>, "currency", "today", "pools", "minted_today", "burned_today", "days": [...],
"daily_report": "<yesterday's line>"}`. The server's Discord relay posts only chat, joins, leaves and deaths: the
daily line reaches Discord through whoever reads that file (Kira).

Other parts reach the pools through `Economy::to_pool`, `from_pool`, `pool_move` and `settle_pool` (a bet against a
pool: the stake goes in, the payout comes out, never more than the pool holds), each one audit line.

The currency is earned in game only: it can't be bought with real money or cashed out (Mojang's usage guidelines).

**Emergency switches.** A holder of `smp.switch` turns parts of the SMP off while the server runs: `/smp off`
(everything but land protection), `/smp off <part> [reason]`, `/smp on [part]`, `/smp status` (what is off, by whom,
when and why). Parts: `economy` (balances, `/pay`, `/eco`, the daily
reward), `market` (`/worth`, `/sell`, `/buy`, `/shop`, `/market`), `auction`, `trades`, `gambling` (coinflips, the
lottery, the casino), `places` (spawn, homes, warps, `/tpa`, `/tpahere`, `/back`), `claims` (land protection and
`/claim`: only by name, `/smp off claims`), `board` (the sidebar and the Tab list's header and footer), `presence`
(welcomes, AFK, the commands' rate limit), `nicks`, `chat` (`/pc`), `teams`. A part that is off answers its commands with "... is
turned off for now by the server's staff", and its menus close at the next click. Turning one off ends open trades
with nothing moved, closes the shop, market and auction menus, calls off teleports waiting, takes the
sidebars and nicknames away. Its timed work waits (the lottery's draw, auctions ending, the daily reward); nothing held is lost: coinflips not taken still go back and a casino
round under way still ends and is paid. The other operators on are told, and each change is in the server's log and
`audit.log` (`switch_off`, `switch_on`). What is off is kept in `switches.json`, so a restart keeps it off.

## Data

Everything is in the world's folder, `world/horizon-smp/`, so a backup of the world carries it. A world without that
folder is untouched until the mod first runs on it; it changes no block and no player.

| File | Holds |
|---|---|
| `config.json` | `currency` (default `coins`), `starting_balance` (default 0), `market`: `enabled`, `items` (each item's `buy`, what the market asks, and `sell`, what it pays, 0 closing that side), `shop`: `enabled`, `title`, `categories` (`name`, `icon`, `items`); `web`: `url` (Kira's `/smp/ingest`) and `token` (empty: nothing is sent), where the pages of `web/` go; written with the defaults the first time, and again when a newer version adds keys (your values kept) |
| `economy.json` | balances by player UUID, with the name last seen; `held`: coinflip stakes and lottery tickets being decided; `pools`: the casino's pot and the auction house's bids; `ext`: other parts' state written in the same step as the money (`auction`: the listings, bids, mail and notes) |
| `places.json` | the spawn, the warps, each player's homes, and the seconds each player has played (written once a minute) |
| `nicks.json` | each player's nickname and when they last changed it |
| `market_prices.json` | each item's price factor and history (minutes for 24 h, hours for 30 days: `[time, mid, traded, sold]`), the day's summary |
| `web/market.json` | for the website (`/hub/market`, through Kira), written by a thread each minute prices move: `schema` 1, `generated`, `currency`, `tax_percent` (always 0, for older readers), `daily_summary` (`day`, `lines`), `items` (`id`, `name`, `category`, `price` (the one price; `buy` and `sell` repeat it on the sides the market trades, for older readers), `mid`, `base`, `change_1h`, `change_24h`, `volume_24h`, `day`: 5-minute points, `month`: hours, each `{step, t, price, volume}`). When `web.token` is set, the same thread POSTs each page of `web/` that changed (gzipped, `Authorization: Bearer <token>`) to `<web.url>/<name>`: Kira keeps the last one and serves it to the site; the server needs no inbound access and Kira no key to it |
| `presence.json` | the players who have joined (no welcome again), and the day each last got the daily reward |
| `board.json` | the players who hid the sidebar (`/sidebar off`) |
| `switches.json` | the parts operators turned off (`/smp off`): by whom, when and why |
| `casino.json` | the day's ledger: each player's bets, wins and rounds today (the daily loss cap), the day's biggest wins, each game's totals, the pot's last sweep |
| `pings.json` | the players who turned chat pings off (`/pingsound off`) |
| `teams.json` | each team (owner, admins, members, pvp, whether it hides its prefix, homes with who set them), the claim owners who trust their team, and the staff who spy on team chat |
| `claims.json` | each claimed chunk (`<dimension> <chunk x> <chunk z>`) with its owner, whom each owner trusts, and `settings`: for each owner (UUID) the toggles of `/claim settings` that differ from their default (`{"<uuid>": {"doors": true}}`); a file without `settings` reads as every default, which is how claims behaved before |
| `audit.log` | one JSON line per change, written before the change: `time` (ms), `kind` (`open`, `pay`, `grant`, `ah_listing_fee`...), `amount`, `from`/`to` with their balance before, `by` for an operator, `to_pool`/`from_pool` with `pool_before` and `reason` for a pool's movement, `flow` (`minted` or `burned`) for money the server made or destroyed (a market sale or purchase, the daily reward, `/eco give` and `take`); a trade's line (`trade`: both players, their items and money) comes before its swap, `trade_failed` after one that didn't go through |

`economy.json` is written whole, as compact JSON on one line (`jq . economy.json` indents it), to a temporary file,
flushed and renamed over the old one, at most once a server tick and when the world closes: a crash leaves the old file
or the new one. If it can't be read, the economy stays off (the
commands say so) rather than start from nothing.

## Permissions

Each staff action is a permission node (a Boolean) the SMP declares when the server starts. Without a permission
handler the default decides: **operators of level 3**, as before, and the command keeps level 3 too. With
the `permissions` mod or another handler, a role grants a node (Admin holds `smp.*`).

| Node | Gates |
|---|---|
| `smp.eco` | `/eco`, `/money` give and take |
| `smp.ledger` | `/ledger` |
| `smp.switch` | `/smp`, `/smp on\|off\|status` |
| `smp.nick.others` | `/nick <player> <nick>` |
| `smp.nick.bypass` | the `ops_only` rule, the first nickname's playtime and the nickname cooldown |
| `smp.admin.claims`, `smp.admin.homes` | `/smpadmin claims`, `/smpadmin homes` and `/smpadmin teamhomes` (homes) |
| `smp.admin.auction` | `/ah cancel` on another player's listing |
| `smp.setspawn` | `/setspawn` |
| `smp.warp.manage` | `/setwarp`, `/delwarp` |
| `smp.claims.override` | acting inside others' claims, and `/unclaim` on them; only while in creative |
| `smp.spam.bypass` | no limit on how fast the SMP's commands run |
| `smp.teams.spy` | `/teamspy` |
| `smp.admin.teams` | `/smpadmin team` |

## What moved to staff-tools

`/vanish`, `/invsee`, `/endersee`, `/report`, `/reports` and `/smpadmin lastpos` (now `/staff lastpos`) are
`staff_tools`' since SMP 0.38.0, so both mods can run on one server (they registered the same command names). SMP
still hides vanished players from its own commands and counts: it asks the game who is hidden (`player_hide`), so
it follows whichever mod hides them. The `invsee` part of `/smp off` is gone with the command.

SMP's `vanish.json`, `reports.log`, `staff.log` and `last_positions.json` stay in `world/horizon-smp/`: SMP no longer
reads or writes them, and staff-tools copies them at its first start. The `staff.log` lines (the `/invsee` and
`/endersee` audit trail) are kept in staff-tools' log as `smp-staff` entries.

## Made on the mod API

SMP is a server-side trait mod. It uses the Horizon SDK for commands, inventories, menus, the sidebar, chunk
tickets and protection hooks. The rules use the same world-side `horizon-smp/` directory and auction stack format.

| File | What it is |
|---|---|
| `horizon-mod.toml` | The manifest: id, version, `[native]` pins |
| `src/lib.rs` | Server hook subscriptions, including the global dispenser hook |
| `src/rules/smp_*.rs` | The rules, plain Rust with their own tests (no game types: a trade's stacks are a type parameter), the economy, market, shop, trades, games, lottery, places, claims, board, presence, auction, market prices, menus and charts, switches, the permission nodes, and the casino (`smp_casino*.rs`) |
| `src/host.rs` | What the old bundle's `game.native_*` helpers did, over the API's `ServerHost`: players, items and inventories, menus, tab list, chunk tickets |
| `src/glue.rs` | The state for the open world and the edges between the game and the rules; `claims_glue.rs`, `ping_glue.rs` and `casino_glue.rs` do the same for claims, chat pings and the casino's effects for a stock client (menu items, sounds, titles, fireworks, boss bars) |
| `src/command_line.rs` | Command-tree usages and the rules for who can run each command |
| `src/perm_glue.rs`, `src/rules/smp_perm.rs` | The `smp.*` nodes: declared with the game, asked by UUID, and the rules' view of them |
| `src/nbt_codec.rs` | Network NBT, for the auction house's stacks in `economy.json` (the same bytes as before) |
| `proof.py` | A dedicated server built with the mod and two real clients, on fresh temporary data |
| `proof_casino.py` | The casino's proof (`SMP_PROOF=casino`): both clients play every game through the menus |

## Build and prove

```sh
cd native/smp
cargo horizon-mod check
cargo test --locked
horizon-launcher native-build . --server-output /path/to/export --version TAG --trust-native-code
```

Replace `TAG` with the installed build that matches the mod. This creates a [standalone server export](https://github.com/horizon-rust/horizon/blob/main/docs/modding/src/how-to/native-mods/12-standalone-server-export.md)
with SMP. Choose a new output directory outside the mod source tree. Keep the engine in its export directory beside the native libraries and provenance. Use the same game
build for the client and server, with `horizon-client` beside `horizon-ctl` and prepared resources for that build.
From the repository root, run:

```sh
python3 native/smp/proof.py --ctl /path/to/horizon-ctl --engine /path/to/export/horizon-engine --resources /path/to/resources --out /path/to/proof-output
SMP_PROOF=casino python3 native/smp/proof.py --ctl /path/to/horizon-ctl --engine /path/to/export/horizon-engine --resources /path/to/resources --out /path/to/casino-output
```

The main proof covers SMP alone. To include the staff integration checks for reports, last positions, inventory
inspection and vanish (including SMP's hiding behavior), run the main proof again with `SMP_PROOF_STAFF=1` and
an engine containing both SMP and staff-tools. The casino proof needs SMP only. `SMP_PROOF=rtp`,
`SMP_PROOF=claims` and `SMP_PROOF=teams` select the other focused proofs. The clients run offscreen in fresh temporary worlds and
logs and screenshots go in the requested output directory. These commands do not build either binary.

## The official server's engine

The server runs `horizon-server` as usual, with `[engine] path` pointing at a game built with this mod:

```sh
horizon-launcher native-build native/smp --server-output ./smp-engine --trust-native-code
```

exports a standalone dedicated-server engine into `./smp-engine` (set `[engine] path` to the absolute path of its `horizon-engine` executable), built against the
prebuilt game of the commit `horizon-mod.toml` pins. It reads and changes no instance; `--instance` is the other
route, for a client instance's build, and the two flags can't be combined. When to deploy it on the official
server is the owners' decision.

## Changes

### 0.37.0

- `/sell` opens a chest menu to put items in; what the market buys is sold when it closes and the rest comes back
  (see the `/sell` row above).

### 0.38.0

- `/vanish`, `/invsee`, `/endersee`, `/report`, `/reports` and `/smpadmin lastpos` moved to staff-tools; staff checks
  are `smp.*` permission nodes (see Permissions); nickname messages name the node they need.

### 0.38.17

- `/market` lists can be filtered (all, buyable, sellable) and sorted (default, A-Z, Z-A, lowest and highest price),
  and searched by typing in chat after clicking the search button.


### 0.38.20

- Teams: `/team` (create, rename, invite, accept, deny, leave, kick, transfer, disband, info, list, pvp, chat, home,
  homes, sethome, delhome), `/tc`, `/teamspy`, `/smpadmin team`, and `/claim trust-team true|false` (see Teams above).
  New permission nodes `smp.teams.spy` and `smp.admin.teams`, new switch part `teams`, new file `teams.json`, new
  `config.json` section `teams`. `/team` replaces vanilla's scoreboard `/team` on the server (the SMP claims the
  command root) while teams are on, and vanilla's `/teammsg` and `/tm` are removed with it (`/tc` is the team message). No mod API change.

### 0.38.21

- Claims: hook `living_destroy_block`, `entity_mob_griefing`, and mob `entity_place` so withers (body-break and wither
  roses), ghasts, blazes, creepers, endermen, ravagers, zombies (doors), silverfish, breezes, and the ender dragon
  cannot break, ignite, or place blocks inside claimed chunks while villager/allay/piglin/sheep/snow-golem farms keep
  vanilla behavior. No mod API change.

### 0.38.23

- Claims: `/claims` and `/smpadmin claims <player>` now list one line per area (`x 0 to 31, z 0 to 15 (2 chunks)`)
  under a heading per dimension (`Overworld:`, `The Nether:`), so each fits on a chat line instead of wrapping. No
  mod API change.

### 0.39.0

- Claims: `/claim settings`, a chest menu of 20 per-owner toggles (13 for what visitors may do, 6 for what the world may
  bring in, and PvP) stored in `claims.json` under `settings`. Defaults are today's behaviour, so existing files and
  worlds change nothing until an owner flips a toggle. Block, item and entity categories are matched by id; anything
  uncategorized stays protected. Pressure plate and tripwire stepping is not enforceable (no mod API hook for vanilla
  blocks) and area effects such as splash potions and explosions can still hurt players. Only water and lava buckets
  in a dispenser count as fluids. Going back to 0.38 or older keeps claims and trust but drops `settings` on that
  release's next claim save, so every owner is back on the defaults. No mod API change.

### 0.39.1

- SMP commands now offer clickable help and typed suggestions. Cancelling a sell order returns items to inventory
  first. Use `/order claim` for overflow, even while orders are closed.
- The sell box flags stale quotes and keeps the original payout protection until you change its contents.
  Order routing accounts for seller tax on the fill, and failed settlements roll back partial audit writes.

### 0.39.2

- New `/guide`: a chest menu that explains every part of the SMP, topic by topic, with each command and what it does. No mod API change.

### 0.39.3

- Set `market.recipe_sell` to `true` to link NPC payouts for crafted items to their ingredients.
  Reversible storage conversions retain full value. Other recipes use `market.recipe_salvage_percent`
  (default 85, range 1–100). The feature defaults to off.
  A container the recipe hands back (milk bucket, honey bottle) comes off the value, and a crafted
  item never pays more than its own sell price at the base price.

### 0.39.4

- `market.recipe_sell` from 0.39.3 is switched off: recipe-linked selling could create coins (rounding,
  and recipes that share ingredients). A config that sets it gets an error at start and the market runs
  as without it.

### 0.40.0

- The `market.orders.min_order_coins` setting is gone: orders from 1 coin are taken. A config that
  still has it gets one warning at start.

### 0.44.0

- Teams: `/team promote` and `/team demote` make members admins, who invite, kick plain members, switch PvP and
  manage every team home.
- Teams: members' names show `[Team]` before them in chat and the Tab list. `/team prefix off` hides it for a team,
  `teams.prefixes: false` for the server. **On by default, existing teams included.**
- Going back to an older version keeps the teams but drops their admins and prefix switches at its next save. No mod
  API change.

### 0.45.0

- Teams can show on hover only. Existing `prefixes` settings still work. Staff titles are hidden in both modes.
- Upgrading from 0.43 turns on visible prefixes for existing teams unless configured otherwise. Set `hover_only`
  before starting to avoid visible tags. Version 0.44 ignores `hover_only` and shows prefixes if enabled.
  Version 0.43 has neither display mode and drops team admins and per-team prefix switches on its next team save.
