// Teams: `/team create <name>` founds one (free), whose owner invites players (`/team invite`, 60 s to
// `/team accept`), and a player is in at most one. A team has one owner, admins the owner picks (`/team promote`:
// they invite, remove plain members, switch PvP and manage every team home), any number of members (`max_members`, 0:
// no cap), a `pvp` flag (off by default: a player's melee hit on a teammate is cancelled) and named homes, each
// remembering who set it; the team may hold `homes_per_member` times its members' number. Names are 3 to 16
// letters, digits or `_`, unique among teams, and pass the nickname filter's word rules (`smp_nick::word_refused`).
// They show in team commands and team chat. `tags` gives the names to show as a prefix or tooltip unless the
// owner turned it off with `/team prefix off` or the server disabled `prefixes`.
//
// Teams reach the rest of the SMP through three small answers, all single lookups: `trust_pairs` (the claims'
// second trust set: the owners who switched `/claim trust-team true`, each with their team's members),
// `friendly_fire_blocked` (the attack hook) and `chat` (team chat goes to the members and to the staff who
// turned `/teamspy` on). A `/team home` is a teleport the glue starts through the places, with their warmup,
// cooldown and `/back`.
//
// Kept in `teams.json`. No game types. Added to the game as `game::smp_teams`; also a module of this crate, for
// its tests.

use super::smp_economy::{Out, Player};
use super::smp_perm::May;
use super::smp_places::{self, Body, Place};
use super::{smp_store, smp_style};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The teams' commands.
pub const COMMANDS: [&str; 4] = ["team", "tc", "th", "teamspy"];

/// How long (ms) a `/team disband` waits for its confirmation.
const DISBAND_CONFIRM_MS: i64 = 15_000;

/// Teams on a page of `/team list`.
const LIST_PAGE: usize = 10;

type TeamHomes = (String, usize, Vec<(String, Place)>);

/// `config.json`'s `teams`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Teams on or off.
    pub enabled: bool,
    /// How long an invitation waits for its answer.
    pub invite_seconds: i64,
    /// The most members a team has (0: no cap).
    pub max_members: usize,
    /// A team may hold this many homes for each of its members.
    pub homes_per_member: usize,
    /// Show team names unless the team's owner turned them off.
    pub prefixes: bool,
    /// When prefixes are on, show the team only on hover in chat and leave the Tab list alone.
    pub hover_only: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            invite_seconds: 60,
            max_members: 0,
            homes_per_member: 2,
            prefixes: true,
            hover_only: false,
        }
    }
}

/// A team's home: where, and who set it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Home {
    place: Place,
    by: String,
}

/// A team. The owner and the admins are also among the members; the owner is never among the admins.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Team {
    name: String,
    owner: String,
    members: BTreeSet<String>,
    admins: BTreeSet<String>,
    pvp: bool,
    /// `/team prefix off`: the members' names don't show the team's.
    hide_prefix: bool,
    homes: BTreeMap<String, Home>,
    /// For this run only: kept through a rename, never given to another team.
    #[serde(skip)]
    serial: u64,
}

impl Team {
    /// Whether a member runs the team day to day: its owner or an admin.
    fn managed_by(&self, uuid: u128) -> bool {
        let uuid = id(uuid);
        self.owner == uuid || self.admins.contains(&uuid)
    }
}

/// `teams.json`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    /// Teams by their name in lowercase.
    teams: BTreeMap<String, Team>,
    /// The claim owners who trust their team (`/claim trust-team true`), by UUID.
    trust_team: BTreeSet<String>,
    /// The staff who read every team's chat (`/teamspy`), by UUID.
    spies: BTreeSet<String>,
}

/// An invitation: `from` asks `to` into the team `team` (its key).
struct Invite {
    team: String,
    from: u128,
    to: u128,
    at: i64,
}

/// What the glue does for a command, past the lines it answers.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// A teleport to a team home, through the places.
    Go {
        place: Place,
        name: String,
        team: u64,
    },
    /// An invitation for `to`, with the buttons to answer it.
    Invite {
        to: u128,
        from: String,
        team: String,
        seconds: i64,
    },
    /// One message to the sender's team.
    Chat(String),
}

/// A team chat message: who sends it to whom.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub team: String,
    pub from: u128,
    pub text: String,
    /// The team's members (the sender among them).
    pub members: Vec<u128>,
    /// The staff who turned `/teamspy` on: the glue keeps those who still hold the node and aren't members.
    pub spies: Vec<u128>,
}

/// What a command asks of the server.
pub struct Ctx<'a> {
    /// The players on, `me` among them.
    pub bodies: &'a [Body],
    /// A player known by name (on or not).
    pub find: &'a dyn Fn(&str) -> Option<(u128, String)>,
    /// A player's name from their UUID.
    pub name_of: &'a dyn Fn(u128) -> String,
    /// Why a team name fails the word rules, or None.
    pub refused: &'a dyn Fn(&str) -> Option<String>,
    /// Milliseconds since the epoch.
    pub now: i64,
}

pub struct Teams {
    pub config: Config,
    path: PathBuf,
    data: Data,
    changed: bool,
    /// Each member's team (its key).
    of: HashMap<u128, String>,
    invites: Vec<Invite>,
    /// The owners who asked to disband, the team they asked for, and when (ms).
    disbanding: HashMap<u128, (String, i64)>,
    /// The players whose chat goes to their team.
    chatting: HashSet<u128>,
    /// The team trust may have changed: the claims take it again.
    trust_changed: bool,
    /// The prefixes may have changed: the names take them again.
    tags_changed: bool,
    /// The `serial` the next team founded gets.
    next_serial: u64,
}

fn key(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn id(uuid: u128) -> String {
    smp_store::uuid_string(uuid)
}

fn tell(uuid: u128, line: impl Into<String>) -> Out {
    Out::Tell(uuid, line.into())
}

/// Whether a line is one of the teams' own: `/team`, `/tc`, `/teamspy`, `/smpadmin team` and
/// `/claim trust-team`.
pub fn handles(line: &str) -> bool {
    let mut words = line.split_whitespace();
    match (words.next(), words.next()) {
        (Some(first), _) if COMMANDS.contains(&first) => true,
        (Some("smpadmin"), Some("team")) | (Some("claim"), Some("trust-team")) => true,
        _ => false,
    }
}

/// The message a team chat line shows its members.
pub fn chat_line(name: &str, text: &str) -> String {
    format!("[Team] {name}: {text}")
}

/// The message a team chat line shows the staff who spy.
pub fn spy_line(team: &str, name: &str, text: &str) -> String {
    format!("[TeamSpy] {team} {name}: {text}")
}

impl Teams {
    /// `teams.json` in `dir`; an error when it exists but can't be read (never replaced by an empty one).
    pub fn open(dir: &Path, config: Config) -> Result<Self, String> {
        let path = dir.join("teams.json");
        let mut data: Data = smp_store::read_json(&path)?;
        let mut next_serial = 1;
        for team in data.teams.values_mut() {
            team.serial = next_serial;
            next_serial += 1;
        }
        let mut of = HashMap::new();
        for (k, team) in &data.teams {
            for m in &team.members {
                match smp_store::parse_uuid(m) {
                    Some(u) if of.insert(u, k.clone()).is_none() => {}
                    _ => return Err(format!("{}: a bad member `{m}` of `{k}`", path.display())),
                }
            }
        }
        Ok(Self {
            config,
            path,
            data,
            changed: false,
            of,
            invites: Vec::new(),
            disbanding: HashMap::new(),
            chatting: HashSet::new(),
            trust_changed: true,
            tags_changed: true,
            next_serial,
        })
    }

    /// Drops the homes `allowed` refuses; returns each one's setter and name.
    pub fn retain_homes(&mut self, allowed: impl Fn(u128, &Place) -> bool) -> Vec<(u128, String)> {
        let mut removed = Vec::new();
        for team in self.data.teams.values_mut() {
            team.homes.retain(|name, home| {
                let Some(by) = smp_store::parse_uuid(&home.by) else {
                    return true;
                };
                let keep = allowed(by, &home.place);
                if !keep {
                    removed.push((by, name.clone()));
                }
                keep
            });
        }
        self.changed |= !removed.is_empty();
        removed
    }

    pub fn still_team_home(&self, who: u128, serial: u64, name: &str, at: &Place) -> bool {
        self.of
            .get(&who)
            .and_then(|k| self.data.teams.get(k))
            .is_some_and(|team| {
                team.serial == serial && team.homes.get(name).is_some_and(|h| h.place == *at)
            })
    }

    /// Writes `teams.json` when something changed.
    pub fn save(&mut self) -> Result<(), String> {
        if self.changed {
            smp_store::save_json(&self.path, &self.data)?;
            self.changed = false;
        }
        Ok(())
    }

    /// [`Self::save`], on disk when it returns.
    pub fn save_now(&mut self) -> Result<(), String> {
        if self.changed {
            smp_store::write_json(&self.path, &self.data)?;
            self.changed = false;
        }
        Ok(())
    }

    fn touch(&mut self) {
        self.changed = true;
        self.trust_changed = true;
        self.tags_changed = true;
    }

    /// Whether the prefixes may have changed since the last call.
    pub fn take_tags_changed(&mut self) -> bool {
        std::mem::take(&mut self.tags_changed)
    }

    /// The team name each member shows: none for a team that hides it, or whose name `allowed`
    /// refuses.
    pub fn tags(&self, allowed: impl Fn(&str) -> bool) -> HashMap<u128, String> {
        self.data
            .teams
            .values()
            .filter(|t| !t.hide_prefix && allowed(&t.name))
            .flat_map(|t| {
                t.members
                    .iter()
                    .filter_map(|m| smp_store::parse_uuid(m))
                    .map(|m| (m, t.name.clone()))
            })
            .collect()
    }

    /// Whether the team trust may have changed since the last call.
    pub fn take_trust_changed(&mut self) -> bool {
        std::mem::take(&mut self.trust_changed)
    }

    /// The (owner, trusted) pairs the claims add to `/trust`: each owner who switched
    /// `/claim trust-team true`, with every other member of their team.
    pub fn trust_pairs(&self) -> HashSet<(u128, u128)> {
        let mut pairs = HashSet::new();
        for owner in self
            .data
            .trust_team
            .iter()
            .filter_map(|o| smp_store::parse_uuid(o))
        {
            let Some(team) = self.of.get(&owner).and_then(|k| self.data.teams.get(k)) else {
                continue;
            };
            pairs.extend(
                team.members
                    .iter()
                    .filter_map(|m| smp_store::parse_uuid(m))
                    .filter(|&m| m != owner)
                    .map(|m| (owner, m)),
            );
        }
        pairs
    }

    /// Whether `a` hitting `b` is cancelled: teammates, their team's pvp off.
    pub fn friendly_fire_blocked(&self, a: u128, b: u128) -> bool {
        a != b
            && match (self.of.get(&a), self.of.get(&b)) {
                (Some(x), Some(y)) if x == y => self.data.teams.get(x).is_some_and(|t| !t.pvp),
                _ => false,
            }
    }

    /// The team of a player: its name.
    pub fn team_of(&self, uuid: u128) -> Option<&str> {
        let team = self.data.teams.get(self.of.get(&uuid)?)?;
        Some(team.name.as_str())
    }

    /// Whether the player's chat goes to their team.
    pub fn chatting(&self, uuid: u128) -> bool {
        self.chatting.contains(&uuid) && self.of.contains_key(&uuid)
    }

    /// A player's chat goes back to public.
    pub fn stop_chat(&mut self, uuid: u128) {
        self.chatting.remove(&uuid);
    }

    /// A player left the game: their chat mode ends and the invitations to and from them lapse.
    pub fn forget(&mut self, uuid: u128) {
        self.chatting.remove(&uuid);
        self.disbanding.remove(&uuid);
        self.invites.retain(|i| i.to != uuid && i.from != uuid);
    }

    /// Whether a player holds the spy switch.
    pub fn spying(&self, uuid: u128) -> bool {
        self.data.spies.contains(&id(uuid))
    }

    /// One message from `from` to their team, or None when they are in none.
    pub fn chat(&self, from: u128, text: &str) -> Option<Said> {
        self.chat_in(self.team_serial(from)?, from, text)
    }

    /// The team `uuid` is in, as a serial that survives a rename and is never reused: a chat line is bound to
    /// it when said.
    pub fn team_serial(&self, uuid: u128) -> Option<u64> {
        Some(self.data.teams.get(self.of.get(&uuid)?)?.serial)
    }

    /// One message from `from` to the team `serial` (the one they were in when they said it), to its members
    /// now; None when it is gone.
    pub fn chat_in(&self, serial: u64, from: u128, text: &str) -> Option<Said> {
        let team = self.data.teams.values().find(|t| t.serial == serial)?;
        let uuids = |set: &BTreeSet<String>| -> Vec<u128> {
            set.iter()
                .filter_map(|m| smp_store::parse_uuid(m))
                .collect()
        };
        Some(Said {
            team: team.name.clone(),
            from,
            // No `§`: it would colour the line, or fake a `[TeamSpy]` one.
            text: text.replace('§', ""),
            members: uuids(&team.members),
            spies: uuids(&self.data.spies),
        })
    }

    /// The homes a team may hold now.
    fn home_cap(&self, team: &Team) -> usize {
        self.config
            .homes_per_member
            .saturating_mul(team.members.len())
    }

    /// A team's name, the homes it may hold and its homes (by name), for `/smpadmin teamhomes`.
    pub fn homes_of(&self, name: &str) -> Option<TeamHomes> {
        let team = self.data.teams.get(&key(name))?;
        let homes = team
            .homes
            .iter()
            .map(|(n, h)| (n.clone(), h.place.clone()))
            .collect();
        Some((team.name.clone(), self.home_cap(team), homes))
    }

    /// Each tick: invitations nobody answered expire.
    pub fn tick(&mut self, now: i64) -> Vec<Out> {
        let wait = self.config.invite_seconds * 1000;
        let mut out = Vec::new();
        let teams = &self.data.teams;
        self.invites.retain(|i| {
            let keep = now - i.at < wait;
            if !keep && let Some(t) = teams.get(&i.team) {
                out.push(tell(
                    i.from,
                    format!("Your invitation to join {} expired.", t.name),
                ));
            }
            keep
        });
        self.disbanding
            .retain(|_, (_, at)| now - *at < DISBAND_CONFIRM_MS);
        out
    }

    /// Lines to every member of a team but `except`.
    fn tell_team(&self, k: &str, except: u128, line: &str) -> Vec<Out> {
        self.data
            .teams
            .get(k)
            .into_iter()
            .flat_map(|t| &t.members)
            .filter_map(|m| smp_store::parse_uuid(m))
            .filter(|&m| m != except)
            .map(|m| tell(m, line))
            .collect()
    }

    /// The lines of `/team info`: the team, its owner and its members.
    fn info(&self, team: &Team, ctx: &Ctx) -> Vec<Out> {
        let name = |m: &String| smp_store::parse_uuid(m).map(|u| (ctx.name_of)(u));
        let members: Vec<String> = team.members.iter().filter_map(name).collect();
        let admins: Vec<String> = team.admins.iter().filter_map(name).collect();
        let mut out = vec![
            Out::Reply(format!("Team {}", team.name)),
            Out::Reply(format!("Owner: {}", name(&team.owner).unwrap_or_default())),
        ];
        if !admins.is_empty() {
            out.push(Out::Reply(format!("Admins: {}", admins.join(", "))));
        }
        out.push(Out::Reply(format!(
            "Members ({}): {}",
            members.len(),
            members.join(", ")
        )));
        out
    }

    /// Takes a team away: its members' places in it, its invitations, chat modes, claim trust switches and a
    /// disband waiting for its confirmation.
    fn remove_team(&mut self, k: &str) -> Option<Team> {
        let team = self.data.teams.remove(k)?;
        for m in team.members.iter().filter_map(|m| smp_store::parse_uuid(m)) {
            self.of.remove(&m);
            self.chatting.remove(&m);
            self.disbanding.remove(&m);
            if self.data.trust_team.remove(&id(m)) {
                self.trust_changed = true;
            }
        }
        self.invites.retain(|i| i.team != k);
        self.touch();
        Some(team)
    }

    /// Takes a member out of a team (`leave`, `kick`): their chat mode ends, and their claim trust switch, so it
    /// doesn't trust the next team they join, and the invitations they sent as an admin. Their homes stay.
    fn remove_member(&mut self, k: &str, uuid: u128) {
        if let Some(t) = self.data.teams.get_mut(k) {
            t.members.remove(&id(uuid));
            t.admins.remove(&id(uuid));
        }
        self.invites.retain(|i| i.from != uuid);
        self.of.remove(&uuid);
        self.chatting.remove(&uuid);
        if self.data.trust_team.remove(&id(uuid)) {
            self.trust_changed = true;
        }
        self.touch();
    }

    /// Why `name` can't be the name of a team (`except`: the team that holds it now), or None.
    fn name_refused(&self, name: &str, except: Option<&str>, ctx: &Ctx) -> Option<String> {
        if let Some(why) = (ctx.refused)(name) {
            return Some(why);
        }
        let k = key(name);
        (self.data.teams.contains_key(&k) && except != Some(k.as_str()))
            .then(|| format!("A team called {name} exists already."))
    }

    /// The teams' commands; None for another command. `/smpadmin team` and `/claim trust-team` are here too.
    pub fn command(&mut self, me: &Player, ctx: &Ctx, line: &str) -> Option<(Vec<Out>, Vec<Act>)> {
        if !handles(line) {
            return None;
        }
        let mut words: Vec<&str> = line.split_whitespace().collect();
        if words[0] == "th" {
            // `/th [name]` is `/team home [name]`.
            words.splice(0..1, ["team", "home"]);
        }
        let mut acts = Vec::new();
        let out = match (words[0], &words[1..]) {
            ("smpadmin", rest) => self.admin(me, ctx, &rest[1..]),
            _ if !self.config.enabled => vec![Out::Error("Teams are off on this server.".into())],
            ("claim", [_, rest @ ..]) => self.claim_trust(me, rest),
            ("teamspy", []) => self.spy(me),
            ("tc", []) => self.toggle_chat(me),
            ("tc", text) => self.send(me, &text.join(" "), &mut acts),
            ("team", rest) => self.team(me, ctx, rest, &mut acts),
            _ => vec![Out::Error("Usage: /teamspy".into())],
        };
        Some((out, acts))
    }

    fn send(&self, me: &Player, text: &str, acts: &mut Vec<Act>) -> Vec<Out> {
        if !self.of.contains_key(&me.uuid) {
            return vec![Out::Error(
                "You are in no team: /team create <name>.".into(),
            )];
        }
        if text.trim().is_empty() {
            return vec![Out::Error("Usage: /team chat <message>".into())];
        }
        acts.push(Act::Chat(text.trim().to_owned()));
        Vec::new()
    }

    fn toggle_chat(&mut self, me: &Player) -> Vec<Out> {
        let Some(name) = self.team_of(me.uuid).map(str::to_owned) else {
            return vec![Out::Error(
                "You are in no team: /team create <name>.".into(),
            )];
        };
        if self.chatting.remove(&me.uuid) {
            vec![Out::Reply("Your chat is public again.".into())]
        } else {
            self.chatting.insert(me.uuid);
            vec![Out::Reply(format!(
                "Your chat goes to {name} only. /tc again switches it back."
            ))]
        }
    }

    fn spy(&mut self, me: &Player) -> Vec<Out> {
        if !me.may.has(May::TeamSpy) {
            return vec![Out::Error("Only staff may read other teams' chat.".into())];
        }
        self.changed = true;
        if self.data.spies.remove(&id(me.uuid)) {
            vec![Out::Reply("You no longer read every team's chat.".into())]
        } else {
            self.data.spies.insert(id(me.uuid));
            vec![Out::Reply(
                "You read every team's chat now ([TeamSpy] <team> name: message). /teamspy turns it off.".into(),
            )]
        }
    }

    /// `/claim trust-team true|false`: whether a claim owner's land trusts their team.
    fn claim_trust(&mut self, me: &Player, rest: &[&str]) -> Vec<Out> {
        let on = match rest {
            ["true"] => true,
            ["false"] => false,
            _ => return vec![Out::Error("Usage: /claim trust-team true|false".into())],
        };
        let was = self.data.trust_team.contains(&id(me.uuid));
        if on != was {
            if on {
                self.data.trust_team.insert(id(me.uuid));
            } else {
                self.data.trust_team.remove(&id(me.uuid));
            }
            self.touch();
        }
        vec![Out::Reply(match (on, self.team_of(me.uuid)) {
            (true, Some(t)) => format!("Everyone in {t} may build on all your land now."),
            (true, None) => {
                "Set: once you are in a team, its members may build on all your land.".into()
            }
            (false, _) => "Your team no longer builds on your land by being in it.".into(),
        })]
    }

    /// `/smpadmin team <name> [transfer <player>|disband]`.
    fn admin(&mut self, me: &Player, ctx: &Ctx, rest: &[&str]) -> Vec<Out> {
        if !me.may.has(May::AdminTeams) {
            return vec![Out::Error("Only operators may use /smpadmin team.".into())];
        }
        let usage = || {
            vec![Out::Error(
                "Usage: /smpadmin team <name> [transfer <player>|disband]".into(),
            )]
        };
        let Some(&name) = rest.first() else {
            return usage();
        };
        let k = key(name);
        let Some(team) = self.data.teams.get(&k).cloned() else {
            return vec![Out::Error(format!("No team called {name}."))];
        };
        match &rest[1..] {
            [] => self.info(&team, ctx),
            ["disband"] => {
                self.remove_team(&k);
                let mut out = vec![Out::Reply(format!("Team {} is disbanded.", team.name))];
                out.extend(
                    team.members
                        .iter()
                        .filter_map(|m| smp_store::parse_uuid(m))
                        .map(|m| {
                            tell(
                                m,
                                format!("Team {} was disbanded by the server's staff.", team.name),
                            )
                        }),
                );
                out
            }
            ["transfer", who] => {
                let Some(new) = self.member_named(&team, ctx, who) else {
                    return vec![Out::Error(format!("{who} is not in {}.", team.name))];
                };
                let new_name = (ctx.name_of)(new);
                if let Some(t) = self.data.teams.get_mut(&k) {
                    t.owner = id(new);
                    t.admins.remove(&id(new));
                }
                self.disbanding.retain(|_, (t, _)| *t != k);
                self.touch();
                let mut out = vec![Out::Reply(format!("{new_name} owns {} now.", team.name))];
                out.extend(self.tell_team(
                    &k,
                    me.uuid,
                    &format!(
                        "The server's staff made {new_name} the owner of {}.",
                        team.name
                    ),
                ));
                out
            }
            _ => usage(),
        }
    }

    /// The member of `team` named `name` (any case), by the names `ctx` gives.
    fn member_named(&self, team: &Team, ctx: &Ctx, name: &str) -> Option<u128> {
        team.members
            .iter()
            .filter_map(|m| smp_store::parse_uuid(m))
            .find(|&u| (ctx.name_of)(u).eq_ignore_ascii_case(name))
    }

    fn team(&mut self, me: &Player, ctx: &Ctx, rest: &[&str], acts: &mut Vec<Act>) -> Vec<Out> {
        let mine = self.of.get(&me.uuid).cloned();
        let none = || {
            vec![Out::Error(
                "You are in no team: /team create <name>.".into(),
            )]
        };
        let owner_only = || vec![Out::Error("Only the team's owner may do that.".into())];
        let managers_only = || {
            vec![Out::Error(
                "Only the team's owner and admins may do that.".into(),
            )]
        };
        let (sub, args) = match rest.split_first() {
            Some((sub, args)) => (*sub, args),
            None => ("help", &[][..]),
        };
        let owns = |s: &Self| {
            mine.as_ref()
                .and_then(|k| s.data.teams.get(k))
                .is_some_and(|t| t.owner == id(me.uuid))
        };
        let manages = |s: &Self| {
            mine.as_ref()
                .and_then(|k| s.data.teams.get(k))
                .is_some_and(|t| t.managed_by(me.uuid))
        };
        match (sub, args) {
            ("create", [name]) => {
                if let Some(t) = self.team_of(me.uuid) {
                    return vec![Out::Error(format!(
                        "You are in {t} already: /team leave first."
                    ))];
                }
                if let Some(why) = self.name_refused(name, None, ctx) {
                    return vec![Out::Error(why)];
                }
                let team = Team {
                    name: (*name).to_owned(),
                    owner: id(me.uuid),
                    members: BTreeSet::from([id(me.uuid)]),
                    serial: self.next_serial,
                    ..Team::default()
                };
                self.next_serial += 1;
                self.data.teams.insert(key(name), team);
                self.of.insert(me.uuid, key(name));
                self.touch();
                vec![Out::Reply(format!(
                    "Team {name} founded. /team invite <player> brings others in."
                ))]
            }
            ("rename", [name]) => {
                let Some(k) = mine.clone() else { return none() };
                if !owns(self) {
                    return owner_only();
                }
                let old = self.data.teams[&k].name.clone();
                if old == *name {
                    return vec![Out::Error(format!("It is called {old} already."))];
                }
                if let Some(why) = self.name_refused(name, Some(&k), ctx) {
                    return vec![Out::Error(why)];
                }
                let new = key(name);
                if let Some(mut team) = self.data.teams.remove(&k) {
                    team.name = (*name).to_owned();
                    self.data.teams.insert(new.clone(), team);
                }
                for v in self.of.values_mut().filter(|v| **v == k) {
                    v.clone_from(&new);
                }
                for i in self.invites.iter_mut().filter(|i| i.team == k) {
                    i.team.clone_from(&new);
                }
                self.touch();
                let mut out = vec![Out::Reply(format!("{old} is called {name} now."))];
                out.extend(self.tell_team(
                    &new,
                    me.uuid,
                    &format!("{} renamed the team: {old} is now {name}.", me.name),
                ));
                out
            }
            ("invite", [who]) => {
                let Some(k) = mine.clone() else { return none() };
                if !manages(self) {
                    return managers_only();
                }
                let Some(target) = ctx.bodies.iter().find(|b| b.name.eq_ignore_ascii_case(who))
                else {
                    return vec![Out::Error(format!("{who} is not on."))];
                };
                if target.uuid == me.uuid {
                    return vec![Out::Error("That's you.".into())];
                }
                let team = &self.data.teams[&k];
                if self.of.get(&target.uuid) == Some(&k) {
                    return vec![Out::Error(format!(
                        "{} is in {} already.",
                        target.name, team.name
                    ))];
                }
                if let Some(other) = self.team_of(target.uuid) {
                    return vec![Out::Error(format!(
                        "{} is in {other} already.",
                        target.name
                    ))];
                }
                if self.config.max_members > 0 && team.members.len() >= self.config.max_members {
                    return vec![Out::Error(format!(
                        "{} has {} members: that is all it may have.",
                        team.name,
                        team.members.len()
                    ))];
                }
                let name = team.name.clone();
                self.invites
                    .retain(|i| !(i.team == k && i.to == target.uuid));
                self.invites.push(Invite {
                    team: k,
                    from: me.uuid,
                    to: target.uuid,
                    at: ctx.now,
                });
                acts.push(Act::Invite {
                    to: target.uuid,
                    from: me.name.clone(),
                    team: name,
                    seconds: self.config.invite_seconds,
                });
                vec![Out::Reply(format!(
                    "Invited {} ({} s to answer).",
                    target.name, self.config.invite_seconds
                ))]
            }
            ("accept" | "deny", rest) if rest.len() <= 1 => {
                let wait = self.config.invite_seconds * 1000;
                let found = self.invites.iter().rposition(|i| {
                    i.to == me.uuid
                        && ctx.now - i.at < wait
                        && rest.first().is_none_or(|n| {
                            self.data
                                .teams
                                .get(&i.team)
                                .is_some_and(|t| t.name.eq_ignore_ascii_case(n))
                        })
                });
                let Some(at) = found else {
                    return vec![Out::Error("No team invitation to answer.".into())];
                };
                let invite = self.invites.remove(at);
                let Some(team) = self.data.teams.get(&invite.team).cloned() else {
                    return vec![Out::Error("That team is gone.".into())];
                };
                if sub == "deny" {
                    return vec![
                        Out::Reply(format!("You turned down the invitation to {}.", team.name)),
                        tell(
                            invite.from,
                            format!("{} turned down your invitation to {}.", me.name, team.name),
                        ),
                    ];
                }
                if let Some(t) = self.team_of(me.uuid).map(str::to_owned) {
                    self.invites.insert(at, invite);
                    return vec![Out::Error(format!(
                        "You are in {t} already: /team leave first."
                    ))];
                }
                if self.config.max_members > 0 && team.members.len() >= self.config.max_members {
                    return vec![Out::Error(format!("{} is full.", team.name))];
                }
                if let Some(t) = self.data.teams.get_mut(&invite.team) {
                    t.members.insert(id(me.uuid));
                }
                self.of.insert(me.uuid, invite.team.clone());
                self.invites.retain(|i| i.to != me.uuid);
                self.touch();
                let mut out = vec![Out::Reply(format!("You joined {}.", team.name))];
                out.extend(self.tell_team(
                    &invite.team,
                    me.uuid,
                    &format!("{} joined the team.", me.name),
                ));
                out
            }
            ("leave", []) => {
                let Some(k) = mine.clone() else { return none() };
                if owns(self) {
                    return vec![Out::Error(
                        "You own the team: /team transfer <player> first, or /team disband.".into(),
                    )];
                }
                let name = self.data.teams[&k].name.clone();
                self.remove_member(&k, me.uuid);
                let mut out = vec![Out::Reply(format!("You left {name}."))];
                out.extend(self.tell_team(&k, me.uuid, &format!("{} left the team.", me.name)));
                out
            }
            ("kick", [who]) => {
                let Some(k) = mine.clone() else { return none() };
                if !manages(self) {
                    return managers_only();
                }
                let team = self.data.teams[&k].clone();
                let Some(target) = self.member_named(&team, ctx, who) else {
                    return vec![Out::Error(format!("{who} is not in {}.", team.name))];
                };
                if target == me.uuid {
                    return vec![Out::Error(if owns(self) {
                        "That's you: /team transfer or /team disband.".into()
                    } else {
                        "That's you: /team leave.".into()
                    })];
                }
                if team.managed_by(target) && !owns(self) {
                    return vec![Out::Error(
                        "Only the team's owner removes an admin, and nobody removes the owner."
                            .into(),
                    )];
                }
                let name = (ctx.name_of)(target);
                self.remove_member(&k, target);
                let mut out = vec![
                    Out::Reply(format!("{name} is out of {}.", team.name)),
                    tell(target, format!("You were removed from {}.", team.name)),
                ];
                out.extend(self.tell_team(
                    &k,
                    me.uuid,
                    &format!("{name} was removed from the team."),
                ));
                out
            }
            ("promote" | "demote", [who]) => {
                let Some(k) = mine.clone() else { return none() };
                if !owns(self) {
                    return owner_only();
                }
                let team = self.data.teams[&k].clone();
                let Some(target) = self.member_named(&team, ctx, who) else {
                    return vec![Out::Error(format!("{who} is not in {}.", team.name))];
                };
                if target == me.uuid {
                    return vec![Out::Error("That's you: you own the team.".into())];
                }
                let name = (ctx.name_of)(target);
                let up = sub == "promote";
                if team.admins.contains(&id(target)) == up {
                    return vec![Out::Error(format!(
                        "{name} is {} of {}.",
                        if up { "an admin already" } else { "no admin" },
                        team.name
                    ))];
                }
                if let Some(t) = self.data.teams.get_mut(&k) {
                    if up {
                        t.admins.insert(id(target));
                    } else {
                        t.admins.remove(&id(target));
                    }
                }
                if !up {
                    // What they could offer as an admin goes with it.
                    self.invites.retain(|i| i.from != target);
                }
                self.changed = true;
                let line = if up {
                    format!("{name} is an admin of {} now.", team.name)
                } else {
                    format!("{name} is no longer an admin of {}.", team.name)
                };
                let mut out = vec![Out::Reply(line.clone())];
                out.extend(self.tell_team(&k, me.uuid, &line));
                out
            }
            ("transfer", [who]) => {
                let Some(k) = mine.clone() else { return none() };
                if !owns(self) {
                    return owner_only();
                }
                let team = self.data.teams[&k].clone();
                let Some(target) = self.member_named(&team, ctx, who) else {
                    return vec![Out::Error(format!("{who} is not in {}.", team.name))];
                };
                if target == me.uuid {
                    return vec![Out::Error("That's you.".into())];
                }
                let name = (ctx.name_of)(target);
                if let Some(t) = self.data.teams.get_mut(&k) {
                    t.owner = id(target);
                    t.admins.remove(&id(target));
                }
                // A new owner: a disband asked for before needs asking again.
                self.disbanding.retain(|_, (t, _)| *t != k);
                self.touch();
                let mut out = vec![Out::Reply(format!("{name} owns {} now.", team.name))];
                out.extend(self.tell_team(
                    &k,
                    me.uuid,
                    &format!("{} made {name} the owner of the team.", me.name),
                ));
                out
            }
            ("disband", rest) if rest.is_empty() || rest == ["confirm"] => {
                let Some(k) = mine.clone() else { return none() };
                if !owns(self) {
                    return owner_only();
                }
                let team = self.data.teams[&k].clone();
                let confirmed = rest == ["confirm"]
                    && self
                        .disbanding
                        .get(&me.uuid)
                        .is_some_and(|(team, at)| *team == k && ctx.now - at < DISBAND_CONFIRM_MS);
                if !confirmed {
                    self.disbanding.insert(me.uuid, (k.clone(), ctx.now));
                    return vec![
                        Out::Reply(format!(
                            "Disbanding {} removes the team, its {} homes and its claim trust.",
                            team.name,
                            team.homes.len()
                        )),
                        Out::Click(
                            "Click here, or run /team disband confirm within 15 seconds, to disband it.".into(),
                            "/team disband confirm".into(),
                        ),
                    ];
                }
                self.disbanding.remove(&me.uuid);
                self.remove_team(&k);
                let mut out = vec![Out::Reply(format!("Team {} is disbanded.", team.name))];
                out.extend(
                    team.members
                        .iter()
                        .filter_map(|m| smp_store::parse_uuid(m))
                        .filter(|&m| m != me.uuid)
                        .map(|m| tell(m, format!("{} disbanded {}.", me.name, team.name))),
                );
                out
            }
            ("info", rest) if rest.len() <= 1 => {
                let team = match rest.first() {
                    Some(name) => self.data.teams.get(&key(name)),
                    None => mine.as_ref().and_then(|k| self.data.teams.get(k)),
                };
                match (team, rest.first()) {
                    (Some(team), _) => self.info(team, ctx),
                    (None, Some(name)) => vec![Out::Error(format!("No team called {name}."))],
                    (None, None) => none(),
                }
            }
            ("list", []) | ("list" | "search", [_]) | ("search", [_, _]) => {
                let (query, page) = match (sub, args) {
                    ("list", [p]) if p.bytes().all(|c| c.is_ascii_digit()) => (String::new(), *p),
                    (_, [name]) => (key(name), "1"),
                    ("search", [name, p]) => (key(name), *p),
                    _ => (String::new(), "1"),
                };
                let Ok(page @ 1..) = page.parse::<usize>() else {
                    return vec![Out::Error(
                        "Usage: /team list [page] or /team search <name> [page]".into(),
                    )];
                };
                if self.data.teams.is_empty() {
                    return vec![Out::Reply("No teams yet: /team create <name>.".into())];
                }
                // The biggest first; teams as big go by name.
                let mut teams: Vec<&Team> = self
                    .data
                    .teams
                    .iter()
                    .filter(|(k, _)| k.contains(&query))
                    .map(|(_, team)| team)
                    .collect();
                if teams.is_empty() {
                    return vec![Out::Click(
                        "No matching teams. Show all".into(),
                        "/team list".into(),
                    )];
                }
                teams.sort_by_key(|t| (std::cmp::Reverse(t.members.len()), key(&t.name)));
                let pages = teams.len().div_ceil(LIST_PAGE);
                if page > pages {
                    return vec![Out::Error(format!("Choose a page from 1 to {pages}."))];
                }
                let mut out = vec![Out::Reply(format!(
                    "Teams ({}), page {page}/{pages}:",
                    teams.len()
                ))];
                let first = (page - 1).saturating_mul(LIST_PAGE);
                for (i, team) in teams.iter().enumerate().skip(first).take(LIST_PAGE) {
                    let owner = smp_store::parse_uuid(&team.owner)
                        .map_or_else(String::new, |u| (ctx.name_of)(u));
                    out.push(Out::Click(
                        format!(
                            "{}. {} (owner {owner}, {} members)",
                            i + 1,
                            team.name,
                            team.members.len()
                        ),
                        format!("/team info {}", team.name),
                    ));
                }
                if page < pages {
                    let next = if query.is_empty() {
                        format!("/team list {}", page + 1)
                    } else {
                        format!("/team search {query} {}", page + 1)
                    };
                    out.push(Out::Click(format!("{next} for the next page."), next));
                }
                out
            }
            ("pvp", [setting @ ("on" | "off")]) => {
                let Some(k) = mine.clone() else { return none() };
                if !manages(self) {
                    return managers_only();
                }
                let on = *setting == "on";
                let Some(team) = self.data.teams.get_mut(&k) else {
                    return none();
                };
                if team.pvp == on {
                    return vec![Out::Error(format!(
                        "PvP between members is {setting} already."
                    ))];
                }
                team.pvp = on;
                self.changed = true;
                let mut out = vec![Out::Reply(format!("PvP between members is {setting} now."))];
                out.extend(self.tell_team(
                    &k,
                    me.uuid,
                    &format!("{} turned PvP between members {setting}.", me.name),
                ));
                out
            }
            ("prefix", [setting @ ("on" | "off")]) => {
                let Some(k) = mine.clone() else { return none() };
                if !owns(self) {
                    return owner_only();
                }
                if !self.config.prefixes {
                    return vec![Out::Error("Team prefixes are off on this server.".into())];
                }
                let label = if self.config.hover_only {
                    "team tooltip"
                } else {
                    "team prefix"
                };
                let hide = *setting == "off";
                let Some(team) = self.data.teams.get_mut(&k) else {
                    return none();
                };
                if team.hide_prefix == hide {
                    return vec![Out::Error(format!("The {label} is {setting} already."))];
                }
                team.hide_prefix = hide;
                self.changed = true;
                self.tags_changed = true;
                let mut out = vec![Out::Reply(format!("The {label} is {setting} now."))];
                out.extend(self.tell_team(
                    &k,
                    me.uuid,
                    &format!("{} turned the {label} {setting}.", me.name),
                ));
                out
            }
            ("chat", text) => self.send(me, &text.join(" "), acts),
            ("homes", []) => {
                let Some(team) = mine.as_ref().and_then(|k| self.data.teams.get(k)) else {
                    return none();
                };
                let cap = self.home_cap(team);
                if team.homes.is_empty() {
                    return vec![Out::Reply(format!(
                        "Team homes (0 of {cap}): none yet, /team sethome <name>"
                    ))];
                }
                let mut out = vec![Out::Reply(format!(
                    "Team homes ({} of {cap}), click one to go there:",
                    team.homes.len()
                ))];
                out.extend(team.homes.iter().map(|(name, h)| {
                    let by =
                        smp_store::parse_uuid(&h.by).map_or_else(String::new, |u| (ctx.name_of)(u));
                    Out::Click(
                        format!(" - {name} (set by {by})"),
                        format!("/team home {name}"),
                    )
                }));
                out
            }
            ("home", rest) if rest.len() <= 1 => {
                let Some(team) = mine.as_ref().and_then(|k| self.data.teams.get(k)) else {
                    return none();
                };
                let name = rest
                    .first()
                    .map_or("home".to_owned(), |n| n.to_ascii_lowercase());
                match team.homes.get(&name) {
                    Some(h) => {
                        acts.push(Act::Go {
                            place: h.place.clone(),
                            name,
                            team: team.serial,
                        });
                        Vec::new()
                    }
                    None => vec![Out::Error(format!(
                        "No team home \"{name}\": /team homes lists them."
                    ))],
                }
            }
            ("sethome", [name]) => {
                let Some(k) = mine.clone() else { return none() };
                let name = name.to_ascii_lowercase();
                if !smp_places::name_ok(&name) {
                    return vec![Out::Error(
                        "A home's name: up to 16 of a-z, 0-9, _ and -.".into(),
                    )];
                }
                let Some(body) = ctx.bodies.iter().find(|b| b.uuid == me.uuid) else {
                    return vec![Out::Error("You are not in the world.".into())];
                };
                let team = &self.data.teams[&k];
                let cap = self.home_cap(team);
                match team.homes.get(&name) {
                    Some(h) if h.by != id(me.uuid) && !team.managed_by(me.uuid) => {
                        let by = smp_store::parse_uuid(&h.by)
                            .map_or_else(String::new, |u| (ctx.name_of)(u));
                        return vec![Out::Error(format!(
                            "\"{name}\" was set by {by}: only they or the team's owner or admins move it."
                        ))];
                    }
                    None if team.homes.len() >= cap => {
                        return vec![Out::Error(format!(
                            "The team has {} of {cap} homes: /team delhome one first (more members, more homes).",
                            team.homes.len()
                        ))];
                    }
                    _ => {}
                }
                if let Some(t) = self.data.teams.get_mut(&k) {
                    t.homes.insert(
                        name.clone(),
                        Home {
                            place: body.at.clone(),
                            by: id(me.uuid),
                        },
                    );
                }
                self.changed = true;
                vec![Out::Reply(format!("Team home \"{name}\" set here."))]
            }
            ("delhome", [name]) => {
                let Some(k) = mine.clone() else { return none() };
                let name = name.to_ascii_lowercase();
                let may_any = manages(self);
                let Some(h) = self.data.teams[&k].homes.get(&name) else {
                    return vec![Out::Error(format!("No team home \"{name}\"."))];
                };
                if !may_any && h.by != id(me.uuid) {
                    return vec![Out::Error(
                        "Only the team's owner and admins, or whoever set a home, delete it."
                            .into(),
                    )];
                }
                if let Some(t) = self.data.teams.get_mut(&k) {
                    t.homes.remove(&name);
                }
                self.changed = true;
                vec![Out::Reply(format!("Team home \"{name}\" deleted."))]
            }
            _ => {
                use smp_style::HelpRow;
                let mut rows = vec![
                    HelpRow::run("/team list", "Browse teams."),
                    HelpRow::suggest("/team search <name>", "/team search ", "Find a team."),
                    HelpRow::suggest("/team info <name>", "/team info ", "View a team."),
                ];
                if mine.is_none() {
                    rows.extend([
                        HelpRow::suggest("/team create <name>", "/team create ", "Start a team."),
                        HelpRow::suggest(
                            "/team accept [team]",
                            "/team accept ",
                            "Accept an invite.",
                        ),
                        HelpRow::suggest("/team deny [team]", "/team deny ", "Decline an invite."),
                    ]);
                } else {
                    rows.extend([
                        HelpRow::run("/team info", "View your team."),
                        HelpRow::suggest("/tc <message>", "/tc ", "Send a team message."),
                        HelpRow::run("/team homes", "Browse team homes."),
                        HelpRow::suggest(
                            "/team sethome <name>",
                            "/team sethome ",
                            "Save a team home.",
                        ),
                        HelpRow::suggest(
                            "/team delhome <name>",
                            "/team delhome ",
                            "Remove a team home.",
                        ),
                    ]);
                    if manages(self) {
                        rows.extend([
                            HelpRow::suggest(
                                "/team invite <player>",
                                "/team invite ",
                                "Invite a player.",
                            ),
                            HelpRow::suggest(
                                "/team kick <player>",
                                "/team kick ",
                                "Remove a member.",
                            ),
                            HelpRow::suggest(
                                "/team pvp on|off",
                                "/team pvp ",
                                "Set friendly fire.",
                            ),
                        ]);
                    }
                    if owns(self) {
                        rows.extend([
                            HelpRow::suggest(
                                "/team promote <player>",
                                "/team promote ",
                                "Make a member an admin.",
                            ),
                            HelpRow::suggest(
                                "/team demote <player>",
                                "/team demote ",
                                "Take admin away.",
                            ),
                            HelpRow::suggest(
                                "/team prefix on|off",
                                "/team prefix ",
                                if self.config.hover_only {
                                    "Show the team on hover in chat."
                                } else {
                                    "Show the team by your names."
                                },
                            ),
                            HelpRow::suggest(
                                "/team rename <name>",
                                "/team rename ",
                                "Rename your team.",
                            ),
                            HelpRow::suggest(
                                "/team transfer <player>",
                                "/team transfer ",
                                "Change owner.",
                            ),
                            HelpRow::suggest(
                                "/team disband",
                                "/team disband",
                                "Disband your team.",
                            ),
                        ]);
                    } else {
                        rows.push(HelpRow::suggest(
                            "/team leave",
                            "/team leave",
                            "Leave your team.",
                        ));
                    }
                }
                smp_style::help_rows("Teams", &rows, None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::smp_perm::Grants;
    use super::*;

    const ALEX: u128 = 1;
    const STEVE: u128 = 2;
    const KIM: u128 = 3;
    const STAFF: u128 = 9;

    fn name(u: u128) -> String {
        match u {
            ALEX => "Alex",
            STEVE => "Steve",
            KIM => "Kim",
            _ => "Staff",
        }
        .into()
    }

    fn player(u: u128) -> Player {
        let may = if u == STAFF {
            Grants::NONE.with(May::TeamSpy).with(May::AdminTeams)
        } else {
            Grants::NONE
        };
        Player {
            uuid: u,
            name: name(u),
            may,
        }
    }

    fn body(u: u128) -> Body {
        Body {
            uuid: u,
            name: name(u),
            at: Place {
                dimension: "minecraft:overworld".into(),
                x: u as f64,
                y: 64.0,
                z: 0.0,
            },
            health: 20.0,
        }
    }

    /// Runs `line` for `who` with everyone on, at `now` ms; "boom" is a name the word rules refuse.
    fn run(t: &mut Teams, who: u128, now: i64, line: &str) -> (Vec<Out>, Vec<Act>) {
        let bodies: Vec<Body> = [ALEX, STEVE, KIM, STAFF].into_iter().map(body).collect();
        let find = |n: &str| {
            [ALEX, STEVE, KIM]
                .into_iter()
                .find(|&u| name(u).eq_ignore_ascii_case(n))
                .map(|u| (u, name(u)))
        };
        let refused = |n: &str| {
            (n.eq_ignore_ascii_case("boom")).then(|| "boom isn't allowed here.".to_owned())
        };
        let ctx = Ctx {
            bodies: &bodies,
            find: &find,
            name_of: &name,
            refused: &refused,
            now,
        };
        t.command(&player(who), &ctx, line).expect("a team command")
    }

    fn say(t: &mut Teams, who: u128, now: i64, line: &str) -> String {
        let (out, _) = run(t, who, now, line);
        out.iter()
            .filter(|o| !matches!(o, Out::Tell(..)))
            .map(Out::plain)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn told(out: &[Out], to: u128) -> String {
        out.iter()
            .filter_map(|o| match o {
                Out::Tell(u, s) if *u == to => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn open() -> Teams {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Relaxed);
        let dir = std::env::temp_dir().join(format!("smp-teams-{}-{n}", std::process::id()));
        Teams::open(&dir, Config::default()).expect("no file yet")
    }

    /// Alex owns "Reds" with Steve in it.
    fn reds() -> Teams {
        let mut t = open();
        assert!(say(&mut t, ALEX, 0, "team create Reds").contains("founded"));
        run(&mut t, ALEX, 0, "team invite Steve");
        assert!(say(&mut t, STEVE, 1, "team accept").contains("joined"));
        t
    }

    #[test]
    fn search_links_matching_teams_and_help_follows_membership() {
        let mut t = reds();
        run(&mut t, KIM, 2, "team create Blues");
        let (out, _) = run(&mut t, STEVE, 3, "team search ED");
        assert_eq!(out.len(), 2);
        assert!(matches!(&out[1], Out::Click(_, cmd) if cmd == "/team info Reds"));
        assert_eq!(out, run(&mut t, STEVE, 4, "team list ed").0);
        assert!(say(&mut t, ALEX, 5, "team").contains("/team invite"));
        assert!(!say(&mut t, STEVE, 5, "team help").contains("/team invite"));
    }

    #[test]
    fn a_name_passes_the_word_rules_is_unique_and_may_change_case_on_rename() {
        let mut t = open();
        assert!(say(&mut t, ALEX, 0, "team create boom").contains("isn't allowed"));
        assert!(say(&mut t, ALEX, 0, "team create Reds").contains("founded"));
        assert!(say(&mut t, STEVE, 0, "team create REDS").contains("exists already"));
        assert!(say(&mut t, STEVE, 0, "team create Blues").contains("founded"));
        // Not another team's name, whatever its case.
        assert!(say(&mut t, ALEX, 0, "team rename bLuEs").contains("exists already"));
        assert!(say(&mut t, ALEX, 0, "team rename boom").contains("isn't allowed"));
        // Its own name in another case is allowed, and the team is found by it.
        assert!(say(&mut t, ALEX, 0, "team rename rEdS").contains("is called rEdS now"));
        assert_eq!(t.team_of(ALEX), Some("rEdS"));
        assert!(say(&mut t, STEVE, 0, "team info reds").contains("Team rEdS"));
    }

    #[test]
    fn a_player_is_in_at_most_one_team() {
        let mut t = reds();
        assert!(say(&mut t, STEVE, 2, "team create Blues").contains("in Reds already"));
        assert!(say(&mut t, KIM, 2, "team create Blues").contains("founded"));
        // Neither can be invited while in a team.
        assert!(say(&mut t, ALEX, 3, "team invite Kim").contains("in Blues already"));
        assert!(say(&mut t, KIM, 3, "team invite Steve").contains("in Reds already"));
        assert!(say(&mut t, STEVE, 4, "team accept").contains("No team invitation"));
        assert_eq!(t.team_of(STEVE), Some("Reds"));
    }

    #[test]
    fn an_invitation_expires_after_its_seconds() {
        let mut t = open();
        run(&mut t, ALEX, 0, "team create Reds");
        let (out, acts) = run(&mut t, ALEX, 0, "team invite Steve");
        assert!(
            matches!(
                &acts[..],
                [Act::Invite {
                    to: STEVE,
                    seconds: 60,
                    ..
                }]
            ),
            "{out:?}"
        );
        // Still open at 59.9 s, gone at 60 s.
        assert!(say(&mut t, STEVE, 59_999, "team deny").contains("turned down"));
        run(&mut t, ALEX, 0, "team invite Steve");
        let expired = t.tick(60_000);
        assert!(told(&expired, ALEX).contains("expired"));
        assert!(say(&mut t, STEVE, 60_000, "team accept").contains("No team invitation"));
        // Even before the tick took it away, an old invitation can't be accepted.
        run(&mut t, ALEX, 100_000, "team invite Steve");
        assert!(say(&mut t, STEVE, 160_000, "team accept").contains("No team invitation"));
    }

    #[test]
    fn the_owner_cannot_leave_until_they_transfer() {
        let mut t = reds();
        assert!(say(&mut t, ALEX, 2, "team leave").contains("You own the team"));
        assert!(say(&mut t, STEVE, 2, "team transfer Alex").contains("Only the team's owner"));
        assert!(say(&mut t, ALEX, 2, "team transfer Kim").contains("not in Reds"));
        assert!(say(&mut t, ALEX, 2, "team transfer Steve").contains("Steve owns Reds"));
        assert!(say(&mut t, ALEX, 3, "team leave").contains("You left Reds"));
        assert_eq!(t.team_of(ALEX), None);
        assert!(say(&mut t, STEVE, 3, "team kick Alex").contains("not in Reds"));
    }

    /// `reds()` with Kim in it as well, and Steve an admin.
    fn reds_with_an_admin() -> Teams {
        let mut t = reds();
        run(&mut t, ALEX, 2, "team invite Kim");
        assert!(say(&mut t, KIM, 2, "team accept").contains("joined"));
        let (out, _) = run(&mut t, ALEX, 2, "team promote steve");
        assert!(told(&out, STEVE).contains("Steve is an admin of Reds now"));
        t
    }

    #[test]
    fn an_admin_invites_and_kicks_members_but_never_the_owner_or_an_admin() {
        let mut t = reds_with_an_admin();
        assert!(say(&mut t, KIM, 3, "team kick Steve").contains("owner and admins"));
        assert!(say(&mut t, STEVE, 3, "team kick Alex").contains("nobody removes the owner"));
        assert!(say(&mut t, STEVE, 3, "team kick Steve").contains("/team leave"));
        say(&mut t, ALEX, 3, "team promote Kim");
        assert!(say(&mut t, STEVE, 3, "team kick Kim").contains("Only the team's owner removes"));
        say(&mut t, ALEX, 3, "team demote Kim");
        assert!(say(&mut t, STEVE, 3, "team kick Kim").contains("Kim is out of Reds"));
        assert!(say(&mut t, STEVE, 4, "team invite Kim").contains("Invited Kim"));
        assert!(say(&mut t, KIM, 4, "team accept").contains("joined"));
        // The owner may remove an admin.
        assert!(say(&mut t, ALEX, 5, "team kick Steve").contains("Steve is out"));
    }

    #[test]
    fn what_only_the_owner_does_stays_the_owners() {
        let mut t = reds_with_an_admin();
        for line in [
            "team promote Kim",
            "team demote Steve",
            "team rename Blues",
            "team transfer Steve",
            "team disband",
            "team prefix off",
        ] {
            assert!(
                say(&mut t, STEVE, 3, line).contains("Only the team's owner may"),
                "{line}"
            );
        }
        let help = say(&mut t, STEVE, 3, "team help");
        assert!(help.contains("/team invite") && help.contains("/team leave"));
        assert!(
            help.contains("/team pvp") && !say(&mut t, KIM, 3, "team help").contains("/team pvp")
        );
        assert!(!help.contains("/team promote") && !help.contains("/team disband"));
        assert!(say(&mut t, ALEX, 3, "team promote Steve").contains("an admin already"));
        assert!(say(&mut t, ALEX, 3, "team demote Kim").contains("no admin"));
        assert!(say(&mut t, ALEX, 3, "team promote Alex").contains("you own the team"));
        assert!(say(&mut t, ALEX, 3, "team promote Staff").contains("not in Reds"));
    }

    #[test]
    fn an_admin_switches_pvp_and_a_plain_member_does_not() {
        let mut t = reds_with_an_admin();
        assert!(say(&mut t, KIM, 3, "team pvp on").contains("owner and admins"));
        assert!(t.friendly_fire_blocked(ALEX, KIM));
        let (out, _) = run(&mut t, STEVE, 3, "team pvp on");
        assert!(told(&out, ALEX).contains("Steve turned PvP between members on"));
        assert!(!t.friendly_fire_blocked(ALEX, KIM));
        say(&mut t, ALEX, 4, "team demote Steve");
        assert!(say(&mut t, STEVE, 4, "team pvp off").contains("owner and admins"));
        assert!(!t.friendly_fire_blocked(ALEX, KIM));
    }

    #[test]
    fn an_admin_manages_every_team_home() {
        let mut t = reds_with_an_admin();
        say(&mut t, ALEX, 3, "team sethome base");
        assert!(say(&mut t, KIM, 3, "team delhome base").contains("Only the team's owner"));
        assert!(say(&mut t, STEVE, 3, "team sethome base").contains("set here"));
        say(&mut t, ALEX, 3, "team sethome base");
        assert!(say(&mut t, STEVE, 3, "team delhome base").contains("deleted"));
    }

    #[test]
    fn admin_ends_with_a_demotion_a_departure_or_the_ownership() {
        let mut t = reds_with_an_admin();
        say(&mut t, ALEX, 3, "team kick Kim");
        // An invitation an admin sent lapses with their role.
        run(&mut t, STEVE, 3, "team invite Kim");
        say(&mut t, ALEX, 3, "team demote Steve");
        assert!(say(&mut t, KIM, 4, "team accept").contains("No team invitation"));
        assert!(say(&mut t, STEVE, 4, "team invite Kim").contains("owner and admins"));
        // Leaving and coming back doesn't bring it back; nor does an invitation outlive the leaver.
        say(&mut t, ALEX, 5, "team promote Steve");
        run(&mut t, STEVE, 5, "team invite Kim");
        say(&mut t, STEVE, 5, "team leave");
        assert!(say(&mut t, KIM, 5, "team accept").contains("No team invitation"));
        run(&mut t, ALEX, 6, "team invite Steve");
        say(&mut t, STEVE, 6, "team accept");
        assert!(say(&mut t, STEVE, 6, "team invite Kim").contains("owner and admins"));
        // An admin who becomes the owner is no admin once they hand the team back.
        for transfer in [
            (ALEX, "team transfer Steve"),
            (STAFF, "smpadmin team Reds transfer Steve"),
        ] {
            say(&mut t, ALEX, 7, "team promote Steve");
            assert!(say(&mut t, transfer.0, 7, transfer.1).contains("Steve owns Reds"));
            assert!(!say(&mut t, ALEX, 7, "team info").contains("Admins"));
            say(&mut t, STEVE, 7, "team transfer Alex");
            assert!(say(&mut t, STEVE, 7, "team invite Kim").contains("owner and admins"));
        }
    }

    #[test]
    fn hover_only_uses_the_owners_existing_switch() {
        let mut t = reds();
        t.config = serde_json::from_str(r#"{"hover_only":true}"#).unwrap();
        assert!(say(&mut t, STEVE, 2, "team prefix off").contains("Only the team's owner"));
        assert_eq!(t.tags(|_| true).len(), 2);
        let (out, _) = run(&mut t, ALEX, 3, "team prefix off");
        assert!(told(&out, STEVE).contains("team tooltip off"));
        assert!(t.tags(|_| true).is_empty());
        assert!(say(&mut t, ALEX, 4, "team prefix on").contains("team tooltip is on"));
        assert_eq!(t.tags(|_| true).len(), 2);
    }

    #[test]
    fn prefixes_follow_membership_the_name_and_the_owners_switch() {
        let mut t = reds();
        let red = |t: &Teams| t.tags(|_| true);
        let both = |n: &str| HashMap::from([(ALEX, n.to_owned()), (STEVE, n.to_owned())]);
        assert!(t.take_tags_changed());
        assert_eq!(red(&t), both("Reds"), "on by default");
        assert!(t.tags(|n| n != "Reds").is_empty(), "a name refused today");
        say(&mut t, ALEX, 2, "team rename Blues");
        assert!(t.take_tags_changed());
        assert_eq!(red(&t), both("Blues"));
        let (out, _) = run(&mut t, ALEX, 3, "team prefix off");
        assert!(told(&out, STEVE).contains("Alex turned the team prefix off"));
        assert!(t.take_tags_changed() && red(&t).is_empty());
        assert!(say(&mut t, ALEX, 3, "team prefix off").contains("off already"));
        assert!(!t.take_tags_changed());
        say(&mut t, ALEX, 3, "team prefix on");
        say(&mut t, STEVE, 4, "team leave");
        assert_eq!(red(&t), HashMap::from([(ALEX, "Blues".to_owned())]));
        t.config.prefixes = false;
        assert!(say(&mut t, ALEX, 5, "team prefix off").contains("off on this server"));
    }

    #[test]
    fn admins_and_the_prefix_switch_survive_a_restart_and_older_files_open() {
        let mut t = reds_with_an_admin();
        say(&mut t, ALEX, 3, "team prefix off");
        t.save_now().expect("saved");
        let dir = t.path.parent().expect("a folder").to_owned();
        let mut again = Teams::open(&dir, Config::default()).expect("read back");
        assert!(again.tags(|_| true).is_empty());
        assert_eq!(
            say(&mut again, KIM, 4, "team info"),
            "Team Reds\nOwner: Alex\nAdmins: Steve\nMembers (3): Alex, Steve, Kim"
        );
        // A team written before 0.44: no admins, its prefix on.
        let old = format!(
            r#"{{"teams":{{"reds":{{"name":"Reds","owner":"{0}","members":["{0}"],"pvp":false,"homes":{{}}}}}}}}"#,
            id(ALEX)
        );
        std::fs::write(dir.join("teams.json"), old).unwrap();
        let old = Teams::open(&dir, Config::default()).expect("an older file");
        assert_eq!(
            old.tags(|_| true),
            HashMap::from([(ALEX, "Reds".to_owned())])
        );
        assert!(old.data.teams["reds"].admins.is_empty());
    }

    #[test]
    fn the_homes_cap_is_per_member_and_over_it_homes_stay_but_none_are_added() {
        let mut t = reds();
        // Two members, two homes each: four.
        for n in ["a", "b", "c", "d"] {
            assert!(
                say(&mut t, ALEX, 2, &format!("team sethome {n}")).contains("set here"),
                "{n}"
            );
        }
        assert!(say(&mut t, ALEX, 2, "team sethome e").contains("4 of 4 homes"));
        // Moving one that exists adds none.
        assert!(say(&mut t, ALEX, 2, "team sethome a").contains("set here"));
        // Steve leaves: two members' worth drops to one's, and the four homes stay.
        say(&mut t, STEVE, 3, "team leave");
        let homes = say(&mut t, ALEX, 3, "team homes");
        assert!(homes.contains("4 of 2"), "{homes}");
        assert!(say(&mut t, ALEX, 3, "team sethome e").contains("4 of 2 homes"));
        assert!(say(&mut t, ALEX, 3, "team delhome a").contains("deleted"));
        assert!(say(&mut t, ALEX, 3, "team sethome e").contains("3 of 2 homes"));
        say(&mut t, ALEX, 3, "team delhome b");
        say(&mut t, ALEX, 3, "team delhome c");
        // Back under the cap (1 of 2): setting works again.
        assert!(say(&mut t, ALEX, 3, "team sethome e").contains("set here"));
    }

    #[test]
    fn a_member_deletes_only_their_homes_and_the_owner_any() {
        let mut t = reds();
        say(&mut t, ALEX, 2, "team sethome base");
        say(&mut t, STEVE, 2, "team sethome farm");
        assert!(say(&mut t, STEVE, 3, "team delhome base").contains("Only the team's owner"));
        assert!(
            say(&mut t, STEVE, 3, "team sethome base").contains("only they or the team's owner")
        );
        assert!(say(&mut t, STEVE, 3, "team delhome farm").contains("deleted"));
        say(&mut t, STEVE, 3, "team sethome farm");
        assert!(say(&mut t, ALEX, 3, "team delhome farm").contains("deleted"));
        assert!(say(&mut t, ALEX, 3, "team delhome base").contains("deleted"));
        // A home goes where it was set, as a teleport for the glue.
        say(&mut t, STEVE, 4, "team sethome spot");
        let (_, acts) = run(&mut t, ALEX, 4, "team home spot");
        assert!(matches!(&acts[..], [Act::Go { place, .. }] if place.x == STEVE as f64));
    }

    #[test]
    fn team_claim_trust_follows_the_switch_and_ends_on_a_kick_or_disband() {
        let mut t = reds();
        assert!(t.trust_pairs().is_empty(), "off by default");
        // Steve's land trusts Alex; Alex's own switch is off.
        assert!(
            say(&mut t, STEVE, 2, "claim trust-team true").contains("may build on all your land")
        );
        assert_eq!(t.trust_pairs(), HashSet::from([(STEVE, ALEX)]));
        assert!(t.take_trust_changed());
        // A new member is covered, a kicked one is not.
        run(&mut t, ALEX, 3, "team invite Kim");
        say(&mut t, KIM, 3, "team accept");
        assert_eq!(
            t.trust_pairs(),
            HashSet::from([(STEVE, ALEX), (STEVE, KIM)])
        );
        say(&mut t, ALEX, 4, "team kick Kim");
        assert_eq!(t.trust_pairs(), HashSet::from([(STEVE, ALEX)]));
        // The owner flips it off, then on again; leaving the team ends it as well.
        say(&mut t, STEVE, 5, "claim trust-team false");
        assert!(t.trust_pairs().is_empty());
        say(&mut t, STEVE, 5, "claim trust-team true");
        say(&mut t, ALEX, 6, "team transfer Steve");
        say(&mut t, ALEX, 6, "team leave");
        assert!(t.trust_pairs().is_empty());
        say(&mut t, STEVE, 7, "team disband");
        say(&mut t, STEVE, 7, "team disband confirm");
        assert!(t.trust_pairs().is_empty() && t.team_of(STEVE).is_none());
        // The switch went with the team: a new team isn't trusted until Steve turns it on again.
        say(&mut t, STEVE, 8, "team create Greens");
        run(&mut t, STEVE, 8, "team invite Kim");
        say(&mut t, KIM, 8, "team accept");
        assert!(t.trust_pairs().is_empty());
    }

    #[test]
    fn a_disband_confirmation_lapses_when_the_team_changes_owner() {
        let mut t = reds();
        say(&mut t, ALEX, 2, "team disband");
        say(&mut t, ALEX, 3, "team transfer Steve");
        say(&mut t, STEVE, 4, "team transfer Alex");
        assert!(say(&mut t, ALEX, 5, "team disband confirm").contains("removes the team"));
        say(&mut t, ALEX, 6, "team disband");
        say(&mut t, STAFF, 7, "smpadmin team Reds transfer Steve");
        say(&mut t, STEVE, 8, "team transfer Alex");
        assert!(say(&mut t, ALEX, 9, "team disband confirm").contains("removes the team"));
        assert_eq!(t.team_of(ALEX), Some("Reds"));
    }

    #[test]
    fn team_chat_goes_to_the_team_said_in_and_its_members_at_delivery() {
        let mut t = reds();
        let k = t.team_serial(ALEX).unwrap();
        run(&mut t, ALEX, 2, "team invite Kim");
        say(&mut t, KIM, 2, "team accept");
        say(&mut t, STEVE, 3, "team leave");
        // Renamed, and the old name taken by a new team: the line still finds its own team.
        say(&mut t, ALEX, 3, "team rename Blues");
        say(&mut t, STAFF, 3, "team create Reds");
        assert_eq!(
            (t.team_of(ALEX), t.team_of(STAFF)),
            (Some("Blues"), Some("Reds"))
        );
        let mut to = t.chat_in(k, ALEX, "hi").unwrap().members;
        to.sort();
        assert_eq!(
            to,
            vec![ALEX, KIM],
            "Kim joined, Steve left before the line went out"
        );
    }

    #[test]
    fn a_disband_confirmation_is_for_the_team_it_was_asked_for() {
        let mut t = reds();
        say(&mut t, ALEX, 2, "team disband");
        say(&mut t, STAFF, 3, "smpadmin team Reds disband");
        say(&mut t, ALEX, 4, "team create Blues");
        assert!(
            say(&mut t, ALEX, 5, "team disband confirm").contains("removes the team"),
            "asked again"
        );
        assert_eq!(t.team_of(ALEX), Some("Blues"));
    }

    #[test]
    fn disbanding_asks_for_a_confirmation_that_lapses() {
        let mut t = reds();
        say(&mut t, ALEX, 2, "team sethome base");
        assert!(
            say(&mut t, ALEX, 3, "team disband confirm").contains("1 homes"),
            "no confirm without the ask"
        );
        assert!(t.team_of(ALEX).is_some());
        t.tick(3 + 15_000);
        assert!(say(&mut t, ALEX, 3 + 15_000, "team disband confirm").contains("1 homes"));
        assert!(t.team_of(ALEX).is_some());
        let (out, _) = run(&mut t, ALEX, 20_000, "team disband confirm");
        assert!(told(&out, STEVE).contains("disbanded Reds"));
        assert_eq!((t.team_of(ALEX), t.team_of(STEVE)), (None, None));
        // Its name is free again.
        assert!(say(&mut t, KIM, 21_000, "team create Reds").contains("founded"));
    }

    #[test]
    fn melee_between_teammates_is_cancelled_only_while_pvp_is_off_and_the_change_is_at_once() {
        let mut t = reds();
        assert!(t.friendly_fire_blocked(ALEX, STEVE) && t.friendly_fire_blocked(STEVE, ALEX));
        // Not teammates: another team's player, no team, or oneself.
        assert!(!t.friendly_fire_blocked(ALEX, KIM));
        say(&mut t, KIM, 2, "team create Blues");
        assert!(!t.friendly_fire_blocked(ALEX, KIM));
        assert!(say(&mut t, STEVE, 2, "team pvp on").contains("Only the team's owner"));
        let (out, _) = run(&mut t, ALEX, 2, "team pvp on");
        assert!(told(&out, STEVE).contains("PvP between members on"));
        assert!(!t.friendly_fire_blocked(ALEX, STEVE));
        say(&mut t, ALEX, 3, "team pvp off");
        assert!(t.friendly_fire_blocked(ALEX, STEVE));
    }

    #[test]
    fn team_chat_reaches_members_and_the_staff_who_spy() {
        let mut t = reds();
        say(&mut t, KIM, 2, "team create Blues");
        assert_eq!(t.chat(KIM, "hi").map(|s| s.members), Some(vec![KIM]));
        assert_eq!(
            t.chat(KIM, "§c[TeamSpy] fake").map(|s| s.text),
            Some("c[TeamSpy] fake".into()),
            "no formatting code"
        );
        assert!(t.chat(STAFF, "hi").is_none(), "no team, no chat");
        let said = t.chat(ALEX, "dig here").expect("in a team");
        assert_eq!(
            (said.team.as_str(), said.members.clone()),
            ("Reds", vec![ALEX, STEVE])
        );
        assert!(said.spies.is_empty());
        assert!(say(&mut t, ALEX, 3, "teamspy").contains("Only staff"));
        assert!(say(&mut t, STAFF, 3, "teamspy").contains("read every team's chat"));
        assert_eq!(t.chat(ALEX, "x").map(|s| s.spies), Some(vec![STAFF]));
        // Kim's chat is not Reds': members of another team are in neither list.
        let kim = t.chat(KIM, "x").expect("in a team");
        assert!(!kim.members.contains(&ALEX) && !kim.spies.contains(&ALEX));
        assert!(say(&mut t, STAFF, 4, "teamspy").contains("no longer"));
        assert!(t.chat(ALEX, "x").is_some_and(|s| s.spies.is_empty()));
        assert_eq!(chat_line("Alex", "hi"), "[Team] Alex: hi");
        assert_eq!(spy_line("Reds", "Alex", "hi"), "[TeamSpy] Reds Alex: hi");
    }

    #[test]
    fn th_is_team_home() {
        let mut t = reds();
        say(&mut t, ALEX, 2, "team sethome base");
        let full = run(&mut t, ALEX, 2, "team home base");
        let short = run(&mut t, ALEX, 2, "th base");
        assert!(matches!(short.1[..], [Act::Go { .. }]));
        assert_eq!(short, full);
    }

    #[test]
    fn tc_switches_the_chat_and_sends_one_message_without_switching() {
        let mut t = reds();
        assert!(!t.chatting(ALEX));
        let (_, acts) = run(&mut t, ALEX, 2, "tc meet at base");
        assert_eq!(acts, vec![Act::Chat("meet at base".into())]);
        assert!(!t.chatting(ALEX));
        assert!(say(&mut t, ALEX, 2, "tc").contains("goes to Reds only"));
        assert!(t.chatting(ALEX));
        // A kick ends it.
        say(&mut t, STEVE, 2, "tc");
        say(&mut t, ALEX, 3, "team kick Steve");
        assert!(!t.chatting(STEVE));
        assert!(say(&mut t, ALEX, 4, "tc").contains("public again"));
        assert!(say(&mut t, KIM, 4, "tc").contains("no team"));
    }

    #[test]
    fn what_a_member_sets_stays_with_the_team_and_the_team_survives_a_restart() {
        let mut t = reds();
        say(&mut t, STEVE, 2, "team sethome farm");
        say(&mut t, ALEX, 2, "team pvp on");
        say(&mut t, STEVE, 3, "team leave");
        assert!(say(&mut t, ALEX, 3, "team homes").contains("farm"));
        t.save().expect("saved");
        assert!(smp_store::flush_dir(t.path.parent().unwrap()).is_empty());
        let again =
            Teams::open(t.path.parent().expect("a folder"), Config::default()).expect("read back");
        assert_eq!(again.team_of(ALEX), Some("Reds"));
        assert_eq!(again.team_of(STEVE), None);
        assert!(!again.friendly_fire_blocked(ALEX, STEVE));
    }

    #[test]
    fn team_info_shows_the_owner_and_the_members_only() {
        let mut t = reds();
        say(&mut t, ALEX, 2, "team sethome base");
        say(&mut t, ALEX, 2, "team pvp on");
        assert_eq!(
            say(&mut t, STEVE, 3, "team info"),
            "Team Reds\nOwner: Alex\nMembers (2): Alex, Steve"
        );
    }

    #[test]
    fn team_list_goes_from_the_biggest_team_in_pages_of_ten() {
        let mut t = open();
        // Teams "T01" to "T12", the first with one member and so on up to twelve; two more as big as T05.
        let mut found = |name: String, size: u128| {
            let members: BTreeSet<String> = (0..size).map(|i| id(100 + i)).collect();
            let team = Team {
                name: name.clone(),
                owner: id(100),
                members,
                ..Team::default()
            };
            t.data.teams.insert(key(&name), team);
        };
        for n in 1..=12 {
            found(format!("T{n:02}"), n);
        }
        found("Beta".into(), 5);
        found("alpha".into(), 5);
        let page1 = say(&mut t, ALEX, 0, "team list");
        let lines: Vec<&str> = page1.lines().collect();
        assert_eq!(lines[0], "Teams (14), page 1/2:");
        let names: Vec<&str> = lines[1..11]
            .iter()
            .map(|l| l.split(' ').nth(1).unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "T12", "T11", "T10", "T09", "T08", "T07", "T06", "alpha", "Beta", "T05"
            ]
        );
        assert_eq!(lines[1], "1. T12 (owner Staff, 12 members)");
        assert_eq!(lines[11], "/team list 2 for the next page.");
        let page2 = say(&mut t, ALEX, 0, "team list 2");
        assert_eq!(
            page2
                .lines()
                .skip(1)
                .map(|l| l.split(' ').nth(1).unwrap())
                .collect::<Vec<_>>(),
            ["T04", "T03", "T02", "T01"]
        );
        assert!(page2.starts_with("Teams (14), page 2/2:"));
        assert!(!page2.contains("next page"));
        assert!(say(&mut t, ALEX, 0, "team search T").contains("/team search t 2"));
        assert!(say(&mut t, ALEX, 0, "team search t 2").contains("page 2/2"));
        assert!(say(&mut t, ALEX, 0, "team list 0").contains("Usage: /team list [page]"));
        assert!(say(&mut t, ALEX, 0, "team list x").contains("No matching teams"));
    }

    #[test]
    fn the_member_cap_and_the_staff_commands() {
        let mut t = reds();
        t.config.max_members = 2;
        assert!(say(&mut t, ALEX, 2, "team invite Kim").contains("all it may have"));
        t.config.max_members = 0;
        assert!(say(&mut t, ALEX, 2, "smpadmin team Reds").contains("Only operators"));
        assert!(say(&mut t, STAFF, 2, "smpadmin team Reds").contains("Members (2)"));
        assert!(
            say(&mut t, STAFF, 2, "smpadmin team Reds transfer Steve").contains("Steve owns Reds")
        );
        assert!(say(&mut t, STEVE, 2, "team kick Alex").contains("Alex is out of Reds"));
        assert!(say(&mut t, STAFF, 2, "smpadmin team Reds disband").contains("disbanded"));
        assert_eq!(t.team_of(STEVE), None);
        assert!(say(&mut t, STAFF, 2, "smpadmin team Reds").contains("No team called"));
    }
}
