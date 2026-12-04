//! 短语组（设计 `docs/design/phrase-groups.md`）：数据根 `phrases/<id>.phrases.toml`，每个文件一组。
//! 这里管文件格式（文件头 + `[[phrases]]`）、随包组的枚举与组规则；用户层文件与登记归 store。

use crate::{CURRENT_PLATFORM, PhrasesFile, SystemPhraseEntry, platform_matches};
use std::path::{Path, PathBuf};
use wind_config::Config;

/// 组文件所在子目录（相对数据根）。
pub const DIR: &str = "phrases";
/// 组文件后缀，`<id>` + 本后缀。
pub const SUFFIX: &str = ".phrases.toml";
/// 旧版单文件：任一资源层还有它时整体作为组 [`LEGACY_ID`]，随包与定制层的 `phrases/` 不再枚举。
pub const LEGACY_FILE: &str = "system.phrases.toml";
/// 旧版单文件对应的组 id。
pub const LEGACY_ID: &str = "system";
/// 旧版单文件没有 `name` 时的显示名。
pub const LEGACY_LABEL: &str = "系统短语";

/// 一个组在输入期的生效规则。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhraseGroupRule {
    pub id: String,
    pub enabled: bool,
    /// 不生效的方案 id。
    pub off_schemas: Vec<String>,
}

impl PhraseGroupRule {
    /// 组启用且 `schema` 不在 `off_schemas` 里。
    pub fn admits(&self, schema: &str) -> bool {
        self.enabled && !self.off_schemas.iter().any(|s| s == schema)
    }
}

/// 解析好的组文件。
#[derive(Debug, Clone, Default)]
pub struct PhraseGroupDoc {
    /// 文件头 `name`（去空白，缺省空串）。
    pub name: String,
    pub version: String,
    /// 文件头 `enabled`：组默认是否启用。
    pub enabled: Option<bool>,
    /// 文件头 `off_schemas`：默认不生效的方案。
    pub off_schemas: Option<Vec<String>>,
    /// 适用于本平台的条目。
    pub entries: Vec<SystemPhraseEntry>,
    /// 全部平台的条目数（判「有没有可导入的」用）。
    pub total: usize,
}

/// 按本平台解析组文件正文，见 [`parse_group_doc_for`]。
pub fn parse_group_doc(content: &str) -> Result<PhraseGroupDoc, String> {
    parse_group_doc_for(content, CURRENT_PLATFORM)
}

/// 解析组文件正文：须是合法 TOML，每条 `[[phrases]]` 都要有非空的 `code` 与 `text`。条数可为 0。
pub fn parse_group_doc_for(content: &str, platform: &str) -> Result<PhraseGroupDoc, String> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let parsed: PhrasesFile =
        toml::from_str(content).map_err(|e| format!("短语文件不是合法的 TOML：{e}"))?;
    if let Some(i) = parsed
        .phrases
        .iter()
        .position(|r| r.code.is_empty() || r.text.is_empty())
    {
        return Err(format!("第 {} 条短语缺少 code 或 text", i + 1));
    }
    let total = parsed.phrases.len();
    let entries = parsed
        .phrases
        .into_iter()
        .filter(|r| platform_matches(r.platform.as_deref(), platform))
        .map(|r| SystemPhraseEntry {
            code: r.code,
            text: r.text,
            weight: r.weight.unwrap_or(1000),
            position: r.position.unwrap_or(0),
            category: r.category.unwrap_or_default(),
            enabled: r.enabled.unwrap_or(true),
        })
        .collect();
    let trimmed = |s: Option<String>| s.map(|s| s.trim().to_string()).unwrap_or_default();
    Ok(PhraseGroupDoc {
        name: trimmed(parsed.name),
        version: trimmed(parsed.version),
        enabled: parsed.enabled,
        off_schemas: parsed.off_schemas,
        entries,
        total,
    })
}

/// 随包组文件 `(id, 路径)`，按 id 排序。
///
/// 旧版单文件（[`LEGACY_FILE`]）在任一资源层存在 ⇒ 只有它一组；否则枚举安装层与定制层的
/// `phrases/`（定制层遮蔽同名）。用户层的组在用户数据目录 `data/phrases/`，归 store，不在这里。
/// 安装层自己已有 `phrases/` 时它的旧版单文件不算：那是覆盖升级没删掉的旧包文件。
pub fn builtin_group_files(data_dir: Option<&Path>) -> Vec<(String, PathBuf)> {
    let layers = Config::resource_layers_named_with(data_dir);
    let legacy = layers.iter().find_map(|l| {
        let p = l.path.join(LEGACY_FILE);
        let stale = l.name == "data" && l.path.join(DIR).is_dir();
        (p.is_file() && !stale).then_some(p)
    });
    if let Some(p) = legacy {
        return vec![(LEGACY_ID.to_string(), p)];
    }
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for layer in layers {
        if layer.name == "user" {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(layer.path.join(DIR)) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(id) = name.strip_suffix(SUFFIX) else {
                continue;
            };
            if id.is_empty() || !e.path().is_file() || out.iter().any(|(i, _)| i == id) {
                continue;
            }
            out.push((id.to_string(), e.path()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[cfg(test)]
#[path = "groups_tests.rs"]
mod tests;
