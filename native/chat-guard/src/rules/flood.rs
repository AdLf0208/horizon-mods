//! A character held down: runs longer than `max_repeat` are cut to it. Digits are left alone.

pub fn collapsed(text: &str, max_repeat: usize) -> Option<String> {
    let max_repeat = max_repeat.max(1);
    let mut out = String::with_capacity(text.len());
    let (mut last, mut run, mut cut) = (None, 0usize, false);
    for c in text.chars() {
        let folded = c.to_lowercase().next();
        run = if folded == last { run + 1 } else { 1 };
        last = folded;
        if run > max_repeat && !c.is_numeric() {
            cut = true;
        } else {
            out.push(c);
        }
    }
    cut.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_runs_are_cut_but_numbers_are_not() {
        assert_eq!(
            collapsed("nooooOOOooooo!!!!!!!!", 4).as_deref(),
            Some("noooo!!!!")
        );
        assert_eq!(collapsed("I have 10000000 coins", 4), None);
        assert_eq!(collapsed("cool book", 4), None);
    }
}
