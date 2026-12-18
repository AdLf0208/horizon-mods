// Staff lookups of any player, on the server or not: `/smpadmin claims
// <player>` (their chunks, joined into areas, and who they trust) and
// `/smpadmin homes <player>`, and `/smpadmin teamhomes <team>`. Each place is a line to click to go there.
// No game types. Added to the game as `game::smp_admin`; also a module of
// this crate, for its tests.

use super::smp_claims::Claims;
use super::smp_economy::Player;
use super::smp_perm::May;
use super::smp_places::{Place, Places};
use super::smp_teams::Teams;
use std::collections::{BTreeMap, BTreeSet};

pub const COMMANDS: [&str; 1] = ["smpadmin"];

/// The usages, for the command tree, each behind its node.
pub const USAGES: [(&str, May); 4] = [
    ("smpadmin", May::AdminClaims),
    ("smpadmin claims <player:player_name>", May::AdminClaims),
    ("smpadmin homes <player:player_name>", May::AdminHomes),
    ("smpadmin teamhomes <team:word>", May::AdminHomes),
];

/// Where a click takes the operator.
#[derive(Clone, Debug, PartialEq)]
pub enum Go {
    /// Exactly there (a home).
    Exact(Place),
    /// A column whose ground isn't known (a claim): the command is put in
    /// the chat box with the operator's own height (`~`), as vanilla's
    /// `/locate` link does, to change before running it.
    Column { dimension: String, x: i32, z: i32 },
}

impl Go {
    /// The command the click runs (`Exact`) or suggests (`Column`).
    pub fn command(&self) -> String {
        match self {
            Go::Exact(p) => format!(
                "/execute in {} run tp @s {:.3} {:.3} {:.3}",
                p.dimension, p.x, p.y, p.z
            ),
            Go::Column { dimension, x, z } => {
                format!("/execute in {dimension} run tp @s {x} ~ {z}")
            }
        }
    }
}

/// A line of an answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    pub error: bool,
    /// Where clicking the line goes.
    pub go: Option<Go>,
}

impl Line {
    fn say(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: false,
            go: None,
        }
    }
    fn error(text: impl Into<String>) -> Self {
        Self {
            error: true,
            ..Self::say(text)
        }
    }
    fn go(text: impl Into<String>, go: Go) -> Self {
        Self {
            go: Some(go),
            ..Self::say(text)
        }
    }
}

/// What the lookups read: each part, or why it is off.
pub struct Lookup<'a> {
    pub claims: Result<&'a Claims, String>,
    pub places: Result<&'a Places, String>,
    pub teams: Result<&'a Teams, String>,
    /// A player by name (any case): on now, then everyone the server knows
    /// (accounts, `usercache.json`).
    pub find: &'a dyn Fn(&str) -> Option<(u128, String)>,
    /// A UUID's name, for the trusted players.
    pub name_of: &'a dyn Fn(u128) -> String,
}

/// `overworld 10 64 -5`.
fn where_text(dimension: &str, x: f64, y: f64, z: f64) -> String {
    format!(
        "{} {} {} {}",
        dimension.trim_start_matches("minecraft:"),
        x.floor() as i64,
        y.floor() as i64,
        z.floor() as i64
    )
}

/// `1 chunk`, `4 chunks`.
fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Chunks touching side by side, as areas: each a sorted list of chunks.
fn areas(chunks: &[(i32, i32)]) -> Vec<Vec<(i32, i32)>> {
    let mut left: BTreeSet<(i32, i32)> = chunks.iter().copied().collect();
    let mut out = Vec::new();
    while let Some(&start) = left.iter().next() {
        left.remove(&start);
        let (mut area, mut todo) = (vec![start], vec![start]);
        while let Some((x, z)) = todo.pop() {
            for n in [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)] {
                if left.remove(&n) {
                    area.push(n);
                    todo.push(n);
                }
            }
        }
        area.sort_unstable();
        out.push(area);
    }
    out
}

/// `/smpadmin ...`; None for another command.
pub fn command(me: &Player, look: &Lookup, line: &str) -> Option<Vec<Line>> {
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.first() != Some(&"smpadmin") {
        return None;
    }
    let refused = || vec![Line::error("Only operators may use /smpadmin.")];
    if !me.may.has(May::AdminClaims) && !me.may.has(May::AdminHomes) {
        return Some(refused());
    }
    let usage = || {
        vec![Line::error(
            "Usage: /smpadmin claims <player>, /smpadmin homes <player>, /smpadmin teamhomes <team>",
        )]
    };
    let [what, name] = words[1..] else {
        return Some(usage());
    };
    let node = match what {
        "claims" => May::AdminClaims,
        "homes" | "teamhomes" => May::AdminHomes,
        _ => return Some(usage()),
    };
    if !me.may.has(node) {
        return Some(refused());
    }
    if what == "teamhomes" {
        return Some(team_homes(look, name));
    }
    let Some((uuid, name)) = (look.find)(name) else {
        return Some(vec![Line::error(format!(
            "No player named {name} has played here."
        ))]);
    };
    Some(if node == May::AdminClaims {
        claims(look, uuid, &name)
    } else {
        homes(look, uuid, &name)
    })
}

fn claims(look: &Lookup, uuid: u128, name: &str) -> Vec<Line> {
    let c = match &look.claims {
        Ok(c) => c,
        Err(e) => return vec![Line::error(format!("Claims are off: {e}"))],
    };
    let chunks = c.chunks_of(uuid);
    let played = look.places.as_ref().map_or(0, |p| p.played_seconds(uuid));
    let mut by_dimension: BTreeMap<&str, Vec<(i32, i32)>> = BTreeMap::new();
    for (d, x, z) in &chunks {
        by_dimension.entry(d).or_default().push((*x, *z));
    }
    let all: Vec<(&str, Vec<(i32, i32)>)> = by_dimension
        .iter()
        .flat_map(|(d, cs)| areas(cs).into_iter().map(move |a| (*d, a)))
        .collect();
    let mut out = vec![Line::say(format!(
        "{name}'s claims: {} in {} (may hold {}).",
        count(chunks.len(), "chunk"),
        count(all.len(), "area"),
        c.limit(played)
    ))];
    for (dimension, area) in &all {
        let min_x = area.iter().map(|c| c.0).min().unwrap_or(0) * 16;
        let max_x = area.iter().map(|c| c.0).max().unwrap_or(0) * 16 + 15;
        let min_z = area.iter().map(|c| c.1).min().unwrap_or(0) * 16;
        let max_z = area.iter().map(|c| c.1).max().unwrap_or(0) * 16 + 15;
        out.push(Line::go(
            format!(
                "{}: x {min_x} to {max_x}, z {min_z} to {max_z} ({}, {}x{} blocks)",
                dimension.trim_start_matches("minecraft:"),
                count(area.len(), "chunk"),
                max_x - min_x + 1,
                max_z - min_z + 1
            ),
            Go::Column {
                dimension: (*dimension).to_owned(),
                x: (min_x + max_x + 1).div_euclid(2),
                z: (min_z + max_z + 1).div_euclid(2),
            },
        ));
    }
    let trusted: Vec<String> = c
        .trusted_by(uuid)
        .into_iter()
        .map(|u| (look.name_of)(u))
        .collect();
    out.push(Line::say(format!(
        "Trusted: {}",
        if trusted.is_empty() {
            "nobody".into()
        } else {
            trusted.join(", ")
        }
    )));
    out
}

fn homes(look: &Lookup, uuid: u128, name: &str) -> Vec<Line> {
    let p = match &look.places {
        Ok(p) => p,
        Err(e) => return vec![Line::error(format!("Homes are off: {e}"))],
    };
    let homes = p.homes_of(uuid);
    let mut out = vec![Line::say(format!(
        "{name}'s homes ({} of {}){}",
        homes.len(),
        p.home_limit(uuid),
        if homes.is_empty() { ": none." } else { ":" }
    ))];
    for (home, at) in homes {
        out.push(Line::go(
            format!("{home}: {}", where_text(&at.dimension, at.x, at.y, at.z)),
            Go::Exact(at),
        ));
    }
    out
}

fn team_homes(look: &Lookup, name: &str) -> Vec<Line> {
    let teams = match &look.teams {
        Ok(t) => t,
        Err(e) => return vec![Line::error(format!("Teams are off: {e}"))],
    };
    let Some((team, cap, homes)) = teams.homes_of(name) else {
        return vec![Line::error(format!("No team called {name}."))];
    };
    let mut out = vec![Line::say(format!(
        "{team}'s homes ({} of {cap}){}",
        homes.len(),
        if homes.is_empty() { ": none." } else { ":" }
    ))];
    for (home, at) in homes {
        out.push(Line::go(
            format!("{home}: {}", where_text(&at.dimension, at.x, at.y, at.z)),
            Go::Exact(at),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::smp_perm::Grants;
    use super::super::{smp_claims, smp_places, smp_teams};
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    const OP: u128 = 1;
    const STEVE: u128 = 2;
    const ALEX: u128 = 3;
    const NOW: i64 = 1_793_880_000_000;

    fn dir() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("smp-admin-{}-{n}", std::process::id()))
    }
    fn player(uuid: u128, level: u8) -> Player {
        let name = match uuid {
            OP => "Op",
            STEVE => "Steve",
            _ => "Alex",
        };
        Player {
            uuid,
            name: name.into(),
            may: Grants::at_level(level),
        }
    }
    fn at(dimension: &str, x: f64, y: f64, z: f64) -> Place {
        Place {
            dimension: dimension.into(),
            x,
            y,
            z,
        }
    }
    /// The server knows Steve and Alex (accounts, usercache); nobody is on.
    fn find(n: &str) -> Option<(u128, String)> {
        match n.to_ascii_lowercase().as_str() {
            "steve" => Some((STEVE, "Steve".into())),
            "alex" => Some((ALEX, "Alex".into())),
            _ => None,
        }
    }
    fn name_of(u: u128) -> String {
        match u {
            STEVE => "Steve",
            ALEX => "Alex",
            _ => "?",
        }
        .into()
    }

    /// Three homes from the start.
    fn homes3() -> smp_places::Config {
        smp_places::Config {
            homes: vec![[0, 3]],
            ..smp_places::Config::default()
        }
    }

    /// Steve's world: two touching chunks and one apart in the Overworld,
    /// one in the Nether, Alex trusted, two homes, and the team Reds he founded with one home.
    fn steve_world(d: &Path) -> (Claims, Places, Teams) {
        let mut c = Claims::open(d, smp_claims::Config::default()).unwrap();
        let mut p = Places::open(d, homes3()).unwrap();
        let steve = player(STEVE, 0);
        let fnd = |n: &str| find(n);
        let nm = |u: u128| name_of(u);
        for (dim, x, z) in [
            ("minecraft:overworld", 5.0, 5.0),
            ("minecraft:overworld", 20.0, 5.0),
            ("minecraft:overworld", 100.0, -40.0),
            ("minecraft:the_nether", -3.0, -3.0),
        ] {
            let out = c
                .command(&steve, &at(dim, x, 64.0, z), 0, &fnd, &nm, 0, "claim")
                .unwrap();
            assert!(!out.is_empty());
        }
        c.command(
            &steve,
            &at("minecraft:overworld", 5.0, 64.0, 5.0),
            0,
            &fnd,
            &nm,
            0,
            "trust alex",
        )
        .unwrap();
        p.played(&[STEVE], NOW);
        for (name, x) in [("base", 10.5), ("farm", -200.25)] {
            let me = smp_places::Body {
                uuid: STEVE,
                name: "Steve".into(),
                at: at("minecraft:overworld", x, 70.0, 3.0),
                health: 20.0,
            };
            p.command(&steve, &[me], NOW, &format!("sethome {name}"))
                .unwrap();
        }
        let mut teams = Teams::open(d, smp_teams::Config::default()).unwrap();
        let me = smp_places::Body {
            uuid: STEVE,
            name: "Steve".into(),
            at: at("minecraft:the_nether", 8.0, 70.0, -9.0),
            health: 20.0,
        };
        let bodies = [me];
        let refused = |_: &str| None;
        let ctx = smp_teams::Ctx {
            bodies: &bodies,
            find: &find,
            name_of: &name_of,
            refused: &refused,
            now: NOW,
        };
        for line in ["team create Reds", "team sethome gate"] {
            teams.command(&steve, &ctx, line).unwrap();
        }
        (c, p, teams)
    }

    fn run(look: &Lookup, level: u8, line: &str) -> Vec<Line> {
        command(&player(OP, level), look, line).unwrap()
    }

    #[test]
    fn an_operator_sees_an_offline_players_claims_and_homes() {
        let d = dir();
        let (c, p, teams) = steve_world(&d);
        let look = Lookup {
            claims: Ok(&c),
            places: Ok(&p),
            teams: Ok(&teams),
            find: &find,
            name_of: &name_of,
        };
        let claims = run(&look, 3, "smpadmin claims steve");
        let texts: Vec<&str> = claims.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Steve's claims: 4 chunks in 3 areas (may hold 10).",
                "overworld: x 0 to 31, z 0 to 15 (2 chunks, 32x16 blocks)",
                "overworld: x 96 to 111, z -48 to -33 (1 chunk, 16x16 blocks)",
                "the_nether: x -16 to -1, z -16 to -1 (1 chunk, 16x16 blocks)",
                "Trusted: Alex",
            ]
        );
        assert_eq!(
            claims[1].go.as_ref().unwrap().command(),
            "/execute in minecraft:overworld run tp @s 16 ~ 8"
        );
        assert_eq!(
            claims[3].go.as_ref().unwrap().command(),
            "/execute in minecraft:the_nether run tp @s -8 ~ -8"
        );

        let homes = run(&look, 3, "smpadmin homes Steve");
        let texts: Vec<&str> = homes.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Steve's homes (2 of 3):",
                "base: overworld 10 70 3",
                "farm: overworld -201 70 3",
            ]
        );
        assert_eq!(
            homes[2].go.as_ref().unwrap().command(),
            "/execute in minecraft:overworld run tp @s -200.250 70.000 3.000"
        );

        // Alex has played but has nothing.
        let alex = run(&look, 3, "smpadmin claims alex");
        assert_eq!(
            alex[0].text,
            "Alex's claims: 0 chunks in 0 areas (may hold 10)."
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn an_operator_sees_a_teams_homes_to_click() {
        let d = dir();
        let (c, p, teams) = steve_world(&d);
        let look = Lookup {
            claims: Ok(&c),
            places: Ok(&p),
            teams: Ok(&teams),
            find: &find,
            name_of: &name_of,
        };
        let out = run(&look, 3, "smpadmin teamhomes reds");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].text, "Reds's homes (1 of 2):");
        assert_eq!(out[1].text, "gate: the_nether 8 70 -9");
        assert_eq!(
            out[1].go.as_ref().unwrap().command(),
            "/execute in minecraft:the_nether run tp @s 8.000 70.000 -9.000"
        );
        assert_eq!(
            run(&look, 3, "smpadmin teamhomes Blues"),
            [Line::error("No team called Blues.")]
        );
        // The node of homes opens it; a level alone below the operators' doesn't.
        let homes_only = Player {
            may: Grants::NONE.with(May::AdminHomes),
            ..player(OP, 0)
        };
        assert_eq!(
            command(&homes_only, &look, "smpadmin teamhomes Reds")
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            run(&look, 2, "smpadmin teamhomes Reds"),
            [Line::error("Only operators may use /smpadmin.")]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn only_operators_look_players_up() {
        let d = dir();
        let (c, p, teams) = steve_world(&d);
        let look = Lookup {
            claims: Ok(&c),
            places: Ok(&p),
            teams: Ok(&teams),
            find: &find,
            name_of: &name_of,
        };
        for level in [0, 2] {
            for line in ["smpadmin claims steve", "smpadmin homes steve"] {
                assert_eq!(
                    run(&look, level, line),
                    [Line::error("Only operators may use /smpadmin.")],
                    "level {level}: {line}"
                );
            }
        }
        assert!(command(&player(OP, 3), &look, "claims").is_none());
        // A role may give one lookup without the other.
        let homes_only = Player {
            may: Grants::NONE.with(May::AdminHomes),
            ..player(OP, 0)
        };
        let ask = |line| command(&homes_only, &look, line).unwrap();
        assert_eq!(ask("smpadmin homes steve").len(), 3);
        assert_eq!(
            ask("smpadmin claims steve"),
            [Line::error("Only operators may use /smpadmin.")]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn an_unknown_player_or_a_wrong_usage_is_refused() {
        let d = dir();
        let (c, p, teams) = steve_world(&d);
        let look = Lookup {
            claims: Ok(&c),
            places: Ok(&p),
            teams: Ok(&teams),
            find: &find,
            name_of: &name_of,
        };
        for what in ["claims", "homes"] {
            assert_eq!(
                run(&look, 3, &format!("smpadmin {what} herobrine")),
                [Line::error("No player named herobrine has played here.")]
            );
        }
        for line in [
            "smpadmin",
            "smpadmin steve",
            "smpadmin warps steve",
            "smpadmin homes",
            // Moved to staff-tools: SMP answers with its usage, not a position.
            "smpadmin lastpos steve",
        ] {
            let out = run(&look, 3, line);
            assert!(
                out[0].error && out[0].text.starts_with("Usage: "),
                "{line}: {out:?}"
            );
        }
        // A part whose file can't be read says so.
        let off = Lookup {
            claims: Err("claims.json can't be read".into()),
            ..look
        };
        assert_eq!(
            run(&off, 3, "smpadmin claims steve"),
            [Line::error("Claims are off: claims.json can't be read")]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn touching_chunks_make_one_area() {
        let a = areas(&[(0, 0), (1, 0), (1, 1), (5, 5), (3, 0)]);
        assert_eq!(
            a,
            vec![vec![(0, 0), (1, 0), (1, 1)], vec![(3, 0)], vec![(5, 5)]]
        );
    }
}
