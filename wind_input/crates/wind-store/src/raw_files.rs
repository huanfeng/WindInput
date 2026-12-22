//! 整机备份里 `data/` 下「文件原样进包」的那部分：哪些文件算、归哪个还原段、登记怎么合并。
//!
//! 其余文件由 store 逐表导出成文本。两类由 [`raw_section`] 的穷尽匹配划分，新增一种
//! [`TextPath`] 时必须在这里选边。

use crate::store::Store;
use crate::user_words::{TextPath, classify_text_path};
use std::path::Path;

/// `rel`（相对数据目录、`/` 分隔）原样进包时所属的还原段；逐表导出的、不认识的为 `None`。
pub fn raw_section(text_dir: &Path, rel: &str) -> Option<&'static str> {
    let p = text_dir.join(rel);
    match classify_text_path(text_dir, &p.to_string_lossy(), cfg!(windows)).ok()? {
        TextPath::Phrases
        | TextPath::Quick
        | TextPath::Common
        | TextPath::Charsets(_)
        | TextPath::Words(_)
        | TextPath::Shadow(_)
        | TextPath::Learned(..)
        | TextPath::Completion
        | TextPath::Stats => None,
        TextPath::UserDicts(ds) => crate::check_schema_id(&ds).is_ok().then_some("dict"),
        TextPath::Universal | TextPath::Misread => Some("dict"),
        TextPath::PhraseGroups | TextPath::PhraseLibs => Some("phrase"),
    }
}

/// 登记文件：（路径，条目数组的键，源文件目录，源文件后缀）。
const REGISTRIES: &[(&str, &str, &str, &str)] = &[
    (
        "universal/index.toml",
        "dict",
        crate::universal::DIR,
        ".dict.yaml",
    ),
    (
        "phrases/index.toml",
        "group",
        crate::phrase_groups::DIR,
        ".phrases.toml",
    ),
    (
        "phrases/libs.toml",
        "lib",
        crate::phrase_groups::DIR,
        ".phrases.dict.yaml",
    ),
];

/// `rel` 是不是登记文件（还原时排在源文件之后）。
pub fn is_registry(rel: &str) -> bool {
    REGISTRIES.iter().any(|r| r.0 == rel)
}

/// 合并还原遇到已有的登记文件：把 `incoming` 里源文件属于本次还原（`restored`，相对数据目录）、
/// 本机又没登记过的条目追加到 `local` 末尾，其余保持本机的。没有可追加的或任一份解析不了为 `None`。
pub fn merge_registry(
    rel: &str,
    local: &str,
    incoming: &str,
    restored: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let (_, key, dir, suffix) = REGISTRIES.iter().find(|r| r.0 == rel)?;
    let items = |text: &str| -> Option<Vec<toml::Value>> {
        let v: toml::Table = toml::from_str(text).ok()?;
        match v.get(*key) {
            None => Some(Vec::new()),
            Some(a) => a.as_array().cloned(),
        }
    };
    let id = |v: &toml::Value| v.get("id").and_then(|x| x.as_str()).map(str::to_string);
    let mine: Vec<String> = items(local)?.iter().filter_map(id).collect();
    let add: Vec<toml::Value> = items(incoming)?
        .into_iter()
        .filter(|v| {
            id(v).is_some_and(|i| !mine.contains(&i) && restored(&format!("{dir}/{i}{suffix}")))
        })
        .collect();
    if add.is_empty() {
        return None;
    }
    let mut t = toml::Table::new();
    t.insert(key.to_string(), toml::Value::Array(add));
    // 条目删光后留下的是行内空数组，后面接不了 `[[…]]`：只留开头的说明行
    let head = if mine.is_empty() {
        local
            .split_inclusive('\n')
            .take_while(|l| l.starts_with('#'))
            .collect()
    } else {
        local.to_string()
    };
    let out = format!("{}\n\n{}", head.trim_end(), toml::to_string(&t).ok()?);
    // 本机写成非空的行内数组时追加不成立
    toml::from_str::<toml::Table>(&out).ok().map(|_| out)
}

impl Store {
    /// 数据目录下要原样进包的文件（相对路径、`/` 分隔，升序）。
    pub fn raw_files(&self) -> Vec<String> {
        fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let Some(name) = e.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                // `.backup/` 与临时文件不进包
                if name.starts_with('.') {
                    continue;
                }
                let child = if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                let p = e.path();
                if p.is_dir() {
                    walk(&p, &child, out);
                } else if p.is_file() {
                    out.push(child);
                }
            }
        }
        let mut all = Vec::new();
        walk(self.user_text_dir(), "", &mut all);
        all.retain(|r| raw_section(self.user_text_dir(), r).is_some());
        all.sort();
        all
    }
}

#[cfg(test)]
#[path = "raw_files_tests.rs"]
mod tests;
