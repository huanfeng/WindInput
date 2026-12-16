//! 候选文字的中间省略：「头 + … + 末尾若干单元」的切分点搜索，与怎么量宽无关。

/// 在 `units`（按字素簇或直立格切好的文字单元）里找中间省略的切点：返回 `(头单元数, 尾单元数)`，
/// 显示为 `units[..头] + … + units[len - 尾..]`。`fits(头, 尾)` 判这种切法放不放得下。
///
/// 尾单元数从 `keep_tail` 起往下试，每档取放得下的最长头部；头部至少一个、中间至少省掉一个。
/// 尾减到 1 仍放不下（或单元太少、`keep_tail` = 0）返回 `None`，由调用方退回末尾省略。
pub(crate) fn middle_cut(
    units: usize,
    keep_tail: usize,
    fits: impl Fn(usize, usize) -> bool,
) -> Option<(usize, usize)> {
    let max_tail = keep_tail.min(units.saturating_sub(2));
    for tail in (1..=max_tail).rev() {
        if !fits(1, tail) {
            continue;
        }
        // 二分找放得下的最大头部（头越长越宽，单调）。
        let (mut lo, mut hi) = (1, units - tail - 1);
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            if fits(mid, tail) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        return Some((lo, tail));
    }
    None
}

#[cfg(test)]
#[path = "elide_tests.rs"]
mod tests;
