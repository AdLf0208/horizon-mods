//! What a hit leads to on the server. When the `punishments` mod is installed its commands carry
//! the mute and the ban out, so they are in its history, ban list and ban screen; without it the
//! server's own temporary ban stands (the engine has no mutes of its own any more).
use mod_api::ServerHost;

/// The command that tells the punishments mod is there: vanilla has no `tempmute`.
const PROBE: &str = "tempmute";

/// Whether a mod answers `/tempmute`.
pub fn punishments_installed(host: &mut dyn ServerHost) -> bool {
    host.commands()
        .command_info(PROBE)
        .is_some_and(|info| !info.vanilla)
}

/// Whether `name` is one word `tempmute` and `tempban` take as the player: account names are
/// letters, digits and underscores; anything else is never typed into a command line.
pub fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// The seconds from `now` to `until` (epoch milliseconds), rounded up and never 0.
fn seconds(now: i64, until: i64) -> i64 {
    ((until - now).max(1) + 999) / 1000
}

/// `tempmute <player> <time> -s <reason>`. `-s` keeps the punishment from being announced to
/// everyone: staff with `punishments.notify` still read it, and the player is told.
pub fn mute_line(name: &str, now: i64, until: i64, reason: &str) -> String {
    format!("tempmute {name} {}s -s {reason}", seconds(now, until))
}

/// `tempban <player> <time> -s <reason>`.
pub fn ban_line(name: &str, now: i64, until: i64, reason: &str) -> String {
    format!("tempban {name} {}s -s {reason}", seconds(now, until))
}

/// Whether the ban list holds a ban of the player lasting at least to `until` (epoch
/// milliseconds; the list keeps whole seconds, rounded up): the punishment took effect, whoever
/// carried it out and whatever their command said.
pub fn ban_holds(entry: Option<&mod_api::BanEntry>, until: i64) -> bool {
    // A second's rounding either way is the same ban.
    entry.is_some_and(|ban| ban.expires.is_none_or(|end| end >= until - 1000))
}

/// What a ban through the punishments mod came to: done when the ban list holds it, whatever the
/// command said (it can ban and then report an error, such as a record it couldn't save);
/// otherwise why not.
pub fn ban_result(command: Result<(), String>, holds: bool) -> Result<(), String> {
    match command {
        _ if holds => Ok(()),
        Ok(()) => Err("its command made no ban".to_owned()),
        Err(error) => Err(error),
    }
}

/// What became of an automatic punishment, as the log and the staff alert say it after it was
/// attempted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The server shows it holds: a ban in the live ban list, a kick the server took.
    Verified,
    /// Asked for, with no way to see that it holds.
    Unconfirmed,
    Failed,
}

impl Outcome {
    /// `ban verified`, `mute unconfirmed`...
    pub fn label(self, what: &str) -> String {
        let how = match self {
            Outcome::Verified => "verified",
            Outcome::Unconfirmed => "unconfirmed",
            Outcome::Failed => "failed",
        };
        format!("{what} {how}")
    }
}

/// A mute through the punishments mod. Its command's answer proves nothing (a mod that handles a
/// command it refuses answers the same, and its saved file may hold a mute it doesn't enforce),
/// and the mod API has no way yet to ask it: a mute it took is unconfirmed, one it refused failed.
/// None: the command was never sent (no punishments mod, or a name that can't go into it), so
/// nothing muted: failed.
pub fn mute_outcome(command: Option<&Result<(), String>>) -> Outcome {
    match command {
        Some(Ok(())) => Outcome::Unconfirmed,
        Some(Err(_)) | None => Outcome::Failed,
    }
}

/// Runs `line` as the console does. The error is what the command said.
pub fn run(host: &mut dyn ServerHost, line: &str) -> Result<(), String> {
    let result = host.commands().run_command_with_output(line);
    if result.success {
        Ok(())
    } else if result.feedback.is_empty() {
        Err("the command failed".to_owned())
    } else {
        Err(result.feedback.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::testing::FakeHost;

    const NOW: i64 = 1_793_469_939_000;

    #[test]
    fn the_lines_name_the_time_left_in_whole_seconds() {
        assert_eq!(
            mute_line("Alice", NOW, NOW + 600_000, "spamming (Chat Guard)"),
            "tempmute Alice 600s -s spamming (Chat Guard)"
        );
        assert_eq!(
            ban_line(
                "Dave",
                NOW,
                NOW + 86_400_000,
                "Hate speech in chat (Chat Guard)"
            ),
            "tempban Dave 86400s -s Hate speech in chat (Chat Guard)"
        );
        // A part of a second counts as the next whole one; the time is never 0.
        assert_eq!(mute_line("A", NOW, NOW + 1_001, "x"), "tempmute A 2s -s x");
        assert_eq!(mute_line("A", NOW, NOW, "x"), "tempmute A 1s -s x");
    }

    #[test]
    fn a_ban_the_list_holds_counts_whatever_the_command_said() {
        // Punishments bans first and can then fail to save its record: still a ban.
        assert_eq!(ban_result(Err("unrecorded".into()), true), Ok(()));
        assert_eq!(ban_result(Ok(()), true), Ok(()));
        assert!(ban_result(Ok(()), false).is_err());
        assert_eq!(ban_result(Err("refused".into()), false), Err("refused".into()));
    }

    #[test]
    fn a_ban_counts_only_when_the_ban_list_holds_it() {
        let entry = |expires| {
            mod_api::BanEntry::new(7, "Dave".into(), 0, "punishments".into(), expires, None)
        };
        let until = NOW + 86_400_000;
        assert!(!ban_holds(None, until), "a command that said yes but banned nothing");
        assert!(ban_holds(Some(&entry(Some(until))), until));
        // Rounded up to the second, and a permanent one, hold.
        assert!(ban_holds(Some(&entry(Some(until + 999))), until));
        assert!(ban_holds(Some(&entry(None)), until));
        // An older, shorter ban is not this one.
        assert!(!ban_holds(Some(&entry(Some(NOW + 60_000))), until));
    }

    #[test]
    fn a_handled_mute_is_unconfirmed_never_verified() {
        assert_eq!(mute_outcome(Some(&Ok(()))), Outcome::Unconfirmed);
        assert_eq!(mute_outcome(Some(&Err("refused".into()))), Outcome::Failed);
        assert_eq!(mute_outcome(None), Outcome::Failed, "a mute never sent");
        assert_eq!(Outcome::Unconfirmed.label("mute"), "mute unconfirmed");
        assert_eq!(Outcome::Verified.label("ban"), "ban verified");
    }

    #[test]
    fn only_account_names_go_into_a_command_line() {
        for name in ["Alice", "bob_2", "A.b", "x"] {
            assert!(plain_name(name), "{name}");
        }
        for name in ["", "a b", "-s", "a;b", "@a", "Zoë"] {
            assert!(!plain_name(name), "{name:?}");
        }
    }

    #[test]
    fn a_failed_command_hands_back_what_it_said() {
        let mut host = FakeHost::new();
        host.commands.known("tempmute Alice 60s -s x");
        assert_eq!(run(&mut host, "tempmute Alice 60s -s x"), Ok(()));
        assert_eq!(
            run(&mut host, "tempmute Bob 60s -s x"),
            Err("the command failed".to_owned())
        );
        assert_eq!(
            host.commands.ran,
            ["tempmute Alice 60s -s x", "tempmute Bob 60s -s x"]
        );
    }
}
