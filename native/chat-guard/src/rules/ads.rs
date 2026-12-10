//! Server addresses: IPs and domains, written plainly or with the usual disguises (`dot`, `(.)`,
//! spaced dots, full-width characters).

/// Spellings of a dot.
const DOTS: &[&str] = &[
    "(dot)", "[dot]", "{dot}", "<dot>", "(punkt)", "(point)", "(.)", "[.]", "{.}", " dot ", " . ",
];

/// Lower case, full-width characters as ASCII, invisible characters gone and disguised dots as `.`.
fn plain(text: &str) -> String {
    let mut s: String = text
        .chars()
        .filter(|c| !matches!(u32::from(*c), 0xAD | 0x200B..=0x200F | 0x2060..=0x2064 | 0xFEFF))
        .map(|c| match u32::from(c) {
            u @ 0xFF01..=0xFF5E => char::from((u - 0xFEE0) as u8),
            0x3002 => '.',
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .collect();
    // A bracketed dot keeps the spaces around it until `" . "` takes them.
    for dot in DOTS {
        s = s.replace(dot, if dot.starts_with(' ') { "." } else { " . " });
    }
    s.replace("  . ", " . ")
        .replace(" .  ", " . ")
        .replace(" . ", ".")
}

/// `a.b.c.d` with each part 0..=255, alone or with a port.
fn ip(token: &str) -> Option<&str> {
    let host = token.split(':').next()?.trim_matches('.');
    let parts: Vec<&str> = host.split('.').collect();
    (parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 3
                && p.bytes().all(|b| b.is_ascii_digit())
                && p.parse::<u8>().is_ok()
        }))
    .then_some(host)
}

/// A host name whose last label is one of `tlds`.
fn domain<'a>(token: &'a str, tlds: &[String]) -> Option<&'a str> {
    let host = token.split(':').next()?.trim_matches(['.', '-']);
    let mut labels = host.split('.');
    let last = labels.next_back()?;
    let rest: Vec<&str> = labels.collect();
    (!rest.is_empty()
        && rest.iter().all(|label| !label.is_empty())
        && tlds.iter().any(|tld| tld == last))
    .then_some(host)
}

/// The addresses in `text`, as they read once the disguises are undone.
pub fn find(text: &str, tlds: &[String]) -> Vec<String> {
    plain(text)
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-' | ':')))
        .filter_map(|token| ip(token).or_else(|| domain(token, tlds)).map(str::to_owned))
        .collect()
}

/// Whether `address` is on the allow list: itself, or a subdomain of an entry.
pub fn allowed(address: &str, allow: &[String]) -> bool {
    allow.iter().any(|entry| {
        let entry = entry.trim().trim_matches('.').to_lowercase();
        !entry.is_empty()
            && (address == entry
                || address
                    .strip_suffix(&entry)
                    .is_some_and(|head| head.ends_with('.')))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tlds() -> Vec<String> {
        ["com", "net", "gg", "org"].map(String::from).to_vec()
    }

    #[test]
    fn plain_and_disguised_addresses_are_found() {
        for text in [
            "join play.example.net now",
            "join PLAY.EXAMPLE.NET:25565",
            "example (dot) com",
            "example[.]com",
            "example dot gg",
            "play . example . net",
            "ｅｘａｍｐｌｅ．ｃｏｍ",
            "exa\u{200b}mple.com",
            "http://example.org/x",
            "ip is 203.0.113.7:25565",
            "203 . 0 . 113 . 7",
            "203(.)0(.)113(.)7",
        ] {
            assert!(!find(text, &tlds()).is_empty(), "{text:?}");
        }
    }

    #[test]
    fn ordinary_talk_holds_no_address() {
        for text in [
            "I am on 1.21.4 now",
            "that costs 3.50",
            "wait... what",
            "I won. Next round",
            "x 100 y 64 z -200",
            "e.g. a furnace",
            "999.999.999.999",
            "my base. come see",
        ] {
            assert_eq!(find(text, &tlds()), Vec::<String>::new(), "{text:?}");
        }
    }

    #[test]
    fn the_allow_list_covers_subdomains_only() {
        let allow = vec!["minecraft.net".to_owned()];
        assert!(allowed("minecraft.net", &allow));
        assert!(allowed("www.minecraft.net", &allow));
        assert!(!allowed("notminecraft.net", &allow));
        assert!(!allowed("minecraft.net.evil.com", &allow));
    }
}
