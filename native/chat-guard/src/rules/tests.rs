// The test texts spell a slur the filter must refuse: that is what they test.
use super::*;

const NOW: i64 = 1_793_469_939_000;
const SECOND: i64 = 1000;

fn state(settings: &str, extra: &[(String, Action, String)]) -> State {
    let settings = Settings::parse(settings).unwrap();
    let lists = Lists::new(settings.words.default_list, extra);
    State::new(settings, lists)
}

fn reason(verdict: Verdict) -> Option<Reason> {
    match verdict {
        Verdict::Pass => None,
        Verdict::Rewrite { reason, .. } | Verdict::Block { reason, .. } => Some(reason),
    }
}

#[test]
fn a_slur_is_refused_everywhere_and_for_staff_too() {
    let mut s = state("", &[]);
    s.set_staff(2, true);
    for place in [
        Place::Chat,
        Place::Command,
        Place::Sign,
        Place::Book,
        Place::Anvil,
        Place::Name,
    ] {
        for player in [1, 2] {
            assert_eq!(
                check(&mut s, player, place, "n1gg3r", NOW),
                Verdict::Block {
                    reason: Reason::Slur,
                    score: 1
                },
                "{place:?}"
            );
        }
    }
    assert_eq!(check(&mut s, 1, Place::Chat, "hello", NOW), Verdict::Pass);
}

#[test]
fn a_burst_is_refused_past_the_bucket() {
    let mut s = state("", &[]);
    let lines = [
        "one apple",
        "two bears",
        "three cats",
        "four dogs",
        "five eels",
        "six foxes",
        "seven goats",
    ];
    let refused: Vec<Option<Reason>> = lines
        .iter()
        .map(|line| reason(check(&mut s, 1, Place::Chat, line, NOW)))
        .collect();
    assert_eq!(refused[..5], [None; 5]);
    assert_eq!(refused[5..], [Some(Reason::Rate); 2]);
    // Signs are not messages.
    assert_eq!(check(&mut s, 1, Place::Sign, "shop", NOW), Verdict::Pass);
    // Staff are not rated.
    s.set_staff(1, true);
    assert_eq!(check(&mut s, 1, Place::Chat, "more", NOW), Verdict::Pass);
}

#[test]
fn repeats_are_refused_alone_and_in_a_crowd() {
    let mut s = state("[rate]\nenabled = false", &[]);
    let line = "come to my amazing shop";
    for k in 0..2 {
        assert_eq!(check(&mut s, 1, Place::Chat, line, NOW + k), Verdict::Pass);
    }
    assert_eq!(
        reason(check(&mut s, 1, Place::Chat, line, NOW + 2)),
        Some(Reason::Repeat)
    );
    // A short line is anyone's to repeat.
    for player in 1..9 {
        assert_eq!(check(&mut s, player, Place::Chat, "gg", NOW), Verdict::Pass);
    }
    // The fourth player to say the same line is refused.
    let line = "everyone vote for the red team";
    for player in 10..13 {
        assert_eq!(check(&mut s, player, Place::Chat, line, NOW), Verdict::Pass);
    }
    assert_eq!(
        reason(check(&mut s, 13, Place::Chat, line, NOW)),
        Some(Reason::SameLine)
    );
}

#[test]
fn newcomers_wait_to_chat_and_to_link() {
    let mut s = state("[join]\nchat_seconds = 5\nlinks_seconds = 60", &[]);
    s.joined(1, NOW);
    assert_eq!(
        reason(check(&mut s, 1, Place::Chat, "hi", NOW + SECOND)),
        Some(Reason::JoinChat)
    );
    assert_eq!(
        check(&mut s, 1, Place::Chat, "hi", NOW + 5 * SECOND),
        Verdict::Pass
    );
    // An allowed address still waits for a newcomer.
    for place in [Place::Chat, Place::Sign] {
        assert_eq!(
            reason(check(
                &mut s,
                1,
                place,
                "see minecraft.net",
                NOW + 6 * SECOND
            )),
            Some(Reason::JoinLinks)
        );
    }
    assert_eq!(
        check(
            &mut s,
            1,
            Place::Chat,
            "see minecraft.net",
            NOW + 61 * SECOND
        ),
        Verdict::Pass
    );
    assert_eq!(
        check(
            &mut s,
            1,
            Place::Chat,
            "join bad (dot) com",
            NOW + 62 * SECOND
        ),
        Verdict::Block {
            reason: Reason::Ad,
            score: 1
        }
    );
}

#[test]
fn lock_and_slow_mode_refuse_without_a_hit() {
    let mut s = state("", &[]);
    s.locked = true;
    assert_eq!(
        check(&mut s, 1, Place::Chat, "hi", NOW),
        Verdict::Block {
            reason: Reason::Locked,
            score: 0
        }
    );
    s.locked = false;
    s.slow_seconds = 10;
    assert_eq!(check(&mut s, 1, Place::Chat, "hi", NOW), Verdict::Pass);
    assert_eq!(
        reason(check(&mut s, 1, Place::Command, "hi", NOW + 4 * SECOND)),
        Some(Reason::Slow(6))
    );
    assert_eq!(
        check(&mut s, 1, Place::Chat, "hi", NOW + 10 * SECOND),
        Verdict::Pass
    );
}

#[test]
fn chat_is_rewritten_where_a_command_is_sent_as_typed_or_not_at_all() {
    let mut s = state("[rate]\nenabled = false", &[]);
    assert_eq!(
        check(&mut s, 1, Place::Chat, "WHERE IS EVERYONE", NOW),
        Verdict::Rewrite {
            text: "where is everyone".into(),
            reason: Reason::Caps
        }
    );
    assert_eq!(
        check(&mut s, 1, Place::Command, "WHERE ARE YOU NOW", NOW),
        Verdict::Pass
    );
    assert_eq!(
        check(&mut s, 1, Place::Chat, "a\u{202E}bc", NOW),
        Verdict::Rewrite {
            text: "abc".into(),
            reason: Reason::Characters
        }
    );
    assert_eq!(
        check(&mut s, 1, Place::Command, "x\u{202E}yz", NOW),
        Verdict::Block {
            reason: Reason::Characters,
            score: 0
        }
    );
}

#[test]
fn the_servers_own_lists_block_censor_or_alert() {
    let extra = [
        ("no.txt".into(), Action::Block, "=bananas".into()),
        ("soft.txt".into(), Action::Censor, "=heck".into()),
        ("watch.txt".into(), Action::Alert, "=duping".into()),
    ];
    let mut s = state("[words]\ndefault_list = false", &extra);
    assert_eq!(
        reason(check(&mut s, 1, Place::Chat, "bananas", NOW)),
        Some(Reason::Word)
    );
    assert_eq!(
        check(&mut s, 1, Place::Chat, "oh heck no", NOW),
        Verdict::Rewrite {
            text: "oh *** no".into(),
            reason: Reason::Word
        }
    );
    assert_eq!(
        check(&mut s, 1, Place::Book, "oh heck no", NOW),
        Verdict::Block {
            reason: Reason::Word,
            score: 0
        }
    );
    // A name can't be rewritten, and a censor list doesn't refuse it either.
    assert_eq!(check(&mut s, 1, Place::Name, "heck", NOW), Verdict::Pass);
    assert_eq!(
        check(&mut s, 1, Place::Chat, "who is duping", NOW),
        Verdict::Pass
    );
    assert_eq!(s.lists.alert("who is duping"), Some("watch.txt"));
    // The built-in list is off here.
    assert_eq!(check(&mut s, 1, Place::Sign, "nigger", NOW), Verdict::Pass);
}

#[test]
fn the_example_config_is_the_defaults() {
    let example = Settings::parse(include_str!("../../examples/chat_guard.toml.example")).unwrap();
    assert_eq!(format!("{example:?}"), format!("{:?}", Settings::default()));
}
