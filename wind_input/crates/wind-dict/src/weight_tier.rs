//! 相对权重档位（0–9999）→ 方案自身权重轴的换算。
//!
//! 通用词库不知道自己会挂到哪个方案，只写相对档位：5000 ≈ 该方案主词库多字词中位，
//! 9999 ≈ P99。换算在对数空间分段线性插值，锚点取方案主库多字词的分位
//! （单字高频会把上限拉到失真）。见 `docs/design/universal-dicts.md` §7。
//!
//! - `≤0`：沉底，换成 0（对齐 w=0「近乎禁用」）。
//! - `1..=5000`：下锚（P5）→ 中位；`5000..=9999`：中位 → P99。
//! - `>9999`：强制靠前，`10000..=19999` 由 P99 → 主库最大值，再大封顶最大值。

/// 中档：对应主库多字词中位。
pub const TIER_MID: i32 = 5000;
/// 头档：对应主库多字词 P99。
pub const TIER_TOP: i32 = 9999;
/// 未写权重的缺省档（略低于中位，进候选不抢常用词）。
/// 通用词库派生结果依赖此值，改动须同步升 `universal::derive::DERIVE_VERSION`。
pub const TIER_DEFAULT: i32 = 2000;
/// 超出头档后再走多少档到达主库最大值。
const TIER_FORCE_SPAN: f64 = 10000.0;
/// 下锚分位。
const LOW_QUANTILE: f64 = 0.05;
/// 少于这么多条正权重就不分档（分位没有意义）。
const MIN_SAMPLES: usize = 20;

/// 一个方案的换算锚点（方案权重轴上的值）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeightTier {
    low: f64,
    median: f64,
    p99: f64,
    max: f64,
}

fn f(x: f64) -> f64 {
    (1.0 + x).ln()
}

fn finv(y: f64) -> f64 {
    y.exp() - 1.0
}

/// 在对数空间把 `t∈[0,1]` 插到 `[a,b]`。
fn lerp_log(a: f64, b: f64, t: f64) -> f64 {
    finv(f(a) + (f(b) - f(a)) * t.clamp(0.0, 1.0))
}

impl WeightTier {
    /// 直接给锚点。要求 `0 < low ≤ median ≤ p99 ≤ max` 且 `low < max`。
    pub fn from_anchors(low: i64, median: i64, p99: i64, max: i64) -> Option<Self> {
        if low <= 0 || low > median || median > p99 || p99 > max || low >= max {
            return None;
        }
        Some(Self {
            low: low as f64,
            median: median as f64,
            p99: p99 as f64,
            max: max as f64,
        })
    }

    /// 从主库多字词权重统计锚点；只计正权重（0 = 无权重、负 = 沉底）。
    pub fn from_weights(weights: impl IntoIterator<Item = i32>) -> Option<Self> {
        let mut ws: Vec<i32> = weights.into_iter().filter(|w| *w > 0).collect();
        if ws.len() < MIN_SAMPLES {
            return None;
        }
        ws.sort_unstable();
        let q = |p: f64| i64::from(ws[((ws.len() - 1) as f64 * p).round() as usize]);
        Self::from_anchors(q(LOW_QUANTILE), q(0.5), q(0.99), q(1.0))
    }

    /// 把档位换到方案权重轴。保序。
    pub fn to_scheme(&self, tier: i32) -> i32 {
        if tier <= 0 {
            return 0;
        }
        let t = f64::from(tier);
        let w = if tier <= TIER_MID {
            lerp_log(self.low, self.median, (t - 1.0) / f64::from(TIER_MID - 1))
        } else if tier <= TIER_TOP {
            lerp_log(
                self.median,
                self.p99,
                (t - f64::from(TIER_MID)) / f64::from(TIER_TOP - TIER_MID),
            )
        } else {
            lerp_log(
                self.p99,
                self.max,
                (t - f64::from(TIER_TOP)) / TIER_FORCE_SPAN,
            )
        };
        (w.round().min(f64::from(i32::MAX)) as i32).max(1)
    }

    /// 进派生缓存指纹的锚点摘要。
    pub fn fingerprint(&self) -> String {
        format!(
            "tier:{}/{}/{}/{}",
            self.low, self.median, self.p99, self.max
        )
    }
}

#[cfg(test)]
#[path = "weight_tier_tests.rs"]
mod tests;
