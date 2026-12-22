//! `phraseLibs.*`：用户短语分库（文件 `phrases/<名>.phrases.dict.yaml`，文件与开关操作在
//! `wind_store::phrase_libs`）的列表、增删改名、条目增删改、开关与生效方案。主用户短语仍走
//! `phrase.*`，它是分库之外的「默认」库。写成功后发 `phrase_groups` 变更项，协调器重建短语层。

use super::universal::{store, writable};
use super::{
    WebDataRpc, batch_done, code_text_item, i32_param, items_or_single, parse_sort, store_text,
    str_param, ui_text,
};
use serde_json::{Value, json};
use wind_store::phrase_libs::LibEntry;
use wind_store::user_words::PHRASE_GROUPS_CHANGED;

fn changed<H: WebDataRpc + ?Sized>(h: &H) {
    h.apply_user_text_changes(&[PHRASE_GROUPS_CHANGED.to_string()]);
}

fn ok() -> Value {
    json!({ "ok": true })
}

fn name_param(params: &Value) -> anyhow::Result<&str> {
    str_param(params, "name")
}

/// `phraseLibs.list {}` → `[{name, enabled, offSchemas, entries, file, broken}]`，按名升序。
pub(super) fn list<H: WebDataRpc + ?Sized>(h: &H, _params: &Value) -> anyhow::Result<Value> {
    let items: Vec<Value> = store(h)?
        .list_phrase_libs()
        .into_iter()
        .map(|l| {
            json!({
                "name": l.name, "enabled": l.enabled, "offSchemas": l.off_schemas,
                "entries": l.entries, "file": l.file, "broken": l.broken,
            })
        })
        .collect();
    Ok(Value::Array(items))
}

/// `phraseLibs.defaults {}` → `{enabled, offSchemas}`：「默认」库（主用户短语）的开关与方案范围。
/// 改它用 `setEnabled` / `setScope`，`name` 传空串。
pub(super) fn defaults<H: WebDataRpc + ?Sized>(h: &H, _params: &Value) -> anyhow::Result<Value> {
    let (enabled, off) = store(h)?.phrase_default_scope();
    Ok(json!({ "enabled": enabled, "offSchemas": off }))
}

/// `phraseLibs.create {name}` → `{ok}`。
pub(super) fn create<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    writable(h)?.create_phrase_lib(name_param(params)?)?;
    changed(h);
    Ok(ok())
}

/// `phraseLibs.rename {name, newName}` → `{ok}`。
pub(super) fn rename<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    writable(h)?.rename_phrase_lib(name_param(params)?, str_param(params, "newName")?)?;
    changed(h);
    Ok(ok())
}

/// `phraseLibs.delete {name}` → `{ok}`：删文件与登记。
pub(super) fn delete<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    writable(h)?.delete_phrase_lib(name_param(params)?)?;
    changed(h);
    Ok(ok())
}

/// `phraseLibs.setEnabled {name, enabled}` → `{ok}`。
pub(super) fn set_enabled<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let enabled = params
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or_else(|| anyhow::anyhow!("缺少参数 enabled"))?;
    writable(h)?.set_phrase_lib_enabled(name_param(params)?, enabled)?;
    changed(h);
    Ok(ok())
}

/// `phraseLibs.setScope {name, offSchemas}` → `{ok}`：不生效的方案。
pub(super) fn set_scope<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let off: Vec<String> = params
        .get("offSchemas")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("缺少参数 offSchemas"))?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    writable(h)?.set_phrase_lib_scope(name_param(params)?, off)?;
    changed(h);
    Ok(ok())
}

fn entry_json(e: &LibEntry) -> Value {
    json!({
        "code": e.code, "text": ui_text(&e.text), "weight": e.weight,
        "position": e.position, "enabled": e.enabled, "isSystem": false,
    })
}

/// `phraseLibs.entries {name, offset?, limit?, prefix?, sortBy?, sortOrder?}` →
/// `{items: [{code, text, weight, position, enabled, isSystem}], total}`（形同 `phrase.listUser`）。
/// `prefix` 按编码前缀或内容包含匹配（不分大小写）。
pub(super) fn entries<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let mut all = store(h)?.phrase_lib_entries(name_param(params)?)?;
    if let Some(q) = params
        .get("prefix")
        .or_else(|| params.get("query"))
        .and_then(Value::as_str)
        .map(str::to_lowercase)
        .filter(|q| !q.is_empty())
    {
        all.retain(|e| e.code.to_lowercase().starts_with(&q) || e.text.to_lowercase().contains(&q));
    }
    if let Some((by, desc)) = parse_sort(params, &["code", "text", "weight", "position", "enabled"])
    {
        all.sort_by(|a, b| {
            let ord = match by {
                "weight" => a.weight.cmp(&b.weight),
                "position" => a.position.cmp(&b.position),
                "enabled" => a.enabled.cmp(&b.enabled),
                "text" => a.text.cmp(&b.text),
                _ => a.code.cmp(&b.code),
            };
            if desc { ord.reverse() } else { ord }
        });
    }
    let total = all.len();
    let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(100) as usize;
    let items: Vec<Value> = all
        .iter()
        .skip(offset)
        .take(limit)
        .map(entry_json)
        .collect();
    Ok(json!({ "items": items, "total": total }))
}

fn add_item(p: &Value) -> anyhow::Result<(String, String, i32, i32)> {
    let (code, text) = code_text_item(p)?;
    let weight = p
        .get("weight")
        .and_then(Value::as_i64)
        .unwrap_or(wind_store::phrases::DEFAULT_USER_PHRASE_WEIGHT as i64) as i32;
    Ok((code, text, i32_param(p, "position"), weight))
}

/// `phraseLibs.add {name, code, text, position?, weight?}` 或 `{name, items: [...]}` → `{ok}` /
/// `{ok, count}`。同编码同内容已有则覆盖权重与次序。
pub(super) fn add<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let (rows, batch) = items_or_single(params, add_item)?;
    let n = writable(h)?.add_phrase_lib_entries(name_param(params)?, &rows)?;
    changed(h);
    Ok(if batch { batch_done(n) } else { ok() })
}

/// `phraseLibs.update {name, code, text, newCode?, newText?, position?, weight?, enabled?}` → `{ok}`。
pub(super) fn update<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let name = name_param(params)?;
    let (code, text) = code_text_item(params)?;
    let new_code = params
        .get("newCode")
        .and_then(Value::as_str)
        .unwrap_or(&code)
        .to_string();
    let new_text = params
        .get("newText")
        .and_then(Value::as_str)
        .map(store_text)
        .unwrap_or_else(|| text.clone());
    let old = st
        .phrase_lib_entries(name)?
        .into_iter()
        .find(|e| e.code == code && e.text == text)
        .ok_or_else(|| anyhow::anyhow!("条目不存在"))?;
    let pick = |k: &str, d: i32| {
        params
            .get(k)
            .and_then(Value::as_i64)
            .map_or(d, |n| n as i32)
    };
    st.update_phrase_lib_entry(
        name,
        &code,
        &text,
        &new_code,
        &new_text,
        pick("position", old.position),
        pick("weight", old.weight),
    )?;
    if let Some(en) = params.get("enabled").and_then(Value::as_bool) {
        st.set_phrase_lib_entries_enabled(name, &[(new_code, new_text)], en)?;
    }
    changed(h);
    Ok(ok())
}

/// `phraseLibs.remove {name, code, text}` 或 `{name, items}` → `{ok}` / `{ok, count}`。
pub(super) fn remove<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let (keys, batch) = items_or_single(params, code_text_item)?;
    writable(h)?.remove_phrase_lib_entries(name_param(params)?, &keys)?;
    changed(h);
    Ok(if batch { batch_done(keys.len()) } else { ok() })
}

/// `phraseLibs.setEntryEnabled {name, enabled, code, text}` 或 `{name, enabled, items}`。
pub(super) fn set_entry_enabled<H: WebDataRpc + ?Sized>(
    h: &H,
    params: &Value,
) -> anyhow::Result<Value> {
    let (keys, batch) = items_or_single(params, code_text_item)?;
    let enabled = params
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    writable(h)?.set_phrase_lib_entries_enabled(name_param(params)?, &keys, enabled)?;
    changed(h);
    Ok(if batch { batch_done(keys.len()) } else { ok() })
}

/// `phraseLibs.clear {name}` → `{ok, count}`：清空条目（保留分库）。
pub(super) fn clear<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let n = writable(h)?.clear_phrase_lib(name_param(params)?)?;
    changed(h);
    Ok(batch_done(n))
}
