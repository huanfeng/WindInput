//! 短语组（设计 `docs/design/phrase-groups.md`）：随包组（安装层 / 定制层，协调器枚举后经
//! [`Store::set_builtin_phrase_groups`] 交进来）+ 用户层 `<数据目录>/phrases/<id>.phrases.toml`，同 id
//! 用户层遮蔽随包。登记（开关、生效范围、来源）在 `phrases/index.toml` 的 `[[group]]`，只记与文件头
//! 默认不同的项。条目的生效归协调器。

use crate::store::Store;
use crate::universal::{Origin, id_of, load_index_at, set_origin, stamped};
use crate::user_dicts::validate_name;
use std::path::{Path, PathBuf};
use wind_phrase::SystemPhraseEntry;
use wind_phrase::groups::{LEGACY_ID, LEGACY_LABEL, PhraseGroupDoc, SUFFIX, parse_group_doc};
use wind_userdata::issues::{self, IssueKind};
use wind_userdata::text::fold;

/// 用户层组目录名（相对用户数据目录），与随包的 `phrases/` 同名。
pub const DIR: &str = wind_phrase::groups::DIR;
/// 登记文件名（相对 [`DIR`]）。
pub const INDEX: &str = "index.toml";
const INDEX_BANNER: &str = "# 清风输入法短语组登记";

/// 组在哪一层。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupLayer {
    Builtin,
    User,
}

impl GroupLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            GroupLayer::Builtin => "builtin",
            GroupLayer::User => "user",
        }
    }
}

/// 随包组文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltinGroupFile {
    pub id: String,
    pub path: PathBuf,
}

/// 登记的一项；`None` = 用文件头的默认。
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct GroupReg {
    pub id: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub off_schemas: Option<Vec<String>>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// 一个组的全貌（文件已按本平台解析）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhraseGroup {
    pub id: String,
    pub label: String,
    pub layer: GroupLayer,
    pub path: PathBuf,
    /// 用户层：相对数据目录、`/` 分隔；随包：绝对路径。
    pub file: String,
    pub enabled: bool,
    pub off_schemas: Vec<String>,
    /// 文件头给的默认（缺省开、不排除方案）。
    pub default_enabled: bool,
    pub default_off_schemas: Vec<String>,
    pub origin: Option<Origin>,
    /// 有 `origin.sha256` 且与当前文件内容的 sha256 不同。
    pub modified: bool,
    /// 用户层文件遮蔽了同 id 的随包组。
    pub shadows_builtin: bool,
    pub entries: Vec<SystemPhraseEntry>,
    /// 文件读不了或解析失败（`entries` 为空）。
    pub broken: bool,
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

fn user_ids(text_dir: &Path) -> Vec<String> {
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

/// 登记（`[[group]]`）。
pub fn registrations(text_dir: &Path) -> Vec<GroupReg> {
    load_index_at(&index_path(text_dir), "group", "短语组")
}

/// 登记文件与各用户层组文件的内容指纹。
pub fn fingerprint(text_dir: &Path) -> String {
    let mut s = crate::user_dicts::file_fingerprint(&index_path(text_dir));
    for id in user_ids(text_dir) {
        s.push_str(&format!(
            "|{id}={}",
            crate::user_dicts::file_fingerprint(&source_path(text_dir, &id))
        ));
    }
    // 用户短语分库也算：手改分库文件后，全量重载据此重建短语层
    s.push_str(&crate::phrase_libs::fingerprint(text_dir));
    s
}

/// 导入 / 预览用：同 [`parse_group_doc`]，且至少一条（任一平台）。
pub fn parse_importable(content: &str) -> anyhow::Result<PhraseGroupDoc> {
    let d = parse_group_doc(content).map_err(|e| anyhow::anyhow!(e))?;
    if d.total == 0 {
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

fn read_user_file(p: &Path) -> anyhow::Result<(String, Vec<u8>)> {
    let Some((b, _)) = fold::read_text(p)? else {
        anyhow::bail!("短语组不存在：{}", p.display());
    };
    Ok((String::from_utf8_lossy(&b).into_owned(), b))
}

/// 登记里取（没有就新建、只带 id）某组的表。
fn group_entry_mut<'a>(list: &'a mut Vec<toml::Value>, id: &str) -> &'a mut toml::Table {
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

fn build_group(
    id: String,
    layer: GroupLayer,
    path: PathBuf,
    reg: Option<&GroupReg>,
    shadows_builtin: bool,
) -> PhraseGroup {
    let read = match layer {
        GroupLayer::User => read_user_file(&path),
        GroupLayer::Builtin => std::fs::read(&path)
            .map(|b| (String::from_utf8_lossy(&b).into_owned(), b))
            .map_err(anyhow::Error::from),
    };
    let parsed =
        read.and_then(|(s, b)| Ok((parse_group_doc(&s).map_err(|e| anyhow::anyhow!(e))?, b)));
    let (doc, bytes, broken) = match parsed {
        Ok((d, b)) => {
            if layer == GroupLayer::User {
                issues::clear(&path);
            }
            (d, b, false)
        }
        Err(e) => {
            tracing::warn!("短语组 {id} 读取或解析失败：{e:#}");
            if layer == GroupLayer::User {
                issues::report(&path, IssueKind::Isolated);
            }
            (PhraseGroupDoc::default(), Vec::new(), true)
        }
    };
    let default_enabled = doc.enabled.unwrap_or(true);
    let default_off_schemas = doc.off_schemas.clone().unwrap_or_default();
    let enabled = match reg {
        // 用户层登记没写开关（只改过范围、或恢复过默认）仍按未启用
        Some(r) => r
            .enabled
            .unwrap_or(layer == GroupLayer::Builtin && default_enabled),
        // 用户层文件缺登记 ⇒ 未启用（手工放进来或同步来的先不生效）
        None => layer == GroupLayer::Builtin && default_enabled,
    };
    let off_schemas = reg
        .and_then(|r| r.off_schemas.clone())
        .unwrap_or_else(|| default_off_schemas.clone());
    let origin = reg.and_then(|r| r.origin.clone());
    let modified = !broken
        && origin.as_ref().is_some_and(|o| {
            !o.sha256.is_empty()
                && !o
                    .sha256
                    .eq_ignore_ascii_case(&crate::universal::sha256_hex(&bytes))
        });
    let label = if !doc.name.is_empty() {
        doc.name
    } else if id == LEGACY_ID && layer == GroupLayer::Builtin {
        LEGACY_LABEL.to_string()
    } else {
        id.clone()
    };
    let file = match layer {
        GroupLayer::User => format!("{DIR}/{id}{SUFFIX}"),
        GroupLayer::Builtin => path.to_string_lossy().into_owned(),
    };
    PhraseGroup {
        id,
        label,
        layer,
        path,
        file,
        enabled,
        off_schemas,
        default_enabled,
        default_off_schemas,
        origin,
        modified,
        shadows_builtin,
        entries: doc.entries,
        broken,
    }
}

impl Store {
    /// 设定随包组文件（协调器每次加载前按资源层枚举后交进来）。
    pub fn set_builtin_phrase_groups(&self, files: Vec<BuiltinGroupFile>) {
        *self
            .phrase_builtin_groups
            .write()
            .unwrap_or_else(|e| e.into_inner()) = files;
    }

    fn builtin_phrase_groups(&self) -> Vec<BuiltinGroupFile> {
        self.phrase_builtin_groups
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 全部组（含未启用的），按枚举序：随包组（按 id）在前，用户层组（按 id）在后；同 id 用户层遮蔽随包。
    pub fn phrase_groups(&self) -> Vec<PhraseGroup> {
        let root = self.user_text_dir();
        let regs = registrations(root);
        let reg = |id: &str| regs.iter().find(|r| r.id == id);
        let users = user_ids(root);
        let builtin = self.builtin_phrase_groups();
        let mut out: Vec<PhraseGroup> = builtin
            .iter()
            .filter(|b| !users.contains(&b.id))
            .map(|b| {
                build_group(
                    b.id.clone(),
                    GroupLayer::Builtin,
                    b.path.clone(),
                    reg(&b.id),
                    false,
                )
            })
            .collect();
        out.extend(users.into_iter().map(|id| {
            let shadows = builtin.iter().any(|b| b.id == id);
            let path = source_path(root, &id);
            let r = reg(&id);
            build_group(id, GroupLayer::User, path, r, shadows)
        }));
        out
    }

    /// 同 [`Self::phrase_groups`]，并记下此刻用户层的指纹，供 [`Self::phrase_groups_changed`] 比对。
    pub fn load_phrase_groups(&self) -> Vec<PhraseGroup> {
        *self
            .phrase_groups_fp
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(fingerprint(self.user_text_dir()));
        self.phrase_groups()
    }

    /// 用户层指纹与上次 [`Self::load_phrase_groups`] 时不同（`dict.reload` 全量扫描用）；从没取过则只记下、不报变。
    pub fn phrase_groups_changed(&self) -> bool {
        let now = fingerprint(self.user_text_dir());
        let mut g = self
            .phrase_groups_fp
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let changed = g.as_ref().is_some_and(|last| *last != now);
        if g.is_none() || changed {
            *g = Some(now);
        }
        changed
    }

    fn ensure_phrase_group(&self, id: &str) -> anyhow::Result<()> {
        let builtin = self.builtin_phrase_groups().iter().any(|b| b.id == id);
        if builtin || (validate_name(id).is_ok() && source_path(self.user_text_dir(), id).is_file())
        {
            Ok(())
        } else {
            anyhow::bail!("短语组不存在：{id}")
        }
    }

    fn user_phrase_group_file(&self, id: &str) -> anyhow::Result<PathBuf> {
        validate_name(id)?;
        let p = source_path(self.user_text_dir(), id);
        if !p.is_file() {
            anyhow::bail!("「{id}」不是用户安装的短语组");
        }
        Ok(p)
    }

    fn modify_phrase_group_index(
        &self,
        f: impl FnOnce(&mut Vec<toml::Value>) -> bool,
    ) -> anyhow::Result<()> {
        let p = index_path(self.user_text_dir());
        self.modify_index_at(&p, "group", INDEX_BANNER, f)
    }

    pub fn set_phrase_group_enabled(&self, id: &str, enabled: bool) -> anyhow::Result<()> {
        self.ensure_writable()?;
        self.ensure_phrase_group(id)?;
        self.modify_phrase_group_index(|list| {
            let t = group_entry_mut(list, id);
            let was = t.get("enabled").and_then(|v| v.as_bool());
            t.insert("enabled".into(), toml::Value::Boolean(enabled));
            was != Some(enabled)
        })
    }

    /// 设定不生效的方案（写了就整体替代文件头的默认）。
    pub fn set_phrase_group_scope(&self, id: &str, off_schemas: Vec<String>) -> anyhow::Result<()> {
        self.ensure_writable()?;
        self.ensure_phrase_group(id)?;
        let v = toml::Value::Array(off_schemas.into_iter().map(toml::Value::String).collect());
        self.modify_phrase_group_index(|list| {
            let t = group_entry_mut(list, id);
            let was = t.insert("off_schemas".into(), v.clone());
            was.as_ref() != Some(&v)
        })
    }

    /// 恢复默认：随包组删掉登记里的 `enabled` / `off_schemas`，删空了连登记项一起删；用户层组只删
    /// `off_schemas`（开关与来源保留）。
    pub fn reset_phrase_group(&self, id: &str) -> anyhow::Result<()> {
        self.ensure_writable()?;
        self.ensure_phrase_group(id)?;
        let user = source_path(self.user_text_dir(), id).is_file();
        self.modify_phrase_group_index(|list| {
            let Some(i) = list.iter().position(|v| id_of(v) == Some(id)) else {
                return false;
            };
            let Some(t) = list[i].as_table_mut() else {
                return false;
            };
            // 用户层组没有「默认开关」：开关是装的时候定的，只恢复范围
            let a = !user && t.remove("enabled").is_some();
            let b = t.remove("off_schemas").is_some();
            if !user && t.len() == 1 {
                list.remove(i);
                return true;
            }
            a || b
        })
    }

    /// 写成新的用户层组并登记（`enable` 决定开关）；用户层已有该 id、正文不合法或 0 条报错。
    /// 与随包组同 id 时遮蔽它。返回本平台条数。
    pub fn import_phrase_group(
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
            anyhow::bail!("短语组已存在：{id}");
        }
        self.check_not_editing(&p)?;
        let n = parse_importable(content)?.entries.len();
        let text = body_with_name(content, name)?;
        fold::commit_text(&p, text.as_bytes(), Some(&fold::fingerprint(None)))?;
        let origin = stamped(origin, &text);
        self.modify_phrase_group_index(|list| {
            let t = group_entry_mut(list, id);
            t.insert("enabled".into(), toml::Value::Boolean(enable));
            set_origin(t, origin.as_ref());
            true
        })?;
        Ok(n)
    }

    /// 覆盖用户层组的正文（更新用）：保留开关与范围；新正文没有 `name` 时沿用旧的；`origin` 为 None 清来源。
    pub fn replace_phrase_group(
        &self,
        id: &str,
        content: &str,
        origin: Option<Origin>,
    ) -> anyhow::Result<usize> {
        self.ensure_writable()?;
        let p = self.user_phrase_group_file(id)?;
        self.check_not_editing(&p)?;
        let n = parse_importable(content)?.entries.len();
        let (old_text, old) = read_user_file(&p)?;
        let old_name = parse_group_doc(&old_text)
            .map(|d| d.name)
            .unwrap_or_default();
        let text = body_with_name(content, &old_name)?;
        fold::commit_text(&p, text.as_bytes(), Some(&fold::fingerprint(Some(&old))))?;
        let origin = stamped(origin, &text);
        self.modify_phrase_group_index(|list| {
            set_origin(group_entry_mut(list, id), origin.as_ref());
            true
        })?;
        Ok(n)
    }

    /// 删用户层组的文件和登记（遮蔽的随包组随之恢复）。
    pub fn delete_phrase_group(&self, id: &str) -> anyhow::Result<()> {
        self.ensure_writable()?;
        let p = self.user_phrase_group_file(id)?;
        self.check_not_editing(&p)?;
        self.check_not_editing(&index_path(self.user_text_dir()))?;
        std::fs::remove_file(&p)?;
        fold::remove_backup(&p);
        issues::clear(&p);
        // 遮蔽着随包组时只去掉来源：开关与范围是随包组的登记，删用户版不该带走
        let builtin = self.builtin_phrase_groups().iter().any(|b| b.id == id);
        self.modify_phrase_group_index(|list| {
            if builtin {
                let Some(t) = list
                    .iter_mut()
                    .find(|v| id_of(v) == Some(id))
                    .and_then(|v| v.as_table_mut())
                else {
                    return false;
                };
                let changed = t.remove("origin").is_some();
                if t.len() == 1 {
                    list.retain(|v| id_of(v) != Some(id));
                    return true;
                }
                return changed;
            }
            let before = list.len();
            list.retain(|v| id_of(v) != Some(id));
            list.len() != before
        })
    }
}

#[cfg(test)]
#[path = "phrase_groups_tests.rs"]
mod tests;
