//! A message mostly in capitals is sent in lower case.

/// The message in lower case when it has at least `min_letters` letters with case, more than
/// `max_percent` of them capitals.
pub fn lowered(text: &str, min_letters: usize, max_percent: u32) -> Option<String> {
    let (mut upper, mut cased) = (0usize, 0usize);
    for c in text.chars() {
        if c.is_uppercase() {
            upper += 1;
            cased += 1;
        } else if c.is_lowercase() {
            cased += 1;
        }
    }
    (cased >= min_letters.max(1) && upper * 100 > cased * max_percent as usize)
        .then(|| text.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_shouted_message_is_lowered() {
        assert_eq!(
            lowered("WHERE IS EVERYONE", 10, 70).as_deref(),
            Some("where is everyone")
        );
        assert_eq!(lowered("OK GG", 10, 70), None);
        assert_eq!(lowered("Meet me at Spawn, Bob", 10, 70), None);
        assert_eq!(lowered("привет всем в игре 123", 10, 70), None);
    }
}
