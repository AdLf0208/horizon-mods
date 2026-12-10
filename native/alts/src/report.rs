//! What `/alts`, `/iphistory` and the join alert say. An address is written only where `show_ip`
//! is set; without it a line says who shares an address.

use crate::history::{Account, Sharing};
use crate::messages::Messages;

/// Lines a page of `/alts` or `/iphistory` shows.
pub const PAGE: usize = 10;

/// An address in a listing: when it was used and whether it is banned.
#[derive(Clone, Debug)]
pub struct Used {
    pub address: String,
    pub banned: bool,
    pub first: i64,
    pub last: i64,
}

/// An account sharing an address with the player asked about.
#[derive(Clone, Debug)]
pub struct Alt {
    pub name: String,
    pub banned: bool,
    pub shared: Vec<Used>,
}

/// Marks who and what is banned, banned accounts first, then the most recently seen.
pub fn alts(
    sharing: Vec<Sharing>,
    banned: impl Fn(u128) -> bool,
    banned_ip: impl Fn(&str) -> bool,
) -> Vec<Alt> {
    let mut alts: Vec<Alt> = sharing
        .into_iter()
        .map(|s| Alt {
            banned: banned(s.uuid),
            name: s.name,
            shared: s
                .shared
                .into_iter()
                .map(|a| Used {
                    banned: banned_ip(&a.address),
                    address: a.address,
                    first: a.first,
                    last: a.last,
                })
                .collect(),
        })
        .collect();
    let last = |a: &Alt| a.shared.iter().map(|u| u.last).max();
    alts.sort_by(|a, b| {
        b.banned
            .cmp(&a.banned)
            .then(last(b).cmp(&last(a)))
            .then(a.name.cmp(&b.name))
    });
    alts
}

/// `2026-12-04 13:00 UTC`.
pub fn date(millis: i64) -> String {
    let secs = millis.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    )
}

fn tag(m: &Messages, key: &str, on: bool) -> String {
    if on { m.get(key, &[]) } else { String::new() }
}

/// A name with its `[banned]` tag, followed by the colour the line goes on in.
fn account_name(m: &Messages, name: &str, banned: bool) -> String {
    format!("{name}{}", tag(m, "banned-tag", banned))
}

fn names<'a>(m: &Messages, accounts: impl Iterator<Item = &'a Alt>) -> String {
    accounts
        .map(|a| account_name(m, &a.name, a.banned))
        .collect::<Vec<_>>()
        .join("&7, &f")
}

/// One line per account sharing an address with `target`.
pub fn alt_lines(m: &Messages, target: &str, alts: &[Alt], show_ip: bool) -> Vec<String> {
    alts.iter()
        .map(|alt| {
            let player = account_name(m, &alt.name, alt.banned);
            if show_ip {
                let addresses: Vec<String> = alt
                    .shared
                    .iter()
                    .map(|u| {
                        m.get(
                            "alts-address",
                            &[
                                ("address", &u.address),
                                ("address-banned", &tag(m, "ip-banned-tag", u.banned)),
                                ("date", &date(u.last)),
                            ],
                        )
                    })
                    .collect();
                m.get(
                    "alts-line-ip",
                    &[("player", &player), ("addresses", &addresses.join("&7, "))],
                )
            } else {
                let banned = alt.shared.iter().any(|u| u.banned);
                let last = alt.shared.iter().map(|u| u.last).max().unwrap_or_default();
                m.get(
                    "alts-line",
                    &[
                        ("player", &player),
                        ("target", target),
                        ("address-banned", &tag(m, "ip-banned-tag", banned)),
                        ("date", &date(last)),
                    ],
                )
            }
        })
        .collect()
}

/// The player's own addresses, banned ones marked by `banned_ip`.
pub fn used(account: Account, banned_ip: impl Fn(&str) -> bool) -> Vec<Used> {
    account
        .addresses
        .into_iter()
        .map(|a| Used {
            banned: banned_ip(&a.address),
            address: a.address,
            first: a.first,
            last: a.last,
        })
        .collect()
}

/// One line per address the player used, with who else used it.
pub fn history_lines(m: &Messages, used: &[Used], alts: &[Alt], show_ip: bool) -> Vec<String> {
    used.iter()
        .map(|u| {
            let sharing: Vec<&Alt> = alts
                .iter()
                .filter(|a| a.shared.iter().any(|s| s.address == u.address))
                .collect();
            let players = names(m, sharing.iter().copied());
            let shares = match (sharing.is_empty(), show_ip) {
                (true, true) => String::new(),
                (true, false) => m.get("iphistory-alone", &[]),
                (false, true) => m.get("iphistory-shared-with", &[("players", &players)]),
                (false, false) => m.get("iphistory-shares", &[("players", &players)]),
            };
            let mut args = vec![
                ("first", date(u.first)),
                ("last", date(u.last)),
                ("address-banned", tag(m, "ip-banned-tag", u.banned)),
                ("shares", shares),
            ];
            let key = if show_ip {
                args.push(("address", u.address.clone()));
                "iphistory-line-ip"
            } else {
                "iphistory-line"
            };
            let args: Vec<(&str, &str)> = args.iter().map(|(k, v)| (*k, v.as_str())).collect();
            m.get(key, &args)
        })
        .collect()
}

/// The staff alert for `player` joining: the banned accounts they share an address with and the
/// banned addresses they have used. Empty when there are neither.
pub fn alert(
    m: &Messages,
    player: &str,
    banned: &[Alt],
    banned_addresses: &[String],
    show_ip: bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    if !banned.is_empty() {
        let accounts = banned
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mut addresses: Vec<&str> = banned
            .iter()
            .flat_map(|a| a.shared.iter().map(|u| u.address.as_str()))
            .collect();
        addresses.sort_unstable();
        addresses.dedup();
        let key = if show_ip {
            "alert-account-ip"
        } else {
            "alert-account"
        };
        // The addresses go in only for a viewer who may see them: a template of the other kind
        // that names `{addresses}` must not leak them.
        let addresses = addresses.join(", ");
        let mut args = vec![("player", player), ("accounts", accounts.as_str())];
        if show_ip {
            args.push(("addresses", addresses.as_str()));
        }
        lines.push(m.get(key, &args));
    }
    if !banned_addresses.is_empty() {
        let key = if show_ip {
            "alert-address-ip"
        } else {
            "alert-address"
        };
        let addresses = banned_addresses.join(", ");
        let mut args = vec![("player", player)];
        if show_ip {
            args.push(("addresses", addresses.as_str()));
        }
        lines.push(m.get(key, &args));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Address;
    use crate::messages::plain;

    fn sharing(uuid: u128, name: &str, address: &str, last: i64) -> Sharing {
        Sharing {
            uuid,
            name: name.into(),
            shared: vec![Address {
                address: address.into(),
                first: 0,
                last,
            }],
        }
    }

    #[test]
    fn addresses_are_written_only_for_a_viewer_who_may_see_them() {
        let m = Messages::default();
        let found = vec![
            sharing(2, "Carol", "203.0.113.9", 9000),
            sharing(3, "Mallory", "203.0.113.9", 5000),
        ];
        let alts = alts(found, |uuid| uuid == 3, |a| a == "203.0.113.9");
        let account = Account {
            name: "Bob".into(),
            addresses: vec![Address {
                address: "203.0.113.9".into(),
                first: 0,
                last: 60_000,
            }],
        };
        let own = used(account, |_| true);
        let everything = |show_ip| {
            let mut lines = alt_lines(&m, "Bob", &alts, show_ip);
            lines.extend(history_lines(&m, &own, &alts, show_ip));
            lines.extend(alert(
                &m,
                "Bob",
                &alts[..1],
                &["203.0.113.9".into()],
                show_ip,
            ));
            lines.iter().map(|l| plain(l)).collect::<Vec<_>>()
        };
        assert_eq!(
            everything(false),
            [
                "Mallory [banned] shares an address with Bob [IP banned] (last 1970-01-01 00:00 UTC)",
                "Carol shares an address with Bob [IP banned] (last 1970-01-01 00:00 UTC)",
                "1970-01-01 00:00 UTC to 1970-01-01 00:01 UTC [IP banned]: shares an address with Mallory [banned], Carol",
                "[Alts] Bob shares an address with banned Mallory",
                "[Alts] Bob has used a banned address",
            ]
        );
        let shown = everything(true);
        assert!(shown.iter().all(|l| l.contains("203.0.113.9")), "{shown:?}");
    }

    #[test]
    fn a_template_naming_addresses_leaks_none_to_a_viewer_who_may_not_see_them() {
        let m = Messages::parse(
            "alert-account = \"{player} shares with {accounts} at {addresses}\"\n\
             alert-address = \"{player} used {addresses}\"",
        )
        .unwrap();
        let banned = alts(
            vec![sharing(3, "Mallory", "203.0.113.9", 5000)],
            |_| true,
            |_| false,
        );
        let hidden = alert(&m, "Bob", &banned, &["203.0.113.9".into()], false);
        assert!(
            hidden.iter().all(|l| !l.contains("203.0.113.9")),
            "{hidden:?}"
        );
    }
}
