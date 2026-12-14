//! 方案的权重档位锚点（`docs/design/universal-dicts.md` §7）：取主库多字词的对外权重分布，
//! 交给 [`wind_dict::weight_tier::WeightTier`] 换算 0–9999 相对档位。
//!
//! 一个主库扫一遍要几十毫秒（拼音上百万条），按词库摘要做进程内缓存；内存形态的库
//! （没有稳定摘要）每次重算。

use std::collections::HashMap;
use std::sync::Mutex;

use wind_dict::cached::CachedDict;
use wind_dict::weight_tier::WeightTier;

use super::dict_stats::dict_digest;
use super::{EngineManager, weight_norm_of};

/// 缺省档。评测构建（`eval` 特性）认环境变量 `WIND_TIER_DEFAULT`，生产恒用常量。
pub(crate) fn default_tier() -> i32 {
    #[cfg(feature = "eval")]
    if let Some(t) = std::env::var("WIND_TIER_DEFAULT")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return t;
    }
    wind_dict::weight_tier::TIER_DEFAULT
}

/// 拼音主库按原始词频取锚点的缓存标记（`weight_tier` 与补缺省档共用，同一主库只扫一遍）。
pub(crate) const PINYIN_TAG: &str = "pinyin|raw";

/// 摘要 + 换算标记 → 锚点。
static TIERS: Mutex<Option<HashMap<String, Option<WeightTier>>>> = Mutex::new(None);

/// 主库多字词（≥2 字）经 `map` 换算后的权重分布 → 锚点。`tag` 区分同一库的不同换算口径。
pub(crate) fn tier_of_dict(
    d: &CachedDict,
    tag: &str,
    map: impl Fn(i32) -> i32,
) -> Option<WeightTier> {
    let key = dict_digest(d).map(|g| format!("{g}|{tag}"));
    if let Some(k) = &key
        && let Some(hit) = TIERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_default()
            .get(k)
    {
        return *hit;
    }
    let mut ws = Vec::new();
    d.for_each_entry(&mut |_code, text, w| {
        if text.chars().nth(1).is_some() {
            ws.push(map(w));
        }
    });
    let tier = WeightTier::from_weights(ws);
    if let Some(k) = key {
        TIERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_default()
            .insert(k, tier);
    }
    tier
}

impl EngineManager {
    /// 方案的权重档位锚点：码表按主库对外权重（含 `weight_spec` 归一化），拼音按原始词频。
    /// 主库整库定权（`default_weight`）、无权重、或不是码表 / 拼音方案时 `None`。
    pub fn weight_tier(&self, schema_id: &str) -> Option<WeightTier> {
        let schema = self.schema_merged(schema_id)?;
        let data_dir = self.data_dir.as_deref()?;
        let ty = schema.engine.engine_type.to_lowercase();
        if ty != "codetable" && ty != "pinyin" {
            return None;
        }
        let (main, _) = Self::split_codetable_dicts(&schema)?;
        if main.default_weight.is_some() {
            return None;
        }
        let d = Self::load_dict_individually(main, &data_dir.join("schemas"))?;
        let norm = if ty == "codetable" {
            weight_norm_of(&schema)
        } else {
            None
        };
        let tag = match norm {
            None if ty == "pinyin" => PINYIN_TAG.to_string(),
            _ => format!("{ty}|{norm:?}"),
        };
        tier_of_dict(&d, &tag, |w| norm.map_or(w, |n| n.apply(w)))
    }
}

#[cfg(test)]
#[path = "weight_tier_tests.rs"]
mod tests;
