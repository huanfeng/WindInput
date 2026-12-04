//! 通用词库的挂载、派生与后台重建（`docs/design/universal-dicts-plan-p4.md`）。
//!
//! 派生产物是缓存目录里的普通 rime 词库（`<cache>/universal/<数据方案>/<id>.dict.yaml`），
//! 挂载时当作一张扩展库 `universal:<id>`，之后的分层、缓存、开关、统计都走现有机制。
//! 挂载只看派生文件在不在（可能是旧的，先用着）；新旧由 [`EngineManager::refresh_universal`]
//! 在后台按派生键复核，重建后失效受影响的方案。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tracing::{info, warn};
use wind_config::Config;
use wind_config::schema::Schema;
use wind_dict::cached::CachedDict;
use wind_store::universal::{self as store_u, Category, Registration};

use super::dict_stats::dict_digest;
use super::{EngineManager, PINYIN_DATA_SCHEMA};
use crate::pinyin::generate::{CharPinyinIndex, generate_word_readings};
use crate::universal::derive::{
    DERIVE_VERSION, DeriveInput, Derived, derive_codetable, derive_pinyin, read_derived_meta,
    render_derived,
};

/// 方案词库表里通用词库层的 id 前缀。
pub(crate) use wind_store::universal::ID_PREFIX;

/// 通用词库层在码表里的库间档位：排在主库与随包扩展库之后，自然序方案里不抢同码首选。
const BASE_ORDER: i64 = 5;

/// 一个通用词库在某个数据方案下的派生状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeriveStatus {
    pub data_schema: String,
    /// `ready` / `failed` / `unsupported`。
    pub state: &'static str,
    pub rows: usize,
    pub failed: usize,
    pub error: Option<String>,
}

/// 某个用户目录的派生文件根：`<cache>/universal/<用户目录摘要>`。按用户目录分开，清理孤儿时
/// 不会动到别的用户目录（另一个数据目录、测试）派生的文件。
pub fn derived_root(text_dir: &Path) -> Option<PathBuf> {
    let tag = wind_dict::cache_fp::derived_build_key(
        &[text_dir.to_string_lossy().into_owned()],
        "universal-root",
    );
    Config::cache_dir().map(|c| c.join("universal").join(&tag[..12]))
}

/// 派生文件位置；没有缓存目录时 `None`。
pub(crate) fn derived_path(text_dir: &Path, ds: &str, id: &str) -> Option<PathBuf> {
    derived_root(text_dir).map(|r| r.join(ds).join(format!("{id}.dict.yaml")))
}

/// 方案的 `[engine] type`（小写）与能否出码：码表要有 `[[encoder.rules]]`，拼音都能，其余不能。
fn derive_kind(ty: &str, has_rules: bool) -> Option<&'static str> {
    match ty {
        "codetable" if has_rules => Some("codetable"),
        "pinyin" => Some("pinyin"),
        _ => None,
    }
}

fn data_schema_of(kind: &str, schema_id: &str) -> String {
    if kind == "pinyin" {
        PINYIN_DATA_SCHEMA.to_string()
    } else {
        schema_id.to_string()
    }
}

/// 该通用词库对此方案生效：启用、方案不在关闭列表。
fn applies(r: &Registration, schema_id: &str) -> bool {
    r.enabled && !r.off_schemas.iter().any(|s| s == schema_id)
}

/// 原子写：同目录临时文件 + 改名。
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

impl EngineManager {
    /// 在 `read_schema_in` 里把生效的通用词库登记成扩展库（派生文件存在才登记）。
    pub(super) fn inject_universal_dicts(
        base: &mut toml::Value,
        schema_id: &str,
        user_text_dir: &Path,
    ) {
        let Some(table) = base.as_table_mut() else {
            return;
        };
        let ty = table
            .get("engine")
            .and_then(|e| e.get("type"))
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_lowercase();
        let has_rules = table
            .get("encoder")
            .and_then(|e| e.get("rules"))
            .and_then(|r| r.as_array())
            .is_some_and(|r| !r.is_empty());
        let Some(kind) = derive_kind(&ty, has_rules) else {
            return;
        };
        let regs: Vec<Registration> = store_u::registrations(user_text_dir)
            .into_iter()
            .filter(|r| applies(r, schema_id))
            .collect();
        if regs.is_empty() {
            return;
        }
        let ds = data_schema_of(kind, schema_id);
        let Some(arr) = table.get_mut("dictionaries").and_then(|d| d.as_array_mut()) else {
            return;
        };
        let dict_type = arr
            .iter()
            .find(|d| d.get("default").and_then(|v| v.as_bool()) == Some(true))
            .or_else(|| arr.first())
            .and_then(|d| d.get("type"))
            .and_then(|t| t.as_str())
            .filter(|t| !t.is_empty())
            .unwrap_or(if kind == "pinyin" {
                "rime_pinyin"
            } else {
                "rime_codetable"
            })
            .to_string();
        for r in regs {
            let Some(path) = derived_path(user_text_dir, &ds, &r.id).filter(|p| p.is_file()) else {
                continue;
            };
            let src = store_u::source_path(user_text_dir, &r.id);
            let label = wind_store::user_dicts::read_label(&src);
            let mut t = toml::map::Map::new();
            t.insert("id".into(), format!("{ID_PREFIX}{}", r.id).into());
            t.insert(
                "label".into(),
                if label.is_empty() {
                    r.id.clone()
                } else {
                    label
                }
                .into(),
            );
            t.insert(
                "description".into(),
                format!("通用词库：universal/{}.dict.yaml", r.id).into(),
            );
            t.insert("path".into(), path.to_string_lossy().into_owned().into());
            t.insert("type".into(), dict_type.clone().into());
            t.insert("base_order".into(), BASE_ORDER.into());
            t.insert("enabled".into(), true.into());
            arr.push(toml::Value::Table(t));
        }
    }

    /// 方案去掉通用词库层：派生输入只看这些库，派生结果不会反过来影响自己。
    fn schema_without_universal(&self, schema_id: &str) -> Option<Schema> {
        let mut s = Self::read_schema_in(
            schema_id,
            self.data_dir.as_deref(),
            self.override_dir.as_deref(),
            self.user_text_dir(),
        )?;
        s.dictionaries.retain(|d| !d.id.starts_with(ID_PREFIX));
        Some(s)
    }

    /// 派生用的库（排除通用词库层）及其摘要串。
    fn derive_sources(&self, schema: &Schema) -> Option<(Vec<CachedDict>, String)> {
        let schemas_dir = self.data_dir.as_deref()?.join("schemas");
        let dicts = Self::load_dicts_individually(schema, &schemas_dir);
        if dicts.is_empty() {
            return None;
        }
        let mut dg = String::new();
        for d in &dicts {
            dg.push_str(&dict_digest(d).unwrap_or_else(|| format!("mem:{}", d.len())));
            dg.push('|');
        }
        Some((dicts, dg))
    }

    /// 已加载的、可能挂通用词库的方案：码表 / 拼音本身，及作混输成员的。
    fn universal_target_schemas(&self) -> Vec<String> {
        let loaded: Vec<String> = self
            .engines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        let mut out: Vec<String> = Vec::new();
        for id in loaded {
            let members = self.user_dict_mixed_members(&id);
            let ids = if members.is_empty() {
                vec![id]
            } else {
                members
            };
            for m in ids {
                if !out.contains(&m) {
                    out.push(m);
                }
            }
        }
        out.sort();
        out
    }

    /// 复核并重建已加载方案用到的通用词库派生文件；有重建的数据方案，失效用到它的方案。
    /// 阻塞，只在后台线程或测试里调。返回失效的数据方案。
    pub fn refresh_universal(&self) -> Vec<String> {
        let Some(text_dir) = self.user_text_dir().map(Path::to_path_buf) else {
            return Vec::new();
        };
        // 登记或源文件在上次复核后被改过（手改 index.toml 等）：派生文件可能不用重建，但挂载要按新登记来
        let regs_changed = self.universal_seen_fp(&text_dir);
        let regs = store_u::registrations(&text_dir);
        let mut done: Vec<(String, String)> = Vec::new();
        let mut changed: Vec<String> = Vec::new();
        let mut statuses: Vec<(String, DeriveStatus)> = Vec::new();
        for schema_id in self.universal_target_schemas() {
            let Some(schema) = self.schema_without_universal(&schema_id) else {
                continue;
            };
            let ty = schema.engine.engine_type.to_lowercase();
            let has_rules = schema.encoder.as_ref().is_some_and(|e| !e.rules.is_empty());
            let todo: Vec<&Registration> = regs.iter().filter(|r| applies(r, &schema_id)).collect();
            if todo.is_empty() {
                continue;
            }
            let Some(kind) = derive_kind(&ty, has_rules) else {
                if ty == "codetable" {
                    for r in todo {
                        statuses.push((r.id.clone(), unsupported(&schema_id, "方案没有造词规则")));
                    }
                }
                continue;
            };
            let ds = data_schema_of(kind, &schema_id);
            let mut pending: Vec<&Registration> = Vec::new();
            for r in todo {
                if !done.contains(&(r.id.clone(), ds.clone())) {
                    done.push((r.id.clone(), ds.clone()));
                    pending.push(r);
                }
            }
            if pending.is_empty() {
                continue;
            }
            // 拼音族共用一份派生：输入固定取拼音数据方案本身，不随「先加载了哪个拼音方案」漂移
            let (schema, tier_id) = if kind == "pinyin" {
                match self.schema_without_universal(PINYIN_DATA_SCHEMA) {
                    Some(p) => (p, PINYIN_DATA_SCHEMA.to_string()),
                    None => (schema, schema_id.clone()),
                }
            } else {
                (schema, schema_id.clone())
            };
            let Some((dicts, digests)) = self.derive_sources(&schema) else {
                continue;
            };
            let tier = self.weight_tier(&tier_id);
            let tier_fp = tier.map(|t| t.fingerprint()).unwrap_or_default();
            let inputs = match kind {
                "codetable" => format!(
                    "{digests}|{:?}|cap={}|{tier_fp}",
                    schema
                        .encoder
                        .as_ref()
                        .map(|e| (&e.rules, e.max_word_length)),
                    schema.engine.codetable.max_code_length
                ),
                _ => format!("{digests}|{tier_fp}"),
            };
            // 拼音注音表按需建：所有词库都新鲜时不建。
            let mut reading: Option<(CachedDict, CharPinyinIndex)> = None;
            let mut dicts = Some(dicts);
            for r in pending {
                let src = store_u::source_path(&text_dir, &r.id);
                let Ok(content) = std::fs::read_to_string(&src) else {
                    statuses.push((r.id.clone(), failed_status(&ds, "源文件读不了")));
                    continue;
                };
                let ud = store_u::parse(&content);
                let key = wind_dict::cache_fp::derived_build_key(
                    &[
                        kind.to_string(),
                        inputs.clone(),
                        format!("{:?}", ud.category),
                        content,
                    ],
                    DERIVE_VERSION,
                );
                let Some(out) = derived_path(&text_dir, &ds, &r.id) else {
                    continue;
                };
                if let Some(m) = read_derived_meta(&out).filter(|m| m.key == key) {
                    statuses.push((r.id.clone(), ready(&ds, m.rows, m.failed)));
                    continue;
                }
                let inputs: Vec<DeriveInput<'_>> = ud
                    .entries
                    .iter()
                    .map(|e| DeriveInput {
                        text: &e.text,
                        pinyin: e.pinyin.as_deref(),
                        weight: e.weight,
                    })
                    .collect();
                let t0 = std::time::Instant::now();
                let derived: Derived = if kind == "codetable" {
                    derive_codetable(
                        &inputs,
                        |w| self.encode_words_all(&schema_id, w),
                        tier.as_ref(),
                    )
                } else {
                    if reading.is_none() {
                        let layers = dicts.take().unwrap_or_default();
                        let d = if layers.len() == 1 {
                            layers.into_iter().next().expect("len 1")
                        } else {
                            CachedDict::Layered(layers)
                        };
                        let idx = CharPinyinIndex::build(&d);
                        reading = Some((d, idx));
                    }
                    let (d, idx) = reading.as_ref().expect("built above");
                    derive_pinyin(
                        &inputs,
                        ud.category == Category::Name,
                        |ws, o| {
                            ws.iter()
                                .map(|w| generate_word_readings(d, idx, w, o))
                                .collect()
                        },
                        tier.as_ref(),
                    )
                };
                let label = if ud.name.is_empty() {
                    r.id.clone()
                } else {
                    ud.name.clone()
                };
                match write_atomic(&out, &render_derived(&label, &key, &derived)) {
                    Ok(()) => {
                        info!(
                            "通用词库 {} 为 {ds} 派生 {} 条（失败 {}），用时 {:?}",
                            r.id,
                            derived.rows.len(),
                            derived.failed,
                            t0.elapsed()
                        );
                        statuses
                            .push((r.id.clone(), ready(&ds, derived.rows.len(), derived.failed)));
                        if !changed.contains(&ds) {
                            changed.push(ds.clone());
                        }
                    }
                    Err(e) => {
                        warn!("通用词库 {} 的派生文件写不了：{e}", r.id);
                        statuses.push((r.id.clone(), failed_status(&ds, &format!("写不了：{e}"))));
                    }
                }
            }
        }
        Self::sweep_orphan_derived(&text_dir, &regs);
        {
            let mut g = self
                .universal_status
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // 整表换成本轮结果：停用、删除、移出范围的不留旧状态
            let mut fresh = StatusMap::new();
            for (id, st) in statuses {
                fresh.entry(id).or_default().push(st);
            }
            *g = fresh;
        }
        changed.sort();
        if regs_changed && changed.is_empty() {
            for id in self.universal_target_schemas() {
                if matches!(
                    self.schema_engine_type(&id).as_deref(),
                    Some("codetable") | Some("pinyin")
                ) {
                    self.invalidate_schema(&id);
                }
            }
        }
        for ds in &changed {
            // 用到该数据方案的方案都失效（与用户分库同一扇出）
            self.invalidate_user_dicts(ds);
        }
        changed
    }

    /// 删掉不再登记的通用词库的派生文件。
    fn sweep_orphan_derived(text_dir: &Path, regs: &[Registration]) {
        // 读不了源目录（被占用、不存在）时登记表是空的，据此清扫会误删全部派生文件
        if std::fs::read_dir(store_u::dir(text_dir)).is_err() {
            return;
        }
        let Some(root) = derived_root(text_dir) else {
            return;
        };
        let Ok(rd) = std::fs::read_dir(&root) else {
            return;
        };
        for ds in rd.flatten().filter(|e| e.path().is_dir()) {
            let Ok(files) = std::fs::read_dir(ds.path()) else {
                continue;
            };
            for f in files.flatten() {
                let name = f.file_name().to_string_lossy().into_owned();
                let Some(id) = name.strip_suffix(".dict.yaml") else {
                    continue;
                };
                if !regs.iter().any(|r| r.id == id) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
    }

    /// 某通用词库各数据方案的派生状态（后台复核过才有）。
    pub fn universal_status(&self, id: &str) -> Vec<DeriveStatus> {
        self.universal_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    /// 记下当前通用词库目录指纹；与上次记的不同返回 true（首次记录返回 false：此前挂载已按当时登记）。
    fn universal_seen_fp(&self, text_dir: &Path) -> bool {
        let now = store_u::fingerprint(text_dir);
        let mut g = self
            .universal_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let differs = g.as_deref().is_some_and(|prev| prev != now);
        *g = Some(now);
        differs
    }

    /// `dict.reload` 全量扫描用：通用词库目录（源文件、登记）自上次复核以来变没变。
    /// 从没复核过时，目录存在就算变了（用户可能刚手动放进文件）。
    pub fn universal_changed(&self) -> bool {
        let Some(dir) = self.user_text_dir() else {
            return false;
        };
        let g = self
            .universal_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match g.as_deref() {
            Some(seen) => seen != store_u::fingerprint(dir),
            None => store_u::dir(dir).is_dir(),
        }
    }

    /// 通用词库的文件或登记变了：失效全部已加载的码表、拼音方案（重读时按新登记挂载），
    /// 并通知后台复核派生。
    pub fn invalidate_universal(&self) {
        let ids = self.universal_target_schemas();
        for id in &ids {
            if matches!(
                self.schema_engine_type(id).as_deref(),
                Some("codetable") | Some("pinyin")
            ) {
                self.invalidate_schema(id);
            }
        }
        self.notify_universal();
    }

    /// 请后台复核派生（方案加载完、通用词库变动后调）。
    pub fn notify_universal(&self) {
        let (lock, cv) = &self.universal_work;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }

    /// 后台线程用：等到有复核请求（或超时）。返回是否有请求，并清掉请求标记。
    pub fn wait_universal_work(&self, timeout: std::time::Duration) -> bool {
        let (lock, cv) = &self.universal_work;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !*g {
            g = cv
                .wait_timeout(g, timeout)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        std::mem::replace(&mut *g, false)
    }

    /// 方案加载完成时：有登记的通用词库才请求复核。
    pub(super) fn on_engine_loaded_universal(&self) {
        let Some(dir) = self.user_text_dir() else {
            return;
        };
        if store_u::dir(dir).is_dir() {
            self.notify_universal();
        }
    }
}

fn ready(ds: &str, rows: usize, failed: usize) -> DeriveStatus {
    DeriveStatus {
        data_schema: ds.to_string(),
        state: "ready",
        rows,
        failed,
        error: None,
    }
}

fn failed_status(ds: &str, why: &str) -> DeriveStatus {
    DeriveStatus {
        data_schema: ds.to_string(),
        state: "failed",
        rows: 0,
        failed: 0,
        error: Some(why.to_string()),
    }
}

fn unsupported(schema_id: &str, why: &str) -> DeriveStatus {
    DeriveStatus {
        data_schema: schema_id.to_string(),
        state: "unsupported",
        rows: 0,
        failed: 0,
        error: Some(why.to_string()),
    }
}

/// 状态表：通用词库 id → 各数据方案的派生状态。
pub(super) type StatusMap = HashMap<String, Vec<DeriveStatus>>;

#[cfg(test)]
#[path = "universal_tests.rs"]
mod tests;
