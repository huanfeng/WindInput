use super::*;

fn tier() -> WeightTier {
    // 下锚 100、中位 1000、P99 8000、最大 9999（五笔量级）
    WeightTier::from_anchors(100, 1000, 8000, 9999).unwrap()
}

#[test]
fn anchors_map_exactly() {
    let t = tier();
    assert_eq!(t.to_scheme(1), 100);
    assert_eq!(t.to_scheme(TIER_MID), 1000);
    assert_eq!(t.to_scheme(TIER_TOP), 8000);
}

#[test]
fn non_positive_tier_sinks_to_zero() {
    let t = tier();
    assert_eq!(t.to_scheme(0), 0);
    assert_eq!(t.to_scheme(-5), 0);
}

#[test]
fn above_top_goes_beyond_p99_capped_at_max() {
    let t = tier();
    let a = t.to_scheme(TIER_TOP + 1);
    assert!((8000..=9999).contains(&a), "{a}");
    assert_eq!(t.to_scheme(i32::MAX), 9999);
    assert!(t.to_scheme(15000) > a);
}

#[test]
fn mapping_is_monotonic() {
    let t = tier();
    let mut prev = 0;
    for x in (0..=20000).step_by(37) {
        let w = t.to_scheme(x);
        assert!(w >= prev, "tier {x}: {w} < {prev}");
        prev = w;
    }
}

#[test]
fn default_tier_is_below_median() {
    let t = tier();
    let d = t.to_scheme(TIER_DEFAULT);
    assert!(d > 100 && d < 1000, "{d}");
}

#[test]
fn from_weights_uses_positive_values_only() {
    // 0 与负数是「无权重 / 沉底」，不进分布
    let mut ws: Vec<i32> = (1..=1000).collect();
    ws.extend([0, 0, -3]);
    let t = WeightTier::from_weights(ws).unwrap();
    // 1..=1000 的 P5 / 中位 / P99（四舍五入取下标）
    assert_eq!(t.to_scheme(1), 51);
    assert_eq!(t.to_scheme(TIER_MID), 501);
    assert_eq!(t.to_scheme(TIER_TOP), 990);
}

#[test]
fn from_weights_rejects_degenerate_distributions() {
    assert!(WeightTier::from_weights(Vec::<i32>::new()).is_none());
    assert!(WeightTier::from_weights(vec![0; 100]).is_none());
    // 全同权：无从分档
    assert!(WeightTier::from_weights(vec![7; 100]).is_none());
    // 太少：分位数没有意义
    assert!(WeightTier::from_weights(1..=10).is_none());
}

#[test]
fn flat_upper_half_still_monotonic() {
    // 中位 = P99（头部扁平）时不除零，高半段落在中位
    let t = WeightTier::from_anchors(10, 500, 500, 500).unwrap();
    assert_eq!(t.to_scheme(TIER_TOP), 500);
    assert_eq!(t.to_scheme(15000), 500);
}

#[test]
fn fingerprint_changes_with_anchors() {
    let a = WeightTier::from_anchors(10, 500, 900, 1000).unwrap();
    let b = WeightTier::from_anchors(10, 501, 900, 1000).unwrap();
    assert_ne!(a.fingerprint(), b.fingerprint());
}

#[test]
fn pinyin_scale_large_values() {
    // 拼音原始词频量级：中位 200、P99 5 万、最大 2000 万
    let t = WeightTier::from_anchors(3, 200, 50_000, 20_000_000).unwrap();
    assert_eq!(t.to_scheme(TIER_MID), 200);
    assert_eq!(t.to_scheme(TIER_TOP), 50_000);
    assert!(t.to_scheme(19999) <= 20_000_000);
}
