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
    /// 落点相对名义键中心的归一化偏移；不是触摸打出来的键没有。
    offset: Option<(f32, f32)>,
}

/// 与缓冲对齐的按键证据。
#[derive(Debug, Default)]
pub struct TouchTape {
    taps: Vec<Tap>,
    /// 刚报上来、还没进缓冲的那一次按键。
    pending: Option<Tap>,
    /// 已随上屏离开缓冲的按键的落点 `(字符, dx, dy)`，等 [`Self::take_graduated`] 取走。
    graduated: Vec<(char, f32, f32)>,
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
        self.note_at(ch, alts, None);
    }

    /// 同 [`Self::note`]，另带落点相对名义键中心的归一化偏移（个性化落点的学习样本）。
    pub fn note_at(&mut self, ch: char, alts: Vec<TouchAlt>, offset: Option<(f32, f32)>) {
        self.pending = Some(Tap { ch, alts, offset });
    }

    pub fn clear(&mut self) {
        self.taps.clear();
        self.pending = None;
        self.graduated.clear();
    }

    /// 取走已随上屏离开缓冲的落点样本。
    ///
    /// 「离开缓冲」指新一轮组码开始、或从开头被切走（分段上屏）；被退格删掉的键不算——
    /// 删掉的多半正是按错的那一下，学进去只会把偏差学歪。
    pub fn take_graduated(&mut self) -> Vec<(char, f32, f32)> {
        std::mem::take(&mut self.graduated)
    }

    fn graduate(&mut self, n: usize) {
        self.graduated.extend(
            self.taps
                .drain(..n)
                .filter_map(|t| t.offset.map(|(dx, dy)| (t.ch, dx, dy))),
        );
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
            self.push_pending(ch);
            return true;
        }
        if chars.len() == 1 {
            // 新的一轮组码：上一轮留在带上的键都已上屏。
            self.graduate(n);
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
                self.graduate(skip);
                self.pending = None;
                return true;
            }
        }
        false
    }

    fn reconcile_first(&mut self, ch: char) -> bool {
        self.push_pending(ch);
        true
    }

    /// 缓冲多出字符 `ch`：取待入列的证据，字符对不上就当这一键没有证据。
    fn push_pending(&mut self, ch: char) {
        let tap = match self.pending.take() {
            Some(p) if p.ch == ch => p,
            _ => Tap {
                ch,
                alts: Vec::new(),
                offset: None,
            },
        };
        self.taps.push(tap);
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

/// 个性化落点：每个键上用户实际落点相对键中心的平均偏移（归一化单位）。
///
/// 样本少的键向全键盘的平均偏移收缩，全键盘的平均再向 0 收缩——刚开始用、或某个键很少按时
/// 不会被几次偶然的落点带偏。只存每个键的样本数与均值，不含任何输入内容。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TouchModel {
    keys: std::collections::BTreeMap<char, Mean>,
    all: Mean,
    /// 上次存盘之后学进来的样本数。
    dirty: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Mean {
    n: f32,
    x: f32,
    y: f32,
}

impl Mean {
    fn add(&mut self, dx: f32, dy: f32) {
        // 样本数封顶后变成滑动平均：习惯变了（换手、换握姿）跟得上。
        self.n = (self.n + 1.0).min(TouchModel::WINDOW);
        self.x += (dx - self.x) / self.n;
        self.y += (dy - self.y) / self.n;
    }
}

impl TouchModel {
    /// 滑动窗口的样本数上限。
    const WINDOW: f32 = 400.0;
    /// 单键均值向全键盘均值收缩的先验样本数；全键盘均值向 0 收缩的先验样本数。
    const KEY_PRIOR: f32 = 30.0;
    const ALL_PRIOR: f32 = 60.0;
    /// 偏移超过它的落点不学（宿主命中判定放宽到键外很远的那种）；用上的偏移也夹在它以内。
    const MAX_SAMPLE: f32 = 0.75;
    const MAX_SHIFT: f32 = 0.3;

    /// 学一个落点：键 `ch` 上的归一化偏移 `(dx, dy)`。
    pub fn learn(&mut self, ch: char, dx: f32, dy: f32) {
        if !(dx.is_finite() && dy.is_finite())
            || dx.abs() > Self::MAX_SAMPLE
            || dy.abs() > Self::MAX_SAMPLE
        {
            return;
        }
        self.keys.entry(ch).or_default().add(dx, dy);
        self.all.add(dx, dy);
        self.dirty += 1;
    }

    /// 键 `ch` 的落点中心相对键中心的偏移估计。
    pub fn shift(&self, ch: char) -> (f32, f32) {
        let a = self.all;
        let (gx, gy) = (
            a.x * a.n / (a.n + Self::ALL_PRIOR),
            a.y * a.n / (a.n + Self::ALL_PRIOR),
        );
        let k = self.keys.get(&ch).copied().unwrap_or_default();
        let w = k.n / (k.n + Self::KEY_PRIOR);
        let clamp = |v: f32| v.clamp(-Self::MAX_SHIFT, Self::MAX_SHIFT);
        (clamp(gx + (k.x - gx) * w), clamp(gy + (k.y - gy) * w))
    }

    /// 学过的样本总数（封顶于滑动窗口）。
    pub fn samples(&self) -> usize {
        self.all.n as usize
    }

    /// 上次 [`Self::mark_saved`] 之后学进来的样本数。
    pub fn dirty(&self) -> usize {
        self.dirty
    }

    pub fn mark_saved(&mut self) {
        self.dirty = 0;
    }

    /// 存盘文本：每行 `字符 样本数 x均值 y均值`，全键盘那一行的字符写 `*`。
    pub fn to_text(&self) -> String {
        let mut out = format!("* {} {} {}\n", self.all.n, self.all.x, self.all.y);
        for (c, m) in &self.keys {
            out.push_str(&format!("{c} {} {} {}\n", m.n, m.x, m.y));
        }
        out
    }

    /// 读回 [`Self::to_text`] 的文本；认不出的行跳过，数值越界的夹回范围。
    pub fn from_text(text: &str) -> Self {
        let text = wind_utils::text::normalize_input(text);
        let mut out = Self::default();
        for line in text.lines() {
            let mut it = line.split_whitespace();
            let (Some(key), Some(n), Some(x), Some(y), None) =
                (it.next(), it.next(), it.next(), it.next(), it.next())
            else {
                continue;
            };
            let num = |s: &str| s.parse::<f32>().ok().filter(|v| v.is_finite());
            let (Some(n), Some(x), Some(y)) = (num(n), num(x), num(y)) else {
                continue;
            };
            let m = Mean {
                n: n.clamp(0.0, Self::WINDOW),
                x: x.clamp(-Self::MAX_SAMPLE, Self::MAX_SAMPLE),
                y: y.clamp(-Self::MAX_SAMPLE, Self::MAX_SAMPLE),
            };
            let mut cs = key.chars();
            match (cs.next(), cs.next()) {
                (Some('*'), None) => out.all = m,
                (Some(c), None) if c.is_ascii_lowercase() || c.is_ascii_digit() => {
                    out.keys.insert(c, m);
                }
                _ => {}
            }
        }
        out
    }
}

#[cfg(test)]
#[path = "touch_tests.rs"]
mod tests;
