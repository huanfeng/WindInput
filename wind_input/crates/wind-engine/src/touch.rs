//! 触点证据：每次按键除名义键外还可能想按的键，与编码缓冲逐键对齐。设计见
//! `docs/design/key-proximity-correction.md` §4.4。
//!
//! 宿主每按一个键报一次触点（[`TouchTape::note`]），转换前拿当前缓冲对账
//! （[`TouchTape::reconcile`]）。对账只看缓冲内容与上一次的关系，不必在缓冲的每个改动点挂钩。

/// 一个备选键字符及其代价（对数轴，相对名义键多付的部分，≥ 0）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchAlt {
    pub ch: char,
    pub cost: f32,
}

#[derive(Debug, Clone, PartialEq)]
struct Tap {
    ch: char,
    alts: Vec<TouchAlt>,
}

/// 与缓冲对齐的按键证据。
#[derive(Debug, Default)]
pub struct TouchTape {
    taps: Vec<Tap>,
    /// 刚报上来、还没进缓冲的那一次按键。
    pending: Option<Tap>,
}

/// 一处可试的改写：把缓冲第 `at` 个字符换成 `ch`，代价 `cost`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rewrite {
    pub at: usize,
    pub ch: char,
    pub cost: f32,
}

impl TouchTape {
    /// 记下一次按键的名义字符与备选键；下一次对账时若缓冲恰好多出这个字符，证据随之入列。
    pub fn note(&mut self, ch: char, alts: Vec<TouchAlt>) {
        self.pending = Some(Tap { ch, alts });
    }

    pub fn clear(&mut self) {
        self.taps.clear();
        self.pending = None;
    }

    fn matches(&self, buffer: &str) -> bool {
        self.taps.len() == buffer.chars().count()
            && self.taps.iter().zip(buffer.chars()).all(|(t, c)| t.ch == c)
    }

    /// 拿缓冲对账，返回证据是否与它对齐。
    ///
    /// 认四种变化：不变、末尾追加一个字符（取待入列的证据，字符对不上就当没有备选）、
    /// 从末尾删（退格）、从开头删（分段上屏）。其余情况（中间编辑、无关的串）证据原样保留、
    /// 本次按没有证据处理——别的转换调用会拿不相干的串进来，不能因此清掉正在用的证据。
    pub fn reconcile(&mut self, buffer: &str) -> bool {
        let chars: Vec<char> = buffer.chars().collect();
        // 内容相同却有一次按键待入列、且缓冲只有一个键：上一轮清空后（清空不经转换）又打了
        // 同一个键，带上的是上一轮的证据，按新一轮处理。
        let stale = chars.len() == 1 && self.pending.is_some();
        if !stale && self.matches(buffer) {
            return true;
        }
        let n = self.taps.len();
        let same_prefix = |k: usize| {
            self.taps
                .iter()
                .zip(&chars)
                .take(k)
                .all(|(t, c)| t.ch == *c)
        };
        if chars.len() == n + 1 && same_prefix(n) {
            let ch = chars[n];
            let alts = match self.pending.take() {
                Some(p) if p.ch == ch => p.alts,
                _ => Vec::new(),
            };
            self.taps.push(Tap { ch, alts });
            return true;
        }
        if chars.len() == 1 {
            // 新的一轮组码。
            self.taps.clear();
            return self.reconcile_first(chars[0]);
        }
        if chars.len() < n && same_prefix(chars.len()) {
            self.taps.truncate(chars.len());
            self.pending = None;
            return true;
        }
        if chars.len() < n {
            let skip = n - chars.len();
            if self.taps[skip..]
                .iter()
                .zip(&chars)
                .all(|(t, c)| t.ch == *c)
            {
                self.taps.drain(..skip);
                self.pending = None;
                return true;
            }
        }
        false
    }

    fn reconcile_first(&mut self, ch: char) -> bool {
        let alts = match self.pending.take() {
            Some(p) if p.ch == ch => p.alts,
            _ => Vec::new(),
        };
        self.taps.push(Tap { ch, alts });
        true
    }

    /// 代价最低的至多 `max` 处改写（每处只换一个键），按代价升序、同代价靠后的键在前
    /// （刚按的键更可能是还没来得及改的那个）。
    pub fn rewrites(&self, max: usize) -> Vec<Rewrite> {
        let mut out: Vec<Rewrite> = self
            .taps
            .iter()
            .enumerate()
            .flat_map(|(at, t)| {
                t.alts.iter().map(move |a| Rewrite {
                    at,
                    ch: a.ch,
                    cost: a.cost,
                })
            })
            .collect();
        out.sort_by(|a, b| a.cost.total_cmp(&b.cost).then(b.at.cmp(&a.at)));
        out.truncate(max);
        out
    }

    /// 证据带是否与 `buffer` 逐键对齐（不改动证据带）。
    pub fn aligned(&self, buffer: &str) -> bool {
        self.pending.is_none() && self.matches(buffer)
    }

    pub fn len(&self) -> usize {
        self.taps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.taps.is_empty()
    }
}

/// 把 `buffer` 第 `at` 个字符换成 `ch`。
pub fn apply(buffer: &str, rw: &Rewrite) -> String {
    buffer
        .chars()
        .enumerate()
        .map(|(i, c)| if i == rw.at { rw.ch } else { c })
        .collect()
}

#[cfg(test)]
#[path = "touch_tests.rs"]
mod tests;
