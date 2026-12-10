//! The word list and its matcher, in the list format of Horizon's `data/slurs.txt`.
//!
//! Ported from Horizon's `horizon-chat-filter` (`src/lib.rs`), LGPL-3.0-or-later,
//! Copyright (C) the Horizon contributors.

use super::normalize::{self, Run, Text};

/// The list built into the mod.
pub use super::slurs::DEFAULT_WORDS;

/// How an entry of the list matches.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// Inside a longer word too.
    Embedded,
    /// Only as a whole word.
    Whole,
    /// Inside a word, or spread over several words from the start of one.
    Spread,
}

#[derive(Debug)]
struct Entry {
    runs: Vec<Run>,
    kind: Kind,
}

/// A word list, compiled: each entry's letters as runs, indexed by first letter.
#[derive(Debug)]
pub struct Filter {
    entries: Vec<Entry>,
    by_first: [Vec<usize>; 27],
    /// Words never matched: exact (`false`) or as a prefix (`true`).
    allowed: Vec<(Vec<Run>, bool)>,
}

impl Filter {
    /// Compiles a list in `data/slurs.txt`'s format.
    pub fn new(list: &str) -> Self {
        let mut f = Filter {
            entries: Vec::new(),
            by_first: Default::default(),
            allowed: Vec::new(),
        };
        for line in list.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(word) = line.strip_prefix('!') {
                let (word, prefix) = match word.strip_suffix('*') {
                    Some(w) => (w, true),
                    None => (word, false),
                };
                // An allow entry with no letters would allow every word (an empty prefix).
                let runs = normalize::word(word);
                if !runs.is_empty() {
                    f.allowed.push((runs, prefix));
                }
                continue;
            }
            let (kind, word) = match line.as_bytes()[0] {
                b'=' => (Kind::Whole, &line[1..]),
                b'~' => (Kind::Spread, &line[1..]),
                _ => (Kind::Embedded, line),
            };
            let runs = normalize::word(word);
            let Some(first) = runs.first() else {
                continue;
            };
            f.by_first[usize::from(first.letter)].push(f.entries.len());
            f.entries.push(Entry { runs, kind });
        }
        f
    }

    /// The number of blocked entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether `text` holds a word of the list.
    pub fn matches(&self, text: &str) -> bool {
        let t = Text::new(text);
        let runs = &t.runs;
        for &(start, end) in t.words.iter().chain(&t.spaced) {
            if self.word_hits(&runs[start..end]) {
                return true;
            }
        }
        // Spread entries over the whole text, from the start of a word, across at least two.
        for (w, &at) in t.joined_at.iter().enumerate() {
            for &e in &self.by_first[usize::from(t.joined[at].letter)] {
                let e = &self.entries[e];
                if e.kind == Kind::Spread
                    && fits(&e.runs, &t.joined[at..], false)
                    && t.spans_words(w, e.runs.len())
                {
                    return true;
                }
            }
        }
        false
    }

    /// `text` with every word that holds a listed one replaced by `***`; None when it holds none.
    /// A match spread over several words has no single word to replace: the whole text is.
    pub fn censor(&self, text: &str) -> Option<String> {
        if !self.matches(text) {
            return None;
        }
        let mut out = String::with_capacity(text.len());
        for piece in text.split_inclusive(char::is_whitespace) {
            let word = piece.trim_end();
            if !word.is_empty() && self.matches(word) {
                out.push_str("***");
                out.push_str(&piece[word.len()..]);
            } else {
                out.push_str(piece);
            }
        }
        Some(if self.matches(&out) {
            "***".into()
        } else {
            out
        })
    }

    /// Whether one word holds a listed one, after what the allow entries excuse. Allow entries and
    /// whole-word blocks are tied to the word as it was written, from its first run to its last.
    fn word_hits(&self, word: &[Run]) -> bool {
        // A whole word that is allowed is excused, whatever a prefix would leave of it.
        if self
            .allowed
            .iter()
            .any(|(a, prefix)| !*prefix && fits(a, word, true))
        {
            return false;
        }
        // The longest allowed prefix that starts the word covers the most: what it leaves is
        // scanned once, and text a shorter prefix would leave but this one covers is not flagged.
        let longest = self
            .allowed
            .iter()
            .filter(|(a, prefix)| *prefix && fits(a, word, false))
            .map(|(a, _)| a.len())
            .max();
        if let Some(covered) = longest {
            // It excuses what it matches, with every repeat of its last letter. What is left is
            // scanned for blocked words inside it: a whole-word block never matches it (it is
            // part of a longer word), and no allow entry applies to it (it is no word of its own).
            return self.embedded_hit(&word[covered..]);
        }
        for at in 0..word.len() {
            for &e in &self.by_first[usize::from(word[at].letter)] {
                let e = &self.entries[e];
                let whole = e.kind == Kind::Whole;
                if (!whole || at == 0) && fits(&e.runs, &word[at..], whole) {
                    return true;
                }
            }
        }
        false
    }

    /// Whether `runs`, the end of a longer word, hold a blocked word inside them.
    fn embedded_hit(&self, runs: &[Run]) -> bool {
        (0..runs.len()).any(|at| {
            self.by_first[usize::from(runs[at].letter)]
                .iter()
                .map(|&e| &self.entries[e])
                .any(|e| e.kind != Kind::Whole && fits(&e.runs, &runs[at..], false))
        })
    }
}

/// Whether `entry`'s runs start `runs` (are all of it with `whole`): the same letters, each at least
/// as many times as the entry has it.
fn fits(entry: &[Run], runs: &[Run], whole: bool) -> bool {
    if runs.len() < entry.len() || (whole && runs.len() != entry.len()) {
        return false;
    }
    entry
        .iter()
        .zip(runs)
        .all(|(e, r)| e.letter == r.letter && r.count >= e.count)
}

#[cfg(test)]
mod tests;
