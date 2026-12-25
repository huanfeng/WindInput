use super::*;

fn alt(ch: char, cost: f32) -> Vec<TouchAlt> {
    vec![TouchAlt { ch, cost }]
}

fn typed(tape: &mut TouchTape, s: &str, alts: &[(usize, char, f32)]) {
    let mut buf = String::new();
    for (i, c) in s.chars().enumerate() {
        let a = alts
            .iter()
            .filter(|(at, _, _)| *at == i)
            .map(|&(_, ch, cost)| TouchAlt { ch, cost })
            .collect();
        tape.note(c, a);
        buf.push(c);
        assert!(tape.reconcile(&buf));
    }
}

// 逐键追加：证据跟着缓冲走，改写指向对的位置。
#[test]
fn append_keeps_alignment() {
    let mut t = TouchTape::default();
    typed(&mut t, "gao", &[(0, 'h', 0.2)]);
    assert_eq!(t.len(), 3);
    let rw = t.rewrites(2);
    assert_eq!(rw.len(), 1);
    assert_eq!(apply("gao", &rw[0]), "hao");
}

// 同一缓冲反复对账不改变证据：翻页扩容会用同一串再转换一次。
#[test]
fn reconcile_is_idempotent() {
    let mut t = TouchTape::default();
    typed(&mut t, "gao", &[(0, 'h', 0.2)]);
    for _ in 0..3 {
        assert!(t.reconcile("gao"));
    }
    assert_eq!(t.rewrites(4).len(), 1);
}

// 退格从末尾删，被删键的证据随之丢掉；重打时用新的那次触点。
#[test]
fn backspace_truncates() {
    let mut t = TouchTape::default();
    typed(&mut t, "gao", &[(2, 'p', 0.1)]);
    assert!(t.reconcile("ga"));
    assert!(t.rewrites(4).is_empty());
    t.note('o', Vec::new());
    assert!(t.reconcile("gao"));
    assert!(t.rewrites(4).is_empty());
}

// 分段上屏吃掉开头：剩下的键证据仍在，位置前移。
#[test]
fn partial_commit_drops_front() {
    let mut t = TouchTape::default();
    typed(&mut t, "nigao", &[(2, 'h', 0.3)]);
    assert!(t.reconcile("gao"));
    let rw = t.rewrites(4);
    assert_eq!((rw[0].at, rw[0].ch), (0, 'h'));
}

// 不相干的串（别的转换调用、中间编辑）不给证据，也不毁掉正在用的。
#[test]
fn unrelated_buffer_is_ignored() {
    let mut t = TouchTape::default();
    typed(&mut t, "gao", &[(0, 'h', 0.2)]);
    assert!(!t.reconcile("xyzw"));
    assert!(!t.reconcile("gbo"));
    assert!(t.reconcile("gao"));
    assert_eq!(t.rewrites(4).len(), 1);
}

// 新一轮组码从头计：上一轮的证据不带过来。
#[test]
fn new_composition_resets() {
    let mut t = TouchTape::default();
    typed(&mut t, "gao", &[(0, 'h', 0.2)]);
    t.note('n', alt('m', 0.5));
    assert!(t.reconcile("n"));
    assert_eq!(t.len(), 1);
    assert_eq!(t.rewrites(4)[0].ch, 'm');
}

// 追加的字符与报上来的对不上（实体键盘插进来一个键）：这一位当作没有备选。
#[test]
fn mismatched_pending_gives_no_alts() {
    let mut t = TouchTape::default();
    typed(&mut t, "ga", &[]);
    t.note('o', alt('p', 0.1));
    assert!(t.reconcile("gax"));
    assert!(t.rewrites(4).is_empty());
}

// 改写按代价升序取前几处，同代价时靠后的键在前。
#[test]
fn rewrites_are_cheapest_first() {
    let mut t = TouchTape::default();
    typed(
        &mut t,
        "gaoxing",
        &[(0, 'h', 0.9), (3, 'c', 0.1), (5, 'm', 0.1), (6, 'f', 2.0)],
    );
    let rw = t.rewrites(2);
    assert_eq!(
        rw.iter().map(|r| (r.at, r.ch)).collect::<Vec<_>>(),
        [(5, 'm'), (3, 'c')]
    );
}

// 缓冲清空（不经转换）后又打同一个键：用新的触点，不沿用上一轮那个键的证据。
#[test]
fn retyped_first_key_after_clear_uses_new_touch() {
    let mut t = TouchTape::default();
    typed(&mut t, "g", &[(0, 'h', 0.2)]);
    t.note('g', Vec::new());
    assert!(t.reconcile("g"));
    assert!(t.rewrites(4).is_empty());
    t.note('a', Vec::new());
    assert!(t.reconcile("ga"));
    assert_eq!(t.len(), 2);
}

fn typed_at(tape: &mut TouchTape, buf: &mut String, c: char, dx: f32) {
    tape.note_at(c, Vec::new(), Some((dx, 0.0)));
    buf.push(c);
    assert!(tape.reconcile(buf));
}

// 落点样本只在按键随上屏离开缓冲时交出来：新一轮开始、或从开头被切走。
#[test]
fn samples_graduate_when_keys_leave_by_commit() {
    let mut t = TouchTape::default();
    let mut buf = String::new();
    for c in "nihao".chars() {
        typed_at(&mut t, &mut buf, c, 0.1);
    }
    assert!(t.take_graduated().is_empty(), "还在缓冲里的不交");
    // 分段上屏：开头的 ni 被切走
    assert!(t.reconcile("hao"));
    let g = t.take_graduated();
    assert_eq!(g.iter().map(|s| s.0).collect::<String>(), "ni");
    // 新一轮：剩下的 hao 已上屏
    let mut buf = String::new();
    typed_at(&mut t, &mut buf, 'w', 0.1);
    assert_eq!(
        t.take_graduated().iter().map(|s| s.0).collect::<String>(),
        "hao"
    );
}

// 被退格删掉的键不交：多半正是按错的那一下。
#[test]
fn backspaced_keys_do_not_graduate() {
    let mut t = TouchTape::default();
    let mut buf = String::new();
    for c in "nihso".chars() {
        typed_at(&mut t, &mut buf, c, 0.1);
    }
    assert!(t.reconcile("nih"));
    buf.truncate(3);
    for c in "ao".chars() {
        typed_at(&mut t, &mut buf, c, 0.1);
    }
    let mut next = String::new();
    typed_at(&mut t, &mut next, 'w', 0.1);
    assert_eq!(
        t.take_graduated().iter().map(|s| s.0).collect::<String>(),
        "nihao"
    );
}

// 不是触摸打出来的键没有落点，不产生样本。
#[test]
fn keys_without_touch_yield_no_samples() {
    let mut t = TouchTape::default();
    typed(&mut t, "gao", &[]);
    t.note('w', Vec::new());
    assert!(t.reconcile("w"));
    assert!(t.take_graduated().is_empty());
}

// 偏移估计：样本少时几乎不动，多了逼近真实偏移；没按过的键跟着全键盘的平均走。
#[test]
fn model_shrinks_until_enough_samples() {
    let mut m = TouchModel::default();
    assert_eq!(m.shift('g'), (0.0, 0.0));
    for _ in 0..5 {
        m.learn('g', 0.2, 0.1);
    }
    let (x, _) = m.shift('g');
    assert!(x > 0.0 && x < 0.06, "5 个样本不该动多少：{x}");
    for _ in 0..300 {
        m.learn('g', 0.2, 0.1);
    }
    let (x, y) = m.shift('g');
    assert!((x - 0.2).abs() < 0.03 && (y - 0.1).abs() < 0.02, "{x} {y}");
    let (ox, oy) = m.shift('p');
    assert!(
        ox > 0.1 && ox < 0.2 && oy > 0.05,
        "没按过的键取全键盘平均：{ox} {oy}"
    );
}

// 单键的偏移与全键盘的不同：各取各的。
#[test]
fn model_keeps_per_key_offsets() {
    let mut m = TouchModel::default();
    for _ in 0..200 {
        m.learn('q', 0.2, 0.0);
        m.learn('p', -0.2, 0.0);
    }
    assert!(m.shift('q').0 > 0.15 && m.shift('p').0 < -0.15);
    assert!(m.shift('g').0.abs() < 0.02, "两边抵消，中间的键不动");
}

// 离谱的落点不学，用上的偏移有上限。
#[test]
fn model_rejects_outliers_and_caps_shift() {
    let mut m = TouchModel::default();
    m.learn('g', 2.0, 0.0);
    m.learn('g', f32::NAN, 0.0);
    assert_eq!(m.samples(), 0);
    for _ in 0..500 {
        m.learn('g', 0.7, -0.7);
    }
    let (x, y) = m.shift('g');
    assert!(x <= 0.3 && y >= -0.3, "{x} {y}");
}

// 存盘文本读回来一样；认不出的行跳过。
#[test]
fn model_text_round_trip() {
    let mut m = TouchModel::default();
    for i in 0..50 {
        m.learn('g', 0.1 + i as f32 * 0.001, -0.05);
        m.learn('h', -0.1, 0.2);
    }
    let back = TouchModel::from_text(&m.to_text());
    for c in ['g', 'h', 'z'] {
        let (a, b) = (m.shift(c), back.shift(c));
        assert!((a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4, "{c}");
    }
    assert_eq!(back.dirty(), 0);
    let junk = TouchModel::from_text("garbage\n# x\ng 1 2\nG 5 0.1 0.1\ng nan 0 0\n");
    assert_eq!(junk, TouchModel::default());
}
