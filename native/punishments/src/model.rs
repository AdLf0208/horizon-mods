//! What the mod keeps: every punishment with its ID, and the rules worked out from them (which
//! mute holds, how far along a template's ladder a player is, time caps, rank protection). Pure
//! logic, no host: `command.rs` and `lib.rs` feed it what the server says.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The kinds of punishment, as `/history` names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Ban,
    IpBan,
    Mute,
    Warn,
    Kick,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Ban => "ban",
            Kind::IpBan => "ip-ban",
            Kind::Mute => "mute",
            Kind::Warn => "warn",
            Kind::Kick => "kick",
        }
    }

    /// Whether it lasts (bans and mutes), as opposed to happening once (warnings and kicks).
    pub fn lasts(self) -> bool {
        matches!(self, Kind::Ban | Kind::IpBan | Kind::Mute)
    }
}

/// Who lifted a punishment before its end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lifted {
    pub by: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One punishment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// The server's sequential ID, shown as `#id`.
    pub id: u64,
    pub kind: Kind,
    /// The punished player; None for an address ban that named no player.
    #[serde(default, with = "uuid_opt")]
    pub uuid: Option<u128>,
    /// The player's name then, or the address for an address ban that named no player.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Who punished: a player's name, `Server` (the console) or a command block.
    pub by: String,
    /// Epoch milliseconds.
    pub created: i64,
    /// When it ends (epoch milliseconds); None: for good. Only bans and mutes end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
    /// The `/punish` template it came from, which its ladder counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub silent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifted: Option<Lifted>,
    /// Imported at the first start (an old `/tempban` or mute), not made by this mod.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub imported: bool,
}

impl Record {
    /// Whether it still holds at `now`: a ban or mute not lifted and not ended.
    pub fn active(&self, now: i64) -> bool {
        self.kind.lasts() && self.lifted.is_none() && self.until.is_none_or(|end| end > now)
    }
}

/// The mod's file: every punishment, the next ID, and what it has seen of players.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Data {
    #[serde(default = "first_id")]
    pub next_id: u64,
    #[serde(default)]
    pub records: Vec<Record>,
    /// Whether the running temporary bans of the ban list were imported (once). A file from
    /// before the mutes had their own mark names it `imported`.
    #[serde(default, alias = "imported")]
    pub bans_imported: bool,
    /// Whether the old mutes file was imported in full and moved away. The import runs while the
    /// file is there, so a repaired file or an interrupted move is taken up at the next start.
    #[serde(default)]
    pub mutes_imported: bool,
    /// Each player's last name and address, by UUID (hex), for offline lookups and `/ban-ip`.
    #[serde(default)]
    pub players: BTreeMap<String, Seen>,
    /// The identity of each imported mute a purge removed, so the import (retried while the old
    /// file is there) doesn't bring it back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub purged_imports: Vec<ImportedMute>,
}

/// An old mute's identity: its player and end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedMute {
    #[serde(with = "uuid_one")]
    pub uuid: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
}

mod uuid_one {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(uuid: &u128, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::uuid_dashed(*uuid))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u128, D::Error> {
        let text = String::deserialize(d)?;
        super::parse_uuid(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("\"{text}\" is not a UUID")))
    }
}

fn first_id() -> u64 {
    1
}

/// A player as last seen at a login.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// When they last logged in (epoch milliseconds); 0 in a file from before it was kept.
    #[serde(default)]
    pub last_login: i64,
}

/// Whether two texts name the same address: `::1` and `0:0:0:0:0:0:0:1` do, and so do `1.2.3.4`
/// and `::ffff:1.2.3.4`. Texts that aren't addresses compare as written.
pub fn same_address(a: &str, b: &str) -> bool {
    match (a.parse::<std::net::IpAddr>(), b.parse::<std::net::IpAddr>()) {
        (Ok(x), Ok(y)) => x.to_canonical() == y.to_canonical(),
        _ => a == b,
    }
}

pub fn uuid_key(uuid: u128) -> String {
    format!("{uuid:032x}")
}

/// A UUID as vanilla's files write it, with dashes.
pub fn uuid_dashed(uuid: u128) -> String {
    let h = format!("{uuid:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

pub fn parse_uuid(text: &str) -> Option<u128> {
    let hex = text.replace('-', "");
    (hex.len() == 32)
        .then(|| u128::from_str_radix(&hex, 16).ok())
        .flatten()
}

mod uuid_opt {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(uuid: &Option<u128>, s: S) -> Result<S::Ok, S::Error> {
        match uuid {
            Some(u) => s.serialize_some(&super::uuid_dashed(*u)),
            None => s.serialize_none(),
        }
    }

    /// A text that isn't a UUID is an error, not an absent player: a mute that names nobody
    /// would hold for nobody.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u128>, D::Error> {
        match Option::<String>::deserialize(d)? {
            None => Ok(None),
            Some(text) => super::parse_uuid(&text).map(Some).ok_or_else(|| {
                serde::de::Error::custom(format!("\"{text}\" is not a UUID"))
            }),
        }
    }
}

impl Data {
    /// Adds a record under the next ID; its ID. Refused once the IDs run out (only a hand-edited
    /// `next_id` near the top can get there): an ID is never given twice.
    pub fn add(&mut self, mut record: Record) -> Result<u64, String> {
        let id = self.next_id.max(1);
        self.next_id = id.checked_add(1).ok_or("no punishment IDs are left")?;
        record.id = id;
        self.records.push(record);
        Ok(id)
    }

    /// Checks a file just read. Every ban or mute not lifted names whom it holds (a player, or an
    /// address for an address ban), else the file is refused: it would hold for nobody. `next_id`
    /// is raised above every ID when a hand edit left it lower, so no ID is given twice.
    pub fn check(&mut self) -> Result<(), String> {
        for r in &self.records {
            let names = match r.kind {
                Kind::IpBan => r.address.is_some(),
                _ => r.uuid.is_some(),
            };
            if r.kind.lasts() && r.lifted.is_none() && !names {
                let whom = if r.kind == Kind::IpBan { "address" } else { "player" };
                return Err(format!("{} #{} names no {whom}", r.kind.name(), r.id));
            }
        }
        let top = self.records.iter().map(|r| r.id).max().unwrap_or(0);
        self.next_id = self.next_id.max(top.saturating_add(1));
        Ok(())
    }

    /// Adds the imported mutes not already here; how many. An imported mute is known by its
    /// player and end (an old mute's identity), whatever became of it since (lifted, ended,
    /// still running or purged), so a retried import never adds one twice.
    pub fn add_imported_mutes(&mut self, mutes: Vec<Record>) -> Result<usize, String> {
        let mut added = 0;
        for record in mutes {
            let known = self.records.iter().any(|r| {
                r.imported && r.kind == Kind::Mute && r.uuid == record.uuid && r.until == record.until
            }) || self
                .purged_imports
                .iter()
                .any(|p| Some(p.uuid) == record.uuid && p.until == record.until);
            if !known {
                self.add(record)?;
                added += 1;
            }
        }
        Ok(added)
    }

    /// The newest record of `kind` that still holds for this player.
    pub fn active(&self, kind: Kind, uuid: u128, now: i64) -> Option<&Record> {
        self.records
            .iter()
            .rev()
            .find(|r| r.kind == kind && r.uuid == Some(uuid) && r.active(now))
    }

    /// The newest address ban of `address` that still holds, however either spells the address
    /// (as the engine finds a ban).
    pub fn active_ip(&self, address: &str, now: i64) -> Option<&Record> {
        self.records.iter().rev().find(|r| {
            r.kind == Kind::IpBan
                && r.address.as_deref().is_some_and(|a| same_address(a, address))
                && r.active(now)
        })
    }

    /// The mute in force for this player, if any.
    pub fn mute(&self, uuid: u128, now: i64) -> Option<&Record> {
        self.active(Kind::Mute, uuid, now)
    }

    /// Lifts every record of `kind` that holds for the player (or the address); how many.
    pub fn lift(&mut self, kind: Kind, who: Target<'_>, lifted: &Lifted, now: i64) -> usize {
        let mut count = 0;
        for r in &mut self.records {
            let matches = match who {
                Target::Player(uuid) => r.uuid == Some(uuid),
                Target::Address(a) => r.address.as_deref().is_some_and(|r| same_address(r, a)),
            };
            if r.kind == kind && matches && r.active(now) {
                r.lifted = Some(lifted.clone());
                count += 1;
            }
        }
        count
    }

    /// The player's records, newest first.
    pub fn history(&self, uuid: u128) -> Vec<&Record> {
        self.records
            .iter()
            .rev()
            .filter(|r| r.uuid == Some(uuid))
            .collect()
    }

    /// How many times the player was punished from `template`: the ladder's next step.
    pub fn offences(&self, uuid: u128, template: &str) -> usize {
        self.records
            .iter()
            .filter(|r| r.uuid == Some(uuid) && r.template.as_deref() == Some(template))
            .count()
    }

    /// Removes the player's whole history; how many records.
    pub fn purge(&mut self, uuid: u128) -> usize {
        let before = self.records.len();
        let imported: Vec<ImportedMute> = self
            .records
            .iter()
            .filter(|r| r.imported && r.kind == Kind::Mute && r.uuid == Some(uuid))
            .map(|r| ImportedMute {
                uuid,
                until: r.until,
            })
            .collect();
        self.purged_imports.extend(imported);
        self.records.retain(|r| r.uuid != Some(uuid));
        self.players.remove(&uuid_key(uuid));
        before - self.records.len()
    }

    /// A player the mod has seen, by name (case-insensitive): the newest login or record.
    pub fn find_name(&self, name: &str) -> Option<(u128, String)> {
        // A name can have belonged to several accounts: the newest login has it now.
        if let Some((key, seen)) = self
            .players
            .iter()
            .filter(|(_, s)| s.name.eq_ignore_ascii_case(name))
            .max_by_key(|(_, s)| s.last_login)
        {
            return parse_uuid(key).map(|u| (u, seen.name.clone()));
        }
        self.records
            .iter()
            .rev()
            .find(|r| r.name.eq_ignore_ascii_case(name))
            .and_then(|r| Some((r.uuid?, r.name.clone())))
    }

    /// Every player this mod links to `address`: who last logged in from it, and who a
    /// punishment recorded on it. Each once, with their last name.
    pub fn known_on(&self, address: &str) -> Vec<(u128, String)> {
        let mut out: Vec<(u128, String)> = Vec::new();
        let mut add = |uuid: u128, name: &str| {
            if !out.iter().any(|(u, _)| *u == uuid) {
                out.push((uuid, name.to_owned()));
            }
        };
        for (key, seen) in &self.players {
            if seen
                .address
                .as_deref()
                .is_some_and(|a| same_address(a, address))
                && let Some(uuid) = parse_uuid(key)
            {
                add(uuid, &seen.name);
            }
        }
        for r in &self.records {
            if let Some(uuid) = r.uuid
                && r.address
                    .as_deref()
                    .is_some_and(|a| same_address(a, address))
            {
                add(uuid, &r.name);
            }
        }
        out
    }

    /// Keeps a login; whether the file needs writing. The login time alone isn't worth a write,
    /// except where it decides something: it orders the accounts the file names alike
    /// (`find_name`), so a login under a name another account also has here is written.
    pub fn saw(&mut self, uuid: u128, seen: Seen) -> bool {
        let key = uuid_key(uuid);
        let changed = self
            .players
            .get(&key)
            .is_none_or(|old| old.name != seen.name || old.address != seen.address)
            || self
                .players
                .iter()
                .any(|(k, s)| *k != key && s.name.eq_ignore_ascii_case(&seen.name));
        self.players.insert(key, seen);
        changed
    }

    pub fn seen(&self, uuid: u128) -> Option<&Seen> {
        self.players.get(&uuid_key(uuid))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Target<'a> {
    Player(u128),
    Address(&'a str),
}

/// One step of a template's ladder.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Step {
    #[serde(rename = "type")]
    pub kind: StepKind,
    /// `10m`, `1h`, `7d`...; absent or `permanent`: for good. Bans and mutes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StepKind {
    Warn,
    Mute,
    Kick,
    Ban,
}

impl StepKind {
    pub fn kind(self) -> Kind {
        match self {
            StepKind::Warn => Kind::Warn,
            StepKind::Mute => Kind::Mute,
            StepKind::Kick => Kind::Kick,
            StepKind::Ban => Kind::Ban,
        }
    }
}

/// The step a player's next punishment from a ladder takes: the one after their past offences,
/// the last one again once they are past the end. None for an empty ladder.
pub fn ladder_step(steps: &[Step], offences: usize) -> Option<&Step> {
    steps.get(offences.min(steps.len().checked_sub(1)?))
}

/// Why a duration is refused by a time cap (`punishments.max-ban`, `max-mute`: seconds, -1 for no
/// cap). A permanent punishment (`millis` None) needs no cap.
#[derive(Debug, PartialEq, Eq)]
pub enum CapRefusal {
    /// Longer than the cap, which is in milliseconds.
    TooLong(i64),
    /// Permanent while a cap is set.
    Permanent(i64),
}

pub fn check_cap(cap_seconds: i64, millis: Option<i64>) -> Result<(), CapRefusal> {
    if cap_seconds < 0 {
        return Ok(());
    }
    let cap = cap_seconds.saturating_mul(1000);
    match millis {
        None => Err(CapRefusal::Permanent(cap)),
        Some(m) if m > cap => Err(CapRefusal::TooLong(cap)),
        Some(_) => Ok(()),
    }
}

/// Rank protection: whether an actor of rank `actor` may punish a target of rank `target`, which
/// takes a rank strictly above theirs. A rank is `permissions.weight` when the `permissions` mod
/// answers it, else the operator level. (The console, command blocks and level-4 operators never
/// ask.)
pub fn may_punish(actor: i64, target: i64) -> bool {
    actor > target
}

/// The first of `targets` (name and rank, None when it can't be read) that `actor` may not
/// punish: the one who outranks them, equals them or has an unreadable rank.
pub fn first_protected(actor: i64, targets: &[(String, Option<i64>)]) -> Option<&str> {
    targets
        .iter()
        .find(|(_, rank)| !rank.is_some_and(|r| may_punish(actor, r)))
        .map(|(name, _)| name.as_str())
}

/// Why rank protection refuses an action on everyone on an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Protected {
    /// A player on it outranks or equals the actor, or has a rank that can't be read.
    Player(String),
    /// The actor's own rank can't be read.
    OwnRank,
}

/// Rank protection for an action on an address: the actor's rank (None when it can't be read)
/// against each player on it. None when it may go ahead.
pub fn address_refusal(actor: Option<i64>, targets: &[(String, Option<i64>)]) -> Option<Protected> {
    let Some(actor) = actor else {
        return Some(Protected::OwnRank);
    };
    first_protected(actor, targets).map(|name| Protected::Player(name.to_owned()))
}

/// One mute of `chat-filter-mutes.json` (`{"mutes": [...]}`), as the engine's mutes wrote it
/// before they moved here.
#[derive(Deserialize)]
struct OldMute {
    uuid: String,
    name: String,
    until: Option<i64>,
    #[serde(default)]
    by: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

/// What an old `chat-filter-mutes.json` holds: the mutes still running, as records (IDs given by
/// `Data::add`), and the rows of mutes that may still run but couldn't be read, each with why.
#[derive(Debug, Default)]
pub struct OldMutes {
    pub mutes: Vec<Record>,
    pub skipped: Vec<String>,
}

/// Whether a row of the old file may still hold a mute at `now`, read as the engine's warning
/// reads it: no end, an end that isn't a number, or an end not yet reached.
fn may_run(row: &serde_json::Value, now: i64) -> bool {
    match row.get("until") {
        None | Some(serde_json::Value::Null) => true,
        Some(until) => until.as_i64().is_none_or(|end| end > now),
    }
}

/// The mutes of an old `chat-filter-mutes.json` still running at `now`. A file that isn't the
/// engine's (not JSON, or no `mutes` list) is an error; each row that may still run and can't be
/// read is skipped and told, and ended rows are left out.
pub fn import_mutes(json: &str, now: i64) -> Result<OldMutes, String> {
    let file: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let rows = file
        .get("mutes")
        .and_then(serde_json::Value::as_array)
        .ok_or("no \"mutes\" list")?;
    let mut out = OldMutes::default();
    for (i, row) in rows.iter().enumerate() {
        if !may_run(row, now) {
            continue;
        }
        let mute = match OldMute::deserialize(row) {
            Ok(mute) => mute,
            Err(e) => {
                out.skipped.push(format!("row {}: {e}", i + 1));
                continue;
            }
        };
        let Some(uuid) = parse_uuid(&mute.uuid) else {
            out.skipped.push(format!(
                "row {} ({}): \"{}\" is not a UUID",
                i + 1,
                mute.name,
                mute.uuid
            ));
            continue;
        };
        out.mutes.push(Record {
            id: 0,
            kind: Kind::Mute,
            uuid: Some(uuid),
            name: mute.name,
            address: None,
            reason: mute.reason,
            by: mute.by.unwrap_or_else(|| "Server".to_owned()),
            created: now,
            until: mute.until,
            template: None,
            silent: false,
            lifted: None,
            imported: true,
        });
    }
    Ok(out)
}

/// The temporary bans of the ban list still running at `now` (the old `/tempban`'s), as records.
pub fn import_bans(bans: &[mod_api::BanEntry], now: i64) -> Vec<Record> {
    bans.iter()
        .filter(|b| b.expires.is_some_and(|end| end > now))
        .map(|b| Record {
            id: 0,
            kind: Kind::Ban,
            uuid: Some(b.uuid),
            name: b.name.clone(),
            address: None,
            reason: b.reason.clone(),
            by: b.source.clone(),
            created: b.created,
            until: b.expires,
            template: None,
            silent: false,
            lifted: None,
            imported: true,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: Kind, uuid: u128, until: Option<i64>) -> Record {
        Record {
            id: 0,
            kind,
            uuid: Some(uuid),
            name: "Ann".into(),
            address: None,
            reason: None,
            by: "Op".into(),
            created: 0,
            until,
            template: None,
            silent: false,
            lifted: None,
            imported: false,
        }
    }

    fn step(kind: StepKind, duration: &str) -> Step {
        Step {
            kind,
            duration: Some(duration.into()),
        }
    }

    fn seen(name: &str, address: &str, last_login: i64) -> Seen {
        Seen {
            name: name.into(),
            address: Some(address.into()),
            last_login,
        }
    }

    #[test]
    fn a_name_finds_the_account_that_logged_in_last() {
        let mut data = Data::default();
        // The lowest UUID is the old account the name was renamed away from.
        data.players
            .insert(uuid_key(1), seen("Bob", "10.0.0.1", 1_000));
        data.players
            .insert(uuid_key(9), seen("bob", "10.0.0.2", 5_000));
        data.players
            .insert(uuid_key(5), seen("Bob", "10.0.0.3", 3_000));
        assert_eq!(data.find_name("BOB"), Some((9, "bob".to_owned())));
    }

    #[test]
    fn an_address_links_the_players_who_logged_in_from_it_or_were_punished_on_it() {
        let mut data = Data::default();
        data.players.insert(uuid_key(1), seen("Owner", "::1", 1));
        data.players
            .insert(uuid_key(2), seen("Other", "10.0.0.9", 1));
        let mut r = record(Kind::Mute, 3, None);
        r.name = "Gone".into();
        r.address = Some("0:0:0:0:0:0:0:1".into());
        data.add(r).unwrap();
        // Another spelling of the address; each player once.
        let mut known = data.known_on("0:0:0:0:0:0:0:1");
        known.sort();
        assert_eq!(known, [(1, "Owner".to_owned()), (3, "Gone".to_owned())]);
        assert!(same_address("::ffff:1.2.3.4", "1.2.3.4"));
        assert!(!same_address("1.2.3.4", "1.2.3.5"));
    }

    #[test]
    fn an_address_is_protected_when_any_player_on_it_ranks_equal_or_above() {
        let on = |ranks: &[(&str, Option<i64>)]| -> Vec<(String, Option<i64>)> {
            ranks.iter().map(|(n, r)| ((*n).to_owned(), *r)).collect()
        };
        let helper = 20;
        assert_eq!(
            first_protected(helper, &on(&[("Kid", Some(0)), ("Owner", Some(100))])),
            Some("Owner")
        );
        assert_eq!(
            first_protected(helper, &on(&[("Peer", Some(20))])),
            Some("Peer")
        );
        assert_eq!(first_protected(helper, &on(&[("Odd", None)])), Some("Odd"));
        assert_eq!(
            first_protected(helper, &on(&[("Kid", Some(0)), ("Guest", Some(10))])),
            None
        );
        assert_eq!(first_protected(helper, &[]), None);
    }

    #[test]
    fn an_actor_whose_rank_cannot_be_read_acts_on_no_address() {
        let kid = vec![("Kid".to_owned(), Some(0))];
        assert_eq!(address_refusal(Some(20), &kid), None);
        assert_eq!(address_refusal(None, &kid), Some(Protected::OwnRank));
        // Nobody known on it: still refused, the actor's rank being what failed.
        assert_eq!(address_refusal(None, &[]), Some(Protected::OwnRank));
    }

    #[test]
    fn an_address_ban_is_found_and_lifted_by_any_spelling() {
        let mut data = Data::default();
        let mut r = record(Kind::IpBan, 1, None);
        r.uuid = None;
        r.address = Some("1.2.3.4".into());
        data.add(r).unwrap();
        let mut v6 = record(Kind::IpBan, 1, None);
        v6.uuid = None;
        v6.address = Some("::1".into());
        data.add(v6).unwrap();
        assert!(data.active_ip("::ffff:1.2.3.4", 0).is_some());
        assert!(data.active_ip("0:0:0:0:0:0:0:1", 0).is_some());
        let lifted = Lifted {
            by: "Op".into(),
            at: 1,
            reason: None,
        };
        assert_eq!(
            data.lift(Kind::IpBan, Target::Address("0:0::1"), &lifted, 1),
            1
        );
        assert!(data.active_ip("::1", 2).is_none());
    }

    #[test]
    fn a_ladder_climbs_with_each_offence_and_stays_on_its_last_step() {
        let steps = [
            step(StepKind::Mute, "10m"),
            step(StepKind::Mute, "1h"),
            step(StepKind::Ban, "1d"),
        ];
        let mut data = Data::default();
        let next = |data: &Data| ladder_step(&steps, data.offences(7, "spam")).cloned();
        assert_eq!(next(&data), Some(steps[0].clone()));
        for _ in 0..2 {
            let mut r = record(Kind::Mute, 7, Some(1));
            r.template = Some("spam".into());
            data.add(r).unwrap();
        }
        // Another player's offences and another template's don't count.
        let mut other = record(Kind::Mute, 8, Some(1));
        other.template = Some("spam".into());
        data.add(other).unwrap();
        let mut other = record(Kind::Warn, 7, None);
        other.template = Some("language".into());
        data.add(other).unwrap();
        assert_eq!(next(&data), Some(steps[2].clone()));
        let mut r = record(Kind::Ban, 7, Some(1));
        r.template = Some("spam".into());
        data.add(r).unwrap();
        assert_eq!(next(&data), Some(steps[2].clone()), "past the end");
        assert_eq!(ladder_step(&[], 0), None);
    }

    #[test]
    fn time_caps_refuse_longer_and_permanent_punishments() {
        assert_eq!(check_cap(-1, None), Ok(()));
        assert_eq!(check_cap(-1, Some(i64::MAX)), Ok(()));
        assert_eq!(check_cap(3600, Some(3_600_000)), Ok(()));
        assert_eq!(
            check_cap(3600, Some(3_600_001)),
            Err(CapRefusal::TooLong(3_600_000))
        );
        assert_eq!(check_cap(3600, None), Err(CapRefusal::Permanent(3_600_000)));
        assert_eq!(check_cap(0, Some(1)), Err(CapRefusal::TooLong(0)));
    }

    #[test]
    fn rank_protection_needs_a_rank_strictly_above_the_targets() {
        // Weights from `permissions`: a roleless level-3 operator (30) on a plain player (0).
        assert!(may_punish(30, 0));
        // A Mod (20) on a roleless level-4 operator (40).
        assert!(!may_punish(20, 40));
        // Equal weights, two plain players included.
        assert!(!may_punish(20, 20));
        assert!(!may_punish(0, 0));
    }

    #[test]
    fn a_mute_holds_until_its_end_or_until_lifted() {
        let mut data = Data::default();
        data.add(record(Kind::Mute, 1, Some(1_000))).unwrap();
        assert!(data.mute(1, 999).is_some());
        assert!(data.mute(1, 1_000).is_none(), "ended at its time");
        assert!(data.mute(2, 0).is_none());
        data.add(record(Kind::Mute, 3, None)).unwrap();
        assert!(data.mute(3, i64::MAX).is_some(), "permanent");
        let lifted = Lifted {
            by: "Op".into(),
            at: 5,
            reason: None,
        };
        assert_eq!(data.lift(Kind::Mute, Target::Player(3), &lifted, 5), 1);
        assert!(data.mute(3, 6).is_none());
        assert_eq!(data.lift(Kind::Mute, Target::Player(3), &lifted, 6), 0);
    }

    #[test]
    fn the_first_start_imports_running_mutes_and_temporary_bans() {
        let json = r#"{"mutes":[
            {"uuid":"00000000-0000-0000-0000-000000000007","name":"Ann","until":null},
            {"uuid":"00000000-0000-0000-0000-000000000008","name":"Bob","until":2000,"by":"Op","reason":"caps"},
            {"uuid":"00000000-0000-0000-0000-000000000009","name":"Cid","until":500}
        ]}"#;
        let mutes = import_mutes(json, 1_000).unwrap().mutes;
        let named: Vec<(&str, Option<i64>, &str)> = mutes
            .iter()
            .map(|m| (m.name.as_str(), m.until, m.by.as_str()))
            .collect();
        assert_eq!(
            named,
            [("Ann", None, "Server"), ("Bob", Some(2000), "Op")],
            "Cid's mute had ended"
        );
        assert_eq!(mutes[1].uuid, Some(8));
        assert_eq!(mutes[1].reason.as_deref(), Some("caps"));
        assert!(import_mutes("not json", 0).is_err());
        assert!(import_mutes("{}", 0).is_err(), "no mutes list");
        // A row that may still run and can't be read is told; an ended one is left out.
        let rows = r#"{"mutes":[
            {"uuid":"x","name":"Odd","until":null},
            {"name":"NoId","until":5000},
            {"uuid":"x","name":"Old","until":10}
        ]}"#;
        let read = import_mutes(rows, 1_000).unwrap();
        assert!(read.mutes.is_empty());
        assert_eq!(read.skipped.len(), 2, "{:?}", read.skipped);
        assert!(read.skipped[0].contains("Odd"));

        let ban = |uuid, expires| {
            mod_api::BanEntry::new(uuid, "P".into(), 10, "Op".into(), expires, Some("x".into()))
        };
        let bans = [ban(1, Some(2_000)), ban(2, None), ban(3, Some(900))];
        let imported = import_bans(&bans, 1_000);
        assert_eq!(imported.len(), 1, "permanent and ended bans stay out");
        assert_eq!(
            (imported[0].uuid, imported[0].until, imported[0].created),
            (Some(1), Some(2_000), 10)
        );
        let mut data = Data::default();
        for r in mutes.into_iter().chain(imported) {
            data.add(r).unwrap();
        }
        assert_eq!(
            data.records.iter().map(|r| r.id).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(data.active(Kind::Ban, 1, 1_500).is_some());
        assert!(data.mute(7, 1_500).is_some());
    }

    #[test]
    fn the_file_keeps_records_through_a_round_trip() {
        let mut data = Data::default();
        let mut r = record(
            Kind::Ban,
            0x0123_4567_89ab_cdef_0123_4567_89ab_cdef,
            Some(9),
        );
        r.reason = Some("grief".into());
        data.add(r).unwrap();
        let text = serde_json::to_string(&data).unwrap();
        assert!(text.contains("01234567-89ab-cdef-0123-456789abcdef"));
        let back: Data = serde_json::from_str(&text).unwrap();
        assert_eq!(back.records, data.records);
        assert_eq!(back.next_id, 2);
    }

    #[test]
    fn a_login_changes_the_file_only_with_a_new_name_or_address() {
        let mut data = Data::default();
        assert!(data.saw(1, seen("Ann", "10.0.0.1", 1)), "first login");
        assert!(!data.saw(1, seen("Ann", "10.0.0.1", 2)));
        assert_eq!(data.seen(1).unwrap().last_login, 2, "kept in memory");
        assert!(data.saw(1, seen("Ann", "10.0.0.2", 3)));
        assert!(data.saw(1, seen("Anna", "10.0.0.2", 4)));
    }

    #[test]
    fn a_login_under_a_name_another_record_holds_is_written() {
        let mut data = Data::default();
        // B was Bob, then (never seen here) took another name; A took Bob and logged in later.
        data.players.insert(uuid_key(2), seen("Bob", "10.0.0.2", 100));
        data.players.insert(uuid_key(1), seen("Bob", "10.0.0.1", 200));
        // B takes Bob back: unchanged for B, but a restart must find B by the name.
        assert!(data.saw(2, seen("Bob", "10.0.0.2", 300)));
        assert_eq!(data.find_name("bob").map(|(u, _)| u), Some(2));
    }

    #[test]
    fn a_purged_imported_mute_is_not_imported_again() {
        let mut data = Data::default();
        let old = || Record {
            imported: true,
            ..record(Kind::Mute, 7, None)
        };
        assert_eq!(data.add_imported_mutes(vec![old()]), Ok(1));
        assert_eq!(data.purge(7), 1);
        // The old file is still there at the next start: its mute stays purged.
        let text = serde_json::to_string(&data).unwrap();
        let mut data: Data = serde_json::from_str(&text).unwrap();
        assert_eq!(data.add_imported_mutes(vec![old()]), Ok(0));
        assert!(data.mute(7, 1).is_none());
    }

    #[test]
    fn ids_run_out_rather_than_wrap() {
        let mut data = Data {
            next_id: u64::MAX - 1,
            ..Data::default()
        };
        assert_eq!(data.add(record(Kind::Warn, 1, None)), Ok(u64::MAX - 1));
        assert!(data.add(record(Kind::Warn, 1, None)).is_err());
        assert_eq!(data.records.len(), 1, "a refused record isn't kept");
        let mut top = Data::default();
        top.records.push(Record { id: u64::MAX, ..record(Kind::Warn, 1, None) });
        top.check().unwrap();
        assert!(top.add(record(Kind::Warn, 1, None)).is_err(), "never #{} twice", u64::MAX);
    }
}
