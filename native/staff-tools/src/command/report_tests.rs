use super::*;

#[test]
fn one_report_collects_every_crossing_and_respects_the_configured_threshold() {
    let mut rec = crate::xray::PlayerRecord::default();
    rec.nether.max_cusum = 12.0;
    rec.decisions.score.peak_bits = crate::decision::REVIEW_BITS + 1.0;
    assert_eq!(
        review_reasons(&rec, 12.0, 0),
        ["frequent buried finds", "wall choices"]
    );
    assert_eq!(review_reasons(&rec, 15.0, 0), ["wall choices"]);
}

#[test]
fn a_single_find_has_detail_without_becoming_a_review() {
    let mut rec = crate::xray::PlayerRecord::default();
    assert!(mining_details(&rec, 0).is_empty());
    rec.aim.finds.insert(crate::aim::Ore::Coal, 1);
    let lines = mining_details(&rec, 0);
    assert_eq!(lines.len(), 1);
    assert!(matches!(lines[0].style.hover, Some(TextHover::Text(_))));
    assert!(review_reasons(&rec, 15.0, 0).is_empty());
}
