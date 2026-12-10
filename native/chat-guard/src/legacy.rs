//! `server.toml`'s `[chat_filter]`, the engine's former filter's settings. The engine still reads
//! the section for its word list (`text_allowed`), so it stays; at each start (and reload) each of
//! its settings that `config/chat_guard.toml` doesn't set itself is carried into the running
//! settings, so an upgraded server keeps the policy it had.
use crate::rules::settings::{Action, Enabled, ExtraList, LogFile, Settings};

/// Carries `[chat_filter]` of `server_toml` into `settings`, where `explicit` (the raw
/// `chat_guard.toml`, empty without one) doesn't set the same thing. What was carried, one line
/// each; an error, with `settings` unchanged, when the section can't be read or what it says
/// isn't a valid setting.
pub fn carry(
    settings: &mut Settings,
    explicit: &toml::Table,
    server_toml: &str,
) -> Result<Vec<String>, String> {
    let file: toml::Table = toml::from_str(server_toml).map_err(|e| e.to_string())?;
    let Some(old) = file.get("chat_filter") else {
        return Ok(Vec::new());
    };
    let old = old.as_table().ok_or("[chat_filter] is not a table")?;
    let set = |path: &[&str]| {
        let mut at = explicit;
        for (i, key) in path.iter().enumerate() {
            match at.get(*key) {
                Some(toml::Value::Table(t)) if i + 1 < path.len() => at = t,
                Some(_) => return i + 1 == path.len(),
                None => return false,
            }
        }
        true
    };
    let boolean = |key: &str| -> Result<Option<bool>, String> {
        old.get(key)
            .map(|v| v.as_bool().ok_or(format!("chat_filter.{key} is not true or false")))
            .transpose()
    };
    let text = |key: &str| -> Result<Option<String>, String> {
        old.get(key)
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or(format!("chat_filter.{key} is not a text"))
            })
            .transpose()
    };
    let count = |key: &str| -> Result<Option<u32>, String> {
        old.get(key)
            .map(|v| {
                v.as_integer()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or(format!("chat_filter.{key} is not a whole number of 0 or more"))
            })
            .transpose()
    };
    let mut next = settings.clone();
    let mut lines = Vec::new();
    if let Some(on) = boolean("enabled")?
        && !set(&["enabled"])
    {
        next.enabled = Enabled(on);
        lines.push(format!("enabled = {on}"));
    }
    if let Some(words) = text("words_file")?
        && !words.is_empty()
        && !set(&["words", "lists"])
        && !set(&["words", "default_list"])
    {
        // The old file replaced the built-in list.
        next.words.default_list = false;
        next.words.lists.push(ExtraList {
            file: words.clone(),
            action: Action::Block,
        });
        lines.push(format!(
            "words_file \"{words}\" as a block list, in place of the built-in list"
        ));
    }
    // A `[punish.words]` of chat_guard.toml is a whole ladder: the old thresholds fill the
    // default one only.
    if !set(&["punish", "words"]) {
        let ladder = &mut next.punish.words;
        for (key, field, name) in [
            ("mute_after", &mut ladder.mute, "punish.words.mute"),
            ("tempban_after", &mut ladder.ban, "punish.words.ban"),
            (
                "window_minutes",
                &mut ladder.window_minutes,
                "punish.words.window_minutes",
            ),
            (
                "mute_minutes",
                &mut ladder.mute_minutes,
                "punish.words.mute_minutes",
            ),
            (
                "tempban_hours",
                &mut ladder.ban_hours,
                "punish.words.ban_hours",
            ),
        ] {
            if let Some(n) = count(key)? {
                *field = n;
                lines.push(format!("{key} = {n} as {name}"));
            }
        }
        // The old filter refused a mute or a ban that lasts no time; so does the ladder.
        if ladder.mute > 0 && ladder.mute_minutes == 0 {
            return Err("chat_filter.mute_minutes must be 1 or more when mute_after is".into());
        }
        if ladder.ban > 0 && ladder.ban_hours == 0 {
            return Err("chat_filter.tempban_hours must be 1 or more when tempban_after is".into());
        }
        if ladder.window_minutes == 0 {
            return Err("chat_filter.window_minutes must be 1 or more".into());
        }
    }
    if let Some(log) = text("log")?
        && !set(&["log"])
    {
        lines.push(if log.is_empty() {
            "log = \"\": no refusal log".to_owned()
        } else {
            format!("log = \"{log}\"")
        });
        next.log = LogFile(log);
    }
    next.check_ladders()?;
    *settings = next;
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn carried(chat_guard: &str, server: &str) -> (Settings, Result<Vec<String>, String>) {
        let mut settings = Settings::parse(chat_guard).unwrap();
        let explicit: toml::Table = toml::from_str(chat_guard).unwrap();
        let out = carry(&mut settings, &explicit, server);
        (settings, out)
    }

    #[test]
    fn the_old_section_is_carried_where_chat_guard_toml_is_silent() {
        let server = r#"
            [properties]
            motd = "x"
            [chat_filter]
            enabled = false
            words_file = "words.txt"
            mute_after = 0
            tempban_after = 5
            window_minutes = 30
            mute_minutes = 15
            tempban_hours = 48
            log = ""
        "#;
        let (s, out) = carried("", server);
        let lines = out.unwrap();
        assert_eq!(lines.len(), 8, "{lines:?}");
        assert!(!s.enabled.0);
        assert!(!s.words.default_list, "the old list replaced the built-in one");
        assert_eq!(s.words.lists.len(), 1);
        assert_eq!(s.words.lists[0].file, "words.txt");
        assert_eq!(s.words.lists[0].action, Action::Block);
        let w = s.punish.words;
        assert_eq!(
            (w.mute, w.ban, w.window_minutes, w.mute_minutes, w.ban_hours),
            (0, 5, 30, 15, 48)
        );
        assert_eq!(s.log.0, "", "an empty path kept no log");
    }

    #[test]
    fn chat_guard_toml_wins_over_the_old_section() {
        let mine = r#"
            enabled = true
            log = "logs/mine.log"
            [words]
            default_list = true
            [punish.words]
            window_minutes = 5
            warn = 1
            mute = 3
            mute_minutes = 1
            kick = 0
            ban = 0
            ban_hours = 1
            alert = 1
        "#;
        let server = "[chat_filter]\nenabled = false\nwords_file = \"w.txt\"\nmute_after = 9\nlog = \"\"\n";
        let (s, out) = carried(mine, server);
        assert_eq!(out.unwrap(), Vec::<String>::new());
        assert!(s.enabled.0);
        assert!(s.words.default_list && s.words.lists.is_empty());
        assert_eq!(s.punish.words.mute, 3);
        assert_eq!(s.log.0, "logs/mine.log");
    }

    #[test]
    fn no_section_carries_nothing_and_a_bad_one_changes_nothing() {
        let (s, out) = carried("", "[properties]\n");
        assert_eq!(out.unwrap(), Vec::<String>::new());
        assert!(s.enabled.0);
        let (s, out) = carried("", "[chat_filter]\nenabled = \"no\"\nmute_after = 1\n");
        assert!(out.is_err());
        assert!(s.enabled.0);
        assert_eq!(s.punish.words, crate::rules::score::Ladder::WORDS);
        // A mute that would last no time, as the old filter refused it too.
        let (_, out) = carried("", "[chat_filter]\nmute_after = 1\nmute_minutes = 0\n");
        assert!(out.is_err());
    }
}
