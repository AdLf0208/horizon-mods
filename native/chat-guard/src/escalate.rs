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
pub fn ban_result(command: Result<Vec<String>, String>, holds: bool) -> Result<(), String> {
    match command {
        _ if holds => Ok(()),
        Ok(feedback) if !feedback.is_empty() => Err(feedback.join(" ")),
        Ok(_) => Err("its command made no ban".to_owned()),
        Err(error) => Err(error),
    }
}

/// What became of an automatic punishment, as the log and the staff alert say it after it was
/// attempted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The server shows it holds: a ban in the live ban list, a kick the server took.
    Verified,
    /// The punishments mod confirmed applying the mute in its command reply.
    Confirmed,
    /// The punishments mod reported the player was already muted.
    AlreadyActive,
    /// Asked for, with no feedback saying whether it held or was refused.
    Unconfirmed,
    /// The punishments mod ran the command and replied with a refusal.
    Refused,
    Failed,
}

impl Outcome {
    /// `ban verified`, `mute confirmed`, `mute refused`...
    pub fn label(self, what: &str) -> String {
        let how = match self {
            Outcome::Verified => "verified",
            Outcome::Confirmed => "confirmed",
            Outcome::AlreadyActive => "already active",
            Outcome::Unconfirmed => "unconfirmed",
            Outcome::Refused => "refused",
            Outcome::Failed => "failed",
        };
        format!("{what} {how}")
    }
}

/// What a handled `/tempmute` command replied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MuteReply {
    /// Punishments confirmed creating the mute (e.g. `[#42] ...`).
    Confirmed(String),
    /// Punishments reported the player is already muted.
    AlreadyMuted(String),
    /// The command returned an explicit refusal or error (e.g. broken data file,
    /// save failure, permission/rank/cap refusal).
    Refused(String),
    /// The command ran with no captured feedback or unrecognized feedback (e.g.
    /// region-routed, silent mod, or custom `messages.toml` success template).
    Unconfirmed,
}

/// Whether `text` starts with punishments' record-ID confirmation tag `[#<digits>]`.
fn starts_with_record_id(text: &str) -> bool {
    let Some(rest) = text.trim_start().strip_prefix("[#") else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && rest.as_bytes().get(digits) == Some(&b']')
}

/// Whether lowercased feedback matches an explicit refusal or error from the punishments mod.
/// Unrecognized feedback (such as custom `messages.toml` overrides) is treated as `Unconfirmed`
/// rather than a refusal so custom success templates do not reset escalation windows.
fn is_explicit_refusal(lower: &str) -> bool {
    lower.starts_with("usage:")
        || [
            "the server refused it:",
            "punishments file didn't load",
            "don't have permission",
            "dedicated servers only",
            "has played here",
            "isn't online",
            "isn't a duration",
            "can't punish",
            "rank isn't below yours",
            "couldn't be read, so nothing was done",
            "for at most ",
            "for good: your longest is ",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
}

/// Classifies the plain-text feedback captured from a handled `/tempmute` command.
pub fn classify_mute_feedback(feedback: &[String]) -> MuteReply {
    let joined = feedback
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if joined.is_empty() {
        return MuteReply::Unconfirmed;
    }
    if starts_with_record_id(&joined) {
        return MuteReply::Confirmed(joined);
    }
    let lower = joined.to_ascii_lowercase();
    if lower.contains("already muted") {
        MuteReply::AlreadyMuted(joined)
    } else if is_explicit_refusal(&lower) {
        MuteReply::Refused(joined)
    } else {
        MuteReply::Unconfirmed
    }
}

/// A mute through the punishments mod. Punishments answers `Flow::Cancel` (`success = true`)
/// whether it applied or refused the mute, so captured feedback distinguishes confirmation,
/// already-muted, explicit refusal and truly silent/unconfirmed runs.
pub fn mute_outcome(command: Option<&Result<MuteReply, String>>) -> Outcome {
    match command {
        Some(Ok(MuteReply::Confirmed(_))) => Outcome::Confirmed,
        Some(Ok(MuteReply::AlreadyMuted(_))) => Outcome::AlreadyActive,
        Some(Ok(MuteReply::Unconfirmed)) => Outcome::Unconfirmed,
        Some(Ok(MuteReply::Refused(_))) => Outcome::Refused,
        Some(Err(_)) | None => Outcome::Failed,
    }
}

/// Runs `line` as the console does. On success, returns captured feedback lines; on failure,
/// returns what the command said.
pub fn run(host: &mut dyn ServerHost, line: &str) -> Result<Vec<String>, String> {
    let result = host.commands().run_command_with_output(line);
    if result.success {
        Ok(result.feedback)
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
        assert_eq!(ban_result(Ok(Vec::new()), true), Ok(()));
        assert!(ban_result(Ok(Vec::new()), false).is_err());
        assert_eq!(
            ban_result(Ok(vec!["rank refusal".into()]), false),
            Err("rank refusal".into())
        );
        assert_eq!(
            ban_result(Err("refused".into()), false),
            Err("refused".into())
        );
    }

    #[test]
    fn a_ban_counts_only_when_the_ban_list_holds_it() {
        let entry = |expires| {
            mod_api::BanEntry::new(7, "Dave".into(), 0, "punishments".into(), expires, None)
        };
        let until = NOW + 86_400_000;
        assert!(
            !ban_holds(None, until),
            "a command that said yes but banned nothing"
        );
        assert!(ban_holds(Some(&entry(Some(until))), until));
        // Rounded up to the second, and a permanent one, hold.
        assert!(ban_holds(Some(&entry(Some(until + 999))), until));
        assert!(ban_holds(Some(&entry(None)), until));
        // An older, shorter ban is not this one.
        assert!(!ban_holds(Some(&entry(Some(NOW + 60_000))), until));
    }

    #[test]
    fn mute_feedback_distinguishes_confirmed_already_muted_refused_and_unconfirmed() {
        assert_eq!(classify_mute_feedback(&[]), MuteReply::Unconfirmed);
        assert_eq!(
            classify_mute_feedback(&[
                "[#42] [Silent] Alice was muted for 10m by Server: spamming".into()
            ]),
            MuteReply::Confirmed(
                "[#42] [Silent] Alice was muted for 10m by Server: spamming".into()
            )
        );
        assert_eq!(
            classify_mute_feedback(&["Alice is already muted (#42); /unmute first.".into()]),
            MuteReply::AlreadyMuted("Alice is already muted (#42); /unmute first.".into())
        );
        assert_eq!(
            classify_mute_feedback(&[
                "The punishments file didn't load (corrupt), so no mute or warning can be made."
                    .into()
            ]),
            MuteReply::Refused(
                "The punishments file didn't load (corrupt), so no mute or warning can be made."
                    .into()
            )
        );
        assert_eq!(
            classify_mute_feedback(&["The server refused it: disk full.".into()]),
            MuteReply::Refused("The server refused it: disk full.".into())
        );
        assert_eq!(
            classify_mute_feedback(&["You don't have permission to do that.".into()]),
            MuteReply::Refused("You don't have permission to do that.".into())
        );
        assert_eq!(
            classify_mute_feedback(&[
                "You can't punish Alice: their rank isn't below yours.".into()
            ]),
            MuteReply::Refused("You can't punish Alice: their rank isn't below yours.".into())
        );
        // Custom punishments `staff` template override (e.g. `staff = "{line} [#{id}]"`)
        // is unrecognized rather than an explicit refusal, so it stays Unconfirmed.
        assert_eq!(
            classify_mute_feedback(&["Alice was muted for 10m by Server: spamming [#42]".into()]),
            MuteReply::Unconfirmed
        );

        assert_eq!(
            mute_outcome(Some(&Ok(MuteReply::Confirmed("[#42] muted".into())))),
            Outcome::Confirmed
        );
        assert_eq!(
            mute_outcome(Some(&Ok(MuteReply::AlreadyMuted("already muted".into())))),
            Outcome::AlreadyActive
        );
        assert_eq!(
            mute_outcome(Some(&Ok(MuteReply::Unconfirmed))),
            Outcome::Unconfirmed
        );
        assert_eq!(
            mute_outcome(Some(&Ok(MuteReply::Refused("broken file".into())))),
            Outcome::Refused
        );
        assert_eq!(mute_outcome(Some(&Err("refused".into()))), Outcome::Failed);
        assert_eq!(mute_outcome(None), Outcome::Failed, "a mute never sent");
        assert_eq!(Outcome::Confirmed.label("mute"), "mute confirmed");
        assert_eq!(Outcome::AlreadyActive.label("mute"), "mute already active");
        assert_eq!(Outcome::Unconfirmed.label("mute"), "mute unconfirmed");
        assert_eq!(Outcome::Refused.label("mute"), "mute refused");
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
        assert_eq!(run(&mut host, "tempmute Alice 60s -s x"), Ok(Vec::new()));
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
