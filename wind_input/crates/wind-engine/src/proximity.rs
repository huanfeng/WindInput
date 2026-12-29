//! 邻键纠错的键层模型：键几何 → 邻键表，触点 → 备选键与代价。设计见
//! `docs/design/key-proximity-correction.md`。
//!
//! 纠错发生在「键」上，与键代表什么无关：这里只认每个键的位置、尺寸和它输出的字符，
//! 不写死任何布局。26 键、双拼、码表与用户自定义布局用同一份邻键判据。
//!
//! 距离一律按键尺寸归一：横向除以键宽中位数、纵向除以键高中位数，上下相邻两行的中心距为 1。

use std::collections::BTreeMap;

/// 一个键：中心坐标、尺寸与它输出的字符。单位任意，同一布局内一致即可。
#[derive(Debug, Clone, PartialEq)]
pub struct KeyBox {
    /// 该键输出的字符（九宫格一键多个）。
    pub chars: String,
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
}

/// 键盘几何：全部键的位置。
#[derive(Debug, Clone, PartialEq)]
pub struct KeyGeometry {
    keys: Vec<KeyBox>,
    /// 键宽、键高的中位数，归一化距离的单位。
    unit_w: f32,
    unit_h: f32,
}

/// 邻键强度档（`input.correction.proximity.strength`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Strength {
    Conservative,
    Standard,
    Aggressive,
}

/// 邻键错拼与合法输入冲突时怎么处置。取舍的实测数字见设计文档 §6。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictFilter {
    /// 能切成「音节 / 声母」序列的一律不收（`hso` = h + so、`nj` = 简拼）：打对的输入零扰动。
    AnySplit,
    /// 只拒纯声母串（`nj`、`zhsng`）：能纠的多得多，但会改动少量打对的混合简拼。
    PureInitials,
}

/// 邻键纠错的参数。按强度档取预设（[`Self::preset`]），各字段的取值依据见设计文档 §5。
#[derive(Debug, Clone, PartialEq)]
pub struct ProximityParams {
    /// 邻键半径（归一化距离）：中心距不超过它的键互为邻键。
    pub radius: f32,
    /// 只认同一行的邻键。
    pub same_row_only: bool,
    /// 音节不短于几个字母才生成邻键错拼：短音节改一个字母后几乎都撞合法输入。
    pub min_syllable_len: usize,
    /// 错误拼写的冲突过滤。
    pub conflict: ConflictFilter,
    /// 触点高斯的标准差（归一化键尺寸）。
    pub sigma: f32,
    /// 锚定区占键尺寸的比例：触点落在名义键中心这一块内时不给备选键。
    pub anchor: f32,
    /// 单次按键最多给几个备选键。
    pub max_alternates: usize,
    /// 备选键的代价上限（对数轴），超过的丢弃。
    pub max_touch_cost: f32,
    /// 纠错路径占首选所需的得分领先量（对数轴）。
    pub takeover_margin: f32,
}

impl ProximityParams {
    /// 强度档的预设值。档位越高召回越宽：每一档的邻键集、可收的错拼集都包含前一档的。
    pub fn preset(strength: Strength) -> Self {
        match strength {
            Strength::Conservative => Self {
                radius: 1.05,
                same_row_only: true,
                min_syllable_len: 4,
                conflict: ConflictFilter::AnySplit,
                sigma: 0.40,
                anchor: 0.60,
                max_alternates: 1,
                max_touch_cost: 2.0,
                takeover_margin: 3.0,
            },
            Strength::Standard => Self {
                radius: 1.30,
                same_row_only: false,
                min_syllable_len: 3,
                conflict: ConflictFilter::AnySplit,
                sigma: 0.45,
                anchor: 0.50,
                max_alternates: 2,
                max_touch_cost: 3.0,
                takeover_margin: 2.0,
            },
            Strength::Aggressive => Self {
                radius: 1.30,
                same_row_only: false,
                min_syllable_len: 2,
                conflict: ConflictFilter::PureInitials,
                sigma: 0.55,
                anchor: 0.35,
                max_alternates: 3,
                max_touch_cost: 4.0,
                takeover_margin: 1.0,
            },
        }
    }

    /// 把各字段夹进有效范围：来自配置或宿主的值不可信，越界值会让邻键表为空或铺满全盘。
    pub fn sanitized(mut self) -> Self {
        let clamp = |v: f32, lo: f32, hi: f32, fallback: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                fallback
            }
        };
        let d = Self::preset(Strength::Standard);
        self.radius = clamp(self.radius, 0.5, 2.0, d.radius);
        self.min_syllable_len = self.min_syllable_len.clamp(2, 6);
        self.sigma = clamp(self.sigma, 0.2, 1.0, d.sigma);
        self.anchor = clamp(self.anchor, 0.0, 1.0, d.anchor);
        self.max_alternates = self.max_alternates.clamp(1, 4);
        self.max_touch_cost = clamp(self.max_touch_cost, 0.5, 8.0, d.max_touch_cost);
        self.takeover_margin = clamp(self.takeover_margin, 0.0, 8.0, d.takeover_margin);
        self
    }
}

/// 邻键表：字符 → 邻键字符，按距离升序（同距离按字符序，结果确定）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NeighborTable {
    map: BTreeMap<char, Vec<(char, f32)>>,
}

impl NeighborTable {
    /// `c` 的邻键字符，近的在前。
    pub fn of(&self, c: char) -> impl Iterator<Item = char> + '_ {
        self.map.get(&c).into_iter().flatten().map(|(n, _)| *n)
    }

    /// 两张表的邻键关系是否相同（只比谁挨着谁，不比距离：同一布局换个尺寸距离会有浮点差）。
    pub fn same_keys(&self, other: &Self) -> bool {
        let keys = |t: &Self| -> Vec<(char, Vec<char>)> {
            t.map
                .iter()
                .filter(|(_, v)| !v.is_empty())
                .map(|(c, v)| {
                    let mut ns: Vec<char> = v.iter().map(|(n, _)| *n).collect();
                    ns.sort_unstable();
                    (*c, ns)
                })
                .collect()
        };
        keys(self) == keys(other)
    }

    /// `c` 的邻键及归一化距离。
    pub fn scored(&self, c: char) -> &[(char, f32)] {
        self.map.get(&c).map_or(&[], Vec::as_slice)
    }

    pub fn is_empty(&self) -> bool {
        self.map.values().all(Vec::is_empty)
    }
}

fn median(mut v: Vec<f32>) -> f32 {
    v.retain(|x| x.is_finite() && *x > 0.0);
    if v.is_empty() {
        return 1.0;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

impl KeyGeometry {
    /// 由键列表构造。尺寸非正或坐标非有限的键丢弃。
    pub fn new(keys: Vec<KeyBox>) -> Self {
        let keys: Vec<KeyBox> = keys
            .into_iter()
            .filter(|k| {
                !k.chars.is_empty()
                    && k.cx.is_finite()
                    && k.cy.is_finite()
                    && k.w.is_finite()
                    && k.h.is_finite()
                    && k.w > 0.0
                    && k.h > 0.0
            })
            .collect();
        let unit_w = median(keys.iter().map(|k| k.w).collect());
        let unit_h = median(keys.iter().map(|k| k.h).collect());
        Self {
            keys,
            unit_w,
            unit_h,
        }
    }

    /// 由若干行等宽键构造：每行 `(起始偏移, 该行各键的字符)`，偏移以键宽为单位，一键一字符。
    pub fn from_rows(rows: &[(f32, &str)]) -> Self {
        let mut keys = Vec::new();
        for (r, (offset, chars)) in rows.iter().enumerate() {
            for (i, ch) in chars.chars().enumerate() {
                keys.push(KeyBox {
                    chars: ch.to_string(),
                    cx: offset + i as f32 + 0.5,
                    cy: r as f32 + 0.5,
                    w: 1.0,
                    h: 1.0,
                });
            }
        }
        Self::new(keys)
    }

    /// 实体键盘的 QWERTY 字母区（ANSI 错位：第二行右移 0.25 键、第三行再右移 0.5 键）。
    pub fn qwerty_physical() -> Self {
        Self::from_rows(&[(0.0, "qwertyuiop"), (0.25, "asdfghjkl"), (0.75, "zxcvbnm")])
    }

    /// 触屏 26 键的字母区（第二行居中右移半键，第三行左侧让出一个半键给上档键）。
    pub fn qwerty_touch() -> Self {
        Self::from_rows(&[(0.0, "qwertyuiop"), (0.5, "asdfghjkl"), (1.5, "zxcvbnm")])
    }

    pub fn keys(&self) -> &[KeyBox] {
        &self.keys
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// 点 `(x, y)` 到键 `k` 中心的归一化偏移。
    fn offset(&self, k: &KeyBox, x: f32, y: f32) -> (f32, f32) {
        ((x - k.cx) / self.unit_w, (y - k.cy) / self.unit_h)
    }

    /// 两键中心的归一化距离与纵向偏移。
    fn key_distance(&self, a: &KeyBox, b: &KeyBox) -> (f32, f32) {
        let (dx, dy) = self.offset(a, b.cx, b.cy);
        (dx.hypot(dy), dy.abs())
    }

    /// 输出 `c` 的键（多个键输出同一字符时取第一个）。
    pub fn key_of(&self, c: char) -> Option<usize> {
        self.keys.iter().position(|k| k.chars.contains(c))
    }

    /// 按几何生成邻键表：中心距不超过 `params.radius` 的键互为邻键，`same_row_only` 时再要求
    /// 同行（纵向偏移小于半个键高）。同一键上的其它字符不算邻键——那是歧义键，不是按偏。
    pub fn neighbors(&self, params: &ProximityParams) -> NeighborTable {
        let mut map: BTreeMap<char, Vec<(char, f32)>> = BTreeMap::new();
        for (i, a) in self.keys.iter().enumerate() {
            let mut near: Vec<(char, f32)> = Vec::new();
            for (j, b) in self.keys.iter().enumerate() {
                if i == j {
                    continue;
                }
                let (dist, dy) = self.key_distance(a, b);
                if dist > params.radius || (params.same_row_only && dy >= 0.5) {
                    continue;
                }
                near.extend(b.chars.chars().map(|c| (c, dist)));
            }
            near.sort_by(|x, y| x.1.total_cmp(&y.1).then(x.0.cmp(&y.0)));
            for c in a.chars.chars() {
                let slot = map.entry(c).or_default();
                for &(n, d) in &near {
                    if n != c && !slot.iter().any(|(e, _)| *e == n) {
                        slot.push((n, d));
                    }
                }
                slot.sort_by(|x, y| x.1.total_cmp(&y.1).then(x.0.cmp(&y.0)));
            }
        }
        NeighborTable { map }
    }

    /// 一次触摸的备选键：名义键 `key`（宿主命中判定的结果）之外，触点还可能想按的键及其代价。
    ///
    /// 代价 = 备选键与名义键的高斯负对数似然之差 `(d备选² − d名义²) / 2σ²`（下限 0）：触点正落在
    /// 两键中线上时为 0，越靠近名义键中心越大。触点在名义键的锚定区内时返回空——打得准的键
    /// 不该被纠。结果按代价升序，至多 `max_alternates` 个，超过 `max_touch_cost` 的丢弃。
    pub fn touch_alternates(
        &self,
        key: usize,
        x: f32,
        y: f32,
        params: &ProximityParams,
    ) -> Vec<TouchAlternate> {
        self.touch_alternates_shifted(key, x, y, params, &|_| (0.0, 0.0))
    }

    /// 触点相对键 `key` 中心的归一化偏移（键宽、键高为单位）；键不存在或坐标非有限值时 `None`。
    pub fn tap_offset(&self, key: usize, x: f32, y: f32) -> Option<(f32, f32)> {
        let k = self.keys.get(key)?;
        (x.is_finite() && y.is_finite()).then(|| self.offset(k, x, y))
    }

    /// 同 [`Self::touch_alternates`]，但每个键的落点中心按 `shift(键下标)` 平移（归一化单位）：
    /// 用户习惯性偏着按时，按他实际的落点中心算（个性化落点，见 `touch::TouchModel`）。
    pub fn touch_alternates_shifted(
        &self,
        key: usize,
        x: f32,
        y: f32,
        params: &ProximityParams,
        shift: &dyn Fn(usize) -> (f32, f32),
    ) -> Vec<TouchAlternate> {
        let Some(nominal) = self.keys.get(key) else {
            return Vec::new();
        };
        if !x.is_finite() || !y.is_finite() {
            return Vec::new();
        }
        let shifted = |j: usize, k: &KeyBox| {
            let (ox, oy) = self.offset(k, x, y);
            let (sx, sy) = shift(j);
            (ox - sx, oy - sy)
        };
        let (nx, ny) = shifted(key, nominal);
        let half_w = nominal.w / self.unit_w * 0.5 * params.anchor;
        let half_h = nominal.h / self.unit_h * 0.5 * params.anchor;
        if nx.abs() <= half_w && ny.abs() <= half_h {
            return Vec::new();
        }
        let d_nominal = nx * nx + ny * ny;
        let denom = 2.0 * params.sigma * params.sigma;
        let mut out: Vec<TouchAlternate> = Vec::new();
        for (j, k) in self.keys.iter().enumerate() {
            if j == key {
                continue;
            }
            let (dist, dy) = self.key_distance(nominal, k);
            if dist > params.radius || (params.same_row_only && dy >= 0.5) {
                continue;
            }
            let (ax, ay) = shifted(j, k);
            let cost = ((ax * ax + ay * ay - d_nominal) / denom).max(0.0);
            if cost <= params.max_touch_cost {
                out.push(TouchAlternate { key: j, cost });
            }
        }
        out.sort_by(|a, b| a.cost.total_cmp(&b.cost).then(a.key.cmp(&b.key)));
        out.truncate(params.max_alternates);
        out
    }
}

/// 一次触摸的一个备选键。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchAlternate {
    /// 备选键在 [`KeyGeometry::keys`] 里的下标。
    pub key: usize,
    /// 相对名义键多付的代价（对数轴，≥ 0）。
    pub cost: f32,
}

#[cfg(test)]
#[path = "proximity_tests.rs"]
mod tests;
