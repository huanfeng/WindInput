use super::*;

const ALL: [Strength; 3] = [
    Strength::Conservative,
    Strength::Standard,
    Strength::Aggressive,
];

fn set(t: &NeighborTable, c: char) -> Vec<char> {
    let mut v: Vec<char> = t.of(c).collect();
    v.sort_unstable();
    v
}

// 钉住三档预设的取值：改任何一个数都会改变默认召回面，须同步设计文档 §5 与评测结论。
#[test]
fn presets_are_pinned() {
    let c = ProximityParams::preset(Strength::Conservative);
    assert_eq!(
        (c.radius, c.same_row_only, c.min_syllable_len, c.conflict),
        (1.05, true, 4, ConflictFilter::AnySplit)
    );
    assert_eq!(
        (
            c.sigma,
            c.anchor,
            c.max_alternates,
            c.max_touch_cost,
            c.takeover_margin
        ),
        (0.40, 0.60, 1, 2.0, 3.0)
    );
    let s = ProximityParams::preset(Strength::Standard);
    assert_eq!(
        (s.radius, s.same_row_only, s.min_syllable_len, s.conflict),
        (1.30, false, 3, ConflictFilter::AnySplit)
    );
    assert_eq!(
        (
            s.sigma,
            s.anchor,
            s.max_alternates,
            s.max_touch_cost,
            s.takeover_margin
        ),
        (0.45, 0.50, 2, 3.0, 2.0)
    );
    let a = ProximityParams::preset(Strength::Aggressive);
    assert_eq!(
        (a.radius, a.same_row_only, a.min_syllable_len, a.conflict),
        (1.30, false, 2, ConflictFilter::PureInitials)
    );
    assert_eq!(
        (
            a.sigma,
            a.anchor,
            a.max_alternates,
            a.max_touch_cost,
            a.takeover_margin
        ),
        (0.55, 0.35, 3, 4.0, 1.0)
    );
}

// 档位越高越宽：每个方向都单调，否则「调高一档反而少纠」。
#[test]
fn presets_widen_monotonically() {
    for w in ALL.windows(2) {
        let (lo, hi) = (ProximityParams::preset(w[0]), ProximityParams::preset(w[1]));
        assert!(lo.radius <= hi.radius);
        assert!(lo.same_row_only || !hi.same_row_only);
        assert!(lo.min_syllable_len >= hi.min_syllable_len);
        assert!(lo.sigma <= hi.sigma);
        assert!(lo.anchor >= hi.anchor);
        assert!(lo.max_alternates <= hi.max_alternates);
        assert!(lo.max_touch_cost <= hi.max_touch_cost);
        assert!(lo.takeover_margin >= hi.takeover_margin);
    }
}

// 预设本身都在有效范围内：`sanitized` 不得改动它们。
#[test]
fn presets_survive_sanitize() {
    for s in ALL {
        let p = ProximityParams::preset(s);
        assert_eq!(p.clone().sanitized(), p);
    }
}

// 越界与非有限值被夹回：NaN 半径会让所有比较为假、邻键表静默变空。
#[test]
fn sanitize_clamps_bad_values() {
    let p = ProximityParams {
        radius: f32::NAN,
        same_row_only: false,
        min_syllable_len: 0,
        conflict: ConflictFilter::AnySplit,
        sigma: 0.0,
        anchor: 7.0,
        max_alternates: 99,
        max_touch_cost: f32::INFINITY,
        takeover_margin: -1.0,
    }
    .sanitized();
    assert_eq!(p.radius, 1.30);
    assert_eq!(p.min_syllable_len, 2);
    assert_eq!(p.sigma, 0.2);
    assert_eq!(p.anchor, 1.0);
    assert_eq!(p.max_alternates, 4);
    assert_eq!(p.max_touch_cost, 3.0);
    assert_eq!(p.takeover_margin, 0.0);
}

// 保守档只认同行左右：与 libime 的邻键口径一致，是误纠最少的一档。
#[test]
fn conservative_is_same_row_left_right() {
    for g in [KeyGeometry::qwerty_physical(), KeyGeometry::qwerty_touch()] {
        let t = g.neighbors(&ProximityParams::preset(Strength::Conservative));
        assert_eq!(set(&t, 's'), vec!['a', 'd']);
        assert_eq!(set(&t, 'q'), vec!['w']);
        assert_eq!(set(&t, 'p'), vec!['o']);
        assert_eq!(set(&t, 'm'), vec!['n']);
        assert_eq!(set(&t, 'g'), vec!['f', 'h']);
    }
}

// 标准档带上斜上、斜下的键。两种错位下 s 的邻键不同，说明邻键表确实来自几何而非写死。
#[test]
fn standard_includes_diagonals_from_geometry() {
    let p = ProximityParams::preset(Strength::Standard);
    let touch = KeyGeometry::qwerty_touch().neighbors(&p);
    // 触屏上 z 在 s 正下方，x 已在一个键宽之外。
    assert_eq!(set(&touch, 's'), vec!['a', 'd', 'e', 'w', 'z']);
    assert_eq!(set(&touch, 'g'), vec!['f', 'h', 't', 'v', 'y']);
    let physical = KeyGeometry::qwerty_physical().neighbors(&p);
    assert_eq!(set(&physical, 's'), vec!['a', 'd', 'e', 'w', 'x', 'z']);
    // 实体键盘上 a 在 q 正下偏右，z 在其右下；触屏上 a 的下方是上档键，没有 z。
    assert_eq!(set(&physical, 'a'), vec!['q', 's', 'w', 'z']);
    assert_eq!(set(&touch, 'a'), vec!['q', 's', 'w']);
}

// 邻键关系对称，且近的排前：生成错拼时按这个顺序取。
#[test]
fn neighbors_are_symmetric_and_sorted() {
    for s in ALL {
        let g = KeyGeometry::qwerty_touch();
        let t = g.neighbors(&ProximityParams::preset(s));
        for c in 'a'..='z' {
            for n in t.of(c) {
                assert!(t.of(n).any(|b| b == c), "{c}->{n} 不对称（{s:?}）");
            }
            let d: Vec<f32> = t.scored(c).iter().map(|(_, d)| *d).collect();
            assert!(d.windows(2).all(|w| w[0] <= w[1]));
        }
    }
}

// 高档的邻键集包含低档的。
#[test]
fn higher_strength_keeps_lower_neighbors() {
    let g = KeyGeometry::qwerty_touch();
    for w in ALL.windows(2) {
        let lo = g.neighbors(&ProximityParams::preset(w[0]));
        let hi = g.neighbors(&ProximityParams::preset(w[1]));
        for c in 'a'..='z' {
            for n in lo.of(c) {
                assert!(hi.of(c).any(|b| b == n), "{c}->{n} 在高档丢了");
            }
        }
    }
}

// 自定义布局：任意排列都按几何出邻键，不依赖 QWERTY。
#[test]
fn custom_layout_uses_its_own_geometry() {
    // Dvorak 的中排。
    let g = KeyGeometry::from_rows(&[(0.0, "aoeuidhtns")]);
    let t = g.neighbors(&ProximityParams::preset(Strength::Standard));
    assert_eq!(set(&t, 'o'), vec!['a', 'e']);
    assert_eq!(set(&t, 'h'), vec!['d', 't']);
    assert_eq!(set(&t, 'a'), vec!['o']);
}

// 键尺寸不等、单位是像素的布局：距离按中位键尺寸归一，结果与单位无关。
#[test]
fn geometry_is_unit_independent() {
    let px = |c: &str, col: f32, row: f32| KeyBox {
        chars: c.to_string(),
        cx: 54.0 + col * 108.0,
        cy: 80.0 + row * 160.0,
        w: 108.0,
        h: 160.0,
    };
    let g = KeyGeometry::new(vec![
        px("q", 0.0, 0.0),
        px("w", 1.0, 0.0),
        px("e", 2.0, 0.0),
        px("a", 0.5, 1.0),
        px("s", 1.5, 1.0),
    ]);
    let t = g.neighbors(&ProximityParams::preset(Strength::Standard));
    assert_eq!(set(&t, 's'), vec!['a', 'e', 'w']);
    assert_eq!(set(&t, 'q'), vec!['a', 'w']);
}

// 一键多字符（九宫格）：同键的字符互不为邻键，相邻键的全部字符都是邻键。
#[test]
fn multi_char_keys() {
    let key = |c: &str, col: f32| KeyBox {
        chars: c.to_string(),
        cx: col + 0.5,
        cy: 0.5,
        w: 1.0,
        h: 1.0,
    };
    let g = KeyGeometry::new(vec![key("abc", 0.0), key("def", 1.0), key("ghi", 2.0)]);
    let t = g.neighbors(&ProximityParams::preset(Strength::Standard));
    assert_eq!(set(&t, 'a'), vec!['d', 'e', 'f']);
    assert_eq!(set(&t, 'e'), vec!['a', 'b', 'c', 'g', 'h', 'i']);
}

// 坏键被丢弃，空几何不出邻键也不崩。
#[test]
fn bad_keys_are_dropped() {
    let g = KeyGeometry::new(vec![
        KeyBox {
            chars: "a".into(),
            cx: f32::NAN,
            cy: 0.0,
            w: 1.0,
            h: 1.0,
        },
        KeyBox {
            chars: "b".into(),
            cx: 0.0,
            cy: 0.0,
            w: 0.0,
            h: 1.0,
        },
    ]);
    assert!(g.is_empty());
    assert!(
        g.neighbors(&ProximityParams::preset(Strength::Standard))
            .is_empty()
    );
    assert!(
        g.touch_alternates(0, 0.0, 0.0, &ProximityParams::preset(Strength::Standard))
            .is_empty()
    );
}

fn touch() -> (KeyGeometry, usize, usize, usize) {
    let g = KeyGeometry::qwerty_touch();
    let (s, d, a) = (
        g.key_of('s').unwrap(),
        g.key_of('d').unwrap(),
        g.key_of('a').unwrap(),
    );
    (g, s, d, a)
}

// 锚定区：触点在名义键中心附近时不给备选键，打得准的键不被纠。
#[test]
fn anchor_zone_yields_no_alternates() {
    let (g, s, _, _) = touch();
    for st in ALL {
        let p = ProximityParams::preset(st);
        let k = &g.keys()[s];
        assert!(g.touch_alternates(s, k.cx, k.cy, &p).is_empty());
        let edge = k.cx + k.w * 0.5 * p.anchor * 0.99;
        assert!(g.touch_alternates(s, edge, k.cy, &p).is_empty());
    }
}

// 触点压在 s / d 的交界上：d 是首个备选，代价接近 0；越靠近 s 中心代价越高。
#[test]
fn touch_cost_grows_toward_nominal_center() {
    let (g, s, d, _) = touch();
    let p = ProximityParams::preset(Strength::Standard);
    let k = &g.keys()[s];
    let on_border = g.touch_alternates(s, k.cx + 0.5, k.cy, &p);
    assert_eq!(on_border[0].key, d);
    assert!(on_border[0].cost < 1e-4);
    let inner = g.touch_alternates(s, k.cx + 0.3, k.cy, &p);
    assert_eq!(inner[0].key, d);
    assert!(inner[0].cost > on_border[0].cost);
    // (0.7² − 0.3²) / (2 × 0.45²)
    assert!((inner[0].cost - 0.4 / 0.405).abs() < 1e-3);
}

// 偏向哪边就给哪边的键：偏右给 d 不给 a。
#[test]
fn touch_alternates_follow_direction() {
    let (g, s, d, a) = touch();
    let p = ProximityParams::preset(Strength::Standard);
    let k = &g.keys()[s];
    let right = g.touch_alternates(s, k.cx + 0.4, k.cy, &p);
    assert_eq!(right[0].key, d);
    assert!(right.iter().all(|t| t.key != a));
    let left = g.touch_alternates(s, k.cx - 0.4, k.cy, &p);
    assert_eq!(left[0].key, a);
}

// σ 越大同一触点的代价越低；备选数与代价上限按档收放。
#[test]
fn touch_params_take_effect() {
    let (g, s, _, _) = touch();
    let k = &g.keys()[s];
    let (x, y) = (k.cx + 0.35, k.cy - 0.3);
    let mut prev = f32::INFINITY;
    for st in ALL {
        let p = ProximityParams {
            anchor: 0.0,
            max_touch_cost: 8.0,
            max_alternates: 4,
            ..ProximityParams::preset(Strength::Standard)
        };
        let p = ProximityParams {
            sigma: ProximityParams::preset(st).sigma,
            ..p
        };
        let cost = g.touch_alternates(s, x, y, &p)[0].cost;
        assert!(cost < prev);
        prev = cost;
    }
    for st in ALL {
        let p = ProximityParams::preset(st);
        let alts = g.touch_alternates(s, x, y, &p);
        assert!(alts.len() <= p.max_alternates);
        assert!(alts.iter().all(|t| t.cost <= p.max_touch_cost));
        assert!(alts.windows(2).all(|w| w[0].cost <= w[1].cost));
    }
}

// 保守档的触点备选同样只在同行：上下偏不给上一行的键。
#[test]
fn conservative_touch_stays_in_row() {
    let (g, s, _, _) = touch();
    let p = ProximityParams::preset(Strength::Conservative);
    let k = &g.keys()[s];
    assert!(g.touch_alternates(s, k.cx, k.cy - 0.49, &p).is_empty());
}

// 坐标非有限或键下标越界时不给备选，不崩。
#[test]
fn touch_rejects_bad_input() {
    let (g, s, _, _) = touch();
    let p = ProximityParams::preset(Strength::Standard);
    assert!(g.touch_alternates(s, f32::NAN, 0.0, &p).is_empty());
    assert!(g.touch_alternates(999, 0.0, 0.0, &p).is_empty());
}
