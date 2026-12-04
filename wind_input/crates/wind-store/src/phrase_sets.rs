//! 短语集（设计 `universal-dicts-plan-p7.md`）：`<数据目录>/phrase_sets/<id>.phrases.toml`，
//! 格式同 `system.phrases.toml` 的 `[[phrases]]`，可带顶层 `name` / `version`；登记（开关、来源）
//! 在 `phrase_sets/index.toml` 的 `[[set]]`。这里只管文件与登记，条目的解析与生效归协调器。

use crate::store::Store;
use crate::universal::{
    Origin, Registration, entry_mut, id_of, load_index_at, set_origin, stamped,
};
use crate::user_dicts::validate_name;
use std::path::{Path, PathBuf};
use wind_userdata::issues::{self, IssueKind};
use wind_userdata::text::fold;

/// 短语集目录名（相对用户数据目录）。
pub const DIR: &str = "phrase_sets";
/// 登记文件名（相对 [`DIR`]）。
pub const INDEX: &str = "index.toml";
const SUFFIX: &str = ".phrases.toml";
const INDEX_BANNER: &str = "# 清风输入法短语集登记";

/// 条目的编码与文字。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhraseRow {
    pub code: String,
    pub text: String,
}

/// 一个短语集文件的概要。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhraseDoc {
    pub name: String,
    pub version: String,
    /// 各条目（统计运行指令、给预览示例用）。
    pub rows: Vec<PhraseRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhraseSetInfo {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub entries: usize,
    pub rows: Vec<PhraseRow>,
    /// 相对数据目录、`/` 分隔。
    pub file: String,
    pub origin: Option<Origin>,
    /// 有 `origin.sha256` 且与当前文件内容的 sha256 不同。
    pub modified: bool,
}

/// 已启用的短语集文件，交协调器解析。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnabledSet {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
}

pub fn dir(text_dir: &Path) -> PathBuf {
    text_dir.join(DIR)
}

pub fn source_path(text_dir: &Path, id: &str) -> PathBuf {
    dir(text_dir).join(format!("{id}{SUFFIX}"))
}

fn index_path(text_dir: &Path) -> PathBuf {
    dir(text_dir).join(INDEX)
}

fn scan_ids(text_dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir(text_dir)) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let file = e.file_name().to_str()?.to_string();
            let id = file.strip_suffix(SUFFIX)?;
            (e.path().is_file() && validate_name(id).is_ok()).then(|| id.to_string())
        })
        .collect();
    ids.sort();
    ids
}

/// 目录里每个 `*.phrases.toml` 一项，按 id 排序；index 没登记的按未启用，登记了但文件不在的忽略。
pub fn registrations(text_dir: &Path) -> Vec<Registration> {
    let idx = load_index_at(&index_path(text_dir), "set", "短语集");
    scan_ids(text_dir)
        .into_iter()
        .map(|id| {
            idx.iter()
                .find(|r| r.id == id)
                .cloned()
                .unwrap_or_else(|| Registration {
                    id,
                    enabled: false,
                    off_schemas: Vec::new(),
                    origin: None,
                })
        })
        .collect()
}

/// 登记文件与各源文件的内容指纹。
pub fn fingerprint(text_dir: &Path) -> String {
    let mut s = crate::user_dicts::file_fingerprint(&index_path(text_dir));
    for id in scan_ids(text_dir) {
        s.push_str(&format!(
            "|{id}={}",
            crate::user_dicts::file_fingerprint(&source_path(text_dir, &id))
        ));
    }
    s
}

/// 解析短语集正文：toml 须合法，`[[phrases]]` 每条都要有字符串 `code` 与 `text`。条数可为 0。
pub fn parse_doc(content: &str) -> anyhow::Result<PhraseDoc> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let table: toml::Table = content
        .parse()
        .map_err(|e| anyhow::anyhow!("短语集不是合法的 TOML：{e}"))?;
    let s = |k: &str| {
        table
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let mut rows = Vec::new();
    match table.get("phrases") {
        None => {}
        Some(toml::Value::Array(a)) => {
            for (i, p) in a.iter().enumerate() {
                let field = |k: &str| p.get(k).and_then(|v| v.as_str()).filter(|v| !v.is_empty());
                match (field("code"), field("text")) {
                    (Some(c), Some(t)) => rows.push(PhraseRow {
                        code: c.to_string(),
                        text: t.to_string(),
                    }),
                    _ => anyhow::bail!("第 {} 条短语缺少 code 或 text", i + 1),
                }
            }
        }
        Some(_) => anyhow::bail!("phrases 须是 [[phrases]] 数组"),
    }
    Ok(PhraseDoc {
        name: s("name"),
        version: s("version"),
        rows,
    })
}

/// 导入 / 预览用：同 [`parse_doc`]，且至少一条。
pub fn parse_importable(content: &str) -> anyhow::Result<PhraseDoc> {
    let d = parse_doc(content)?;
    if d.rows.is_empty() {
        anyhow::bail!("没有可导入的短语");
    }
    Ok(d)
}

/// 落盘正文：`name` 非空且正文没有顶层 `name` 键时补在最前。
fn body_with_name(content: &str, name: &str) -> anyhow::Result<String> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let table: toml::Table = content.parse()?;
    let name = name.trim();
    if name.is_empty() || table.contains_key("name") {
        return Ok(content.to_string());
    }
    Ok(format!(
        "name = {}\n{content}",
        toml::Value::String(name.to_string())
    ))
}

fn read_file(p: &Path) -> anyhow::Result<(String, Vec<u8>)> {
    let Some((b, _)) = fold::read_text(p)? else {
        anyhow::bail!("短语集不存在：{}", p.display());
    };
    Ok((String::from_utf8_lossy(&b).into_owned(), b))
}

impl Store {
    fn phrase_set_file(&self, id: &str) -> anyhow::Result<PathBuf> {
        validate_name(id)?;
        let p = source_path(self.user_text_dir(), id);
        if !p.is_file() {
            anyhow::bail!("短语集不存在：{id}");
        }
        Ok(p)
    }

    fn modify_phrase_set_index(
        &self,
        f: impl FnOnce(&mut Vec<toml::Value>) -> bool,
    ) -> anyhow::Result<()> {
        let p = index_path(self.user_text_dir());
        self.modify_index_at(&p, "set", INDEX_BANNER, f)
    }

    pub fn list_phrase_sets(&self) -> anyhow::Result<Vec<PhraseSetInfo>> {
        let root = self.user_text_dir();
        Ok(registrations(root)
            .into_iter()
            .map(|r| {
                let p = source_path(root, &r.id);
                let (doc, modified) = match read_file(&p).and_then(|(s, b)| Ok((parse_doc(&s)?, b)))
                {
                    Ok((d, bytes)) => {
                        issues::clear(&p);
                        let modified = r.origin.as_ref().is_some_and(|o| {
                            !o.sha256.is_empty()
                                && !o
                                    .sha256
                                    .eq_ignore_ascii_case(&crate::universal::sha256_hex(&bytes))
                        });
                        (d, modified)
                    }
                    Err(_) => {
                        issues::report(&p, IssueKind::Isolated);
                        (PhraseDoc::default(), false)
                    }
                };
                PhraseSetInfo {
                    label: if doc.name.is_empty() {
                        r.id.clone()
                    } else {
                        doc.name
                    },
                    file: format!("{DIR}/{}{SUFFIX}", r.id),
                    enabled: r.enabled,
                    entries: doc.rows.len(),
                    rows: doc.rows,
                    origin: r.origin,
                    modified,
                    id: r.id,
                }
            })
            .collect())
    }

    /// 写成新短语集并登记（`enable` 决定开关）；id 已存在、正文不合法或 0 条报错。返回条数。
    pub fn import_phrase_set(
        &self,
        id: &str,
        name: &str,
        content: &str,
        origin: Option<Origin>,
        enable: bool,
    ) -> anyhow::Result<usize> {
        self.ensure_writable()?;
        validate_name(id)?;
        let p = source_path(self.user_text_dir(), id);
        if p.exists() {
            anyhow::bail!("短语集已存在：{id}");
        }
        self.check_not_editing(&p)?;
        let n = parse_importable(content)?.rows.len();
        let text = body_with_name(content, name)?;
        fold::commit_text(&p, text.as_bytes(), Some(&fold::fingerprint(None)))?;
        let origin = stamped(origin, &text);
        self.modify_phrase_set_index(|list| {
            let t = entry_mut(list, id);
            t.insert("enabled".into(), toml::Value::Boolean(enable));
            set_origin(t, origin.as_ref());
            true
        })?;
        Ok(n)
    }

    /// 覆盖已有短语集的正文（更新用）：保留开关；新正文没有 `name` 时沿用旧的；`origin` 为 None 清来源。
    pub fn replace_phrase_set(
        &self,
        id: &str,
        content: &str,
        origin: Option<Origin>,
    ) -> anyhow::Result<usize> {
        self.ensure_writable()?;
        let p = self.phrase_set_file(id)?;
        self.check_not_editing(&p)?;
        let n = parse_importable(content)?.rows.len();
        let (old_text, old) = read_file(&p)?;
        let old_name = parse_doc(&old_text).map(|d| d.name).unwrap_or_default();
        let text = body_with_name(content, &old_name)?;
        fold::commit_text(&p, text.as_bytes(), Some(&fold::fingerprint(Some(&old))))?;
        let origin = stamped(origin, &text);
        self.modify_phrase_set_index(|list| {
            set_origin(entry_mut(list, id), origin.as_ref());
            true
        })?;
        Ok(n)
    }

    pub fn set_phrase_set_enabled(&self, id: &str, enabled: bool) -> anyhow::Result<()> {
        self.ensure_writable()?;
        self.phrase_set_file(id)?;
        self.modify_phrase_set_index(|list| {
            let t = entry_mut(list, id);
            let was = t.get("enabled").and_then(|v| v.as_bool());
            t.insert("enabled".into(), toml::Value::Boolean(enabled));
            was != Some(enabled)
        })
    }

    /// 删文件和登记。
    pub fn delete_phrase_set(&self, id: &str) -> anyhow::Result<()> {
        self.ensure_writable()?;
        let p = self.phrase_set_file(id)?;
        self.check_not_editing(&p)?;
        self.check_not_editing(&index_path(self.user_text_dir()))?;
        std::fs::remove_file(&p)?;
        fold::remove_backup(&p);
        issues::clear(&p);
        self.modify_phrase_set_index(|list| {
            let before = list.len();
            list.retain(|v| id_of(v) != Some(id));
            list.len() != before
        })
    }

    /// 已启用的短语集文件（按 id 排序）；同时记下此刻的目录指纹，供 [`Self::phrase_sets_changed`] 比对。
    pub fn enabled_phrase_sets(&self) -> Vec<EnabledSet> {
        let root = self.user_text_dir();
        *self
            .phrase_sets_fp
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(fingerprint(root));
        registrations(root)
            .into_iter()
            .filter(|r| r.enabled)
            .map(|r| {
                let path = source_path(root, &r.id);
                let label = read_file(&path)
                    .ok()
                    .and_then(|(s, _)| parse_doc(&s).ok())
                    .map(|d| d.name)
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| r.id.clone());
                EnabledSet {
                    id: r.id,
                    label,
                    path,
                }
            })
            .collect()
    }

    /// 目录指纹与上次 [`Self::enabled_phrase_sets`] 时不同（`dict.reload` 全量扫描用）；从没取过则只记下、不报变。
    pub fn phrase_sets_changed(&self) -> bool {
        let now = fingerprint(self.user_text_dir());
        let mut g = self
            .phrase_sets_fp
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let changed = g.as_ref().is_some_and(|last| *last != now);
        if g.is_none() || changed {
            *g = Some(now);
        }
        changed
    }
}

#[cfg(test)]
#[path = "phrase_sets_tests.rs"]
mod tests;
