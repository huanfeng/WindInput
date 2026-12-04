//! `phraseSets.*`：短语集（设计 `universal-dicts-plan-p7.md`）的列表、预览、导入、更新、开关与删除。
//! 文件与登记操作在 `wind_store::phrase_sets`；写成功后发 `phrase_sets` 变更项，协调器重建短语层。

use super::WebDataRpc;
use super::str_param;
use super::universal::{derive_id, origin_param, store, writable};
use serde_json::{Value, json};
use wind_store::phrase_sets::PhraseRow;
use wind_store::user_words::PHRASE_SETS_CHANGED;

fn changed<H: WebDataRpc + ?Sized>(h: &H) {
    h.apply_user_text_changes(&[PHRASE_SETS_CHANGED.to_string()]);
}

/// 含运行指令的条目数与最多 5 条示例。
fn effects(rows: &[PhraseRow]) -> (usize, Vec<Value>) {
    let mut n = 0;
    let mut examples = Vec::new();
    for r in rows {
        let functions = wind_cmdbar::effect_functions_in(&r.text);
        if functions.is_empty() {
            continue;
        }
        n += 1;
        if examples.len() < 5 {
            examples.push(json!({ "code": r.code, "text": r.text, "functions": functions }));
        }
    }
    (n, examples)
}

/// `phraseSets.list {}` → `[{id, label, enabled, entries, effects, file,
/// origin?: {kind, marketId, version, sha256, url}, modified}]`；`effects` 为含运行指令的条目数。
pub(super) fn list<H: WebDataRpc + ?Sized>(h: &H, _params: &Value) -> anyhow::Result<Value> {
    let items: Vec<Value> = store(h)?
        .list_phrase_sets()?
        .into_iter()
        .map(|s| {
            let mut v = json!({
                "id": s.id,
                "label": s.label,
                "enabled": s.enabled,
                "entries": s.entries,
                "effects": effects(&s.rows).0,
                "file": s.file,
                "modified": s.modified,
            });
            if let Some(o) = s.origin {
                v["origin"] = json!({
                    "kind": o.kind,
                    "marketId": o.market_id,
                    "version": o.version,
                    "sha256": o.sha256,
                    "url": o.url,
                });
            }
            v
        })
        .collect();
    Ok(Value::Array(items))
}

/// `phraseSets.preview {content}` → `{label, entries, effects, examples: [{code, text, functions}]}`。
/// 不落盘；解析失败或 0 条报错。`label` 取正文顶层 `name`，没有为空串；`examples` 取含运行指令的条目，最多 5 条。
pub(super) fn preview<H: WebDataRpc + ?Sized>(_h: &H, params: &Value) -> anyhow::Result<Value> {
    let doc = wind_store::phrase_sets::parse_importable(str_param(params, "content")?)?;
    let (n, examples) = effects(&doc.rows);
    Ok(json!({
        "label": doc.name,
        "entries": doc.rows.len(),
        "effects": n,
        "examples": examples,
    }))
}

/// `phraseSets.import {id?, name, content, origin?, enable?}` → `{id, entries}`。
/// `name` 仅在正文没有顶层 `name` 时写入；`enable` 缺省开。
pub(super) fn import<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let name = str_param(params, "name")?;
    let content = str_param(params, "content")?;
    let id = match params.get("id").and_then(|v| v.as_str()) {
        Some(id) => id.to_string(),
        None => derive_id(name)?,
    };
    let enable = params
        .get("enable")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let entries = st.import_phrase_set(&id, name, content, origin_param(params), enable)?;
    changed(h);
    Ok(json!({ "id": id, "entries": entries }))
}

/// `phraseSets.update {id, content, origin}` → `{entries}`：在线更新，覆盖正文、保留开关、换来源。
pub(super) fn update<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let id = str_param(params, "id")?;
    let content = str_param(params, "content")?;
    let origin = origin_param(params).ok_or_else(|| anyhow::anyhow!("缺少 origin"))?;
    let cur = st
        .list_phrase_sets()?
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.origin);
    super::universal::ensure_same_market(cur.as_ref(), &origin, id)?;
    let entries = st.replace_phrase_set(id, content, Some(origin))?;
    changed(h);
    Ok(json!({ "entries": entries }))
}

/// `phraseSets.setEnabled {id, enabled}` → `{ok}`。
pub(super) fn set_enabled<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let enabled = params
        .get("enabled")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| anyhow::anyhow!("缺少参数 enabled"))?;
    st.set_phrase_set_enabled(str_param(params, "id")?, enabled)?;
    changed(h);
    Ok(json!({ "ok": true }))
}

/// `phraseSets.delete {id}` → `{ok}`。
pub(super) fn delete<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let r = st.delete_phrase_set(str_param(params, "id")?);
    // 失败也重建：文件可能已删、只是登记没改完
    changed(h);
    r?;
    Ok(json!({ "ok": true }))
}

#[cfg(test)]
#[path = "phrase_sets_tests.rs"]
mod tests;
