//! Lines with `&` colour codes, as plugins write them, made into chat text.

use mod_api::Text;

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

/// A template's pieces: each text and the colour before it (`&r` resets to none).
fn runs(template: &str) -> Vec<(Option<&'static str>, String)> {
    let mut out = Vec::new();
    let mut current = None;
    let mut text = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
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

/// `text` with each `{name}` replaced, in one pass: a value holding `{other}` or `&c` stays text.
fn fill(text: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let found = args.iter().find(|(name, _)| {
            rest[1..]
                .strip_prefix(name)
                .is_some_and(|after| after.starts_with('}'))
        });
        match found {
            Some((name, value)) => {
                out.push_str(value);
                rest = &rest[name.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn plain(template: &str, args: &[(&str, &str)]) -> String {
    runs(template)
        .iter()
        .map(|(_, text)| fill(text, args))
        .collect()
}

pub fn line(template: &str, args: &[(&str, &str)]) -> Text {
    let mut root = Text::literal("");
    for (colour, text) in runs(template) {
        let mut child = Text::literal(fill(&text, args));
        // Each run states its own colour and no italics, so item names aren't slanted.
        child.style.color = Some(colour.unwrap_or("white").to_owned());
        child.style.italic = Some(false);
        root = root.append(child);
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_stay_text_even_with_codes_and_braces() {
        assert_eq!(
            plain(
                "&a{player}: &f{message}",
                &[("player", "{message}"), ("message", "&cx")]
            ),
            "{message}: &cx"
        );
    }
}
