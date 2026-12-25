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
