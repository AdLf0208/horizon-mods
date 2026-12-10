//! `messages.toml`'s lines and prefixes, with `&` colour codes as plugins write them, made into chat text.

use mod_api::Text;

/// The colour a `&` code names, or None for a code that isn't a colour.
fn colour(code: char) -> Option<&'static str> {
    Some(match code.to_ascii_lowercase() {
        '0' => "black",
        '1' => "dark_blue",
        '2' => "dark_green",
        '3' => "dark_aqua",
        '4' => "dark_red",
        '5' => "dark_purple",
        '6' => "gold",
        '7' => "gray",
        '8' => "dark_gray",
        '9' => "blue",
        'a' => "green",
        'b' => "aqua",
        'c' => "red",
        'd' => "light_purple",
        'e' => "yellow",
        'f' => "white",
        _ => return None,
    })
}

/// Text a player wrote, made safe to put in a line: its `&`s show as they are, not as colours.
pub fn escape(text: &str) -> String {
    text.replace('&', "&&")
}

/// The runs of one line: each piece of text and the colour before it (`r` resets to none).
pub fn runs(line: &str) -> Vec<(Option<&'static str>, String)> {
    let mut out: Vec<(Option<&'static str>, String)> = Vec::new();
    let mut current = None;
    let mut text = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' && chars.peek() == Some(&'&') {
            // `&&` is a literal `&`, which `escape` writes for text that isn't the author's.
            chars.next();
            text.push('&');
            continue;
        }
        if c == '&'
            && let Some(&next) = chars.peek()
            && (colour(next).is_some() || next.eq_ignore_ascii_case(&'r'))
        {
            chars.next();
            if !text.is_empty() {
                out.push((current, std::mem::take(&mut text)));
            }
            current = colour(next);
            continue;
        }
        text.push(c);
    }
    if !text.is_empty() {
        out.push((current, text));
    }
    out
}

/// The line without its codes, for the console.
pub fn plain(line: &str) -> String {
    runs(line).into_iter().map(|(_, text)| text).collect()
}

/// One chat line.
pub fn line(line: &str) -> Text {
    let mut root = Text::literal("");
    for (colour, text) in runs(line) {
        let mut child = Text::literal(text);
        // Each run states its own colour, so one doesn't inherit the last.
        child.style.color = Some(colour.unwrap_or("white").to_owned());
        root = root.append(child);
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_split_a_line_into_coloured_runs() {
        assert_eq!(
            runs("&3Block Log &7| hi & bye"),
            [
                (Some("dark_aqua"), "Block Log ".to_owned()),
                (Some("gray"), "| hi & bye".to_owned())
            ]
        );
        assert_eq!(plain("&cNo &rway"), "No way");
    }

    #[test]
    fn escaped_text_shows_its_ampersands_and_never_colours() {
        let reason = "&4red &&c& &r";
        assert_eq!(
            plain(&format!("&7Reason: &f{}", escape(reason))),
            "Reason: &4red &&c& &r"
        );
        assert_eq!(
            runs(&format!("&7{}", escape("&4x"))),
            [(Some("gray"), "&4x".to_owned())]
        );
    }
}
