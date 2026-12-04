//! `phraseGroups.*`：短语组（设计 `phrase-groups.md` §5）的列表、开关、生效范围、恢复默认，以及市场
//! 短语的预览、导入、更新、删除。文件与登记操作在 `wind_store::phrase_groups`；写成功后发
//! `phrase_groups` 变更项，协调器重新加载短语组。

use super::WebDataRpc;
use super::str_param;
use super::universal::{derive_id, ensure_same_market, origin_param, store, writable};
use serde_json::{Value, json};
use wind_phrase::SystemPhraseEntry;
use wind_store::phrase_groups::GroupLayer;
use wind_store::user_words::PHRASE_GROUPS_CHANGED;

fn changed<H: WebDataRpc + ?Sized>(h: &H) {
    h.apply_user_text_changes(&[PHRASE_GROUPS_CHANGED.to_string()]);
}

/// 含运行指令的条目数与最多 5 条示例。
fn effects(rows: &[SystemPhraseEntry]) -> (usize, Vec<Value>) {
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

fn id_param(params: &Value) -> anyhow::Result<&str> {
    str_param(params, "id")
}

/// `phraseGroups.list {}` → `[{id, label, layer: "builtin"|"user", enabled, offSchemas, defaultEnabled,
/// defaultOffSchemas, entries, effects, file, origin?: {kind, marketId, version, sha256, url}, modified,
/// shadowsBuiltin}]`。`entries` / `effects` 按本平台计；`file` 用户层相对数据目录、随包为绝对路径。
pub(super) fn list<H: WebDataRpc + ?Sized>(h: &H, _params: &Value) -> anyhow::Result<Value> {
    let items: Vec<Value> = store(h)?
        .phrase_groups()
        .into_iter()
        // 本平台一条都没有的随包组（如电脑上的手机常用）不列
        .filter(|g| g.layer != GroupLayer::Builtin || g.broken || !g.entries.is_empty())
        .map(|g| {
            let mut v = json!({
                "id": g.id,
                "label": g.label,
                "layer": g.layer.as_str(),
                "enabled": g.enabled,
                "offSchemas": g.off_schemas,
                "defaultEnabled": g.default_enabled,
                "defaultOffSchemas": g.default_off_schemas,
                "entries": g.entries.len(),
                "effects": effects(&g.entries).0,
                "file": g.file,
                "modified": g.modified,
                "shadowsBuiltin": g.shadows_builtin,
            });
            if let Some(o) = g.origin {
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

/// `phraseGroups.setEnabled {id, enabled}` → `{ok}`。
pub(super) fn set_enabled<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let enabled = params
        .get("enabled")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| anyhow::anyhow!("缺少参数 enabled"))?;
    st.set_phrase_group_enabled(id_param(params)?, enabled)?;
    changed(h);
    Ok(json!({ "ok": true }))
}

/// `phraseGroups.setScope {id, offSchemas}` → `{ok}`：不生效的方案（整体替代文件头的默认）。
pub(super) fn set_scope<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let off = params
        .get("offSchemas")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow::anyhow!("缺少参数 offSchemas"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .ok_or_else(|| anyhow::anyhow!("offSchemas 须为字符串数组"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    st.set_phrase_group_scope(id_param(params)?, off)?;
    changed(h);
    Ok(json!({ "ok": true }))
}

/// `phraseGroups.reset {id}` → `{ok}`：开关与范围回到文件头的默认（来源保留）。
pub(super) fn reset<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    st.reset_phrase_group(id_param(params)?)?;
    changed(h);
    Ok(json!({ "ok": true }))
}

/// `phraseGroups.preview {content}` → `{label, entries, effects, examples: [{code, text, functions}]}`。
/// 不落盘；解析失败或 0 条报错。`label` 取正文顶层 `name`，没有为空串；`entries` 按本平台计；
/// `examples` 取含运行指令的条目，最多 5 条。
pub(super) fn preview<H: WebDataRpc + ?Sized>(_h: &H, params: &Value) -> anyhow::Result<Value> {
    let doc = wind_store::phrase_groups::parse_importable(str_param(params, "content")?)?;
    let (n, examples) = effects(&doc.entries);
    Ok(json!({
        "label": doc.name,
        "entries": doc.entries.len(),
        "effects": n,
        "examples": examples,
    }))
}

/// `phraseGroups.import {id?, name, content, origin?, enable?}` → `{id, entries}`。
/// `name` 仅在正文没有顶层 `name` 时写入；`enable` 缺省开。与随包组同 id 时遮蔽它。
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
    let entries = st.import_phrase_group(&id, name, content, origin_param(params), enable)?;
    changed(h);
    Ok(json!({ "id": id, "entries": entries }))
}

/// `phraseGroups.update {id, content, origin}` → `{entries}`：在线更新，只覆盖装自同一市场条目的
/// 用户层组；保留开关与范围、换来源。
pub(super) fn update<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let id = id_param(params)?;
    let content = str_param(params, "content")?;
    let origin = origin_param(params).ok_or_else(|| anyhow::anyhow!("缺少 origin"))?;
    let cur = st
        .phrase_groups()
        .into_iter()
        .find(|g| g.id == id && g.layer == wind_store::phrase_groups::GroupLayer::User)
        .and_then(|g| g.origin);
    ensure_same_market(cur.as_ref(), &origin, id)?;
    let entries = st.replace_phrase_group(id, content, Some(origin))?;
    changed(h);
    Ok(json!({ "entries": entries }))
}

/// `phraseGroups.delete {id}` → `{ok}`：只删用户层（遮蔽的随包组随之恢复）。
pub(super) fn delete<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let r = st.delete_phrase_group(id_param(params)?);
    // 失败也重新加载：文件可能已删、只是登记没改完
    changed(h);
    r?;
    Ok(json!({ "ok": true }))
}

#[cfg(test)]
#[path = "phrase_groups_tests.rs"]
mod tests;
