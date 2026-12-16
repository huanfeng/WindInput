use super::*;

/// 每单元宽 1、省略号宽 1 的量法：放得下 ⇔ 头 + 1 + 尾 ≤ budget。
fn by_count(budget: usize) -> impl Fn(usize, usize) -> bool {
    move |h, t| h + 1 + t <= budget
}

/// 预算够时尾巴按配置保留，头部吃满剩余预算。
#[test]
fn keeps_requested_tail_and_fills_head() {
    assert_eq!(middle_cut(10, 1, by_count(6)), Some((4, 1)));
    assert_eq!(middle_cut(10, 2, by_count(6)), Some((3, 2)));
}

/// 预算紧时先减尾巴、头部至少留一个；尾减到 1 仍放不下交回末尾省略。
#[test]
fn shrinks_tail_before_dropping_head() {
    assert_eq!(middle_cut(10, 3, by_count(4)), Some((1, 2)));
    assert_eq!(middle_cut(10, 3, by_count(3)), Some((1, 1)));
    assert_eq!(middle_cut(10, 3, by_count(2)), None);
}

/// 中间至少省掉一个单元：两个单元没有「中间」，三个单元时尾巴最多取 1。
#[test]
fn needs_something_to_elide() {
    assert_eq!(middle_cut(2, 1, |_, _| true), None);
    assert_eq!(middle_cut(3, 5, |_, _| true), Some((1, 1)));
    assert_eq!(middle_cut(0, 1, |_, _| true), None);
}

/// 尾巴配得比文字还长时夹到 `单元数 - 2`，头部上限也跟着让出中间那一个。
#[test]
fn tail_clamped_to_units() {
    assert_eq!(middle_cut(5, 9, |_, _| true), Some((1, 3)));
    assert_eq!(middle_cut(5, 1, |_, _| true), Some((3, 1)));
}

#[test]
fn zero_tail_means_no_middle_cut() {
    assert_eq!(middle_cut(10, 0, |_, _| true), None);
}

/// 头部取放得下的最大值，不是第一个放得下的：宽度不均（宽字在后）时二分仍落在边界上。
#[test]
fn head_search_finds_boundary_with_uneven_widths() {
    // 单元宽度 1,1,1,2,2,2,2,2,1,1；省略号宽 1；尾 1 宽 1。
    let w = [1, 1, 1, 2, 2, 2, 2, 2, 1, 1];
    let fits = |h: usize, t: usize| {
        w[..h].iter().sum::<usize>() + 1 + w[w.len() - t..].iter().sum::<usize>() <= 8
    };
    assert_eq!(middle_cut(w.len(), 1, fits), Some((4, 1)));
}
