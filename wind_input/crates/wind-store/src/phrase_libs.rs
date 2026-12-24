//! 用户短语分库：`<数据目录>/phrases/<名>.phrases.dict.yaml`，一个文件一个分库（不递归）。
//!
//! 主用户短语（`phrases.dict.yaml`）是「默认」分库，原样保留；分库与它同格式（表头 + 行），但只有
//! `code / text / weight / position / enabled` 五列，手写更省事。开关与不生效的方案记在
//! `phrases/libs.toml` 的 `[[lib]]`（缺省：启用、所有方案生效）。输入时分库条目按**用户短语**
//! 进短语层，所属组 id 是 [`group_id`]，组规则即这里的开关与 `off_schemas`。
//!
//! 与系统短语组（`<id>.phrases.toml`，只读）共用 `phrases/` 目录，靠后缀区分，互不枚举。

use crate::phrase_groups::GroupReg;
use crate::phrases::DEFAULT_USER_PHRASE_WEIGHT;
use crate::store::Store;
use crate::universal::{id_of, load_index_at};
use crate::user_dicts::{file_fingerprint, validate_name};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wind_phrase::PhraseGroupRule;
use wind_userdata::issues::{self, IssueKind};
use wind_userdata::text::table::TextTable;
use wind_userdata::text::{banner, fold};

/// 分库文件后缀。
pub const SUFFIX: &str = ".phrases.dict.yaml";
/// 登记文件名（相对 `phrases/`）。
pub const META: &str = "libs.toml";
/// 分库文件的列。
pub const LIB_COLS: &[&str] = &["code", "text", "weight", "position", "enabled"];
/// 短语层里分库条目所属组 id 的前缀。
const GROUP_PREFIX: &str = "lib:";

/// 短语层里分库 `name` 的组 id。
pub fn group_id(name: &str) -> String {
    format!("{GROUP_PREFIX}{name}")
}

fn dir(text_dir: &Path) -> PathBuf {
    text_dir.join(wind_phrase::groups::DIR)
}

pub fn meta_path(text_dir: &Path) -> PathBuf {
    dir(text_dir).join(META)
}

pub fn lib_path(text_dir: &Path, name: &str) -> PathBuf {
    dir(text_dir).join(format!("{name}{SUFFIX}"))
}

/// 分库文件名 → 分库名；不是分库文件名为 None。`fold_case`：后缀不分大小写（Windows）。
pub(crate) fn lib_name(file: &str, fold_case: bool) -> Option<&str> {
    let cut = file.len().checked_sub(SUFFIX.len())?;
    let (name, suffix) = (file.get(..cut)?, file.get(cut..)?);
    let same = suffix == SUFFIX || (fold_case && suffix.eq_ignore_ascii_case(SUFFIX));
    (same && validate_name(name).is_ok()).then_some(name)
}

/// 分库名（升序）。
fn lib_names(text_dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir(text_dir)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let file = e.file_name().to_str()?.to_string();
            let name = file.strip_suffix(SUFFIX)?;
            (e.path().is_file() && validate_name(name).is_ok()).then(|| name.to_string())
        })
        .collect();
    names.sort();
    names
}

fn registrations(text_dir: &Path) -> Vec<GroupReg> {
    load_index_at(&meta_path(text_dir), "lib", "用户短语分库")
}

/// 分库文件与登记的内容指纹（并进短语组指纹，手改文件后全量重载能发现）。
pub fn fingerprint(text_dir: &Path) -> String {
    let mut s = file_fingerprint(&meta_path(text_dir));
    for n in lib_names(text_dir) {
        s.push_str(&format!(
            "|lib:{n}={}",
            file_fingerprint(&lib_path(text_dir, &n))
        ));
    }
    s
}

/// 分库里的一条短语。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibEntry {
    pub code: String,
    pub text: String,
    pub weight: i32,
    pub position: i32,
    pub enabled: bool,
}

/// 分库概要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibInfo {
    pub name: String,
    pub enabled: bool,
    pub off_schemas: Vec<String>,
    pub entries: usize,
    /// 相对数据目录、`/` 分隔。
    pub file: String,
    /// 文件解析失败（被隔离，不往里写）。
    pub broken: bool,
}

/// 写坏的行数：缺编码或内容（条目被跳过），或权重 / 次序不是整数（按默认值用）。
fn bad_lines(t: &TextTable) -> usize {
    let doc = t.doc();
    let bad_int = |s: &str| !s.trim().is_empty() && s.trim().parse::<i32>().is_err();
    doc.rows
        .iter()
        .filter(|r| {
            doc.get(r, "code").is_empty()
                || doc.get(r, "text").is_empty()
                || bad_int(doc.get(r, "weight"))
                || bad_int(doc.get(r, "position"))
        })
        .count()
}

/// 按表的现状更新文件问题登记；与已登记的相同就不动（每次重建短语层都会走到，免得反复告警）。
fn report_issues(t: &TextTable) {
    let want = if t.isolated() {
        Some(IssueKind::Isolated)
    } else {
        Some(bad_lines(t))
            .filter(|n| *n > 0)
            .map(IssueKind::BadLines)
    };
    let now = issues::list_under(t.path())
        .into_iter()
        .find(|i| i.path == t.path())
        .map(|i| i.kind);
    match want {
        w if w == now => {}
        Some(k) => issues::report(t.path(), k),
        None => issues::clear(t.path()),
    }
}

fn entries_of(t: &TextTable) -> Vec<LibEntry> {
    let doc = t.doc();
    let mut v: Vec<LibEntry> = doc
        .rows
        .iter()
        .filter(|r| !doc.get(r, "code").is_empty() && !doc.get(r, "text").is_empty())
        .map(|r| LibEntry {
            code: doc.get(r, "code").to_string(),
            text: doc.get(r, "text").to_string(),
            weight: doc
                .get(r, "weight")
                .trim()
                .parse()
                .unwrap_or(DEFAULT_USER_PHRASE_WEIGHT),
            position: doc.get(r, "position").trim().parse().unwrap_or(0),
            enabled: !matches!(doc.get(r, "enabled").trim(), "0"),
        })
        .collect();
    v.sort_by(|a, b| (&a.code, &a.text).cmp(&(&b.code, &b.text)));
    v
}

fn fields(e: &LibEntry) -> Vec<String> {
    vec![
        e.code.clone(),
        e.text.clone(),
        e.weight.to_string(),
        e.position.to_string(),
        if e.enabled { "1" } else { "0" }.into(),
    ]
}

fn validate_entry(code: &str, text: &str) -> anyhow::Result<()> {
    if code.trim().is_empty() || text.is_empty() {
        anyhow::bail!("编码与内容都不能为空");
    }
    Ok(())
}

impl Store {
    fn phrase_lib_table(&self, name: &str) -> Arc<TextTable> {
        let mut m = self
            .phrase_lib_tables
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        m.entry(name.to_string())
            .or_insert_with(|| {
                Arc::new(TextTable::open(
                    lib_path(self.user_text_dir(), name),
                    LIB_COLS,
                    "phrase_lib",
                ))
            })
            .clone()
    }

    /// 按文件现状更新过、文件问题已登记的分库表。
    fn synced_phrase_lib(&self, name: &str) -> Arc<TextTable> {
        let t = self.phrase_lib_table(name);
        t.sync();
        report_issues(&t);
        t
    }

    /// 外部编辑结束：按现状重读该文件并登记问题。登记文件由 `load_index_at` 报。
    pub(crate) fn reread_phrase_lib_file(&self, name: Option<&str>) {
        match name {
            Some(n) if lib_path(self.user_text_dir(), n).is_file() => {
                self.synced_phrase_lib(n);
            }
            Some(n) => issues::clear(&lib_path(self.user_text_dir(), n)),
            None => {
                registrations(self.user_text_dir());
            }
        }
    }

    fn forget_phrase_lib_table(&self, name: &str) {
        self.phrase_lib_tables
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
    }

    /// 已有分库的表（校验名字与存在）。
    fn existing_phrase_lib(&self, name: &str) -> anyhow::Result<Arc<TextTable>> {
        validate_name(name)?;
        if !lib_path(self.user_text_dir(), name).is_file() {
            anyhow::bail!("短语分库不存在：{name}");
        }
        Ok(self.phrase_lib_table(name))
    }

    fn modify_phrase_lib_meta(
        &self,
        f: impl FnOnce(&mut Vec<toml::Value>) -> bool,
    ) -> anyhow::Result<()> {
        let p = meta_path(self.user_text_dir());
        self.modify_index_at(&p, "lib", banner::PHRASE_LIBS_META, f)
    }

    /// 全部分库（含关着的），按名升序。
    pub fn list_phrase_libs(&self) -> Vec<LibInfo> {
        let root = self.user_text_dir();
        let regs = registrations(root);
        lib_names(root)
            .into_iter()
            .map(|name| {
                let reg = regs.iter().find(|r| r.id == name);
                let t = self.synced_phrase_lib(&name);
                LibInfo {
                    enabled: reg.and_then(|r| r.enabled).unwrap_or(true),
                    off_schemas: reg.and_then(|r| r.off_schemas.clone()).unwrap_or_default(),
                    entries: entries_of(&t).len(),
                    file: format!("{}/{name}{SUFFIX}", wind_phrase::groups::DIR),
                    broken: t.isolated(),
                    name,
                }
            })
            .collect()
    }

    /// 「默认」库（主用户短语）的开关与不生效的方案。它在登记里的 id 是空串（分库名不会为空）。
    pub fn phrase_default_scope(&self) -> (bool, Vec<String>) {
        let regs = registrations(self.user_text_dir());
        let reg = regs.iter().find(|r| r.id.is_empty());
        (
            reg.and_then(|r| r.enabled).unwrap_or(true),
            reg.and_then(|r| r.off_schemas.clone()).unwrap_or_default(),
        )
    }

    /// 一个分库的全部条目（含停用的），按 code、text 升序。
    pub fn phrase_lib_entries(&self, name: &str) -> anyhow::Result<Vec<LibEntry>> {
        let t = self.existing_phrase_lib(name)?;
        t.sync();
        Ok(entries_of(&t))
    }

    /// 新建空分库；重名报错。
    pub fn create_phrase_lib(&self, name: &str) -> anyhow::Result<PathBuf> {
        self.ensure_writable()?;
        validate_name(name)?;
        let p = lib_path(self.user_text_dir(), name);
        if p.exists() {
            anyhow::bail!("已有同名的短语分库：{name}");
        }
        std::fs::create_dir_all(dir(self.user_text_dir()))?;
        self.forget_phrase_lib_table(name);
        self.phrase_lib_table(name).replace_all(&[])?;
        Ok(p)
    }

    pub fn rename_phrase_lib(&self, name: &str, new_name: &str) -> anyhow::Result<()> {
        self.ensure_writable()?;
        validate_name(new_name)?;
        let root = self.user_text_dir();
        let from = lib_path(root, name);
        let to = lib_path(root, new_name);
        if !from.is_file() {
            anyhow::bail!("短语分库不存在：{name}");
        }
        if name != new_name && to.exists() {
            anyhow::bail!("已有同名的短语分库：{new_name}");
        }
        self.check_not_editing(&from)?;
        self.check_not_editing(&meta_path(root))?;
        std::fs::rename(&from, &to)?;
        fold::remove_backup(&from);
        self.forget_phrase_lib_table(name);
        self.forget_phrase_lib_table(new_name);
        self.modify_phrase_lib_meta(|list| {
            let mut changed = false;
            for v in list.iter_mut() {
                if id_of(v) == Some(name)
                    && let Some(t) = v.as_table_mut()
                {
                    t.insert("id".into(), toml::Value::String(new_name.to_string()));
                    changed = true;
                }
            }
            changed
        })
    }

    pub fn delete_phrase_lib(&self, name: &str) -> anyhow::Result<()> {
        self.ensure_writable()?;
        validate_name(name)?;
        let root = self.user_text_dir();
        let p = lib_path(root, name);
        if !p.is_file() {
            anyhow::bail!("短语分库不存在：{name}");
        }
        self.check_not_editing(&p)?;
        self.check_not_editing(&meta_path(root))?;
        std::fs::remove_file(&p)?;
        fold::remove_backup(&p);
        issues::clear(&p);
        self.forget_phrase_lib_table(name);
        self.modify_phrase_lib_meta(|list| {
            let before = list.len();
            list.retain(|v| id_of(v) != Some(name));
            list.len() != before
        })
    }

    pub fn set_phrase_lib_enabled(&self, name: &str, enabled: bool) -> anyhow::Result<()> {
        self.ensure_writable()?;
        if !name.is_empty() {
            self.existing_phrase_lib(name)?;
        }
        self.modify_phrase_lib_meta(|list| {
            let t = reg_mut(list, name);
            let was = t.get("enabled").and_then(|v| v.as_bool());
            t.insert("enabled".into(), toml::Value::Boolean(enabled));
            was != Some(enabled)
        })
    }

    /// 设定不生效的方案。
    pub fn set_phrase_lib_scope(&self, name: &str, off_schemas: Vec<String>) -> anyhow::Result<()> {
        self.ensure_writable()?;
        if !name.is_empty() {
            self.existing_phrase_lib(name)?;
        }
        let v = toml::Value::Array(off_schemas.into_iter().map(toml::Value::String).collect());
        self.modify_phrase_lib_meta(|list| {
            let t = reg_mut(list, name);
            let was = t.insert("off_schemas".into(), v.clone());
            was.as_ref() != Some(&v)
        })
    }

    /// 加一条（同 code+text 已有则覆盖权重与次序，保留启停）。
    pub fn add_phrase_lib_entry(
        &self,
        name: &str,
        code: &str,
        text: &str,
        position: i32,
        weight: i32,
    ) -> anyhow::Result<()> {
        self.add_phrase_lib_entries(name, &[(code.into(), text.into(), position, weight)])
            .map(|_| ())
    }

    /// 一批加词（`(code, text, position, weight)`），先全部校验、一次提交。返回条数。
    pub fn add_phrase_lib_entries(
        &self,
        name: &str,
        rows: &[(String, String, i32, i32)],
    ) -> anyhow::Result<usize> {
        self.ensure_writable()?;
        let t = self.existing_phrase_lib(name)?;
        self.check_not_editing(t.path())?;
        for (c, x, _, _) in rows {
            validate_entry(c, x)?;
        }
        t.sync();
        let have = entries_of(&t);
        let edits: Vec<_> = rows
            .iter()
            .map(|(c, x, pos, w)| {
                let enabled = have
                    .iter()
                    .find(|e| &e.code == c && &e.text == x)
                    .is_none_or(|e| e.enabled);
                let e = LibEntry {
                    code: c.clone(),
                    text: x.clone(),
                    weight: *w,
                    position: *pos,
                    enabled,
                };
                (vec![c.clone(), x.clone()], vec![fields(&e)])
            })
            .collect();
        t.edit(&edits, &["code", "text"])?;
        Ok(rows.len())
    }

    /// 改一条：可改键、权重、次序，保留启停。
    #[allow(clippy::too_many_arguments)]
    pub fn update_phrase_lib_entry(
        &self,
        name: &str,
        code: &str,
        text: &str,
        new_code: &str,
        new_text: &str,
        position: i32,
        weight: i32,
    ) -> anyhow::Result<()> {
        self.ensure_writable()?;
        let t = self.existing_phrase_lib(name)?;
        self.check_not_editing(t.path())?;
        validate_entry(new_code, new_text)?;
        t.sync();
        let have = entries_of(&t);
        let old = have
            .iter()
            .find(|e| e.code == code && e.text == text)
            .ok_or_else(|| anyhow::anyhow!("条目不存在"))?;
        let moved = (code, text) != (new_code, new_text);
        if moved
            && have
                .iter()
                .any(|e| e.code == new_code && e.text == new_text)
        {
            anyhow::bail!("分库里已有相同的编码与内容");
        }
        let new = LibEntry {
            code: new_code.into(),
            text: new_text.into(),
            weight,
            position,
            enabled: old.enabled,
        };
        let mut edits = Vec::new();
        if moved {
            edits.push((vec![code.to_string(), text.to_string()], Vec::new()));
        }
        edits.push((vec![new.code.clone(), new.text.clone()], vec![fields(&new)]));
        t.edit(&edits, &["code", "text"])
    }

    /// 删一批（`(code, text)`），一次提交。
    pub fn remove_phrase_lib_entries(
        &self,
        name: &str,
        keys: &[(String, String)],
    ) -> anyhow::Result<()> {
        self.ensure_writable()?;
        let t = self.existing_phrase_lib(name)?;
        self.check_not_editing(t.path())?;
        let mut seen = std::collections::HashSet::new();
        let edits: Vec<_> = keys
            .iter()
            .filter(|k| seen.insert(*k))
            .map(|(c, x)| (vec![c.clone(), x.clone()], Vec::new()))
            .collect();
        if edits.is_empty() {
            return Ok(());
        }
        t.edit(&edits, &["code", "text"])
    }

    /// 一批条目启停，一次提交。
    pub fn set_phrase_lib_entries_enabled(
        &self,
        name: &str,
        keys: &[(String, String)],
        enabled: bool,
    ) -> anyhow::Result<()> {
        self.ensure_writable()?;
        let t = self.existing_phrase_lib(name)?;
        self.check_not_editing(t.path())?;
        t.sync();
        let have = entries_of(&t);
        let edits: Vec<_> = keys
            .iter()
            .filter_map(|(c, x)| {
                let mut e = have.iter().find(|e| &e.code == c && &e.text == x)?.clone();
                e.enabled = enabled;
                Some((vec![c.clone(), x.clone()], vec![fields(&e)]))
            })
            .collect();
        if edits.is_empty() {
            return Ok(());
        }
        t.edit(&edits, &["code", "text"])
    }

    /// 清空一个分库（保留文件）。返回删掉的条数。
    pub fn clear_phrase_lib(&self, name: &str) -> anyhow::Result<usize> {
        self.ensure_writable()?;
        let t = self.existing_phrase_lib(name)?;
        self.check_not_editing(t.path())?;
        t.sync();
        let n = entries_of(&t).len();
        t.replace_all(&[])?;
        Ok(n)
    }

    /// 输入用：全部分库里启用的条目，带分库名（开关与方案范围由 [`Self::phrase_lib_rules`] 判）。
    pub fn phrase_lib_input_entries(&self) -> Vec<(String, LibEntry)> {
        let mut out = Vec::new();
        for name in lib_names(self.user_text_dir()) {
            let t = self.synced_phrase_lib(&name);
            out.extend(
                entries_of(&t)
                    .into_iter()
                    .filter(|e| e.enabled)
                    .map(|e| (name.clone(), e)),
            );
        }
        out
    }

    /// 各分库的组规则（组 id 见 [`group_id`]）。
    /// 「默认」库的规则也在内，组 id 是 `group_id("")`。
    pub fn phrase_lib_rules(&self) -> Vec<PhraseGroupRule> {
        let (enabled, off_schemas) = self.phrase_default_scope();
        std::iter::once(PhraseGroupRule {
            id: group_id(""),
            enabled,
            off_schemas,
        })
        .chain(
            self.list_phrase_libs()
                .into_iter()
                .map(|l| PhraseGroupRule {
                    id: group_id(&l.name),
                    enabled: l.enabled,
                    off_schemas: l.off_schemas,
                }),
        )
        .collect()
    }
}

fn reg_mut<'a>(list: &'a mut Vec<toml::Value>, id: &str) -> &'a mut toml::Table {
    let i = list
        .iter()
        .position(|v| id_of(v) == Some(id))
        .unwrap_or_else(|| {
            let mut t = toml::Table::new();
            t.insert("id".into(), toml::Value::String(id.to_string()));
            list.push(toml::Value::Table(t));
            list.len() - 1
        });
    list[i].as_table_mut().expect("登记项总是表")
}

#[cfg(test)]
#[path = "phrase_libs_tests.rs"]
mod tests;
