use super::*;
use crate::xray::Dimension::Overworld;

const AIR: &str = "minecraft:air";
const STONE: &str = "minecraft:stone";
const DIAMOND: &str = "minecraft:diamond_ore";
const WALL: Block = [1, 0, 0];

fn inspect(cells: &[(Block, &'static str)]) -> Option<probe::Choice> {
    probe::inspect(Overworld, WALL, STONE, |p| {
        if p == WALL || p == [0, 0, 0] {
            return Some(AIR);
        }
        Some(
            cells
                .iter()
                .find(|(q, _)| *q == p)
                .map_or(STONE, |&(_, id)| id),
        )
    })
}

#[test]
fn an_exposed_diamond_does_not_displace_a_sealed_coal_comparison() {
    let choice = inspect(&[
        ([2, 0, 0], "minecraft:coal_ore"),
        ([-5, 0, 0], DIAMOND),
        ([-5, 1, 1], AIR),
    ])
    .unwrap();
    assert_eq!(choice.ore, Ore::Coal);
    assert!(choice.chosen);
}

#[test]
fn the_same_vein_counts_against_the_miner_when_behind_another_wall() {
    for target in [[4, 1, 0], [-4, 1, 0], [0, 1, 4], [0, 1, -4]] {
        let c = inspect(&[(target, DIAMOND)]).unwrap();
        assert_eq!(c.arms, 4);
        assert_eq!(c.chosen, target[0] == 4);
    }
    let mixed = inspect(&[([3, 0, 0], "minecraft:coal_ore"), ([0, 0, -6], DIAMOND)]).unwrap();
    assert_eq!(mixed.ore, Ore::Diamond);
    assert!(!mixed.chosen);
}

#[test]
fn no_comparison_for_ties_exposed_seams_missing_terrain_or_a_lone_wall() {
    let ore = ([4, 0, 0], DIAMOND);
    assert!(inspect(&[ore, ([0, 0, 4], DIAMOND)]).is_none());
    assert!(inspect(&[ore, ([5, 1, 1], DIAMOND), ([6, 1, 1], AIR)]).is_none());
    assert!(inspect(&[ore, ([-1, 0, 0], AIR), ([0, 0, 1], AIR), ([0, 0, -1], AIR)]).is_none());
    assert!(
        probe::inspect(Overworld, WALL, STONE, |p| match p {
            [0, 0, 0] => Some(AIR),
            [4, 0, 0] => Some(DIAMOND),
            [5, 0, 0] => None,
            _ => Some(STONE),
        })
        .is_none()
    );
}

#[test]
fn a_side_wall_decision_can_follow_a_pass_without_counting_a_vein_twice() {
    let c = inspect(&[([0, 0, -1], AIR), ([5, 0, 0], DIAMOND)]).unwrap();
    assert!(c.side && c.chosen);
    assert!(
        !inspect(&[([-1, 0, 0], AIR), ([5, 0, 0], DIAMOND)])
            .unwrap()
            .side
    );
    let mut data = XrayState::default();
    let mut test = Example {
        dim: Overworld,
        time: 42,
        wall: WALL,
        ore: c.ore,
        arms: c.arms,
        side: false,
        chosen: false,
    };
    assert!(record(&mut data, 1, "Alex", test.clone(), &c.vein));
    test.chosen = true;
    test.side = true;
    assert!(record(&mut data, 1, "Alex", test.clone(), &c.vein));
    assert!(!record(&mut data, 1, "Alex", test, &c.vein));
    let r = &data.record(1).unwrap().decisions;
    assert_eq!((r.score.all.wins, r.score.all.trials), (0, 1));
    assert_eq!((r.side.all.wins, r.side.all.trials), (1, 1));
}

#[test]
fn each_next_bet_preserves_the_null_bound_even_after_switches() {
    let mut s = score::Score::default();
    for i in 0..400 {
        let ore = if i % 3 == 0 { Ore::Coal } else { Ore::Diamond };
        for (arms, p) in [(2, 0.6), (3, 3. / 7.), (4, 1. / 3.)] {
            let mut up = s.clone();
            let mut down = s.clone();
            up.observe(ore, arms, true);
            down.observe(ore, arms, false);
            let before = s.bits().exp2();
            let after = p * up.bits().exp2() + (1. - p) * down.bits().exp2();
            assert!(after <= before * (1. + 1e-12));
            assert!(down.bits() <= s.bits() + 1e-12);
        }
        s.observe(ore, 2 + (i % 3) as u8, i % 45 < 20);
    }
}

#[test]
fn late_bursts_can_cross_review_while_repeated_misses_do_not_reset_the_test() {
    let mut report = Report::default();
    for i in 0..1000 {
        report.score.observe(Ore::Diamond, 3, i % 3 == 0);
    }
    assert!(!report.review());
    for _ in 0..8 {
        for _ in 0..18 {
            report.score.observe(Ore::Diamond, 3, true);
        }
        for _ in 0..30 {
            report.score.observe(Ore::Diamond, 3, false);
        }
    }
    assert!(report.review());
    let saved = report.score.peak_bits;
    for _ in 0..100 {
        report.score.observe(Ore::Diamond, 3, false);
    }
    assert_eq!(report.score.peak_bits, saved);
    assert_eq!(report.score.all.trials, 1484);
}

#[test]
fn placement_deduplication_and_scores_survive_a_restart() {
    let mut data: XrayState = serde_json::from_str(r#"{"players":{"a":{"name":"Old"}}}"#).unwrap();
    assert!(data.players["a"].decisions.empty());
    let example = Example {
        dim: Overworld,
        time: 42,
        wall: WALL,
        ore: Ore::Diamond,
        chosen: true,
        side: false,
        arms: 3,
    };
    data.aim_placed.insert((Overworld, [5, 0, 0]));
    assert!(!record(
        &mut data,
        2,
        "Bob",
        example.clone(),
        &[[4, 0, 0], [5, 0, 0]]
    ));
    for n in 0..40 {
        assert!(record(&mut data, 1, "Alex", example.clone(), &[[n, 0, 8]]));
    }
    let mut saved: XrayState = serde_json::from_slice(&serde_json::to_vec(&data).unwrap()).unwrap();
    assert!(!record(&mut saved, 2, "Bob", example, &[[39, 0, 8]]));
    let report = &saved.record(1).unwrap().decisions;
    assert!(report.review());
    assert_eq!(report.recent.len(), 3);
    assert_eq!(report.score.all.trials, 40);
    assert!(saved.reset(1));
    assert!(saved.record(1).is_none());
}
