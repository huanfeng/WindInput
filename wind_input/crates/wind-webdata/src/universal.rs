//! `universal.*`：通用词库（设计 `universal-dicts.md`）的列表、导入、条目编辑、开关与派生状态。
//! 文件与登记操作在 `wind_store::universal`；写成功后统一走 `universal` 变更项，让协调器
//! 失效相关方案并请求后台复核派生。

use super::{WebDataRpc, str_param, usize_param};
use serde_json::{Value, json};
use wind_store::universal::{UDict, UEntry};
use wind_store::user_words::UNIVERSAL_CHANGED;

pub(super) fn store<H: WebDataRpc + ?Sized>(h: &H) -> anyhow::Result<&wind_store::Store> {
    h.user_store()
        .map(|s| s.as_ref())
        .ok_or_else(|| anyhow::anyhow!("无持久化存储"))
}

/// 写操作的前置：只读模式拒绝。
pub(super) fn writable<H: WebDataRpc + ?Sized>(h: &H) -> anyhow::Result<&wind_store::Store> {
    if let Some(r) = h.storage_readonly_reason() {
        anyhow::bail!("{r}");
    }
    store(h)
}

fn changed<H: WebDataRpc + ?Sized>(h: &H) {
    h.apply_user_text_changes(&[UNIVERSAL_CHANGED.to_string()]);
}

fn status_json<H: WebDataRpc + ?Sized>(h: &H, id: &str) -> Vec<Value> {
    h.engine_mgr()
        .universal_status(id)
        .into_iter()
        .map(|s| {
            let mut v = json!({
                "dataSchema": s.data_schema,
                "state": s.state,
                "rows": s.rows,
                "failed": s.failed,
            });
            if let Some(e) = s.error {
                v["error"] = json!(e);
            }
            v
        })
        .collect()
}

/// `universal.list {}` → `[{id, label, enabled, offSchemas, entries, badLines, file,
/// origin?: {kind, marketId, version, sha256}, modified, status: [{dataSchema, state, rows, failed, error?}]}]`。
pub(super) fn list<H: WebDataRpc + ?Sized>(h: &H, _params: &Value) -> anyhow::Result<Value> {
    let items: Vec<Value> = store(h)?
        .list_universal()?
        .into_iter()
        .map(|u| {
            let mut v = json!({
                "id": u.id,
                "label": u.label,
                "group": u.group,
                "enabled": u.enabled,
                "offSchemas": u.off_schemas,
                "entries": u.entries,
                "badLines": u.bad_lines,
                "file": u.file,
                "modified": u.modified,
                "status": status_json(h, &u.id),
            });
            if let Some(o) = u.origin {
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

/// 缺省的 id：`name` 合法即用；否则去掉非法字符再校验，仍不行报错。
pub(super) fn derive_id(name: &str) -> anyhow::Result<String> {
    if wind_store::user_dicts::validate_name(name).is_ok() {
        return Ok(name.to_string());
    }
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_control() && !"/\\:*?\"<>|".contains(*c))
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim().to_string();
    wind_store::user_dicts::validate_name(&cleaned)
        .map_err(|e| anyhow::anyhow!("无法由名称生成通用词库 id：{e}"))?;
    Ok(cleaned)
}

/// 首个非空、非注释行是 `---` 即通用词库格式，否则按纯词表。
fn is_universal_format(content: &str) -> bool {
    content
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .is_some_and(|l| l == "---")
}

/// `universal.import {id?, name, content, format?: "auto"|"universal"|"wordlist", enable?: bool}`
/// → `{id, entries, badLines}`。解析后一条都没有报错。
pub(super) fn import<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let name = str_param(params, "name")?;
    let content = str_param(params, "content")?;
    let id = match params.get("id").and_then(|v| v.as_str()) {
        Some(id) => id.to_string(),
        None => derive_id(name)?,
    };
    let universal = match params.get("format").and_then(|v| v.as_str()) {
        None | Some("auto") => is_universal_format(content),
        Some("universal") => true,
        Some("wordlist") => false,
        Some(f) => anyhow::bail!("未知格式：{f}"),
    };
    let dict = parse_content(content, name, universal)?;
    let enable = params
        .get("enable")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let entries = st.import_universal(&id, &dict, origin_param(params), enable)?;
    changed(h);
    Ok(json!({ "id": id, "entries": entries, "badLines": dict.bad_lines }))
}

fn parse_content(content: &str, name: &str, universal: bool) -> anyhow::Result<UDict> {
    let dict = if universal {
        let mut d = wind_store::universal::parse(content);
        if d.name.is_empty() {
            d.name = name.to_string();
        }
        d
    } else {
        wind_store::universal::parse_wordlist(content, name)
    };
    if dict.entries.is_empty() {
        anyhow::bail!("没有可导入的词条");
    }
    Ok(dict)
}

/// 请求里的 `origin: {kind, marketId, version, url}`；`sha256` 由 core 按落盘正文算，这里不收。
pub(super) fn origin_param(params: &Value) -> Option<wind_store::universal::Origin> {
    let o = params.get("origin")?.as_object()?;
    let s = |k: &str| o.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    Some(wind_store::universal::Origin {
        kind: s("kind"),
        market_id: s("marketId"),
        version: s("version"),
        sha256: String::new(),
        url: s("url"),
    })
}

/// 在线更新只覆盖原本就装自同一市场条目的库：同 id 的本地库不能被一条链接整库替换。
pub(super) fn ensure_same_market(
    cur: Option<&wind_store::universal::Origin>,
    new: &wind_store::universal::Origin,
    id: &str,
) -> anyhow::Result<()> {
    match cur {
        Some(o) if o.kind == "market" && o.market_id == new.market_id => Ok(()),
        _ => anyhow::bail!("「{id}」不是从这个市场条目安装的，不能在线更新"),
    }
}

/// `universal.update {id, content, origin}` → `{entries, badLines}`：在线更新，覆盖正文、保留开关与范围、
/// 换来源。内容须是通用词库格式。
pub(super) fn update<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let id = str_param(params, "id")?;
    let content = str_param(params, "content")?;
    let dict = parse_content(content, id, true)?;
    let origin = origin_param(params).ok_or_else(|| anyhow::anyhow!("缺少 origin"))?;
    let cur = st
        .list_universal()?
        .into_iter()
        .find(|u| u.id == id)
        .and_then(|u| u.origin);
    ensure_same_market(cur.as_ref(), &origin, id)?;
    let entries = st.replace_universal(id, &dict, Some(origin))?;
    changed(h);
    Ok(json!({ "entries": entries, "badLines": dict.bad_lines }))
}

/// `universal.entries {id, offset?, limit?, query?}` → `{items: [{text, pinyin, weight}], total}`。
/// `query` 按文字或拼音子串过滤（忽略大小写）；`pinyin` / `weight` 缺为 null。
pub(super) fn entries<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let d: UDict = store(h)?.universal_entries(str_param(params, "id")?)?;
    let q = params
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    let rows: Vec<&UEntry> = d
        .entries
        .iter()
        .filter(|e| {
            q.is_empty()
                || e.text.to_lowercase().contains(&q)
                || e.pinyin
                    .as_deref()
                    .is_some_and(|p| p.to_lowercase().contains(&q))
        })
        .collect();
    let total = rows.len();
    let items: Vec<Value> = rows
        .into_iter()
        .skip(usize_param(params, "offset", 0))
        .take(usize_param(params, "limit", 50))
        .map(|e| json!({ "text": e.text, "pinyin": e.pinyin, "weight": e.weight }))
        .collect();
    Ok(json!({ "items": items, "total": total }))
}

/// `universal.saveEntries {id, entries: [{text, pinyin?, weight?}]}` → `{entries: n}`：整体替换正文。
pub(super) fn save_entries<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let id = str_param(params, "id")?;
    let raw = params
        .get("entries")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow::anyhow!("缺少参数 entries"))?;
    let entries = raw
        .iter()
        .map(|e| {
            let weight = match e.get("weight") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_i64()
                        .and_then(|w| i32::try_from(w).ok())
                        .ok_or_else(|| anyhow::anyhow!("权重须是整数：{v}"))?,
                ),
            };
            Ok(UEntry {
                text: str_param(e, "text")?.to_string(),
                pinyin: e
                    .get("pinyin")
                    .and_then(|v| v.as_str())
                    .filter(|p| !p.trim().is_empty())
                    .map(str::to_string),
                weight,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let n = st.write_universal_entries(id, entries)?;
    changed(h);
    Ok(json!({ "entries": n }))
}

/// `universal.setEnabled {id, enabled}` → `{ok}`。
pub(super) fn set_enabled<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let enabled = params
        .get("enabled")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| anyhow::anyhow!("缺少参数 enabled"))?;
    st.set_universal_enabled(str_param(params, "id")?, enabled)?;
    changed(h);
    Ok(json!({ "ok": true }))
}

/// `universal.setScope {id, offSchemas: [..]}` → `{ok}`：整体替换关闭生效的方案。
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
    st.set_universal_scope(str_param(params, "id")?, off)?;
    changed(h);
    Ok(json!({ "ok": true }))
}

/// `universal.delete {id}` → `{ok}`。
pub(super) fn delete<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    let st = writable(h)?;
    let r = st.delete_universal(str_param(params, "id")?);
    // 失败也失效：文件可能已删、只是登记没改完，引擎不能留着旧数据
    changed(h);
    r?;
    Ok(json!({ "ok": true }))
}

/// `universal.status {id}` → `[{dataSchema, state, rows, failed, error?}]`。
pub(super) fn status<H: WebDataRpc + ?Sized>(h: &H, params: &Value) -> anyhow::Result<Value> {
    Ok(Value::Array(status_json(h, str_param(params, "id")?)))
}

#[cfg(test)]
#[path = "universal_tests.rs"]
mod tests;
