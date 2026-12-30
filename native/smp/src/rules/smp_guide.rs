// `/guide`: the chest menu that explains the SMP. A home page of topics, each opening a page with one item per
// command (its name, then what it does under it). This file holds the text and the layout; the click handling is in
// glue.rs. No game types. Also a module of this crate, for its tests.

/// Rows of the menu, 6: the biggest a chest has.
pub const ROWS: u8 = 6;
pub const SIZE: usize = ROWS as usize * 9;
/// Where the topic's own item (or the guide's book on the home page) sits.
pub const HEAD: usize = 4;
/// The way back on a topic's page.
pub const BACK: usize = 49;
/// Where the items go, in order: three rows of seven, with a row of panes between them and the head item.
pub const CELLS: [usize; 21] = [
    19, 20, 21, 22, 23, 24, 25, 28, 29, 30, 31, 32, 33, 34, 37, 38, 39, 40, 41, 42, 43,
];

/// One command (or a few that go together) of a topic.
pub struct Entry {
    pub icon: &'static str,
    pub usage: &'static str,
    pub lore: &'static [&'static str],
}

/// A topic of the guide.
pub struct Topic {
    pub icon: &'static str,
    pub name: &'static str,
    pub color: &'static str,
    /// Under its name on the home page, and on its own page.
    pub blurb: &'static [&'static str],
    pub entries: &'static [Entry],
}

const fn e(icon: &'static str, usage: &'static str, lore: &'static [&'static str]) -> Entry {
    Entry { icon, usage, lore }
}

pub const TOPICS: [Topic; 11] = [
    Topic {
        icon: "minecraft:gold_ingot",
        name: "Economy",
        color: "gold",
        blurb: &["Coins are the server's money."],
        entries: &[
            e(
                "minecraft:gold_nugget",
                "/balance [player]",
                &["Shows your balance, or another player's."],
            ),
            e(
                "minecraft:emerald",
                "/pay <player> <amount>",
                &["Gives coins to a player."],
            ),
            e("minecraft:gold_block", "/baltop", &["The richest players."]),
            e("minecraft:spyglass", "/worth [item]", &["An item's price."]),
        ],
    },
    Topic {
        icon: "minecraft:emerald",
        name: "Market",
        color: "green",
        blurb: &["Buy and sell items."],
        entries: &[
            e(
                "minecraft:chest",
                "/market [item]",
                &["Buy and sell items."],
            ),
            e(
                "minecraft:hopper",
                "/sell",
                &["Sell items directly to the market."],
            ),
            e(
                "minecraft:gold_nugget",
                "/buy <item> [count]",
                &["Buys items from the market."],
            ),
        ],
    },
    Topic {
        icon: "minecraft:barrel",
        name: "Auction house",
        color: "yellow",
        blurb: &[],
        entries: &[
            e(
                "minecraft:barrel",
                "/ah",
                &[
                    "The auction house allows you to list your items for sale, or buy items directly from others.",
                ],
            ),
            e(
                "minecraft:name_tag",
                "/ah sell <price>",
                &["Lists the item in your hand. It runs for 48 hours."],
            ),
            e(
                "minecraft:clock",
                "/ah auction <start>",
                &["Auctions the item in your hand to the highest bid."],
            ),
            e(
                "minecraft:ender_chest",
                "/ah mail",
                &["Items you won or that didn't sell."],
            ),
        ],
    },
    Topic {
        icon: "minecraft:golden_shovel",
        name: "Land claims",
        color: "aqua",
        blurb: &["Claim your base to prevent others from building, breaking, or stealing."],
        entries: &[
            e(
                "minecraft:grass_block",
                "/claim",
                &["Claims the chunk you stand in."],
            ),
            e(
                "minecraft:barrier",
                "/unclaim",
                &["Gives up the chunk you stand in."],
            ),
            e("minecraft:filled_map", "/claims", &["Lists your claims."]),
            e(
                "minecraft:glass",
                "/claim show",
                &["Shows the borders of nearby claims."],
            ),
            e(
                "minecraft:comparator",
                "/claim settings",
                &["Choose what visitors can do on your land."],
            ),
            e(
                "minecraft:player_head",
                "/trust <player>",
                &["Lets a player build on your land. /untrust removes them."],
            ),
        ],
    },
    Topic {
        icon: "minecraft:red_bed",
        name: "Homes",
        color: "red",
        blurb: &["Places you can teleport back to."],
        entries: &[
            e(
                "minecraft:red_bed",
                "/sethome [name]",
                &["Sets a home where you stand."],
            ),
            e(
                "minecraft:ender_pearl",
                "/home [name]",
                &["Teleports you to a home."],
            ),
            e("minecraft:book", "/homes", &["Lists your homes."]),
            e("minecraft:barrier", "/delhome [name]", &["Deletes a home."]),
        ],
    },
    Topic {
        icon: "minecraft:ender_pearl",
        name: "Teleporting",
        color: "light_purple",
        blurb: &["Visit friends or explore somewhere new."],
        entries: &[
            e(
                "minecraft:ender_pearl",
                "/tpa <player>",
                &["Asks to teleport to a player."],
            ),
            e(
                "minecraft:ender_eye",
                "/tpahere <player>",
                &["Asks a player to teleport to you."],
            ),
            e(
                "minecraft:lime_dye",
                "/tpaccept",
                &["Accepts a teleport request."],
            ),
            e(
                "minecraft:red_dye",
                "/tpdeny",
                &["Denies a teleport request."],
            ),
            e(
                "minecraft:compass",
                "/rtp",
                &["Teleports you to a random place."],
            ),
            e(
                "minecraft:recovery_compass",
                "/back",
                &["Takes you back to where you died or last teleported from."],
            ),
        ],
    },
    Topic {
        icon: "minecraft:white_banner",
        name: "Teams",
        color: "white",
        blurb: &["Play together with your friends."],
        entries: &[
            e(
                "minecraft:white_banner",
                "/team create <name>",
                &["Creates a team."],
            ),
            e(
                "minecraft:writable_book",
                "/team invite <player>",
                &["Invites a player to your team."],
            ),
            e(
                "minecraft:golden_helmet",
                "/team promote <player>",
                &["Lets a member invite, kick, set PvP and manage team homes."],
            ),
            e(
                "minecraft:name_tag",
                "/team prefix on|off",
                &["Shows or hides your team by its members' names."],
            ),
            e("minecraft:oak_door", "/team leave", &["Leaves your team."]),
            e(
                "minecraft:red_bed",
                "/team home",
                &["Teleports you to your team's home."],
            ),
            e(
                "minecraft:oak_sign",
                "/tc [message]",
                &["Chats with just your team."],
            ),
        ],
    },
    Topic {
        icon: "minecraft:villager_spawn_egg",
        name: "Trading",
        color: "dark_green",
        blurb: &["Swap items and coins with another player."],
        entries: &[
            e(
                "minecraft:villager_spawn_egg",
                "/trade <player>",
                &["Asks a player to trade."],
            ),
            e(
                "minecraft:lime_dye",
                "/trade accept",
                &["Accepts a trade request."],
            ),
            e("minecraft:barrier", "/trade cancel", &["Ends your trade."]),
        ],
    },
    Topic {
        icon: "minecraft:oak_sign",
        name: "Chat & extras",
        color: "blue",
        blurb: &[],
        entries: &[
            e(
                "minecraft:oak_sign",
                "/pc <message>",
                &["Chats with players near you."],
            ),
            e(
                "minecraft:bell",
                "/pingsound",
                &["Turns the sound on or off when someone mentions you."],
            ),
            e(
                "minecraft:clock",
                "/playtime",
                &["Shows how long you have played."],
            ),
            e(
                "minecraft:item_frame",
                "/sidebar",
                &["Shows or hides the scoreboard."],
            ),
        ],
    },
    Topic {
        icon: "minecraft:writable_book",
        name: "Rules & reports",
        color: "red",
        blurb: &[],
        entries: &[e(
            "minecraft:target",
            "/report <player> <reason>",
            &["Tells the staff about a player."],
        )],
    },
    Topic {
        icon: "minecraft:knowledge_book",
        name: "Getting started",
        color: "green",
        blurb: &[],
        entries: &[
            e(
                "minecraft:golden_shovel",
                "1. Claim your base",
                &["Stand in it and use /claim."],
            ),
            e(
                "minecraft:red_bed",
                "2. Set a home",
                &["Use /sethome, then /home to return."],
            ),
            e(
                "minecraft:gold_ingot",
                "3. Earn coins",
                &["Use /sell to sell items."],
            ),
            e(
                "minecraft:player_head",
                "4. Play with friends",
                &["Use /tpa, /trust and /team."],
            ),
        ],
    },
];

/// The topic whose page lists the server's rules, one item each, before its own entries.
pub const RULES_TOPIC: &str = "Rules & reports";

/// `text` broken into lines of at most `width` characters at spaces (a longer word stays whole).
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    lines
}

/// The topic whose item sits in home-page `slot`.
pub fn topic_at(slot: usize) -> Option<usize> {
    CELLS
        .iter()
        .position(|&s| s == slot)
        .filter(|&i| i < TOPICS.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_topic_fits_a_page() {
        assert!(TOPICS.len() <= CELLS.len());
        for t in &TOPICS {
            assert!(
                !t.entries.is_empty() && t.entries.len() <= CELLS.len(),
                "{}",
                t.name
            );
        }
    }

    #[test]
    fn cells_are_inside_the_border() {
        for &c in &CELLS {
            assert!(c < SIZE && (1..8).contains(&(c % 9)) && c >= 9 && c < SIZE - 9);
        }
    }

    #[test]
    fn wrap_breaks_at_spaces() {
        assert_eq!(
            wrap("The auction house allows you to list your items", 25),
            ["The auction house allows", "you to list your items"]
        );
        assert_eq!(
            wrap("Extraordinarily short", 5),
            ["Extraordinarily", "short"]
        );
        assert!(wrap("", 25).is_empty());
    }

    #[test]
    fn a_click_on_a_cell_picks_its_topic() {
        assert_eq!(topic_at(19), Some(0));
        assert_eq!(topic_at(CELLS[TOPICS.len() - 1]), Some(TOPICS.len() - 1));
        assert_eq!(topic_at(CELLS[TOPICS.len()]), None);
        assert_eq!(topic_at(0), None);
    }
}
